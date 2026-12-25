//! Integration tests against a real PipeWire daemon — real filter-chain
//! modules, real LSP plugins, real audio samples — with no hardware and no
//! human listening.
//!
//! These are `#[ignore]`d so a bare `cargo test` never touches an audio graph.
//! Run them with `make test-audio`, which starts a private daemon (a null sink,
//! no session manager, its own socket) and points this process at it.
//!
//! The rig deliberately uses the engine's own building blocks — `LoadedModule`,
//! `LinkManager`, `MeterTap`, `params` — so a regression in any of them shows
//! up here as silence or a wrong level, exactly as a user would hear it.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use lm_engine::filterchain::{bus_args, hardware_strip_args, virtual_strip_args, LoadedModule};
use lm_engine::links::LinkManager;
use lm_engine::meter::{MeterAccum, MeterTap};
use lm_engine::params;
use lm_engine::registry::{parse, GraphModel, PortDirection};
use lm_protocol::{BusState, EqParams, LimiterParams, StripKind, StripState};

use pipewire::context::ContextRc;
use pipewire::core::CoreRc;
use pipewire::main_loop::MainLoopRc;
use pipewire::node::Node;
use pipewire::properties::properties;
use pipewire::stream::{StreamFlags, StreamListener, StreamRc};
use pipewire::types::ObjectType;

const RATE: u32 = 48000;
const SINK: &str = "alsa_output.lm-test-sink";

/// Guard against ever running these against the user's live audio session,
/// where they would create real devices and rewire real links.
fn require_private_daemon() {
    assert_eq!(
        std::env::var("LM_TEST_DAEMON").ok().as_deref(),
        Some("1"),
        "audio tests must run against the private daemon — use `make test-audio`, \
         not a bare `cargo test -- --ignored`"
    );
}

struct State {
    model: GraphModel,
    links: LinkManager,
    /// Node names we want proxies for, so params can be written to them.
    wanted: HashSet<String>,
    nodes: HashMap<String, Node>,
}

/// A PipeWire client with a graph model, a link reconciler, and whatever
/// modules/taps/streams a test has created. Everything lives on one main loop.
struct Rig {
    mainloop: MainLoopRc,
    context: ContextRc,
    core: CoreRc,
    state: Rc<RefCell<State>>,
    modules: Vec<LoadedModule>,
    taps: Vec<MeterTap>,
    tones: Vec<Tone>,
    /// The registry proxy must outlive its listener — dropping it silently
    /// unsubscribes and the graph model stays empty forever.
    _registry: pipewire::registry::RegistryRc,
    _reg_listener: pipewire::registry::Listener,
}

impl Rig {
    fn new() -> Self {
        require_private_daemon();
        pipewire::init();

        let mainloop = MainLoopRc::new(None).expect("main loop");
        let context = ContextRc::new(&mainloop, None).expect("context");
        let core = context.connect_rc(None).expect("connect to the test daemon");
        let registry = core.get_registry_rc().expect("registry");

        let state = Rc::new(RefCell::new(State {
            model: GraphModel::default(),
            links: LinkManager::default(),
            wanted: HashSet::new(),
            nodes: HashMap::new(),
        }));

        // Mirror the engine: track globals, bind wanted control nodes, and
        // reconcile links whenever ports appear.
        let reg_listener = {
            let state = state.clone();
            let state_rm = state.clone();
            let core_cb = core.clone();
            let registry_weak = registry.downgrade();
            registry
                .add_listener_local()
                .global(move |global| {
                    let mut s = state.borrow_mut();
                    match global.type_ {
                        ObjectType::Node => {
                            let Some(props) = global.props else { return };
                            let Some(n) = parse::node(global.id, props) else { return };
                            let name = n.name.clone();
                            s.model.nodes.insert(global.id, n);
                            if s.wanted.contains(&name) && !s.nodes.contains_key(&name) {
                                if let Some(registry) = registry_weak.upgrade() {
                                    if let Ok(node) = registry.bind::<Node, _>(global) {
                                        s.nodes.insert(name, node);
                                    }
                                }
                            }
                        }
                        ObjectType::Port => {
                            let Some(props) = global.props else { return };
                            if let Some(p) = parse::port(global.id, props) {
                                s.model.ports.insert(global.id, p);
                                let State { links, model, .. } = &mut *s;
                                links.reconcile(&core_cb, model);
                            }
                        }
                        ObjectType::Link => {
                            let Some(props) = global.props else { return };
                            if let Some(l) = parse::link(global.id, props) {
                                s.model.links.insert(global.id, l);
                            }
                        }
                        _ => {}
                    }
                })
                .global_remove(move |id| {
                    let mut s = state_rm.borrow_mut();
                    if let Some(n) = s.model.nodes.get(&id) {
                        let name = n.name.clone();
                        s.nodes.remove(&name);
                    }
                    s.model.remove_global(id);
                    let State { links, model, .. } = &mut *s;
                    links.prune_dead(model);
                })
                .register()
        };

        let rig = Self {
            mainloop,
            context,
            core,
            state,
            modules: Vec::new(),
            taps: Vec::new(),
            tones: Vec::new(),
            _registry: registry,
            _reg_listener: reg_listener,
        };
        rig.settle(300); // initial enumeration
        rig
    }

    /// Run the loop for `ms`, letting globals arrive, links reconcile, and
    /// audio flow.
    fn settle(&self, ms: u64) {
        let ml = self.mainloop.clone();
        let timer = self.mainloop.loop_().add_timer(move |_| ml.quit());
        timer
            .update_timer(Some(Duration::from_millis(ms)), None)
            .into_result()
            .expect("arm timer");
        self.mainloop.run();
    }

    fn want_control(&mut self, node_name: &str) {
        self.state.borrow_mut().wanted.insert(node_name.to_string());
    }

    fn load(&mut self, args: &str) {
        let module = LoadedModule::load(&self.context, "libpipewire-module-filter-chain", args)
            .expect("filter-chain module must load (is lsp-plugins-lv2 installed?)");
        self.modules.push(module);
    }

    fn route(&mut self, from: &str, to: &str, on: bool) {
        let mut s = self.state.borrow_mut();
        s.links.set_route(from, to, on);
        let State { links, model, .. } = &mut *s;
        links.reconcile(&self.core, model);
    }

    fn route_pair(&mut self, from: &str, to: &str, pair: Option<(u32, u32)>, on: bool) {
        let mut s = self.state.borrow_mut();
        s.links.set_route_pair(from, to, pair, on);
        let State { links, model, .. } = &mut *s;
        links.reconcile(&self.core, model);
    }

    /// (out channel, in channel) for every link currently joining the nodes.
    fn linked_channel_pairs(&self, out_node: &str, in_node: &str) -> Vec<(String, String)> {
        let s = self.state.borrow();
        let (Some(o), Some(i)) =
            (s.model.node_by_name(out_node), s.model.node_by_name(in_node))
        else {
            return Vec::new();
        };
        let port = |id: u32| s.model.ports.get(&id).map(|p| p.channel.clone());
        let mut v: Vec<(String, String)> = s
            .model
            .links
            .values()
            .filter(|l| l.output_node == o.id && l.input_node == i.id)
            .filter_map(|l| Some((port(l.output_port)?, port(l.input_port)?)))
            .collect();
        v.sort();
        v
    }

    /// Tap `target`'s output. Returns the accumulator the meter drains.
    fn tap(&mut self, key: &str, target: &str) -> Arc<MeterAccum> {
        let tap = MeterTap::new(self.core.clone(), key).expect("meter tap");
        let accum = tap.accum.clone();
        let node_name = tap.node_name.clone();
        self.taps.push(tap);
        self.route(target, &node_name, true);
        accum
    }

    /// Like `tap`, with the band filters of the spectrum display running.
    fn tap_spectrum(&mut self, key: &str, target: &str) -> Arc<MeterAccum> {
        let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let tap = MeterTap::with_spectrum(self.core.clone(), key, on).expect("meter tap");
        let accum = tap.accum.clone();
        let node_name = tap.node_name.clone();
        self.taps.push(tap);
        self.route(target, &node_name, true);
        accum
    }

    fn tone(&mut self, name: &str, freq: f32, amplitude: f32) {
        self.tones.push(Tone::new(self.core.clone(), name, freq, amplitude));
    }

    fn set_props(&self, node_name: &str, bytes: &[u8]) {
        let s = self.state.borrow();
        let node = s
            .nodes
            .get(node_name)
            .unwrap_or_else(|| panic!("no proxy bound for {node_name}; call want_control first"));
        let pod = libspa::pod::Pod::from_bytes(bytes).expect("valid pod");
        node.set_param(libspa::param::ParamType::Props, 0, pod);
    }

    fn node_exists(&self, name: &str) -> bool {
        self.state.borrow().model.node_by_name(name).is_some()
    }

    fn node_media_class(&self, name: &str) -> Option<String> {
        self.state.borrow().model.node_by_name(name).map(|n| n.media_class.clone())
    }

    fn node_names_starting_with(&self, prefix: &str) -> Vec<String> {
        let mut v: Vec<String> = self
            .state
            .borrow()
            .model
            .nodes
            .values()
            .filter(|n| n.name.starts_with(prefix))
            .map(|n| n.name.clone())
            .collect();
        v.sort();
        v
    }

    /// How many links currently join these two nodes.
    fn link_count(&self, out_node: &str, in_node: &str) -> usize {
        let s = self.state.borrow();
        let (Some(o), Some(i)) =
            (s.model.node_by_name(out_node), s.model.node_by_name(in_node))
        else {
            return 0;
        };
        let outs: Vec<u32> = s.model.node_ports(o.id, PortDirection::Out).iter().map(|p| p.id).collect();
        let ins: Vec<u32> = s.model.node_ports(i.id, PortDirection::In).iter().map(|p| p.id).collect();
        s.model
            .links
            .values()
            .filter(|l| outs.contains(&l.output_port) && ins.contains(&l.input_port))
            .count()
    }

    /// Let audio flow, then read the meter. Drains once first so the reading
    /// covers only the measured window.
    fn measure(&self, accum: &MeterAccum, ms: u64) -> [f32; 4] {
        accum.drain();
        self.settle(ms);
        accum.drain()
    }
}

/// A sine generator: the signal under test.
struct Tone {
    _stream: StreamRc,
    _listener: StreamListener<f32>,
}

impl Tone {
    fn new(core: CoreRc, name: &str, freq: f32, amplitude: f32) -> Self {
        let props = properties! {
            *pipewire::keys::MEDIA_TYPE => "Audio",
            *pipewire::keys::MEDIA_CATEGORY => "Playback",
            *pipewire::keys::NODE_NAME => name,
            *pipewire::keys::NODE_AUTOCONNECT => "false",
            "node.virtual" => "true",
        };
        let stream = StreamRc::new(core, name, props).expect("tone stream");

        let step = 2.0 * std::f32::consts::PI * freq / RATE as f32;
        // user data = running phase, so the waveform is continuous across buffers
        let listener = stream
            .add_local_listener_with_user_data::<f32>(0.0)
            .process(move |stream, phase| {
                let Some(mut buffer) = stream.dequeue_buffer() else { return };
                let datas = buffer.datas_mut();
                let Some(data) = datas.first_mut() else { return };
                const STRIDE: usize = 8; // 2 channels * f32
                let Some(slice) = data.data() else { return };
                let frames = slice.len() / STRIDE;
                for f in 0..frames {
                    let v = amplitude * phase.sin();
                    *phase += step;
                    if *phase > std::f32::consts::TAU {
                        *phase -= std::f32::consts::TAU;
                    }
                    let bytes = v.to_ne_bytes();
                    slice[f * STRIDE..f * STRIDE + 4].copy_from_slice(&bytes);
                    slice[f * STRIDE + 4..f * STRIDE + 8].copy_from_slice(&bytes);
                }
                let chunk = data.chunk_mut();
                *chunk.offset_mut() = 0;
                *chunk.stride_mut() = STRIDE as i32;
                *chunk.size_mut() = (frames * STRIDE) as u32;
            })
            .register()
            .expect("tone listener");

        let mut info = libspa::param::audio::AudioInfoRaw::new();
        info.set_format(libspa::param::audio::AudioFormat::F32LE);
        info.set_rate(RATE);
        info.set_channels(2);
        let mut position = [0u32; libspa::sys::SPA_AUDIO_MAX_CHANNELS as usize];
        position[0] = libspa::sys::SPA_AUDIO_CHANNEL_FL;
        position[1] = libspa::sys::SPA_AUDIO_CHANNEL_FR;
        info.set_position(position);

        let obj = libspa::pod::Object {
            type_: libspa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: libspa::param::ParamType::EnumFormat.as_raw(),
            properties: info.into(),
        };
        let bytes = libspa::pod::serialize::PodSerializer::serialize(
            std::io::Cursor::new(Vec::new()),
            &libspa::pod::Value::Object(obj),
        )
        .expect("serialize format")
        .0
        .into_inner();
        let mut params = [libspa::pod::Pod::from_bytes(&bytes).expect("format pod")];

        stream
            .connect(libspa::utils::Direction::Output, None, StreamFlags::MAP_BUFFERS, &mut params)
            .expect("connect tone");

        Self { _stream: stream, _listener: listener }
    }
}

// ---- helpers ---------------------------------------------------------------

fn strip(id: u32) -> StripState {
    let mut s = StripState {
        id,
        kind: StripKind::Virtual,
        label: format!("Test Strip {id}"),
        hw_key: None,
        channels: None,
        online: true,
        gain_db: 0.0,
        mute: false,
        solo: false,
        routes: Default::default(),
        gate: Default::default(),
        comp: Default::default(),
        eq: Default::default(),
    };
    s.gain_db = 0.0;
    s
}

fn bus_a1() -> BusState {
    BusState {
        id: lm_protocol::BusId::A1,
        label: "Test A1".into(),
        target_hw_key: Some(SINK.into()),
        channels: None,
        online: true,
        gain_db: 0.0,
        mute: false,
        limiter: LimiterParams::default(),
        eq: EqParams::default(),
    }
}

/// Put the DSP into a known, transparent state — the plugins' own defaults are
/// not necessarily unity gain.
fn make_transparent(rig: &Rig, control_node: &str) {
    rig.set_props(control_node, &params::filter_params(&[("gate:enabled", 0.0), ("comp:enabled", 0.0), ("eq:enabled", 0.0)]));
    rig.set_props(control_node, &params::channel_volumes(1.0));
    rig.set_props(control_node, &params::mute(false));
}

/// Build the production signal path: tone -> strip (gate/comp/eq) -> A1
/// (limiter) -> null sink, with meter taps on the strip and bus outputs.
fn full_chain(amplitude: f32) -> (Rig, Arc<MeterAccum>, Arc<MeterAccum>, StripState, BusState) {
    let mut rig = Rig::new();
    let s = strip(1);
    let b = bus_a1();

    rig.want_control(&s.control_node());
    rig.want_control(&b.in_node());
    rig.load(&virtual_strip_args(&s.node_base(), &s.label, false));
    rig.load(&bus_args(&b.node_base(), &b.label, b.target_hw_key.as_deref()));
    rig.settle(400);

    rig.tone("lm.test.tone", 1000.0, amplitude);
    rig.settle(200);

    rig.route("lm.test.tone", &s.node_base(), true);
    rig.route(&s.out_node(), &b.in_node(), true);
    rig.route(&b.tap_node(), SINK, true);

    let strip_meter = rig.tap("test-strip", &s.out_node());
    let bus_meter = rig.tap("test-bus", &b.tap_node());
    rig.settle(500);

    make_transparent(&rig, &s.control_node());
    rig.set_props(&b.in_node(), &params::filter_params(&[("lim:enabled", 0.0), ("eq:enabled", 0.0)]));
    rig.set_props(&b.in_node(), &params::channel_volumes(1.0));
    rig.settle(300);

    (rig, strip_meter, bus_meter, s, b)
}

// ---- tests -----------------------------------------------------------------

/// The cleanliness invariant: every node we create must vanish with the module
/// that made it. A leak here means stale devices in the user's session.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn strip_module_appears_and_vanishes() {
    let mut rig = Rig::new();
    let s = strip(1);

    assert!(!rig.node_exists(&s.node_base()), "graph must start clean");

    rig.load(&virtual_strip_args(&s.node_base(), &s.label, false));
    rig.settle(400);

    assert!(rig.node_exists(&s.node_base()), "strip sink did not appear");
    assert!(rig.node_exists(&s.out_node()), "strip output did not appear");
    assert_eq!(
        rig.node_media_class(&s.node_base()).as_deref(),
        Some("Audio/Sink"),
        "apps must see the strip as a playback device"
    );

    rig.modules.clear(); // drop unloads the module
    rig.settle(400);

    assert_eq!(
        rig.node_names_starting_with("lm."),
        Vec::<String>::new(),
        "unloading must leave zero lm.* nodes behind"
    );
}

/// B buses are the virtual microphones other apps select.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn b_bus_appears_as_a_microphone() {
    let mut rig = Rig::new();
    let b = BusState {
        id: lm_protocol::BusId::B1,
        label: "Test B1".into(),
        target_hw_key: None,
        channels: None,
        online: true,
        gain_db: 0.0,
        mute: false,
        limiter: LimiterParams::default(),
        eq: EqParams::default(),
    };

    rig.load(&bus_args(&b.node_base(), &b.label, None));
    rig.settle(400);

    assert_eq!(
        rig.node_media_class(&b.node_base()).as_deref(),
        Some("Audio/Source"),
        "a B bus must be selectable as a microphone"
    );
    assert!(rig.node_exists(&b.in_node()), "bus mix input did not appear");
}

/// Toggling a route must create and destroy real links, not just bookkeeping.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn routing_matrix_creates_and_destroys_links() {
    let mut rig = Rig::new();
    let s = strip(1);
    let b = bus_a1();

    rig.load(&virtual_strip_args(&s.node_base(), &s.label, false));
    rig.load(&bus_args(&b.node_base(), &b.label, b.target_hw_key.as_deref()));
    rig.settle(500);

    assert_eq!(rig.link_count(&s.out_node(), &b.in_node()), 0, "no links before routing");

    rig.route(&s.out_node(), &b.in_node(), true);
    rig.settle(400);
    assert_eq!(
        rig.link_count(&s.out_node(), &b.in_node()),
        2,
        "a stereo route is exactly two links: FL->FL and FR->FR"
    );

    rig.route(&s.out_node(), &b.in_node(), false);
    rig.settle(400);
    assert_eq!(rig.link_count(&s.out_node(), &b.in_node()), 0, "route off must tear the links down");
}

/// The end-to-end proof: a known sine played into a strip comes out of the bus
/// at the level it went in, having passed through both LSP filter chains.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn tone_travels_the_full_chain_at_the_expected_level() {
    // -6 dBFS peak, -9 dBFS RMS for a sine.
    let (rig, strip_meter, bus_meter, _s, _b) = full_chain(0.5);

    let [strip_peak, _, strip_rms, _] = rig.measure(&strip_meter, 500);
    assert!(
        (strip_peak - -6.02).abs() < 1.5,
        "strip peak {strip_peak} dBFS, expected about -6; is audio reaching the strip at all?"
    );
    assert!((strip_rms - -9.03).abs() < 1.5, "strip rms {strip_rms} dBFS, expected about -9");

    let [bus_peak, _, bus_rms, _] = rig.measure(&bus_meter, 500);
    assert!(
        (bus_peak - -6.02).abs() < 1.5,
        "bus peak {bus_peak} dBFS, expected about -6; the routing matrix or limiter changed the level"
    );
    assert!((bus_rms - -9.03).abs() < 1.5, "bus rms {bus_rms} dBFS, expected about -9");
}

/// The spectrum must show the audio that is there: a 1 kHz tone peaks in the
/// 1.25 kHz band and barely reaches the ones at the ends.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn spectrum_shows_the_tone_in_its_band() {
    let (mut rig, _strip_meter, _bus_meter, s, _b) = full_chain(0.5);
    let accum = rig.tap_spectrum("test-spectrum", &s.out_node());
    rig.settle(400);
    accum.drain_bands();
    rig.settle(400);
    let bands = accum.drain_bands();
    let loudest = (0..bands.len()).max_by_key(|&i| bands[i]).unwrap();
    assert_eq!(lm_protocol::SPECTRUM_BANDS[loudest], 1250.0, "{bands:?}");
    assert!((-14..=-8).contains(&bands[loudest]), "tone at -9 dBFS RMS, got {bands:?}");
    assert!(bands[0] < -35 && bands[10] < -35, "{bands:?}");
}

/// Volume is applied as a Props pod carrying *linear* gain. If `db_to_linear`
/// were wrong — or the pod went to the wrong node — the level would not move
/// by the amount asked for.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn strip_gain_moves_the_metered_level_by_the_requested_db() {
    let (rig, _strip_meter, bus_meter, s, _b) = full_chain(0.5);

    let before = rig.measure(&bus_meter, 500)[0];
    assert!(before > -20.0, "no signal to attenuate (peak {before} dBFS)");

    rig.set_props(&s.control_node(), &params::channel_volumes(params::db_to_linear(-12.0)));
    rig.settle(300);

    let after = rig.measure(&bus_meter, 500)[0];
    let delta = before - after;
    assert!(
        (delta - 12.0).abs() < 1.5,
        "asked for -12 dB, meter moved {delta:.2} dB ({before:.2} -> {after:.2})"
    );
}

/// Mute must actually silence the audio, not just grey out a button.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn mute_silences_the_strip() {
    let (rig, _strip_meter, bus_meter, s, _b) = full_chain(0.5);

    let before = rig.measure(&bus_meter, 400)[0];
    assert!(before > -20.0, "no signal to mute (peak {before} dBFS)");

    rig.set_props(&s.control_node(), &params::mute(true));
    rig.settle(300);
    let muted = rig.measure(&bus_meter, 400)[0];
    assert!(muted < -60.0, "muted strip still metering {muted} dBFS");

    rig.set_props(&s.control_node(), &params::mute(false));
    rig.settle(300);
    let unmuted = rig.measure(&bus_meter, 400)[0];
    assert!(unmuted > -20.0, "unmute did not restore audio (peak {unmuted} dBFS)");
}

/// The gate threshold is written as linear gain. A gate set well above the
/// signal must close; set well below, it must pass. This is the DSP-control
/// path end to end: dB -> linear -> Props -> LSP control port -> audible.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn gate_threshold_opens_and_closes_the_signal() {
    let (rig, _strip_meter, bus_meter, s, _b) = full_chain(0.5); // -6 dBFS

    // Threshold far above the signal: the gate should shut it out.
    rig.set_props(
        &s.control_node(),
        &params::filter_params(&[
            ("gate:enabled", 1.0),
            ("gate:gt", params::db_to_linear(-1.0)),
            ("gate:at", 1.0),
            ("gate:rt", 10.0),
            ("gate:hold", 0.0),
        ]),
    );
    rig.settle(400);
    let closed = rig.measure(&bus_meter, 500)[0];

    // Threshold far below the signal: it should pass again.
    rig.set_props(
        &s.control_node(),
        &params::filter_params(&[("gate:gt", params::db_to_linear(-60.0))]),
    );
    rig.settle(400);
    let open = rig.measure(&bus_meter, 500)[0];

    assert!(
        open - closed > 12.0,
        "gate made little difference: closed {closed:.1} dBFS vs open {open:.1} dBFS"
    );
    assert!(open > -20.0, "gate never reopened (peak {open} dBFS)");
}

/// The EQ is the 16-band LSP plugin: a peak in a high panel slot and a color
/// band in the last slots must both reach the audio. A wrong plugin URI or
/// port name is silent everywhere else.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn eq_bands_in_every_slot_range_shape_the_signal() {
    use lm_protocol::{EqBand, EqBandKind, MAX_EQ_BANDS};
    let (rig, strip_meter, _bus_meter, s, _b) = full_chain(0.125); // -18 dBFS, 1 kHz
    let flat = rig.measure(&strip_meter, 400)[0];

    let flat_band = EqBand { kind: EqBandKind::Peak, freq_hz: 5000.0, gain_db: 0.0, q: 1.0 };
    let mut eq = EqParams { enabled: true, bands: vec![flat_band; MAX_EQ_BANDS], color: EqParams::color_defaults().to_vec() };
    eq.bands[MAX_EQ_BANDS - 1] = EqBand { kind: EqBandKind::Peak, freq_hz: 1000.0, gain_db: 12.0, q: 1.0 };
    let pairs = params::eq_pairs(&eq);
    let borrowed: Vec<(&str, f32)> = pairs.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    rig.set_props(&s.control_node(), &params::filter_params(&borrowed));
    rig.settle(400);
    let boosted = rig.measure(&strip_meter, 400)[0];
    assert!((boosted - flat - 12.0).abs() < 2.0, "slot {} peak: {flat:.1} -> {boosted:.1} dBFS", MAX_EQ_BANDS - 1);

    // Same boost moved to a color slot (last plugin band), panel slot off.
    eq.bands.pop();
    eq.color[3] = EqBand { kind: EqBandKind::Peak, freq_hz: 1000.0, gain_db: 12.0, q: 1.0 };
    let pairs = params::eq_pairs(&eq);
    let borrowed: Vec<(&str, f32)> = pairs.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    rig.set_props(&s.control_node(), &params::filter_params(&borrowed));
    rig.settle(400);
    let color = rig.measure(&strip_meter, 400)[0];
    assert!((color - flat - 12.0).abs() < 2.0, "color slot peak: {flat:.1} -> {color:.1} dBFS");

    // A low cut at 8 kHz takes a 1 kHz tone far down.
    eq.color = EqParams::color_defaults().to_vec();
    eq.bands = vec![EqBand { kind: EqBandKind::LowCut, freq_hz: 8000.0, gain_db: 0.0, q: 0.7 }];
    let pairs = params::eq_pairs(&eq);
    let borrowed: Vec<(&str, f32)> = pairs.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    rig.set_props(&s.control_node(), &params::filter_params(&borrowed));
    rig.settle(400);
    let cut = rig.measure(&strip_meter, 400)[0];
    assert!(flat - cut > 20.0, "low cut barely changed the level: {flat:.1} -> {cut:.1} dBFS");
}

/// An A bus's output EQ shapes what reaches the speakers — and only there:
/// the strip feeding it (and so every other bus, the virtual mics included)
/// is unchanged.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn a_bus_eq_changes_the_bus_but_not_the_strip() {
    use lm_protocol::{EqBand, EqBandKind};
    let (rig, strip_meter, bus_meter, _s, b) = full_chain(0.125); // -18 dBFS, 1 kHz
    let strip_flat = rig.measure(&strip_meter, 400)[0];
    let bus_flat = rig.measure(&bus_meter, 400)[0];

    let mut bus = b.clone();
    bus.eq = EqParams {
        enabled: true,
        bands: vec![EqBand { kind: EqBandKind::Peak, freq_hz: 1000.0, gain_db: 6.0, q: 1.0 }],
        color: EqParams::color_defaults().to_vec(),
    };
    let pairs = params::eq_pairs(&bus.eq);
    let borrowed: Vec<(&str, f32)> = pairs.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    rig.set_props(&bus.in_node(), &params::filter_params(&borrowed));
    rig.settle(400);

    let bus_eq = rig.measure(&bus_meter, 400)[0];
    let strip_after = rig.measure(&strip_meter, 400)[0];
    assert!((bus_eq - bus_flat - 6.0).abs() < 1.5, "bus EQ +6 dB: {bus_flat:.1} -> {bus_eq:.1} dBFS");
    assert!((strip_after - strip_flat).abs() < 0.3, "bus EQ leaked into the strip: {strip_flat:.1} -> {strip_after:.1} dBFS");
}

/// The bus limiter: below its threshold it must not change the level (LSP's
/// "gain boost" adds the threshold back, its automatic level regulation (ALR)
/// pulls a -6 dBFS signal down ~3 dB under a -1 dB threshold — both off);
/// above it, it holds the peak at the threshold; switched off, it does nothing.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn bus_limiter_is_transparent_below_limits_above_and_off_when_disabled() {
    let (rig, _strip_meter, bus_meter, _s, b) = full_chain(0.5); // -6 dBFS
    let set = |enabled: f32, gain: f32| {
        rig.set_props(
            &b.in_node(),
            &params::filter_params(&[
                ("lim:enabled", enabled),
                ("lim:boost", 0.0),
                ("lim:alr", 0.0),
                ("lim:th", params::db_to_linear(-1.0)),
                ("lim:rt", 50.0),
            ]),
        );
        rig.set_props(&b.in_node(), &params::channel_volumes(gain));
        rig.settle(500);
    };

    set(1.0, 1.0);
    let below = rig.measure(&bus_meter, 500)[0];
    assert!((below + 6.02).abs() < 0.5, "limiter below threshold changed the level: {below:.2} dBFS (boost still on?)");

    set(1.0, params::db_to_linear(12.0)); // +6 dBFS into a -1 dB limiter
    let limited = rig.measure(&bus_meter, 500)[0];
    assert!(limited < -0.5 && limited > -3.0, "limiter did not hold -1 dBFS: {limited:.2} dBFS");

    set(0.0, params::db_to_linear(3.0)); // -3 dBFS, limiter off
    let off = rig.measure(&bus_meter, 500)[0];
    assert!((off + 3.0).abs() < 0.5, "disabled limiter still acts: {off:.2} dBFS");
}


/// REGRESSION: a hardware strip must capture the *selected* channel pair, not
/// always the device's first two channels. The capture stream is targetless
/// and the engine links device -> `.cap` with the pair; a `target.object`
/// left to the session manager would always link AUX0/AUX1 and the mic would
/// be heard on every selection.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn hardware_strip_captures_the_selected_channel_pair() {
    let mut rig = Rig::new();

    // A 4-channel virtual device with Pro Audio-style AUX ports, standing in
    // for a multi-channel interface: a null sink with its monitor ports on the
    // same node (no session manager in the test daemon to make a `.monitor`).
    // Created via the adapter factory, like the daemon's own test sink.
    let _src4 = rig
        .core
        .create_object::<Node>(
            "adapter",
            &properties! {
                "factory.name" => "support.null-audio-sink",
                "node.name" => "lm.test.src4",
                "media.class" => "Audio/Sink",
                "audio.position" => "AUX0,AUX1,AUX2,AUX3",
                // Die with this test's proxy; tests share one daemon and a
                // lingering lm.* node would trip the cleanliness invariant.
                "object.linger" => "false",
                "adapter.auto-port-config" => "{ mode = dsp, monitor = true, control = false, position = preserve }",
            },
        )
        .expect("4-channel test device");
    rig.settle(400);
    // The device's output side (what a capture strip links from).
    let src = "lm.test.src4";
    assert!(!rig.state.borrow().model.node_ports(
        rig.state.borrow().model.node_by_name(src).unwrap().id,
        PortDirection::Out,
    ).is_empty(), "4-channel device must expose AUX output ports");

    // Hardware strip: targetless capture node, engine links the source to it.
    rig.want_control("lm.strip.hw1.cap");
    rig.load(&hardware_strip_args("lm.strip.hw1", "Mic"));
    rig.settle(400);
    let cap = "lm.strip.hw1.cap";
    assert!(rig.node_exists(cap), "capture node must exist");
    make_transparent(&rig, cap);

    // A stereo tone into the sink lands on its first pair (AUX0/AUX1).
    rig.tone("lm.test.tone", 1000.0, 0.5);
    rig.route("lm.test.tone", "lm.test.src4", true);
    let out = rig.tap("hw1", "lm.strip.hw1.out");
    rig.settle(400);

    // Default pair: AUX0/AUX1 -> cap FL/FR, tone is audible on the strip.
    rig.route_pair(src, cap, None, true);
    rig.settle(400);
    assert_eq!(
        rig.linked_channel_pairs(src, cap),
        vec![("AUX0".into(), "FL".into()), ("AUX1".into(), "FR".into())]
    );
    let [peak, ..] = rig.measure(&out, 500);
    assert!(peak > -20.0, "default pair should carry the tone (peak {peak} dBFS)");

    // Select channels 3-4 (AUX2/AUX3): the tone is on AUX0/AUX1, so the strip
    // must go silent — and the links must have moved to AUX2/AUX3.
    rig.route_pair(src, cap, None, false);
    rig.route_pair(src, cap, Some((2, 3)), true);
    rig.settle(400);
    assert_eq!(
        rig.linked_channel_pairs(src, cap),
        vec![("AUX2".into(), "FL".into()), ("AUX3".into(), "FR".into())]
    );
    let [peak, ..] = rig.measure(&out, 500);
    assert!(peak < -60.0, "selected pair AUX2/AUX3 should be silent (peak {peak} dBFS)");

    // Back to channels 1-2: the tone is audible again.
    rig.route_pair(src, cap, Some((2, 3)), false);
    rig.route_pair(src, cap, Some((0, 1)), true);
    rig.settle(400);
    assert_eq!(
        rig.linked_channel_pairs(src, cap),
        vec![("AUX0".into(), "FL".into()), ("AUX1".into(), "FR".into())]
    );
    let [peak, ..] = rig.measure(&out, 500);
    assert!(peak > -20.0, "pair AUX0/AUX1 should carry the tone again (peak {peak} dBFS)");
}

// ---- the whole engine --------------------------------------------------------

/// The real engine thread, started on whatever is in the (temporary) config dir.
struct RunningEngine {
    handle: lm_engine::engine::EngineHandle,
    state: lm_protocol::AppState,
}

impl RunningEngine {
    fn start() -> Self {
        require_private_daemon();
        let handle = lm_engine::engine::spawn();
        let mut e = Self { handle, state: Default::default() };
        e.wait("the first state", |s| !s.strips.is_empty());
        e
    }

    /// Follow the engine's states until `ok`, for at most 5 s.
    fn wait(&mut self, what: &str, ok: impl Fn(&lm_protocol::AppState) -> bool) {
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !ok(&self.state) {
            let left = until.saturating_duration_since(std::time::Instant::now());
            match self.handle.evt_rx.recv_timeout(left) {
                Ok(lm_protocol::EngineEvent::State(s)) => self.state = s,
                Ok(_) => {}
                Err(_) => panic!("timed out waiting for {what}"),
            }
        }
    }

    fn send(&self, cmd: lm_protocol::EngineCommand) {
        assert!(self.handle.cmd_tx.send(cmd).is_ok(), "engine is gone");
    }

    /// Shut down and wait for the thread to end (its event channel closes).
    fn stop(self) {
        self.send(lm_protocol::EngineCommand::Shutdown);
        while self.handle.evt_rx.recv_timeout(Duration::from_secs(5)).is_ok() {}
    }
}

/// Start from an empty config dir (the harness's temporary one).
fn clear_config() -> std::path::PathBuf {
    require_private_daemon();
    let dir = lm_engine::persist::config_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("profiles")).unwrap();
    dir
}

fn test_sink(rig: &Rig, name: &str, position: &str) -> Node {
    rig.core
        .create_object::<Node>(
            "adapter",
            &properties! {
                "factory.name" => "support.null-audio-sink",
                "node.name" => name,
                "media.class" => "Audio/Sink",
                "audio.position" => position,
                "object.linger" => "false",
                "adapter.auto-port-config" => "{ mode = dsp, monitor = false, control = false, position = preserve }",
            },
        )
        .expect("test sink")
}

/// REGRESSION: with the last profile unreadable, the engine built a default
/// mixer and saved it over a perfectly good "Default" profile.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn a_damaged_profile_does_not_cost_the_default_one() {
    let dir = clear_config();
    let mut kept = strip(7);
    kept.label = "Keep me".into();
    let good = lm_engine::persist::Profile {
        take_default_output: false,
        volume_device: None,
        strips: vec![kept],
        buses: vec![bus_a1()],
    };
    lm_engine::persist::save_profile("Default", &good).unwrap();
    std::fs::write(dir.join("profiles/TV.toml"), "strips = 5").unwrap();
    std::fs::write(dir.join("config.toml"), "last_profile = \"TV\"\n").unwrap();

    let e = RunningEngine::start();
    assert_eq!(e.state.profile_name, "Default");
    assert_eq!(e.state.strips[0].label, "Keep me");
    e.stop();
    assert_eq!(std::fs::read_to_string(dir.join("profiles/TV.toml.damaged")).unwrap(), "strips = 5");
}

/// REGRESSION: the first start built its mixer before the session's default
/// devices were known and played to an arbitrary output.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn the_first_start_plays_to_the_default_output() {
    clear_config();
    let rig = Rig::new();
    // Several others, so that picking the default by chance is unlikely.
    let _sinks: Vec<Node> =
        (0..8).map(|i| test_sink(&rig, &format!("alsa_output.lm-other-{i}.stereo"), "FL,FR")).collect();
    rig.settle(400);

    let e = RunningEngine::start();
    // The harness's daemon names it in the "default" metadata.
    assert_eq!(e.state.buses[0].target_hw_key.as_deref(), Some(SINK));
    e.stop();
}

/// REGRESSIONS: compressor / gate / limiter changes were never auto-saved,
/// and a bus played nothing to a mono output.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn dynamics_are_saved_and_a_mono_output_gets_both_sides() {
    use lm_protocol::{CompParams, EngineCommand};
    clear_config();
    let rig = Rig::new();
    let mono = "alsa_output.lm-mono.mono";
    let _sink = test_sink(&rig, mono, "MONO");
    rig.settle(300);

    let mut e = RunningEngine::start();
    let (id, bus) = (e.state.strips[0].id, e.state.buses[0].clone());
    e.send(EngineCommand::SetBusTarget { bus: bus.id, hw_key: mono.into(), channels: None });
    e.wait("the mono target", |s| s.buses[0].target_hw_key.as_deref() == Some(mono));
    rig.settle(800);
    assert_eq!(rig.link_count(&bus.tap_node(), mono), 2);

    let comp = CompParams { enabled: true, threshold_db: -33.0, ..Default::default() };
    e.send(EngineCommand::SetCompParams { strip: id, params: comp });
    rig.settle(5600); // the auto-save timer runs every 5 s
    let saved = lm_engine::persist::load_profile(&e.state.profile_name).expect("saved profile");
    assert_eq!(saved.strips[0].comp, comp);
    e.stop();
}

/// A second daemon that a test can kill, on its own socket. While it exists,
/// everything in this process connects to it.
struct RestartableDaemon {
    child: Option<std::process::Child>,
    previous_remote: Option<std::ffi::OsString>,
}

impl RestartableDaemon {
    const NAME: &'static str = "lm-test-restart";

    fn new() -> Self {
        require_private_daemon();
        let previous_remote = std::env::var_os("PIPEWIRE_REMOTE");
        std::env::set_var("PIPEWIRE_REMOTE", Self::NAME);
        Self { child: None, previous_remote }
    }

    fn start(&mut self) {
        let socket = std::path::Path::new(&std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join(Self::NAME);
        let child = std::process::Command::new("pipewire")
            .env("PIPEWIRE_CORE", Self::NAME)
            .env_remove("PIPEWIRE_REMOTE")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("start pipewire");
        self.child = Some(child);
        for _ in 0..100 {
            if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the second daemon did not start");
    }

    /// Killed hard, as in a crash.
    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for RestartableDaemon {
    fn drop(&mut self) {
        self.kill();
        match &self.previous_remote {
            Some(v) => std::env::set_var("PIPEWIRE_REMOTE", v),
            None => std::env::remove_var("PIPEWIRE_REMOTE"),
        }
    }
}

/// `pw-metadata 0|<id> <key>` against the daemon in use.
fn metadata(id: u32, key: &str) -> String {
    let out = std::process::Command::new("pw-metadata")
        .args([&id.to_string(), key])
        .output()
        .expect("pw-metadata");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// REGRESSION: programs come back before our devices after a PipeWire restart,
/// so one that had been put on another strip ended up on the default device.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn programs_return_to_their_strip_after_a_restart() {
    clear_config();
    let mut daemon = RestartableDaemon::new();
    daemon.start();
    let mut e = RunningEngine::start();
    let all_online = |s: &lm_protocol::AppState| s.strips.iter().all(|x| x.online) && s.buses.iter().all(|x| x.online);
    e.wait("the mixer", all_online);
    let second = e.state.strips.iter().filter(|s| s.kind == StripKind::Virtual).nth(1).unwrap().node_base();

    let mut rig = Rig::new();
    rig.tone("browser", 440.0, 0.1);
    rig.tone("elsewhere", 440.0, 0.1);
    rig.settle(400);
    rig.route("browser", &second, true);
    rig.route("elsewhere", SINK, true);
    rig.settle(400);
    assert_eq!(rig.link_count("browser", &second), 2);
    // The program goes first, like one that plays through pipewire-pulse.
    drop(rig);
    std::thread::sleep(Duration::from_millis(300));

    daemon.kill();
    e.wait("everything offline", |s| s.devices.is_empty());
    daemon.start();
    let mut rig = Rig::new();
    rig.tone("browser", 440.0, 0.1);
    rig.tone("elsewhere", 440.0, 0.1);
    e.wait("the mixer to come back", all_online);
    rig.settle(800);

    let (id, other, serial) = {
        let s = rig.state.borrow();
        let node = |n: &str| s.model.node_by_name(n).unwrap().clone();
        (node("browser").id, node("elsewhere").id, node(&second).serial)
    };
    let target = metadata(id, "target.object");
    assert!(target.contains(&format!("value:'{serial}'")), "not sent back to {second}: {target}");
    let target = metadata(other, "target.object");
    assert!(!target.contains("value:"), "a stream that was not ours was moved: {target}");
    e.stop();
}

/// The engine survives PipeWire restarts: it is there before PipeWire is, comes
/// back with the mixer as it was, and applies what was changed in between.
#[test]
#[ignore = "requires a PipeWire daemon; run with `make test-audio`"]
fn the_mixer_comes_back_after_pipewire_restarts() {
    use lm_protocol::{EngineCommand, Target};
    clear_config();
    let mut daemon = RestartableDaemon::new();

    // Started without PipeWire: waits for it.
    let handle = lm_engine::engine::spawn();
    let mut e = RunningEngine { handle, state: Default::default() };
    std::thread::sleep(Duration::from_millis(300));
    daemon.start();
    let all_online = |s: &lm_protocol::AppState| {
        !s.strips.is_empty() && s.strips.iter().all(|x| x.online) && s.buses.iter().all(|x| x.online)
    };
    e.wait("the first connection", all_online);

    let strip = e.state.strips[0].clone();
    let target = Target::Strip { strip: strip.id };
    e.send(EngineCommand::SetDefaultOutput { on: true });
    // Solo is never written to the profile, so only the running state has it.
    e.send(EngineCommand::SetSolo { strip: strip.id, solo: true });
    e.wait("solo", |s| s.strips[0].solo && s.take_default_output);

    for round in 0..3 {
        daemon.kill();
        e.wait("everything offline", |s| {
            s.devices.is_empty() && s.strips.iter().all(|x| !x.online) && s.buses.iter().all(|x| !x.online)
        });
        let mute = round % 2 == 0;
        e.send(EngineCommand::SetMute { target, mute });
        std::thread::sleep(Duration::from_millis(1200)); // at least one failed attempt
        daemon.start();
        e.wait("the mixer to come back", |s| all_online(s) && s.strips[0].mute == mute);
        assert!(e.state.strips[0].solo, "the running mixer was replaced by the saved one");
        assert!(e.state.take_default_output);

        // Not just the state: the nodes, the links and the default device.
        let rig = Rig::new();
        rig.settle(800);
        let bus = &e.state.buses[0];
        assert_eq!(rig.link_count(&strip.out_node(), &bus.in_node()), 2);
        assert_eq!(rig.link_count(&bus.tap_node(), SINK), 2);
        let copies = rig.node_names_starting_with(&strip.node_base()).iter().filter(|n| **n == strip.node_base()).count();
        assert_eq!(copies, 1);
        let text = metadata(0, "default.configured.audio.sink");
        assert!(text.contains(&strip.node_base()), "default output not taken again: {text}");
    }

    // Quitting while PipeWire is away must work, too.
    daemon.kill();
    e.wait("everything offline", |s| s.devices.is_empty());
    let started = std::time::Instant::now();
    e.stop();
    assert!(started.elapsed() < Duration::from_secs(1), "shutdown hung without PipeWire");
}
