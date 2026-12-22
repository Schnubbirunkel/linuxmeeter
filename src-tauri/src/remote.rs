//! Phone remote: a small web server on the local network. The phone opens
//! the page from a QR code in Settings; a WebSocket then carries the mixer
//! state and ~10 meter frames per second out, and fader / mute / profile
//! commands in.
//!
//! Off by default. Every request needs the random key from the QR code, and
//! only addresses from the local network (or loopback) are served, even if
//! the port is forwarded by accident. 100.64/10 is Tailscale's range but also
//! carrier-grade NAT, where it holds other customers of the same ISP, so it
//! is only served on a connection that arrived on a `tailscale*` interface.
//!
//! The page and socket are plain HTTP: anyone who can read this network's
//! traffic can read the key. That is the trade for a QR code that opens
//! without certificate warnings; the key is replaced from Settings.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::extract::connect_info::Connected;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::serve::IncomingStream;
use axum::Router;
use lm_protocol::{AppState, EngineCommand, MeterFrame, Target};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

const PAGE: &str = include_str!("remote.html");
pub const DEFAULT_PORT: u16 = 8723;
/// Phones at once; more get 503.
const MAX_CLIENTS: usize = 8;
/// The page only sends small JSON commands.
const MAX_MESSAGE: usize = 4096;

/// Commands from the phone.
#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "camelCase")]
enum ClientCmd {
    Gain {
        target: Target,
        db: f32,
        /// Last value of a drag: the desktop window catches up now.
        #[serde(default)]
        done: bool,
    },
    Mute {
        target: Target,
        mute: bool,
    },
    Mics {
        mute: bool,
    },
    Profile {
        name: String,
    },
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ServerMsg<'a> {
    State {
        state: &'a AppState,
    },
    /// Peak dBFS per strip / bus, in `state` order.
    Meters {
        strips: Vec<f32>,
        buses: Vec<f32>,
    },
}

struct Inner {
    cmd_tx: pipewire::channel::Sender<EngineCommand>,
    state: Arc<RwLock<Option<AppState>>>,
    token: RwLock<String>,
    tx: broadcast::Sender<Arc<str>>,
    clients: AtomicUsize,
    on_clients: Box<dyn Fn(usize) + Send + Sync>,
    /// Counts up to drop every connected phone (remote off, new key).
    kick: watch::Sender<u64>,
}

/// A running server; its own stop signal, so stopping one and starting the
/// next cannot be mixed up.
struct Server {
    port: u16,
    stop: watch::Sender<bool>,
}

pub struct Remote {
    inner: Arc<Inner>,
    running: Mutex<Option<Server>>,
    meter_tick: AtomicUsize,
}

/// The remote's address for the QR code.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteInfo {
    pub enabled: bool,
    pub port: u16,
    pub url: String,
    pub qr_svg: String,
    pub clients: usize,
    pub error: Option<String>,
}

impl Remote {
    pub fn new(
        cmd_tx: pipewire::channel::Sender<EngineCommand>,
        state: Arc<RwLock<Option<AppState>>>,
        on_clients: impl Fn(usize) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let (tx, _) = broadcast::channel(64);
        let (kick, _) = watch::channel(0);
        Arc::new(Self {
            inner: Arc::new(Inner {
                cmd_tx,
                state,
                token: RwLock::new(String::new()),
                tx,
                clients: AtomicUsize::new(0),
                on_clients: Box::new(on_clients),
                kick,
            }),
            running: Mutex::new(None),
            meter_tick: AtomicUsize::new(0),
        })
    }

    pub fn clients(&self) -> usize {
        self.inner.clients.load(Ordering::Relaxed)
    }

    pub fn is_running(&self) -> bool {
        self.running.lock().expect("lock").is_some()
    }

    /// Start serving on `port` with `token`. Errors (port taken) come back
    /// right away. A server already on that port keeps running and takes the
    /// new key; phones that used the old one are dropped.
    pub fn start(&self, port: u16, token: &str) -> Result<(), String> {
        let changed = {
            let mut t = self.inner.token.write().expect("lock");
            std::mem::replace(&mut *t, token.to_string()) != token
        };
        if self.running.lock().expect("lock").as_ref().is_some_and(|s| s.port == port) {
            if changed {
                self.kick();
            }
            return Ok(());
        }
        self.stop();
        let listener = bind(port).map_err(|e| match e.kind() {
            std::io::ErrorKind::AddrInUse => format!("port {port} is already in use"),
            _ => format!("cannot listen on port {port}: {e}"),
        })?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let inner = self.inner.clone();
        let (stop_tx, mut stop) = watch::channel(false);
        tauri::async_runtime::spawn(async move {
            let listener = match tokio::net::TcpListener::from_std(listener) {
                Ok(l) => l,
                Err(e) => return tracing::error!("remote: {e}"),
            };
            let app = Router::new()
                .route("/", get(page))
                .route("/ws", get(ws))
                .with_state(inner);
            let served = axum::serve(listener, app.into_make_service_with_connect_info::<Peer>())
                .with_graceful_shutdown(async move {
                    let _ = stop.wait_for(|s| *s).await;
                })
                .await;
            if let Err(e) = served {
                tracing::error!("remote server stopped: {e}");
            }
        });
        *self.running.lock().expect("lock") = Some(Server { port, stop: stop_tx });
        tracing::info!("phone remote listening on port {port}");
        Ok(())
    }

    /// Stop the server and drop every phone.
    pub fn stop(&self) {
        if let Some(server) = self.running.lock().expect("lock").take() {
            server.stop.send_replace(true);
            self.kick();
            tracing::info!("phone remote stopped");
        }
    }

    /// Drop every connected phone.
    fn kick(&self) {
        self.inner.kick.send_modify(|n| *n += 1);
    }

    pub fn publish_state(&self, state: &AppState) {
        if self.clients() == 0 {
            return;
        }
        if let Ok(text) = serde_json::to_string(&ServerMsg::State { state }) {
            let _ = self.inner.tx.send(text.into());
        }
    }

    /// Every third engine frame (~10/s) goes to the phones.
    pub fn publish_meters(&self, frame: &MeterFrame) {
        if self.clients() == 0
            || !self
                .meter_tick
                .fetch_add(1, Ordering::Relaxed)
                .is_multiple_of(3)
        {
            return;
        }
        let peak = |v: &[f32; 4]| v[0].max(v[1]);
        let msg = ServerMsg::Meters {
            strips: frame.strips.iter().map(peak).collect(),
            buses: frame.buses.iter().map(peak).collect(),
        };
        if let Ok(text) = serde_json::to_string(&msg) {
            let _ = self.inner.tx.send(text.into());
        }
    }

    /// The URL and QR code for the settings panel.
    pub fn info(&self, enabled: bool, port: u16, token: &str, error: Option<String>) -> RemoteInfo {
        let url = format!("http://{}:{port}/?k={token}", lan_ip());
        let qr_svg = qrcode::QrCode::new(url.as_bytes())
            .map(|c| {
                c.render::<qrcode::render::svg::Color>()
                    .min_dimensions(180, 180)
                    .quiet_zone(true)
                    .build()
            })
            .unwrap_or_default();
        RemoteInfo {
            enabled,
            port,
            url,
            qr_svg,
            clients: self.clients(),
            error,
        }
    }
}

/// Listen on `port`. Switched off and on again quickly, the previous server
/// may still be letting go of it, so "in use" is retried for a moment.
fn bind(port: u16) -> std::io::Result<std::net::TcpListener> {
    let mut tries = 0;
    loop {
        match std::net::TcpListener::bind(("0.0.0.0", port)) {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            r => return r,
        }
    }
}

/// A fresh random key (128 bits, hex).
pub fn new_token() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("system randomness");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// This machine's address on the local network: the source address the
/// kernel would use to reach the internet (no packet is sent).
fn lan_ip() -> IpAddr {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("192.0.2.1:9")?;
            s.local_addr()
        })
        .map(|a| a.ip())
        .unwrap_or(IpAddr::from([127, 0, 0, 1]))
}

/// Both ends of a connection: where the phone is, and which of our
/// addresses (so which interface) it reached.
#[derive(Clone, Copy, Debug)]
struct Peer {
    remote: SocketAddr,
    local: Option<SocketAddr>,
}

impl Connected<IncomingStream<'_, tokio::net::TcpListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, tokio::net::TcpListener>) -> Self {
        Peer {
            remote: *stream.remote_addr(),
            local: stream.io().local_addr().ok(),
        }
    }
}

/// Local network, loopback, or link-local (IPv4 and IPv6, incl. ULA fc00::/7,
/// which also covers Tailscale's IPv6 range).
pub fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_local(IpAddr::V4(v4)),
            None => {
                let s = v6.segments()[0];
                v6.is_loopback() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80
            }
        },
    }
}

/// 100.64.0.0/10: Tailscale, or an ISP's carrier-grade NAT.
fn is_cgnat(ip: IpAddr) -> bool {
    let v4 = match ip {
        IpAddr::V4(v4) => v4,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4,
            None => return false,
        },
    };
    let o = v4.octets();
    o[0] == 100 && (64..128).contains(&o[1])
}

/// May a phone at `remote` be served? `iface` is the name of our interface
/// the connection arrived on, when known. 100.64/10 only via Tailscale.
pub fn peer_allowed(remote: IpAddr, iface: Option<&str>) -> bool {
    is_local(remote) || (is_cgnat(remote) && iface.is_some_and(|n| n.starts_with("tailscale")))
}

/// The name of the interface holding `ip` (getifaddrs).
fn iface_of(ip: IpAddr) -> Option<String> {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    };
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `head` with a list we free below; every
    // pointer is checked before it is read.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return None;
        }
        let mut found = None;
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            cur = ifa.ifa_next;
            if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
                continue;
            }
            let addr = match i32::from((*ifa.ifa_addr).sa_family) {
                libc::AF_INET => {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    IpAddr::from(u32::from_be(sin.sin_addr.s_addr).to_be_bytes())
                }
                libc::AF_INET6 => {
                    let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    IpAddr::from(sin6.sin6_addr.s6_addr)
                }
                _ => continue,
            };
            if addr == ip {
                found = Some(
                    std::ffi::CStr::from_ptr(ifa.ifa_name)
                        .to_string_lossy()
                        .into_owned(),
                );
                break;
            }
        }
        libc::freeifaddrs(head);
        found
    }
}

/// Equal without an early exit, so response time says nothing about how
/// much of a guessed key was right.
fn same_key(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// A browser sends `Origin` on every WebSocket; it must be the page this
/// server handed out, not another site the phone has open. Clients that send
/// none (not a browser) are judged by the key alone.
fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let origin_host = origin.to_str().ok().and_then(|o| {
        o.strip_prefix("http://")
            .or_else(|| o.strip_prefix("https://"))
    });
    matches!((origin_host, host), (Some(o), Some(h)) if o.eq_ignore_ascii_case(h))
}

#[derive(Deserialize)]
struct KeyQuery {
    #[serde(default)]
    k: String,
}

fn allowed(inner: &Inner, key: &str, peer: Peer) -> bool {
    let key_ok = {
        let token = inner.token.read().expect("lock");
        !token.is_empty() && same_key(&token, key)
    };
    if !key_ok {
        return false;
    }
    let ip = peer.remote.ip();
    if is_local(ip) {
        return true;
    }
    // Only now: the interface lookup is a syscall walk.
    let iface = peer.local.and_then(|l| iface_of(l.ip()));
    let ok = peer_allowed(ip, iface.as_deref());
    if !ok {
        tracing::warn!("remote: refused {ip} (not on the local network)");
    }
    ok
}

async fn page(
    State(inner): State<Arc<Inner>>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    Query(q): Query<KeyQuery>,
) -> Response {
    if !allowed(&inner, &q.k, peer) {
        return (
            StatusCode::FORBIDDEN,
            "linuxmeeter: scan the QR code in linuxmeeter's Settings (Phone remote) to open the remote.",
        )
            .into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            // The key is in this page's URL: never pass it on, never frame it.
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'none'"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        PAGE,
    )
        .into_response()
}

async fn ws(
    State(inner): State<Arc<Inner>>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    Query(q): Query<KeyQuery>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    // Before the key check: a key replaced from here on drops this phone too.
    let kicked = inner.kick.subscribe();
    if !same_origin(&headers) || !allowed(&inner, &q.k, peer) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if inner.clients.load(Ordering::Relaxed) >= MAX_CLIENTS {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    upgrade
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |socket| client(socket, inner, kicked))
}

async fn client(mut socket: WebSocket, inner: Arc<Inner>, mut kicked: watch::Receiver<u64>) {
    let n = inner.clients.fetch_add(1, Ordering::Relaxed) + 1;
    (inner.on_clients)(n);
    let mut rx = inner.tx.subscribe();
    let mut last_refresh = Instant::now() - Duration::from_secs(1);

    // Start with the full state.
    if let Some(text) = state_message(&inner) {
        let _ = socket.send(Message::Text(text.into())).await;
    }

    loop {
        tokio::select! {
            msg = socket.recv() => {
                let Some(Ok(msg)) = msg else { break };
                let Message::Text(text) = msg else { continue };
                let Ok(cmd) = serde_json::from_str::<ClientCmd>(text.as_str()) else { continue };
                handle(&inner, cmd, &mut last_refresh);
            }
            out = rx.recv() => match out {
                Ok(text) => {
                    if socket.send(Message::Text(text.as_ref().into())).await.is_err() {
                        break;
                    }
                }
                // Slow phone: skip what it missed. A state may have been among
                // it and the next one can be hours away, so send the current.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if let Some(text) = state_message(&inner) {
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = kicked.changed() => break,
        }
    }
    let _ = socket.send(Message::Close(None)).await;
    let n = inner.clients.fetch_sub(1, Ordering::Relaxed) - 1;
    (inner.on_clients)(n);
}

/// The current mixer state as a message for a phone.
fn state_message(inner: &Inner) -> Option<String> {
    let state = inner.state.read().expect("lock").clone()?;
    serde_json::to_string(&ServerMsg::State { state: &state }).ok()
}

fn handle(inner: &Inner, cmd: ClientCmd, last_refresh: &mut Instant) {
    let send = |c: EngineCommand| {
        let _ = inner.cmd_tx.send(c);
    };
    match cmd {
        ClientCmd::Gain { target, db, done } => {
            let db = if db.is_finite() {
                db.clamp(lm_protocol::taper::MIN_DB, lm_protocol::taper::MAX_DB)
            } else {
                lm_protocol::taper::MIN_DB
            };
            send(EngineCommand::SetGain { target, db });
            // SetGain emits no state (the desktop fader is optimistic); the
            // window and other phones follow at ~8/s and on release.
            if done || last_refresh.elapsed() > Duration::from_millis(120) {
                *last_refresh = Instant::now();
                send(EngineCommand::RequestState);
            }
        }
        ClientCmd::Mute { target, mute } => send(EngineCommand::SetMute { target, mute }),
        ClientCmd::Mics { mute } => send(EngineCommand::SetMicsMute { mute }),
        // Switch between saved profiles only; creating one stays a desktop action.
        ClientCmd::Profile { name } => {
            if lm_engine::persist::list_profiles().contains(&name) {
                send(EngineCommand::LoadProfile { name });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lm_protocol::BusId;

    #[test]
    fn only_local_addresses_are_served() {
        for ok in [
            "127.0.0.1",
            "192.168.1.20",
            "10.0.0.5",
            "172.16.3.4",
            "169.254.1.1",
            "::1",
            "fd12::1",
            "fe80::1",
            "::ffff:192.168.0.2",
        ] {
            assert!(is_local(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "100.101.102.103",
            "100.128.0.1",
            "2001:db8::1",
            "::ffff:1.1.1.1",
        ] {
            assert!(!is_local(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn cgnat_needs_tailscale() {
        let ts: IpAddr = "100.101.102.103".parse().unwrap();
        assert!(peer_allowed(ts, Some("tailscale0")));
        // An ISP's CGNAT: same range, but on the ordinary uplink.
        assert!(!peer_allowed(ts, Some("eth0")));
        assert!(!peer_allowed(ts, Some("wlp3s0")));
        assert!(!peer_allowed(ts, None));
        assert!(!peer_allowed(
            "::ffff:100.64.0.1".parse().unwrap(),
            Some("eth0")
        ));
        assert!(!peer_allowed(
            "100.128.0.1".parse().unwrap(),
            Some("tailscale0")
        ));
        assert!(!peer_allowed(
            "8.8.8.8".parse().unwrap(),
            Some("tailscale0")
        ));
        assert!(peer_allowed("192.168.1.2".parse().unwrap(), None));
    }

    #[test]
    fn loopback_has_an_interface() {
        assert_eq!(
            iface_of("127.0.0.1".parse().unwrap()).as_deref(),
            Some("lo")
        );
        assert_eq!(
            iface_of("::ffff:127.0.0.1".parse().unwrap()).as_deref(),
            Some("lo")
        );
        assert_eq!(iface_of("192.0.2.77".parse().unwrap()), None);
    }

    #[test]
    fn keys_compare_exactly() {
        assert!(same_key("abc123", "abc123"));
        assert!(!same_key("abc123", "abc124"));
        assert!(!same_key("abc123", "abc12"));
        assert!(!same_key("abc123", ""));
    }

    #[test]
    fn websockets_from_other_sites_are_refused() {
        let h = |origin: Option<&str>, host: &str| {
            let mut m = HeaderMap::new();
            m.insert(header::HOST, host.parse().unwrap());
            if let Some(o) = origin {
                m.insert(header::ORIGIN, o.parse().unwrap());
            }
            same_origin(&m)
        };
        assert!(h(Some("http://192.168.1.5:8723"), "192.168.1.5:8723"));
        assert!(h(None, "192.168.1.5:8723"));
        assert!(!h(Some("http://evil.example"), "192.168.1.5:8723"));
        assert!(!h(Some("http://192.168.1.5:8724"), "192.168.1.5:8723"));
        assert!(!h(Some("null"), "192.168.1.5:8723"));
    }

    #[test]
    fn commands_parse_from_the_page() {
        let c: ClientCmd =
            serde_json::from_str(r#"{"cmd":"gain","target":{"strip":3},"db":-6.5,"done":true}"#)
                .unwrap();
        assert!(matches!(
            c,
            ClientCmd::Gain {
                target: Target::Strip { strip: 3 },
                done: true,
                ..
            }
        ));
        let c: ClientCmd =
            serde_json::from_str(r#"{"cmd":"mute","target":{"bus":"B1"},"mute":true}"#).unwrap();
        assert!(matches!(
            c,
            ClientCmd::Mute {
                target: Target::Bus { bus: BusId::B1 },
                mute: true
            }
        ));
        let c: ClientCmd = serde_json::from_str(r#"{"cmd":"mics","mute":false}"#).unwrap();
        assert!(matches!(c, ClientCmd::Mics { mute: false }));
        let c: ClientCmd = serde_json::from_str(r#"{"cmd":"profile","name":"Gaming"}"#).unwrap();
        assert!(matches!(c, ClientCmd::Profile { .. }));
    }

    /// Opens the phone's WebSocket; the reply's status line, plus the socket.
    fn open_ws(port: u16, key: &str) -> (String, std::net::TcpStream) {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            s,
            "GET /ws?k={key} HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        )
        .unwrap();
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") && s.read(&mut b).unwrap_or(0) == 1 {
            head.push(b[0]);
        }
        let head = String::from_utf8_lossy(&head);
        (head.lines().next().unwrap_or_default().to_string(), s)
    }

    /// True once the server ends the connection.
    fn is_dropped(mut s: std::net::TcpStream) -> bool {
        use std::io::Read;
        let mut buf = [0u8; 256];
        loop {
            match s.read(&mut buf) {
                Ok(0) => return true,
                Ok(_) => continue,
                Err(e) => return e.kind() == std::io::ErrorKind::ConnectionReset,
            }
        }
    }

    /// REGRESSION: "new code" restarted the server on the same port, which
    /// failed while the old one still held it — or left phones with the old
    /// key connected. Switching off and on again had the same race.
    #[test]
    fn a_new_key_drops_phones_and_keeps_serving() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (cmd_tx, _cmd_rx) = pipewire::channel::channel();
        let r = Remote::new(cmd_tx, Arc::new(RwLock::new(None)), |_| {});
        r.start(port, "old").unwrap();
        let (status, phone) = open_ws(port, "old");
        assert!(status.contains("101"), "{status}");

        r.start(port, "new").unwrap();
        assert!(is_dropped(phone), "the old key's phone must be disconnected");
        assert!(open_ws(port, "old").0.contains("403"));
        let (status, phone) = open_ws(port, "new");
        assert!(status.contains("101"), "{status}");

        r.stop();
        r.start(port, "new").unwrap();
        assert!(is_dropped(phone), "switching off must disconnect phones");
        assert!(open_ws(port, "new").0.contains("101"));
        r.stop();
    }

    #[test]
    fn tokens_are_random_hex() {
        let a = new_token();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, new_token());
    }
}
