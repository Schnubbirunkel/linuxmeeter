//! The assembled engine: one thread owning the PipeWire main loop, driven by
//! [`EngineCommand`]s, emitting [`EngineEvent`]s.
//!
//! Everything the spikes proved lives here: in-process filter-chain modules
//! (strips/buses), the link reconciler (routing matrix + meter taps), Props
//! pods for volume/mute/DSP params, and the 30 Hz meter drain.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use lm_protocol::{
    AppState, BusId, BusState, CompParams, DeviceInfo, EngineCommand, EngineEvent, EqParams,
    GateParams, LimiterParams, StripId, StripKind, StripState, Target,
};
use pipewire::context::ContextRc;
use pipewire::core::CoreRc;
use pipewire::main_loop::MainLoopRc;
use pipewire::metadata::Metadata;
use pipewire::node::Node;
use pipewire::proxy::Listener as ProxyListener;
use pipewire::types::ObjectType;

use crate::filterchain::{bus_args, hardware_strip_args, virtual_strip_args, LoadedModule};
use crate::links::{LinkManager, Route};
use crate::meter::{MeterTap, SILENT_DB};
use crate::params;
use crate::registry::{parse, GraphModel, LinkInfo, NodeInfo, PortDirection};

/// Most input strips a mixer can have (each is a filter-chain with three LV2 plugins).
pub const MAX_STRIPS: usize = 16;

pub struct EngineHandle {
    pub cmd_tx: pipewire::channel::Sender<EngineCommand>,
    pub evt_rx: mpsc::Receiver<EngineEvent>,
}

pub fn spawn() -> EngineHandle {
    let (cmd_tx, cmd_rx) = pipewire::channel::channel::<EngineCommand>();
    let (evt_tx, evt_rx) = mpsc::channel::<EngineEvent>();
    std::thread::Builder::new()
        .name("lm-engine".into())
        .spawn(move || {
            if let Err(e) = run(cmd_rx, evt_tx) {
                tracing::error!("engine thread died: {e}");
            }
        })
        .expect("spawn engine thread");
    EngineHandle { cmd_tx, evt_rx }
}

/// What tells a program's stream from others across a reconnect, when all ids
/// are new: media class, application name, node name.
type StreamKey = (String, String, String);

fn stream_key(n: &NodeInfo) -> Option<StreamKey> {
    (n.media_class.starts_with("Stream/") && !n.name.starts_with("lm."))
        .then(|| (n.media_class.clone(), n.app.clone(), n.name.clone()))
}

/// How long after a reconnect programs are put back on their device. Some only
/// return when playback is started again.
const RESTORE_WINDOW: Duration = Duration::from_secs(60);

struct Engine {
    context: ContextRc,
    core: CoreRc,
    evt_tx: mpsc::Sender<EngineEvent>,
    app: AppState,
    model: GraphModel,
    links: LinkManager,
    strip_modules: HashMap<StripId, LoadedModule>,
    bus_modules: HashMap<BusId, LoadedModule>,
    strip_taps: Vec<MeterTap>,
    bus_taps: Vec<MeterTap>,
    /// Taps before the DSP: a strip's input (gate/compressor display) and a
    /// bus's summed mix (limiter display). Linked by `sync_pre_taps`.
    pre_strip_taps: HashMap<StripId, MeterTap>,
    pre_bus_taps: HashMap<BusId, MeterTap>,
    pre_routes: HashSet<Route>,
    /// Warning tones still playing.
    beeps: Vec<crate::beep::Beep>,
    /// Control-node name -> (global id, bound proxy): the Props target for
    /// volume/mute/DSP. The id tells a reloaded node from its predecessor
    /// while both are in the graph.
    nodes: HashMap<String, (u32, Node)>,
    /// Names we want to bind when they appear.
    wanted_controls: HashSet<String>,
    /// Keep metadata proxy + listener alive.
    metadata: Option<(Metadata, Box<dyn ProxyListener>)>,
    /// Global id of `metadata`; it goes away when WirePlumber restarts.
    metadata_id: Option<u32>,
    default_sink: Option<String>,
    default_source: Option<String>,
    built: bool,
    /// `app` was carried over from before PipeWire went away.
    resuming: bool,
    /// The initial enumeration is over, so the graph may be built.
    enumerated: bool,
    dirty: bool,
    seq: u32,
    /// Whether the 30 Hz drain emits. Off while the window is hidden.
    meters_on: bool,
    /// Whether the output taps also measure a spectrum (shared with them).
    spectrum: Arc<AtomicBool>,
    /// Program streams (global ids) that were playing into / recording from
    /// one of our devices when it was reloaded, keyed by that device's
    /// node.name. When the device comes back they are pointed at it again —
    /// otherwise the session manager leaves them on the fallback device.
    pending_retarget: HashMap<String, Vec<u32>>,
    /// The device of ours each program's streams were last linked to. Kept when
    /// the stream goes away: on a restart programs often vanish before PipeWire.
    placements: HashMap<StreamKey, String>,
    /// Placements from before a reconnect, still to be restored: programs come
    /// back before our devices do and end up on the default one.
    restore: HashMap<StreamKey, String>,
    /// End of the time in which `restore` applies; set once the mixer is back.
    restore_until: Option<std::time::Instant>,
    /// Streams (global ids) `restore` was applied to.
    restored: HashSet<u32>,
    /// The session's current default output and input, ours included.
    session_defaults: [Option<String>; 2],
    /// A bus -> (its output node, the sink it is linked to). The A buses'
    /// outputs are linked by our LinkManager, not the session manager, so they
    /// never land on a fallback device and re-link when theirs comes back.
    bus_outputs: HashMap<BusId, Route>,
    /// ALSA PCM device of every sink seen this run, so a bus target that is
    /// gone (its card switched profile) still finds the same physical output.
    pcm_seen: HashMap<String, u32>,
}

impl Engine {
    fn send_state(&mut self) {
        self.refresh_devices();
        self.refresh_profiles();
        self.dirty = true;
        let _ = self.evt_tx.send(EngineEvent::State(self.app.clone()));
    }

    fn save_now(&mut self) {
        if !self.built {
            return;
        }
        let profile = crate::persist::Profile {
            take_default_output: self.app.take_default_output,
            volume_device: self.app.volume_device.clone(),
            strips: self.app.strips.clone(),
            buses: self.app.buses.clone(),
        };
        if let Err(e) = crate::persist::save_profile(&self.app.profile_name, &profile) {
            tracing::warn!("profile save failed: {e}");
        }
        let _ = crate::persist::save_config(&crate::persist::Config {
            last_profile: self.app.profile_name.clone(),
        });
        self.dirty = false;
    }

    fn refresh_profiles(&mut self) {
        let mut names = crate::persist::list_profiles();
        if !self.app.profile_name.is_empty() && !names.contains(&self.app.profile_name) {
            names.push(self.app.profile_name.clone());
            names.sort_by_key(|n| n.to_lowercase());
        }
        self.app.profiles = names;
    }

    fn refresh_devices(&mut self) {
        let mut devices: Vec<DeviceInfo> = self
            .model
            .nodes
            .values()
            .filter(|n| {
                (n.media_class == "Audio/Sink" || n.media_class == "Audio/Source")
                    && (n.name.starts_with("alsa_") || n.name.starts_with("bluez_"))
            })
            .map(|n| {
                // Real channel count from the live ports: sinks expose input
                // ports, sources output ports. A multi-channel interface
                // (Pro Audio: AUX0…AUXn) shows its full channel count here,
                // which the UI uses to offer channel-pair selection.
                let direction = if n.media_class == "Audio/Sink" {
                    PortDirection::In
                } else {
                    PortDirection::Out
                };
                let channels =
                    self.model.node_ports(n.id, direction).len().max(1) as u32;
                DeviceInfo {
                    node_name: n.name.clone(),
                    description: n.description.clone(),
                    media_class: n.media_class.clone(),
                    serial: n.serial,
                    channels,
                    id: n.id,
                }
            })
            .collect();
        devices.sort_by(|a, b| a.node_name.cmp(&b.node_name));
        self.app.devices = devices;
    }

    fn unbind_metadata(&mut self) {
        self.metadata_id = None;
        self.restored.clear(); // the targets went with it
        if let Some((md, listener)) = self.metadata.take() {
            drop(listener); // before the proxy it listens on
            drop(md);
        }
    }

    /// PipeWire is gone: nothing is online and no meter moves.
    fn show_disconnected(&mut self) {
        self.model = GraphModel::default();
        self.sync_online();
        self.send_state();
        if self.meters_on {
            self.seq = self.seq.wrapping_add(1);
            let (strips, buses) = (self.app.strips.len(), self.app.buses.len());
            let _ = self.evt_tx.send(EngineEvent::Meters(lm_protocol::MeterFrame {
                seq: self.seq,
                strips: vec![[SILENT_DB; 4]; strips],
                buses: vec![[SILENT_DB; 4]; buses],
                strips_pre: vec![[SILENT_DB; 4]; strips],
                buses_pre: vec![[SILENT_DB; 4]; buses],
                strip_bands: Vec::new(),
                bus_bands: Vec::new(),
            }));
        }
    }

    // ---- graph construction -------------------------------------------------

    fn build_graph(&mut self) {
        if self.built {
            return;
        }
        // Back after PipeWire went away: the mixer as it was, not as saved.
        if self.resuming {
            self.finish_build();
            if !self.restore.is_empty() {
                self.restore_until = Some(std::time::Instant::now() + RESTORE_WINDOW);
            }
            return;
        }
        // The last profile, else "Default" — which would otherwise be
        // overwritten below by a fresh default mixer.
        let last = crate::persist::load_config().last_profile;
        let saved = [last.as_str(), "Default"]
            .into_iter()
            .find_map(|n| Some((n.to_string(), crate::persist::load_profile(n)?)));
        if let Some((profile_name, p)) = saved {
            self.app.strips = p.strips;
            self.app.buses = p.buses;
            self.app.take_default_output = p.take_default_output;
            self.app.volume_device = p.volume_device;
            self.app.profile_name = profile_name;
            for s in &mut self.app.strips {
                if s.kind == StripKind::Hardware {
                    s.online = s
                        .hw_key
                        .as_deref()
                        .is_some_and(|k| self.model.nodes.values().any(|n| n.name == k));
                }
            }
            self.finish_build();
            return;
        }
        let default_sink = self
            .default_sink
            .clone()
            .or_else(|| self.first_node("Audio/Sink"));
        let Some(default_sink) = default_sink else {
            tracing::warn!("no audio sink found yet; deferring graph build");
            return;
        };
        let default_source = self
            .default_source
            .clone()
            .or_else(|| self.first_node("Audio/Source"));
        let second_sink = self
            .model
            .nodes
            .values()
            .filter(|n| {
                n.media_class == "Audio/Sink"
                    && n.name.starts_with("alsa_output")
                    && n.name != default_sink
            })
            .map(|n| n.name.clone())
            .next();

        // Default mixer: safe routes only (mic never feeds speakers by default).
        let mut strips = Vec::new();
        let mut next_id: StripId = 1;
        if let Some(src) = &default_source {
            strips.push(StripState {
                id: next_id,
                kind: StripKind::Hardware,
                label: "Mic".into(),
                hw_key: Some(src.clone()),
                channels: None,
                online: true,
                gain_db: 0.0,
                mute: false,
                solo: false,
                routes: routes(&[BusId::B1]),
                gate: GateParams::default(),
                comp: CompParams::default(),
                eq: EqParams::default(),
            });
            next_id += 1;
        }
        for (label, on) in [
            ("System", vec![BusId::A1]),
            ("Music", vec![BusId::A1]),
            ("Chat", vec![BusId::A1, BusId::B1]),
        ] {
            strips.push(StripState {
                id: next_id,
                kind: StripKind::Virtual,
                label: label.into(),
                hw_key: None,
                channels: None,
                online: true,
                gain_db: 0.0,
                mute: false,
                solo: false,
                routes: routes(&on),
                gate: GateParams::default(),
                comp: CompParams::default(),
                eq: EqParams::default(),
            });
            next_id += 1;
        }
        let buses = vec![
            bus(BusId::A1, "Speakers", Some(default_sink.clone())),
            bus(
                BusId::A2,
                "Headphones",
                Some(second_sink.unwrap_or(default_sink)),
            ),
            bus(BusId::B1, "Stream Mic", None),
            bus(BusId::B2, "Aux", None),
        ];
        self.app.strips = strips;
        self.app.buses = buses;
        self.app.profile_name = "Default".into();
        self.finish_build();
    }

    /// Loads modules, routes, and taps for whatever `self.app` describes.
    fn finish_build(&mut self) {
        // Load modules.
        for strip in self.app.strips.clone() {
            self.load_strip_module(&strip);
        }
        for b in self.app.buses.clone() {
            self.load_bus_module(&b);
        }

        // Routing matrix.
        for strip in &self.app.strips {
            for (bus_id, on) in &strip.routes {
                if *on {
                    if let Some(b) = self.app.buses.iter().find(|b| b.id == *bus_id) {
                        self.links.set_route(&strip.out_node(), &b.in_node(), true);
                    }
                }
            }
        }

        // Meter taps (linked through the same reconciler).
        for strip in &self.app.strips {
            match MeterTap::with_spectrum(self.core.clone(), &format!("s{}", strip.id), self.spectrum.clone()) {
                Ok(tap) => {
                    self.links
                        .set_route(&strip.out_node(), &tap.node_name.clone(), true);
                    self.strip_taps.push(tap);
                }
                Err(e) => tracing::warn!("strip tap failed: {e}"),
            }
        }
        for b in &self.app.buses {
            match MeterTap::with_spectrum(self.core.clone(), &format!("b{:?}", b.id).to_lowercase(), self.spectrum.clone()) {
                Ok(tap) => {
                    self.links
                        .set_route(&b.tap_node(), &tap.node_name.clone(), true);
                    self.bus_taps.push(tap);
                }
                Err(e) => tracing::warn!("bus tap failed: {e}"),
            }
        }

        self.built = true;
        self.sync_pre_taps();
        self.reconcile();
        self.sync_online();
        if self.app.take_default_output {
            self.apply_default_output(true);
        }
        self.send_state();
        self.save_now(); // ensure the profile file exists from first launch
        tracing::info!(
            "graph built: {} strips, {} buses",
            self.app.strips.len(),
            self.app.buses.len()
        );
    }

    fn load_strip_module(&mut self, strip: &StripState) {
        let args = match (&strip.kind, &strip.hw_key) {
            // No target in the capture props: the engine links the device
            // (and channel pair) to `.cap` itself — see sync_pre_taps.
            (StripKind::Hardware, Some(_)) => hardware_strip_args(&strip.node_base(), &strip.label),
            _ => virtual_strip_args(&strip.node_base(), &strip.label, false),
        };
        match LoadedModule::load(&self.context, "libpipewire-module-filter-chain", &args) {
            Ok(m) => {
                self.strip_modules.insert(strip.id, m);
            }
            Err(e) => {
                tracing::error!("strip {} failed to load: {e}", strip.label);
                // The node will never appear; mark the strip offline so the
                // UI shows an error badge instead of a channel picker.
                if let Some(s) = self.app.strips.iter_mut().find(|s| s.id == strip.id) {
                    s.online = false;
                }
            }
        }
        self.wanted_controls.insert(strip.control_node());
    }

    fn load_bus_module(&mut self, b: &BusState) {
        let args = bus_args(&b.node_base(), &b.label, b.target_hw_key.as_deref());
        match LoadedModule::load(&self.context, "libpipewire-module-filter-chain", &args) {
            Ok(m) => {
                self.bus_modules.insert(b.id, m);
            }
            Err(e) => {
                tracing::error!("bus {:?} failed to load: {e}", b.id);
                if let Some(x) = self.app.buses.iter_mut().find(|x| x.id == b.id) {
                    x.online = false;
                }
            }
        }
        self.wanted_controls.insert(b.in_node());
    }

    /// Tear down and re-create a strip's filter-chain (e.g. new capture
    /// device). Node names stay identical, so the LinkManager's desired routes
    /// and the meter tap re-link automatically as the new ports appear.
    fn reload_strip(&mut self, id: StripId) {
        let Some(strip) = self.app.strips.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        self.remember_streams(&strip.node_base());
        self.nodes.remove(&strip.control_node());
        self.strip_modules.remove(&id); // drop unloads the old module
        self.load_strip_module(&strip);
        self.reconcile();
    }

    fn reload_bus(&mut self, id: BusId) {
        let Some(b) = self.app.buses.iter().find(|b| b.id == id).cloned() else {
            return;
        };
        self.remember_streams(&b.node_base());
        self.nodes.remove(&b.in_node());
        self.bus_modules.remove(&id);
        self.load_bus_module(&b);
        self.reconcile();
    }

    /// Note which program streams are linked to our device `node_name` (a
    /// virtual strip's sink or a B bus's virtual mic) before it goes away.
    fn remember_streams(&mut self, node_name: &str) {
        let Some(dev) = self.model.node_by_name(node_name).map(|n| n.id) else {
            return;
        };
        let mut ids: Vec<u32> = self
            .model
            .links
            .values()
            .filter_map(|l| {
                if l.input_node == dev {
                    Some(l.output_node)
                } else if l.output_node == dev {
                    Some(l.input_node)
                } else {
                    None
                }
            })
            .filter(|id| {
                self.model.nodes.get(id).is_some_and(|n| {
                    !n.name.starts_with("lm.") && n.media_class.starts_with("Stream/")
                })
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if !ids.is_empty() {
            tracing::debug!("{node_name}: will re-target streams {ids:?} after reload");
            self.pending_retarget.insert(node_name.to_string(), ids);
        }
    }

    /// Our device `name` (re)appeared with `serial`: send the streams that were
    /// using it back, the same way a "move stream" in a volume control does.
    fn retarget_streams(&mut self, name: &str, serial: u64) {
        let Some(ids) = self.pending_retarget.remove(name) else {
            return;
        };
        let Some((md, _)) = &self.metadata else {
            return;
        };
        for id in ids {
            if self.model.nodes.contains_key(&id) {
                md.set_property(
                    id,
                    "target.object",
                    Some("Spa:Id"),
                    Some(&serial.to_string()),
                );
            }
        }
    }

    /// Keep `placements` up to date with a new link.
    fn note_placement(&mut self, link: &LinkInfo) {
        if self.restore_until.is_some_and(|until| std::time::Instant::now() >= until) {
            self.end_restore();
        }
        let nodes = &self.model.nodes;
        let (Some(out), Some(input)) = (nodes.get(&link.output_node), nodes.get(&link.input_node))
        else {
            return;
        };
        let (key, device) = match (stream_key(out), stream_key(input)) {
            (Some(key), None) => (key, &input.name),
            (None, Some(key)) => (key, &out.name),
            _ => return,
        };
        // Until it is restored, a returning stream is only on a fallback.
        if self.restore.get(&key).is_some_and(|wanted| wanted != device) {
            return;
        }
        let ours = self.app.strips.iter().any(|s| s.node_base() == *device)
            || self.app.buses.iter().any(|b| b.node_base() == *device);
        if ours {
            self.placements.insert(key, device.clone());
        } else if !device.starts_with("lm.") {
            self.placements.remove(&key); // moved to a real device
        }
    }

    /// The placements to restore after a reconnect. Programs on the default
    /// device are left out: they return there anyway, and pinning them would
    /// keep them from following a later change of the default.
    fn placements_to_restore(&mut self) -> HashMap<StreamKey, String> {
        let mut wanted = std::mem::take(&mut self.placements);
        wanted.extend(std::mem::take(&mut self.restore)); // lost again before it was done
        wanted.retain(|_, device| !self.session_defaults.iter().flatten().any(|d| d == device));
        wanted
    }

    fn end_restore(&mut self) {
        self.restore.clear();
        self.restored.clear();
        self.restore_until = None;
    }

    /// Point returning programs at the device they were on before a reconnect.
    /// Called whenever a stream, a device or the metadata appears.
    fn restore_streams(&mut self) {
        let Some(until) = self.restore_until else {
            return;
        };
        if std::time::Instant::now() >= until {
            self.end_restore();
            return;
        }
        let Some((md, _)) = &self.metadata else {
            return;
        };
        for n in self.model.nodes.values() {
            if self.restored.contains(&n.id) {
                continue;
            }
            let Some(device) = stream_key(n).and_then(|k| self.restore.get(&k)) else {
                continue;
            };
            let Some(serial) = self.model.node_by_name(device).map(|d| d.serial) else {
                continue;
            };
            tracing::info!("{} goes back to {device}", if n.app.is_empty() { &n.name } else { &n.app });
            md.set_property(n.id, "target.object", Some("Spa:Id"), Some(&serial.to_string()));
            self.restored.insert(n.id);
        }
    }

    /// Drop every module, tap and route: the start of a profile switch whose
    /// layout differs from the current one.
    fn teardown(&mut self) {
        for s in self.app.strips.clone() {
            self.remember_streams(&s.node_base());
        }
        for b in self.app.buses.clone() {
            self.remember_streams(&b.node_base());
        }
        self.links = LinkManager::default(); // dropping held proxies removes our links
        self.bus_outputs.clear();
        self.strip_taps.clear();
        self.bus_taps.clear();
        self.pre_strip_taps.clear();
        self.pre_bus_taps.clear();
        self.pre_routes.clear();
        self.strip_modules.clear();
        self.bus_modules.clear();
        self.nodes.clear();
        self.wanted_controls.clear();
        self.built = false;
    }

    /// Switch to `p`. If it has the same strips and buses as what is running,
    /// only parameters and routes change (and strips whose name or device
    /// differ are reloaded), so audio keeps flowing. Otherwise the mixer is
    /// rebuilt.
    fn apply_profile(&mut self, name: String, mut p: crate::persist::Profile) {
        let same_layout = p.strips.len() == self.app.strips.len()
            && p.buses.len() == self.app.buses.len()
            && p.strips
                .iter()
                .zip(&self.app.strips)
                .all(|(a, b)| a.id == b.id && a.kind == b.kind)
            && p.buses
                .iter()
                .zip(&self.app.buses)
                .all(|(a, b)| a.id == b.id);
        for s in &mut p.strips {
            if s.kind == StripKind::Hardware {
                s.online = s
                    .hw_key
                    .as_deref()
                    .is_some_and(|k| self.model.node_by_name(k).is_some());
            }
        }
        if !same_layout {
            tracing::info!("profile {name}: different layout, rebuilding");
            self.teardown();
            self.app.strips = p.strips;
            self.app.buses = p.buses;
            self.app.profile_name = name;
            let was_default = self.app.take_default_output;
            self.app.take_default_output = p.take_default_output;
            self.app.volume_device = p.volume_device;
            if was_default && !p.take_default_output {
                self.apply_default_output(false);
            }
            self.finish_build();
            return;
        }

        let reload_strips: Vec<StripId> = p
            .strips
            .iter()
            .zip(&self.app.strips)
            .filter(|(new, old)| new.label != old.label || new.hw_key != old.hw_key)
            .map(|(new, _)| new.id)
            .collect();
        let reload_buses: Vec<BusId> = p
            .buses
            .iter()
            .zip(&self.app.buses)
            .filter(|(new, old)| new.label != old.label || new.target_hw_key != old.target_hw_key)
            .map(|(new, _)| new.id)
            .collect();
        self.app.strips = p.strips;
        self.app.buses = p.buses;
        self.app.profile_name = name;
        self.app.volume_device = p.volume_device.clone();
        for strip in self.app.strips.clone() {
            for b in &self.app.buses {
                let on = strip.routes.get(&b.id).copied().unwrap_or(false);
                self.links.set_route(&strip.out_node(), &b.in_node(), on);
            }
        }
        for id in &reload_strips {
            self.reload_strip(*id);
        }
        for id in &reload_buses {
            self.reload_bus(*id);
        }
        for s in self.app.strips.clone() {
            if !reload_strips.contains(&s.id) {
                self.apply_all_for(&s.control_node());
            }
        }
        for b in self.app.buses.clone() {
            if !reload_buses.contains(&b.id) {
                self.apply_all_for(&b.in_node());
            }
        }
        self.sync_pre_taps();
        if p.take_default_output != self.app.take_default_output {
            self.apply_default_output(p.take_default_output);
        }
        self.send_state();
        self.save_now();
    }

    fn switch_profile(&mut self, name: &str) {
        let Some(name) = lm_protocol::clean_profile_name(name) else {
            return;
        };
        if !self.built || name == self.app.profile_name {
            return;
        }
        self.save_now();
        match crate::persist::load_profile(&name) {
            Some(mut p) => {
                crate::persist::carry_virtual_gains(&mut p, &self.app.strips);
                crate::persist::carry_bus_targets(&mut p, &self.app.buses);
                self.apply_profile(name, p)
            }
            None => {
                // Unknown name: start it as a copy of what is running.
                self.app.profile_name = name;
                self.save_now();
                self.send_state();
            }
        }
    }

    // ---- adding and removing strips/buses ------------------------------------

    fn strip_tap(&self, id: StripId) -> Option<MeterTap> {
        MeterTap::with_spectrum(self.core.clone(), &format!("s{id}"), self.spectrum.clone())
            .map_err(|e| tracing::warn!("strip tap failed: {e}"))
            .ok()
    }

    fn bus_tap(&self, id: BusId) -> Option<MeterTap> {
        MeterTap::with_spectrum(self.core.clone(), &format!("b{id:?}").to_lowercase(), self.spectrum.clone())
            .map_err(|e| tracing::warn!("bus tap failed: {e}"))
            .ok()
    }

    /// `base` alone if no strip/bus uses it yet, else `base 2`, `base 3`, ...
    fn unique_label(&self, base: &str) -> String {
        let taken = |l: &str| {
            self.app
                .strips
                .iter()
                .any(|s| s.label.eq_ignore_ascii_case(l))
                || self
                    .app
                    .buses
                    .iter()
                    .any(|b| b.label.eq_ignore_ascii_case(l))
        };
        if !taken(base) {
            return base.to_string();
        }
        (2..)
            .map(|n| format!("{base} {n}"))
            .find(|l| !taken(l))
            .expect("unbounded")
    }

    fn add_strip(&mut self, kind: StripKind, hw_key: Option<String>) {
        if self.app.strips.len() >= MAX_STRIPS {
            return;
        }
        let hw_key = match kind {
            StripKind::Virtual => None,
            StripKind::Hardware => {
                // Prefer an input no strip captures yet, then the default mic.
                let used: HashSet<&str> = self
                    .app
                    .strips
                    .iter()
                    .filter_map(|s| s.hw_key.as_deref())
                    .collect();
                let pick = hw_key.or_else(|| {
                    let mut inputs: Vec<&str> = self
                        .model
                        .nodes
                        .values()
                        .filter(|n| {
                            n.media_class == "Audio/Source"
                                && (n.name.starts_with("alsa_") || n.name.starts_with("bluez_"))
                        })
                        .map(|n| n.name.as_str())
                        .collect();
                    inputs.sort_unstable();
                    inputs
                        .into_iter()
                        .find(|n| !used.contains(n))
                        .map(String::from)
                        .or_else(|| self.default_source.clone())
                });
                let Some(pick) = pick else {
                    tracing::warn!("no audio input to capture; hardware strip not added");
                    return;
                };
                Some(pick)
            }
        };
        let id = self.app.strips.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let label = self.unique_label(match kind {
            StripKind::Hardware => "Mic",
            StripKind::Virtual => "Virtual",
        });
        // New hardware inputs start unrouted (a mic must never reach the
        // speakers by surprise); virtual inputs play to the first A bus.
        let first_a = self
            .app
            .buses
            .iter()
            .find(|b| b.id.is_hardware())
            .map(|b| b.id);
        let on: Vec<BusId> = match kind {
            StripKind::Virtual => first_a.into_iter().collect(),
            StripKind::Hardware => vec![],
        };
        let online = match &hw_key {
            Some(k) => self.model.node_by_name(k).is_some(),
            None => true,
        };
        let strip = StripState {
            id,
            kind,
            label,
            hw_key,
            channels: None,
            online,
            gain_db: 0.0,
            mute: false,
            solo: false,
            routes: routes(&on),
            gate: GateParams::default(),
            comp: CompParams::default(),
            eq: EqParams::default(),
        };
        // Hardware strips are listed before virtual ones (as in the window),
        // and the meter taps follow the same order as `app.strips`.
        let at = match kind {
            StripKind::Hardware => self
                .app
                .strips
                .iter()
                .rposition(|s| s.kind == StripKind::Hardware)
                .map_or(0, |i| i + 1),
            StripKind::Virtual => self.app.strips.len(),
        };
        self.load_strip_module(&strip);
        for b in &self.app.buses {
            if on.contains(&b.id) {
                self.links.set_route(&strip.out_node(), &b.in_node(), true);
            }
        }
        let Some(tap) = self.strip_tap(id) else {
            return;
        };
        self.links
            .set_route(&strip.out_node(), &tap.node_name.clone(), true);
        self.strip_taps.insert(at, tap);
        self.app.strips.insert(at, strip);
        self.sync_pre_taps();
        self.send_state();
        self.save_now();
    }

    fn remove_strip(&mut self, id: StripId) {
        let Some(at) = self.app.strips.iter().position(|s| s.id == id) else {
            return;
        };
        let strip = self.app.strips.remove(at);
        for b in &self.app.buses {
            self.links.set_route(&strip.out_node(), &b.in_node(), false);
        }
        let tap = self.strip_taps.remove(at);
        self.links
            .set_route(&strip.out_node(), &tap.node_name, false);
        drop(tap);
        self.nodes.remove(&strip.control_node());
        self.wanted_controls.remove(&strip.control_node());
        self.strip_modules.remove(&id); // unloads the module
        self.sync_pre_taps();
        if self.app.take_default_output && strip.kind == StripKind::Virtual {
            // The default output was (possibly) this strip: move it to the
            // next virtual strip, or hand it back to the hardware device.
            let any_virtual = self.app.strips.iter().any(|s| s.kind == StripKind::Virtual);
            self.apply_default_output(any_virtual);
        }
        self.apply_strip_mutes(); // a removed solo must not keep others muted
        self.send_state();
        self.save_now();
    }

    fn add_bus(&mut self, hardware: bool) {
        let Some(id) = BusId::ALL
            .into_iter()
            .find(|id| id.is_hardware() == hardware && !self.app.buses.iter().any(|b| b.id == *id))
        else {
            return;
        };
        let target = if hardware {
            let Some(sink) = self
                .default_sink
                .clone()
                .or_else(|| self.first_node("Audio/Sink"))
            else {
                tracing::warn!("no audio output to play to; bus not added");
                return;
            };
            Some(sink)
        } else {
            None
        };
        let label = self.unique_label(if hardware { "Speakers" } else { "Virtual Mic" });
        let b = bus(id, &label, target);
        let at = self
            .app
            .buses
            .iter()
            .position(|x| x.id > id)
            .unwrap_or(self.app.buses.len());
        self.load_bus_module(&b);
        let Some(tap) = self.bus_tap(id) else { return };
        self.links
            .set_route(&b.tap_node(), &tap.node_name.clone(), true);
        self.bus_taps.insert(at, tap);
        for s in &mut self.app.strips {
            s.routes.entry(id).or_insert(false);
        }
        self.app.buses.insert(at, b);
        self.sync_pre_taps();
        self.send_state();
        self.save_now();
    }

    fn remove_bus(&mut self, id: BusId) {
        let Some(at) = self.app.buses.iter().position(|b| b.id == id) else {
            return;
        };
        let b = self.app.buses.remove(at);
        for s in &mut self.app.strips {
            s.routes.insert(id, false);
            self.links.set_route(&s.out_node(), &b.in_node(), false);
        }
        let tap = self.bus_taps.remove(at);
        self.links.set_route(&b.tap_node(), &tap.node_name, false);
        drop(tap);
        self.nodes.remove(&b.in_node());
        self.wanted_controls.remove(&b.in_node());
        self.bus_modules.remove(&id);
        self.sync_pre_taps();
        self.send_state();
        self.save_now();
    }

    /// A strip/bus is online iff the node its module should have created is
    /// in the graph. Hardware strips additionally need their capture device.
    /// Returns true if any flag changed. (A module whose DSP dependencies are
    /// missing fails to load, so its node never appears -> offline.)
    fn sync_online(&mut self) -> bool {
        let mut changed = false;
        for s in &mut self.app.strips {
            let online = match s.kind {
                // Hardware strip: capture device present AND its own module
                // node (`.cap`) alive.
                StripKind::Hardware => {
                    s.hw_key
                        .as_deref()
                        .is_some_and(|k| self.model.node_by_name(k).is_some())
                        && self.model.node_by_name(&s.control_node()).is_some()
                }
                StripKind::Virtual => self.model.node_by_name(&s.node_base()).is_some(),
            };
            if s.online != online {
                s.online = online;
                changed = true;
            }
        }
        for b in &mut self.app.buses {
            // A buses have a `.in` mix node; B buses are the source node itself.
            let node = if b.target_hw_key.is_some() { b.in_node() } else { b.node_base() };
            let online = self.model.node_by_name(&node).is_some();
            if b.online != online {
                b.online = online;
                changed = true;
            }
        }
        changed
    }

    /// Create/drop the pre-DSP taps and point them at the right sources:
    /// a virtual strip's sink (its monitor ports), a hardware strip's
    /// device, and every strip routed into a bus. Diffed, so it is cheap to
    /// call after any change to strips, buses, devices or routes.
    fn sync_pre_taps(&mut self) {
        let strip_ids: HashSet<StripId> = self.app.strips.iter().map(|s| s.id).collect();
        let bus_ids: HashSet<BusId> = self.app.buses.iter().map(|b| b.id).collect();
        self.pre_strip_taps.retain(|id, _| strip_ids.contains(id));
        self.pre_bus_taps.retain(|id, _| bus_ids.contains(id));
        for id in strip_ids {
            if !self.pre_strip_taps.contains_key(&id) {
                match MeterTap::new(self.core.clone(), &format!("s{id}.pre")) {
                    Ok(t) => {
                        self.pre_strip_taps.insert(id, t);
                    }
                    Err(e) => tracing::warn!("pre tap failed: {e}"),
                }
            }
        }
        for id in bus_ids {
            if !self.pre_bus_taps.contains_key(&id) {
                match MeterTap::new(self.core.clone(), &format!("b{id:?}.pre").to_lowercase()) {
                    Ok(t) => {
                        self.pre_bus_taps.insert(id, t);
                    }
                    Err(e) => tracing::warn!("pre tap failed: {e}"),
                }
            }
        }

        let mut wanted: HashSet<Route> = HashSet::new();
        for s in &self.app.strips {
            let Some(tap) = self.pre_strip_taps.get(&s.id) else {
                continue;
            };
            let source = match s.kind {
                StripKind::Virtual => Some((s.node_base(), None)),
                // A hardware strip's pre-tap meters the device channels the
                // strip actually captures.
                StripKind::Hardware => {
                    s.hw_key.clone().map(|k| (k, s.channels.map(|c| (c[0], c[1]))))
                }
            };
            if let Some((source, pair)) = source {
                wanted.insert(Route {
                    out: source.clone(),
                    input: tap.node_name.clone(),
                    pair,
                });
                // The actual capture: the engine links the device's selected
                // channel pair to the strip's `.cap` node (the capture stream
                // does not autoconnect and is targetless, so the session manager never
                // links a default pair over ours).
                if s.kind == StripKind::Hardware {
                    wanted.insert(Route {
                        out: source,
                        input: s.control_node(),
                        pair,
                    });
                }
            }
        }
        for b in &self.app.buses {
            let Some(tap) = self.pre_bus_taps.get(&b.id) else {
                continue;
            };
            for s in self
                .app
                .strips
                .iter()
                .filter(|s| s.routes.get(&b.id).copied().unwrap_or(false))
            {
                wanted.insert(Route {
                    out: s.out_node(),
                    input: tap.node_name.clone(),
                    pair: None,
                });
            }
        }
        for route in self.pre_routes.difference(&wanted) {
            self.links.set_route_pair(&route.out, &route.input, route.pair, false);
        }
        for route in wanted.difference(&self.pre_routes) {
            self.links.set_route_pair(&route.out, &route.input, route.pair, true);
        }
        self.pre_routes = wanted;
        self.reconcile();
    }

    /// Point every A bus's output at its device (see `resolve_sink`). Diffed;
    /// runs on every reconcile, so a device that appears, disappears or comes
    /// back under a new port name is followed.
    fn sync_bus_outputs(&mut self) {
        let sinks: Vec<(&str, Option<u32>)> = self
            .model
            .nodes
            .values()
            .filter(|n| n.media_class == "Audio/Sink" && !n.name.starts_with("lm."))
            .map(|n| (n.name.as_str(), n.pcm_device.or_else(|| pcm_device_from_name(&n.name))))
            .collect();
        for (name, pcm) in &sinks {
            if let Some(pcm) = pcm {
                self.pcm_seen.insert(name.to_string(), *pcm);
            }
        }
        let mut want: HashMap<BusId, Route> = HashMap::new();
        for b in &self.app.buses {
            let Some(target) = &b.target_hw_key else { continue };
            let pcm = self.pcm_seen.get(target).copied().or_else(|| pcm_device_from_name(target));
            if let Some(sink) = resolve_sink(target, pcm, &sinks) {
                want.insert(
                    b.id,
                    Route {
                        out: format!("{}.out", b.node_base()),
                        input: sink,
                        pair: b.channels.map(|c| (c[0], c[1])),
                    },
                );
            }
        }
        for (id, route) in &self.bus_outputs {
            if want.get(id) != Some(route) {
                self.links.set_route_pair(&route.out, &route.input, route.pair, false);
            }
        }
        for (id, route) in &want {
            if self.bus_outputs.get(id) != Some(route) {
                tracing::info!("bus {id:?} plays to {}", route.input);
                self.links.set_route_pair(&route.out, &route.input, route.pair, true);
            }
        }
        self.bus_outputs = want;
    }

    /// Reload strip/bus modules that destroyed themselves (filter-chain does
    /// when one of its streams is destroyed from outside), e.g. a hardware
    /// strip whose device was unplugged. Called when a device appears.
    fn revive_modules(&mut self) {
        let dead_strips: Vec<StripId> = self
            .strip_modules
            .iter()
            .filter(|(_, m)| !m.is_alive())
            .map(|(id, _)| *id)
            .collect();
        let dead_buses: Vec<BusId> = self
            .bus_modules
            .iter()
            .filter(|(_, m)| !m.is_alive())
            .map(|(id, _)| *id)
            .collect();
        for id in dead_strips {
            let ready = self.app.strips.iter().find(|s| s.id == id).is_some_and(|s| {
                s.hw_key.as_deref().is_none_or(|k| self.model.node_by_name(k).is_some())
            });
            if ready {
                tracing::info!("strip {id}: module was gone, reloading");
                self.reload_strip(id);
            }
        }
        for id in dead_buses {
            tracing::info!("bus {id:?}: module was gone, reloading");
            self.reload_bus(id);
        }
    }

    fn first_node(&self, class: &str) -> Option<String> {
        self.model
            .nodes
            .values()
            .filter(|n| n.media_class == class && n.name.starts_with("alsa_"))
            .map(|n| n.name.clone())
            .next()
    }

    fn reconcile(&mut self) {
        self.sync_bus_outputs();
        let Engine {
            links, core, model, ..
        } = self;
        links.reconcile(core, model);
    }

    // ---- param application --------------------------------------------------

    fn set_props(&self, node_name: &str, bytes: &[u8]) {
        let Some((_, node)) = self.nodes.get(node_name) else {
            return;
        };
        if let Some(pod) = libspa::pod::Pod::from_bytes(bytes) {
            node.set_param(libspa::param::ParamType::Props, 0, pod);
        }
    }

    fn apply_gain(&self, target: Target) {
        let (node, db) = match target {
            Target::Strip { strip } => match self.app.strips.iter().find(|s| s.id == strip) {
                Some(s) => (s.control_node(), s.gain_db),
                None => return,
            },
            Target::Bus { bus } => match self.app.buses.iter().find(|b| b.id == bus) {
                Some(b) => (b.in_node(), b.gain_db),
                None => return,
            },
        };
        let lin = if db == f32::NEG_INFINITY || db <= -71.0 {
            0.0
        } else {
            params::db_to_linear(db)
        };
        self.set_props(&node, &params::channel_volumes(lin));
    }

    /// Mutes are solo-aware: any active solo silences every non-solo strip.
    fn apply_strip_mutes(&self) {
        let any_solo = self.app.strips.iter().any(|s| s.solo);
        for s in &self.app.strips {
            let effective = s.mute || (any_solo && !s.solo);
            self.set_props(&s.control_node(), &params::mute(effective));
        }
    }

    fn apply_bus_mute(&self, bus: BusId) {
        if let Some(b) = self.app.buses.iter().find(|b| b.id == bus) {
            self.set_props(&b.in_node(), &params::mute(b.mute));
        }
    }

    fn apply_gate(&self, strip: &StripState) {
        let g = &strip.gate;
        let pairs: Vec<(&str, f32)> = vec![
            ("gate:enabled", g.enabled as u32 as f32),
            ("gate:gt", params::db_to_linear(g.threshold_db)),
            ("gate:at", g.attack_ms),
            ("gate:rt", g.release_ms),
            ("gate:hold", g.hold_ms),
        ];
        self.set_props(&strip.control_node(), &params::filter_params(&pairs));
    }

    fn apply_comp(&self, strip: &StripState) {
        let c = &strip.comp;
        let pairs: Vec<(&str, f32)> = vec![
            ("comp:enabled", c.enabled as u32 as f32),
            ("comp:al", params::db_to_linear(c.threshold_db)),
            ("comp:cr", c.ratio),
            ("comp:at", c.attack_ms),
            ("comp:rt", c.release_ms),
            ("comp:mk", params::db_to_linear(c.makeup_db)),
        ];
        self.set_props(&strip.control_node(), &params::filter_params(&pairs));
    }

    fn apply_limiter(&self, bus: &BusState) {
        let l = &bus.limiter;
        let pairs: Vec<(&str, f32)> = vec![
            ("lim:enabled", l.enabled as u32 as f32),
            // A bus limiter is a safety net, transparent below its threshold.
            // LSP's defaults are not: "gain boost" lifts the output by the
            // threshold's distance from 0 dB, and automatic level regulation
            // (ALR) already pulls signals well under the threshold down —
            // measured -6 dBFS in -> -7.86 out at a -1 dB threshold.
            ("lim:boost", 0.0),
            ("lim:alr", 0.0),
            ("lim:th", params::db_to_linear(l.threshold_db)),
            ("lim:rt", l.release_ms),
        ];
        self.set_props(&bus.in_node(), &params::filter_params(&pairs));
    }

    fn apply_bus_eq(&self, bus: &BusState) {
        if !bus.id.is_hardware() {
            return;
        }
        let pairs = params::eq_pairs(&bus.eq);
        let borrowed: Vec<(&str, f32)> = pairs.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        self.set_props(&bus.in_node(), &params::filter_params(&borrowed));
    }

    fn apply_eq(&self, strip: &StripState) {
        let e = &strip.eq;
        let pairs = params::eq_pairs(e);
        let borrowed: Vec<(&str, f32)> = pairs.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        self.set_props(&strip.control_node(), &params::filter_params(&borrowed));
    }

    /// Push the full parameter set for whichever strip/bus owns `node_name`.
    fn apply_all_for(&self, node_name: &str) {
        if let Some(s) = self
            .app
            .strips
            .iter()
            .find(|s| s.control_node() == node_name)
        {
            self.apply_gain(Target::Strip { strip: s.id });
            self.apply_gate(s);
            self.apply_comp(s);
            self.apply_eq(s);
            self.apply_strip_mutes();
        }
        if let Some(b) = self.app.buses.iter().find(|b| b.in_node() == node_name) {
            self.apply_gain(Target::Bus { bus: b.id });
            self.apply_limiter(b);
            self.apply_bus_eq(b);
            self.apply_bus_mute(b.id);
        }
    }

    // ---- command handling ---------------------------------------------------

    fn handle(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SetGain { target, db } => {
                match target {
                    Target::Strip { strip } => {
                        if let Some(s) = self.app.strips.iter_mut().find(|s| s.id == strip) {
                            s.gain_db = db;
                        }
                    }
                    Target::Bus { bus } => {
                        if let Some(b) = self.app.buses.iter_mut().find(|b| b.id == bus) {
                            b.gain_db = db;
                        }
                    }
                }
                self.apply_gain(target);
                // No state event: gains stream at rAF rate and the frontend is
                // optimistic. Still mark dirty so the debounced save picks it up.
                self.dirty = true;
            }
            EngineCommand::SetMute { target, mute } => {
                match target {
                    Target::Strip { strip } => {
                        if let Some(s) = self.app.strips.iter_mut().find(|s| s.id == strip) {
                            s.mute = mute;
                        }
                        self.apply_strip_mutes();
                    }
                    Target::Bus { bus } => {
                        if let Some(b) = self.app.buses.iter_mut().find(|b| b.id == bus) {
                            b.mute = mute;
                        }
                        self.apply_bus_mute(bus);
                    }
                }
                self.send_state();
            }
            EngineCommand::SetSolo { strip, solo } => {
                if let Some(s) = self.app.strips.iter_mut().find(|s| s.id == strip) {
                    s.solo = solo;
                }
                self.apply_strip_mutes();
                self.send_state();
            }
            EngineCommand::SetRoute { strip, bus, on } => {
                let pair = self
                    .app
                    .strips
                    .iter_mut()
                    .find(|s| s.id == strip)
                    .map(|s| {
                        s.routes.insert(bus, on);
                        s.out_node()
                    })
                    .zip(
                        self.app
                            .buses
                            .iter()
                            .find(|b| b.id == bus)
                            .map(|b| b.in_node()),
                    );
                if let Some((out, into)) = pair {
                    self.links.set_route(&out, &into, on);
                    self.sync_pre_taps();
                }
                self.send_state();
            }
            EngineCommand::SetGateParams { strip, params } => {
                if let Some(s) = self.app.strips.iter_mut().find(|s| s.id == strip) {
                    s.gate = params;
                }
                if let Some(s) = self.app.strips.iter().find(|s| s.id == strip) {
                    self.apply_gate(s);
                }
                self.dirty = true;
            }
            EngineCommand::SetCompParams { strip, params } => {
                if let Some(s) = self.app.strips.iter_mut().find(|s| s.id == strip) {
                    s.comp = params;
                }
                if let Some(s) = self.app.strips.iter().find(|s| s.id == strip) {
                    self.apply_comp(s);
                }
                self.dirty = true;
            }
            EngineCommand::SetEqParams { strip, params } => {
                tracing::debug!(
                    "SetEqParams strip={strip} enabled={} gains={:?}",
                    params.enabled,
                    params.bands.iter().map(|b| b.gain_db).collect::<Vec<_>>()
                );
                let mut params = params;
                params.migrate();
                if let Some(s) = self.app.strips.iter_mut().find(|s| s.id == strip) {
                    s.eq = params;
                }
                if let Some(s) = self.app.strips.iter().find(|s| s.id == strip) {
                    self.apply_eq(s);
                }
                self.dirty = true;
            }
            EngineCommand::SetLimiterParams { bus, params } => {
                if let Some(b) = self.app.buses.iter_mut().find(|b| b.id == bus) {
                    b.limiter = params;
                }
                if let Some(b) = self.app.buses.iter().find(|b| b.id == bus) {
                    self.apply_limiter(b);
                }
                self.dirty = true;
            }
            EngineCommand::SetBusEqParams { bus, params } => {
                let mut params = params;
                params.migrate();
                if let Some(b) = self.app.buses.iter_mut().find(|b| b.id == bus) {
                    b.eq = params;
                }
                if let Some(b) = self.app.buses.iter().find(|b| b.id == bus) {
                    self.apply_bus_eq(b);
                }
                self.dirty = true;
            }
            EngineCommand::SetStripDevice { strip, hw_key, channels } => {
                if let Some(s) = self.app.strips.iter_mut().find(|s| s.id == strip) {
                    if s.kind != StripKind::Hardware {
                        return;
                    }
                    s.hw_key = Some(hw_key);
                    s.channels = channels;
                }
                // The capture stream is targetless: changing device or channel
                // pair only changes which links the LinkManager makes — no
                // module reload needed.
                self.sync_online();
                self.sync_pre_taps();
                self.send_state();
                self.save_now();
            }
            EngineCommand::SetVolumeDevice { node } => {
                self.app.volume_device = node;
                self.send_state();
                self.save_now();
            }
            EngineCommand::SetBusTarget { bus, hw_key, channels } => {
                if let Some(b) = self.app.buses.iter_mut().find(|b| b.id == bus) {
                    if b.target_hw_key.is_none() {
                        return; // B buses are virtual sources; no target to set
                    }
                    let same_device = b.target_hw_key.as_deref() == Some(hw_key.as_str());
                    b.target_hw_key = Some(hw_key);
                    b.channels = channels;
                    if same_device {
                        // Only the channel pair changed: the bus output is
                        // linked by the LinkManager, so this is a link change
                        // — no module reload, no dropout.
                        self.reconcile();
                        self.send_state();
                        self.save_now();
                        return;
                    }
                }
                self.reload_bus(bus);
                self.send_state();
            }
            EngineCommand::SetDefaultOutput { on } => {
                self.apply_default_output(on);
                self.send_state();
            }
            EngineCommand::SetMetersEnabled { on } => {
                // The taps keep accumulating while disabled — peak is a latched
                // max — so discard whatever piled up rather than opening with a
                // stale spike from minutes ago.
                if on && !self.meters_on {
                    self.meter_frame();
                }
                self.meters_on = on;
            }
            EngineCommand::SetSpectrum { on } => {
                self.spectrum.store(on, std::sync::atomic::Ordering::Relaxed);
            }
            EngineCommand::Rename { target, label } => {
                let Some(label) = lm_protocol::clean_label(&label) else {
                    return;
                };
                match target {
                    Target::Strip { strip } => {
                        let Some(s) = self.app.strips.iter_mut().find(|s| s.id == strip) else {
                            return;
                        };
                        if s.label == label {
                            return;
                        }
                        s.label = label;
                        self.reload_strip(strip);
                    }
                    Target::Bus { bus } => {
                        let Some(b) = self.app.buses.iter_mut().find(|b| b.id == bus) else {
                            return;
                        };
                        if b.label == label {
                            return;
                        }
                        b.label = label;
                        self.reload_bus(bus);
                    }
                }
                self.send_state();
            }
            EngineCommand::NudgeGain { target, step } => {
                let gain = match target {
                    Target::Strip { strip } => self
                        .app
                        .strips
                        .iter_mut()
                        .find(|s| s.id == strip)
                        .map(|s| &mut s.gain_db),
                    Target::Bus { bus } => self
                        .app
                        .buses
                        .iter_mut()
                        .find(|b| b.id == bus)
                        .map(|b| &mut b.gain_db),
                };
                let Some(gain) = gain else { return };
                *gain = lm_protocol::taper::nudge(*gain, step);
                self.apply_gain(target);
                self.send_state();
            }
            EngineCommand::ToggleMute { target } => {
                let mute = match target {
                    Target::Strip { strip } => self
                        .app
                        .strips
                        .iter()
                        .find(|s| s.id == strip)
                        .map(|s| s.mute),
                    Target::Bus { bus } => {
                        self.app.buses.iter().find(|b| b.id == bus).map(|b| b.mute)
                    }
                };
                if let Some(mute) = mute {
                    self.handle(EngineCommand::SetMute {
                        target,
                        mute: !mute,
                    });
                }
            }
            EngineCommand::LoadProfile { name } => self.switch_profile(&name),
            EngineCommand::SaveProfileAs { name } => {
                let Some(name) = lm_protocol::clean_profile_name(&name) else {
                    return;
                };
                if !self.built || name == self.app.profile_name {
                    return;
                }
                self.save_now();
                self.app.profile_name = name;
                self.save_now();
                self.send_state();
            }
            EngineCommand::DeleteProfile { name } => {
                // Same cleaning as every other name: no "../" out of profiles/.
                let Some(name) = lm_protocol::clean_profile_name(&name) else {
                    return;
                };
                if name == self.app.profile_name {
                    return;
                }
                if let Err(e) = crate::persist::delete_profile(&name) {
                    tracing::warn!("could not delete profile {name}: {e}");
                }
                self.send_state();
            }
            EngineCommand::CycleProfile { step } => {
                self.refresh_profiles();
                let names = &self.app.profiles;
                if names.len() < 2 {
                    return;
                }
                let cur = names
                    .iter()
                    .position(|n| *n == self.app.profile_name)
                    .unwrap_or(0) as i64;
                let next = (cur + step as i64).rem_euclid(names.len() as i64) as usize;
                let name = names[next].clone();
                self.switch_profile(&name);
            }
            EngineCommand::AddStrip { kind, hw_key } => self.add_strip(kind, hw_key),
            EngineCommand::RemoveStrip { strip } => self.remove_strip(strip),
            EngineCommand::AddBus { hardware } => self.add_bus(hardware),
            EngineCommand::RemoveBus { bus } => self.remove_bus(bus),
            EngineCommand::ImportProfiles { files, active } => {
                for (name, text) in &files {
                    let Some(name) = lm_protocol::clean_profile_name(name) else {
                        continue;
                    };
                    if let Err(e) = crate::persist::save_profile_text(&name, text) {
                        tracing::warn!("import of profile {name} failed: {e}");
                    }
                }
                let active = lm_protocol::clean_profile_name(&active)
                    .unwrap_or_else(|| self.app.profile_name.clone());
                match crate::persist::load_profile(&active) {
                    Some(p) => self.apply_profile(active, p),
                    None => self.send_state(),
                }
            }
            EngineCommand::RequestState => self.send_state(),
            EngineCommand::Beep { rising } => {
                // Straight to the hardware: the remembered default device (never
                // one of ours), else the first A bus's device.
                let target = self
                    .default_sink
                    .clone()
                    .or_else(|| self.app.buses.iter().find_map(|b| b.target_hw_key.clone()));
                let now = std::time::Instant::now();
                self.beeps.retain(|b| !b.is_done(now));
                tracing::info!(
                    "warning tone ({}) -> {}",
                    if rising { "mics live" } else { "mics muted" },
                    target.as_deref().unwrap_or("default output")
                );
                match crate::beep::Beep::play(self.core.clone(), target.as_deref(), rising) {
                    Ok(b) => self.beeps.push(b),
                    Err(e) => tracing::warn!("warning tone failed: {e}"),
                }
            }
            EngineCommand::SetMicsMute { mute } => {
                for s in self
                    .app
                    .strips
                    .iter_mut()
                    .filter(|s| s.kind == StripKind::Hardware)
                {
                    s.mute = mute;
                }
                self.apply_strip_mutes();
                self.send_state();
            }
            EngineCommand::Shutdown => unreachable!("handled by caller"),
        }
    }

    fn apply_default_output(&mut self, on: bool) {
        let Some((md, _)) = &self.metadata else {
            tracing::warn!("no default metadata bound; cannot set default output");
            return;
        };
        if on {
            let Some(system) = self
                .app
                .strips
                .iter()
                .find(|s| s.kind == StripKind::Virtual)
                .map(|s| s.node_base())
            else {
                return;
            };
            md.set_property(
                0,
                "default.configured.audio.sink",
                Some("Spa:String:JSON"),
                Some(&format!("{{\"name\":\"{system}\"}}")),
            );
            tracing::info!("default output -> {system}");
        } else {
            // Restore the remembered hardware default, or clear so the
            // session manager picks the best available device.
            match &self.default_sink {
                Some(hw) => md.set_property(
                    0,
                    "default.configured.audio.sink",
                    Some("Spa:String:JSON"),
                    Some(&format!("{{\"name\":\"{hw}\"}}")),
                ),
                None => md.set_property(0, "default.configured.audio.sink", None, None),
            }
            tracing::info!("default output restored to {:?}", self.default_sink);
        }
        self.app.take_default_output = on;
    }

    // ---- metering -----------------------------------------------------------

    fn meter_frame(&mut self) -> lm_protocol::MeterFrame {
        self.seq = self.seq.wrapping_add(1);
        let bands = |taps: &[MeterTap]| -> Vec<_> {
            if !self.spectrum.load(std::sync::atomic::Ordering::Relaxed) {
                return Vec::new();
            }
            taps.iter().map(|t| t.accum.drain_bands()).collect()
        };
        lm_protocol::MeterFrame {
            seq: self.seq,
            strip_bands: bands(&self.strip_taps),
            bus_bands: bands(&self.bus_taps),
            strips: self.strip_taps.iter().map(|t| t.accum.drain()).collect(),
            buses: self.bus_taps.iter().map(|t| t.accum.drain()).collect(),
            strips_pre: self
                .app
                .strips
                .iter()
                .map(|s| {
                    self.pre_strip_taps
                        .get(&s.id)
                        .map_or([SILENT_DB; 4], |t| t.accum.drain())
                })
                .collect(),
            buses_pre: self
                .app
                .buses
                .iter()
                .map(|b| {
                    self.pre_bus_taps
                        .get(&b.id)
                        .map_or([SILENT_DB; 4], |t| t.accum.drain())
                })
                .collect(),
        }
    }
}

fn routes(on: &[BusId]) -> std::collections::BTreeMap<BusId, bool> {
    BusId::ALL.iter().map(|b| (*b, on.contains(b))).collect()
}

fn bus(id: BusId, label: &str, target: Option<String>) -> BusState {
    BusState {
        id,
        label: label.into(),
        target_hw_key: target,
        channels: None,
        online: true,
        gain_db: 0.0,
        mute: false,
        limiter: LimiterParams::default(),
        eq: EqParams::default(),
    }
}

/// Pause between losing (or not getting) a connection and the next attempt.
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// What outlives a connection to PipeWire.
struct Carry {
    app: AppState,
    /// `app` holds a mixer that was running, so rebuild that one.
    resuming: bool,
    default_sink: Option<String>,
    default_source: Option<String>,
    pcm_seen: HashMap<String, u32>,
    meters_on: bool,
    /// Whether the output taps also measure a spectrum (shared with them).
    spectrum: Arc<AtomicBool>,
    /// See `Engine::restore`.
    restore: HashMap<StreamKey, String>,
}

/// Shared between the command channel, which is attached for the thread's whole
/// life, and the current connection.
#[derive(Default)]
struct Shared {
    /// The engine of the current connection.
    engine: RefCell<Option<Rc<RefCell<Engine>>>>,
    /// Commands that arrived while there was no mixer to apply them to.
    queued: RefCell<Vec<EngineCommand>>,
    stop: Cell<bool>,
}

impl Shared {
    /// Apply the waiting commands, if the mixer they are meant for is up.
    fn dispatch(&self) {
        let Some(engine) = self.engine.borrow().clone() else {
            return;
        };
        let mut e = engine.borrow_mut();
        if e.resuming && !e.built {
            return;
        }
        for cmd in self.queued.take() {
            e.handle(cmd);
        }
    }
}

/// Runs until `Shutdown`: one [`session`] per connection to PipeWire, and a new
/// attempt whenever it is lost (PipeWire restarted) or not there yet.
fn run(
    cmd_rx: pipewire::channel::Receiver<EngineCommand>,
    evt_tx: mpsc::Sender<EngineEvent>,
) -> Result<(), Box<dyn std::error::Error>> {
    pipewire::init();
    let mainloop = MainLoopRc::new(None)?;
    let shared = Rc::new(Shared::default());

    // --- commands from the Tauri side ---
    let _attached = {
        let shared = shared.clone();
        let ml = mainloop.clone();
        cmd_rx.attach(mainloop.loop_(), move |cmd| {
            if matches!(cmd, EngineCommand::Shutdown) {
                if let Some(engine) = &*shared.engine.borrow() {
                    engine.borrow_mut().save_now();
                }
                shared.stop.set(true);
                ml.quit();
                return;
            }
            shared.queued.borrow_mut().push(cmd);
            shared.dispatch();
        })
    };
    let retry = {
        let ml = mainloop.clone();
        mainloop.loop_().add_timer(move |_| ml.quit())
    };

    let mut carry = Carry {
        app: AppState::default(),
        resuming: false,
        default_sink: None,
        default_source: None,
        pcm_seen: HashMap::new(),
        meters_on: true,
        spectrum: Arc::default(),
        restore: HashMap::new(),
    };
    let mut reported = false;
    while !shared.stop.get() {
        match session(&mainloop, &shared, &evt_tx, &mut carry) {
            Ok(()) => reported = false,
            // Once per outage, not every second.
            Err(e) if !reported => {
                tracing::warn!("no connection to PipeWire ({e}); retrying");
                reported = true;
            }
            Err(_) => {}
        }
        if !shared.stop.get() {
            retry.update_timer(Some(RECONNECT_DELAY), None).into_result()?;
            mainloop.run();
        }
    }
    tracing::info!("engine stopped");
    Ok(())
}

/// One connection to PipeWire, from connecting until it is lost or the engine
/// is told to stop. Everything tied to the connection is dropped on return.
fn session(
    mainloop: &MainLoopRc,
    shared: &Rc<Shared>,
    evt_tx: &mpsc::Sender<EngineEvent>,
    carry: &mut Carry,
) -> Result<(), Box<dyn std::error::Error>> {
    let context = ContextRc::new(mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;

    let engine = Rc::new(RefCell::new(Engine {
        context: context.clone(),
        core: core.clone(),
        evt_tx: evt_tx.clone(),
        app: carry.app.clone(),
        model: GraphModel::default(),
        links: LinkManager::default(),
        strip_modules: HashMap::new(),
        bus_modules: HashMap::new(),
        strip_taps: Vec::new(),
        bus_taps: Vec::new(),
        pre_strip_taps: HashMap::new(),
        pre_bus_taps: HashMap::new(),
        pre_routes: HashSet::new(),
        beeps: Vec::new(),
        nodes: HashMap::new(),
        wanted_controls: HashSet::new(),
        metadata: None,
        metadata_id: None,
        default_sink: carry.default_sink.clone(),
        default_source: carry.default_source.clone(),
        built: false,
        resuming: carry.resuming,
        enumerated: false,
        dirty: false,
        seq: 0,
        meters_on: carry.meters_on,
        spectrum: carry.spectrum.clone(),
        pending_retarget: HashMap::new(),
        bus_outputs: HashMap::new(),
        pcm_seen: carry.pcm_seen.clone(),
        placements: HashMap::new(),
        restore: carry.restore.clone(),
        restore_until: None,
        restored: HashSet::new(),
        session_defaults: [None, None],
    }));

    // --- registry events -> model + binding + reconcile ---
    let _reg_listener = {
        let engine = engine.clone();
        let engine_rm = engine.clone();
        let registry_weak = registry.downgrade();
        registry
            .add_listener_local()
            .global(move |global| {
                let mut e = engine.borrow_mut();
                match global.type_ {
                    ObjectType::Node => {
                        let Some(props) = global.props else { return };
                        let Some(n) = parse::node(global.id, props) else {
                            return;
                        };
                        let name = n.name.clone();
                        let serial = n.serial;
                        let is_device =
                            n.media_class == "Audio/Sink" || n.media_class == "Audio/Source";
                        e.model.nodes.insert(global.id, n);
                        e.retarget_streams(&name, serial);
                        e.restore_streams();
                        if e.wanted_controls.contains(&name) {
                            if let Some(registry) = registry_weak.upgrade() {
                                if let Ok(node) = registry.bind::<Node, _>(global) {
                                    e.nodes.insert(name.clone(), (global.id, node));
                                    e.apply_all_for(&name);
                                }
                            }
                        }
                        // First start without any output device: the mixer is
                        // built as soon as one shows up.
                        if is_device && e.enumerated && !e.built {
                            e.build_graph();
                            return;
                        }
                        // A (re)appeared node can bring strips/buses back online.
                        let changed = e.sync_online();
                        if e.built && (is_device || changed) {
                            if is_device && !name.starts_with("lm.") {
                                e.revive_modules();
                            }
                            e.send_state();
                        }
                    }
                    ObjectType::Port => {
                        let Some(props) = global.props else { return };
                        if let Some(p) = parse::port(global.id, props) {
                            // A hardware device's channel count comes from its
                            // ports, and ports always arrive after their node —
                            // so a device that appears after startup would keep
                            // the count it had at node-arrival time (usually 1)
                            // and the UI would never offer channel selection.
                            let is_device = e.model.nodes.get(&p.node_id).is_some_and(|n| {
                                (n.media_class == "Audio/Sink" || n.media_class == "Audio/Source")
                                    && (n.name.starts_with("alsa_") || n.name.starts_with("bluez_"))
                            });
                            e.model.ports.insert(global.id, p);
                            if e.built {
                                e.reconcile();
                                if is_device {
                                    e.send_state();
                                }
                            }
                        }
                    }
                    ObjectType::Link => {
                        let Some(props) = global.props else { return };
                        if let Some(l) = parse::link(global.id, props) {
                            e.note_placement(&l);
                            e.model.links.insert(global.id, l);
                        }
                    }
                    ObjectType::Metadata => {
                        let Some(props) = global.props else { return };
                        if props.get("metadata.name") != Some("default") || e.metadata.is_some() {
                            return;
                        }
                        let Some(registry) = registry_weak.upgrade() else {
                            return;
                        };
                        if let Ok(md) = registry.bind::<Metadata, _>(global) {
                            let engine2 = engine.clone();
                            let listener = md
                                .add_listener_local()
                                .property(move |_subject, key, _type, value| {
                                    let mut e = engine2.borrow_mut();
                                    let name = value.and_then(parse_default_name);
                                    if name.is_some() {
                                        match key {
                                            Some("default.audio.sink") => {
                                                e.session_defaults[0] = name.clone()
                                            }
                                            Some("default.audio.source") => {
                                                e.session_defaults[1] = name.clone()
                                            }
                                            _ => {}
                                        }
                                    }
                                    // Ignore our own nodes: while we ARE the
                                    // default, keep remembering the hardware
                                    // device underneath (A1 target, restore).
                                    if name.as_deref().is_some_and(|n| n.starts_with("lm.")) {
                                        return 0;
                                    }
                                    match key {
                                        Some("default.audio.sink") => e.default_sink = name,
                                        Some("default.audio.source") => e.default_source = name,
                                        _ => {}
                                    }
                                    0
                                })
                                .register();
                            e.metadata = Some((md, Box::new(listener)));
                            e.metadata_id = Some(global.id);
                            // WirePlumber came up after the mixer was built.
                            if e.built && e.app.take_default_output {
                                e.apply_default_output(true);
                            }
                            e.restore_streams();
                        }
                    }
                    _ => {}
                }
            })
            .global_remove(move |id| {
                let mut e = engine_rm.borrow_mut();
                let removed_name = e.model.nodes.get(&id).map(|n| n.name.clone());
                e.model.remove_global(id);
                e.restored.remove(&id); // ids are reused
                if e.metadata_id == Some(id) {
                    // WirePlumber is restarting; its new metadata is bound
                    // when it appears.
                    e.unbind_metadata();
                }
                {
                    let Engine { links, model, .. } = &mut *e;
                    links.prune_dead(model);
                }
                // A reloaded node's replacement can finish arriving before the
                // old one is gone; reconcile now that the name is unambiguous.
                if e.built {
                    e.reconcile();
                }
                if let Some(name) = removed_name {
                    // Drop stale proxies so the node re-binds if it reappears
                    // (device replug, strip/bus module reload) — but keep the
                    // proxy of a replacement that is already here.
                    if e.nodes.get(&name).is_some_and(|(bound, _)| *bound == id) {
                        e.nodes.remove(&name);
                    }
                    let changed = e.sync_online();
                    if e.built {
                        if changed && !name.starts_with("lm.") {
                            tracing::info!("device {name} disappeared");
                        }
                        e.send_state();
                    }
                }
            })
            .register()
    };

    // --- initial enumeration done -> build graph; connection lost -> leave ---
    let lost = Rc::new(Cell::new(false));
    let _core_listener = {
        let engine = engine.clone();
        let shared = shared.clone();
        let lost = lost.clone();
        let ml = mainloop.clone();
        let core_weak = core.downgrade();
        let first_round = Cell::new(true);
        core.add_listener_local()
            .done(move |_id, _seq| {
                // The first round trip lists the globals; the default devices
                // arrive only after the metadata found there was bound, so
                // building needs a second one. Without it a first start picked
                // an arbitrary output instead of the default one.
                if first_round.replace(false) {
                    if let Some(core) = core_weak.upgrade() {
                        if core.sync(0).is_ok() {
                            return;
                        }
                    }
                }
                let mut e = engine.borrow_mut();
                e.enumerated = true;
                e.build_graph();
                drop(e);
                shared.dispatch();
            })
            .error(move |id, _seq, res, message| {
                if id == pipewire::core::PW_ID_CORE && res == -libc::EPIPE {
                    lost.set(true);
                    ml.quit();
                } else {
                    tracing::debug!("PipeWire error on object {id}: {message} ({res})");
                }
            })
            .register()
    };
    core.sync(0)?;

    // --- 30 Hz meter drain ---
    let timer = {
        let engine = engine.clone();
        mainloop.loop_().add_timer(move |_| {
            let mut e = engine.borrow_mut();
            if !e.beeps.is_empty() {
                let now = std::time::Instant::now();
                e.beeps.retain(|b| !b.is_done(now));
            }
            if !e.built || !e.meters_on {
                return;
            }
            let frame = e.meter_frame();
            let _ = e.evt_tx.send(EngineEvent::Meters(frame));
        })
    };
    timer
        .update_timer(
            Some(Duration::from_millis(33)),
            Some(Duration::from_millis(33)),
        )
        .into_result()?;

    // Debounced profile auto-save.
    let save_timer = {
        let engine = engine.clone();
        mainloop.loop_().add_timer(move |_| {
            let mut e = engine.borrow_mut();
            if e.built && e.dirty {
                e.save_now();
            }
        })
    };
    save_timer
        .update_timer(Some(Duration::from_secs(5)), Some(Duration::from_secs(5)))
        .into_result()?;

    *shared.engine.borrow_mut() = Some(engine.clone());
    tracing::info!("engine running");
    mainloop.run();
    shared.engine.borrow_mut().take();

    let mut e = engine.borrow_mut();
    // Its listener holds the engine, and the engine holds it: without this the
    // engine is never dropped and its modules are not unloaded.
    e.unbind_metadata();
    if lost.get() && !shared.stop.get() {
        tracing::warn!("lost the connection to PipeWire; reconnecting");
        if e.dirty {
            e.save_now();
        }
        if e.built || e.resuming {
            e.show_disconnected();
            carry.resuming = true;
        }
        carry.app = std::mem::take(&mut e.app);
        carry.default_sink = e.default_sink.take();
        carry.default_source = e.default_source.take();
        carry.pcm_seen = std::mem::take(&mut e.pcm_seen);
        carry.meters_on = e.meters_on;
        carry.restore = e.placements_to_restore();
    }
    Ok(())
}

/// The sink an A bus set to `target` plays to: `target` itself, else — when
/// the card is there but the port has a new name (the TV moved from the
/// DisplayPort `hdmi-stereo` to the HDMI `hdmi-stereo-extra2`, or the card's
/// profile changed, e.g. to Pro Audio) — the sink of the same card on the same
/// ALSA PCM device (`pcm`), else the one whose name shares the longest prefix
/// with it.
fn resolve_sink(target: &str, pcm: Option<u32>, sinks: &[(&str, Option<u32>)]) -> Option<String> {
    if sinks.iter().any(|(s, _)| *s == target) {
        return Some(target.to_string());
    }
    let card = card_of(target)?;
    let same_card = || sinks.iter().filter(|(s, _)| card_of(s) == Some(card));
    if let Some(pcm) = pcm {
        if let Some((s, _)) = same_card().filter(|(_, p)| *p == Some(pcm)).min_by_key(|(s, _)| *s) {
            return Some(s.to_string());
        }
    }
    let common = |s: &str| s.bytes().zip(target.bytes()).take_while(|(a, b)| a == b).count();
    same_card()
        .max_by_key(|(s, _)| (common(s), std::cmp::Reverse(*s)))
        .map(|(s, _)| s.to_string())
}

/// `alsa_output.<card>.<port>` → `<card>`.
fn card_of(sink: &str) -> Option<&str> {
    sink.strip_prefix("alsa_output.")?.rsplit_once('.').map(|(card, _)| card)
}

/// The ALSA PCM device a sink name implies, for names whose node is not
/// there to ask: `pro-output-8` → 8, and the HDA HDMI ports, which ALSA's
/// `hdmi:` PCM maps to devices 3, 7, 8, 9, … (`hdmi-stereo` → 3,
/// `hdmi-stereo-extra2` → 8).
fn pcm_device_from_name(sink: &str) -> Option<u32> {
    let port = sink.strip_prefix("alsa_output.")?.rsplit_once('.')?.1;
    if let Some(n) = port.strip_prefix("pro-output-") {
        return n.parse().ok();
    }
    if !port.starts_with("hdmi-") {
        return None;
    }
    let extra = match port.rsplit_once("-extra") {
        Some((_, n)) => n.parse::<u32>().ok()?,
        None => 0,
    };
    Some(if extra == 0 { 3 } else { 6 + extra })
}

/// Metadata values look like `{"name":"alsa_output.foo"}`.
fn parse_default_name(value: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(value)
        .ok()?
        .get("name")?
        .as_str()
        .map(String::from)
}

#[cfg(test)]
mod tests {
    use super::{pcm_device_from_name, resolve_sink};

    /// The engine's call: device numbers from the names, as without props.
    fn resolve(target: &str, sinks: &[&str]) -> Option<String> {
        let sinks: Vec<(&str, Option<u32>)> = sinks.iter().map(|s| (*s, pcm_device_from_name(s))).collect();
        resolve_sink(target, pcm_device_from_name(target), &sinks)
    }

    const SINKS: &[&str] = &[
        "alsa_output.pci-0000_2d_00.4.analog-stereo",
        "alsa_output.usb-1532_Razer-00.analog-stereo",
        "alsa_output.pci-0000_2b_00.1.hdmi-stereo-extra2",
    ];

    const PRO: &[&str] = &[
        "alsa_output.pci-0000_2d_00.4.analog-stereo",
        "alsa_output.pci-0000_2b_00.1.pro-output-3",
        "alsa_output.pci-0000_2b_00.1.pro-output-7",
        "alsa_output.pci-0000_2b_00.1.pro-output-8",
        "alsa_output.pci-0000_2b_00.1.pro-output-9",
    ];

    /// The TV's card switched to Pro Audio: the bus keeps playing to the
    /// same HDMI port, now named by its PCM device.
    #[test]
    fn pro_audio_profile_keeps_the_same_port() {
        assert_eq!(
            resolve("alsa_output.pci-0000_2b_00.1.hdmi-stereo-extra2", PRO).as_deref(),
            Some("alsa_output.pci-0000_2b_00.1.pro-output-8")
        );
        assert_eq!(
            resolve("alsa_output.pci-0000_2b_00.1.hdmi-stereo", PRO).as_deref(),
            Some("alsa_output.pci-0000_2b_00.1.pro-output-3")
        );
        // …and back.
        assert_eq!(
            resolve("alsa_output.pci-0000_2b_00.1.pro-output-8", SINKS).as_deref(),
            Some("alsa_output.pci-0000_2b_00.1.hdmi-stereo-extra2")
        );
    }

    /// A device number from the node's own props beats the name guess.
    #[test]
    fn known_pcm_device_wins() {
        let sinks = [("alsa_output.gpu.pro-output-3", Some(3)), ("alsa_output.gpu.pro-output-10", Some(10))];
        assert_eq!(resolve_sink("alsa_output.gpu.hdmi-stereo-extra9", Some(10), &sinks).as_deref(), Some("alsa_output.gpu.pro-output-10"));
    }

    #[test]
    fn pcm_device_names() {
        assert_eq!(pcm_device_from_name("alsa_output.gpu.pro-output-8"), Some(8));
        assert_eq!(pcm_device_from_name("alsa_output.gpu.hdmi-stereo"), Some(3));
        assert_eq!(pcm_device_from_name("alsa_output.gpu.hdmi-surround-extra1"), Some(7));
        assert_eq!(pcm_device_from_name("alsa_output.gpu.analog-stereo"), None);
    }

    #[test]
    fn present_target_is_used_as_is() {
        assert_eq!(
            resolve("alsa_output.usb-1532_Razer-00.analog-stereo", SINKS).as_deref(),
            Some("alsa_output.usb-1532_Razer-00.analog-stereo")
        );
    }

    /// The TV moved from DisplayPort to HDMI on the same graphics card: the
    /// bus follows the card's port that is there now.
    #[test]
    fn renamed_port_of_the_same_card_is_followed() {
        assert_eq!(
            resolve("alsa_output.pci-0000_2b_00.1.hdmi-stereo", SINKS).as_deref(),
            Some("alsa_output.pci-0000_2b_00.1.hdmi-stereo-extra2")
        );
    }

    /// Another card is never picked: an unplugged headset must not turn into
    /// the speakers.
    #[test]
    fn missing_card_resolves_to_nothing() {
        assert_eq!(resolve("alsa_output.usb-dead-00.analog-stereo", SINKS), None);
        assert_eq!(resolve("bluez_output.aa_bb.1", SINKS), None);
    }

    #[test]
    fn closest_port_name_wins() {
        let sinks = ["alsa_output.gpu.hdmi-stereo-extra1", "alsa_output.gpu.hdmi-stereo", "alsa_output.gpu.iec958-stereo"];
        assert_eq!(resolve("alsa_output.gpu.hdmi-stereo-extra2", &sinks).as_deref(), Some("alsa_output.gpu.hdmi-stereo-extra1"));
    }
}
