//! Loading `libpipewire-module-filter-chain` into our own context, and
//! building the SPA-JSON module args for strip/bus DSP graphs.
//!
//! Modules are loaded in-process so every virtual device dies with the app —
//! `pw-dump` must show zero `lm.*` nodes after exit.

use std::ffi::CString;
use std::ptr::NonNull;

use pipewire::context::ContextRc;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum ModuleError {
    #[error("module args contained an interior NUL byte")]
    BadArgs(#[from] std::ffi::NulError),
    #[error("pw_context_load_module failed: {0}")]
    LoadFailed(std::io::Error),
}

/// An in-process PipeWire module. Destroying this unloads the module and
/// removes every node it created from the graph.
///
/// filter-chain can also destroy *itself*: when the session manager destroys
/// one of its streams (WirePlumber does that to a `node.dont-reconnect` stream
/// whose `target.object` is missing), the stream goes UNCONNECTED and the
/// module schedules its own destroy. A destroy listener notices that, so
/// dropping a module that is already gone does not free it a second time —
/// that double free was a segfault on the next profile switch.
///
/// Must be dropped before the [`ContextRc`] it was loaded into; holding a
/// clone of the context here guarantees that ordering.
pub struct LoadedModule {
    ptr: NonNull<pipewire::sys::pw_impl_module>,
    /// Heap-pinned listener state: PipeWire keeps pointers to both fields.
    hook: Box<ModuleHook>,
    _context: ContextRc,
}

struct ModuleHook {
    listener: libspa::sys::spa_hook,
    alive: std::cell::Cell<bool>,
}

static MODULE_EVENTS: pipewire::sys::pw_impl_module_events = pipewire::sys::pw_impl_module_events {
    version: 0, // PW_VERSION_IMPL_MODULE_EVENTS
    destroy: Some(on_module_destroy),
    free: None,
    initialized: None,
    registered: None,
};

unsafe extern "C" fn on_module_destroy(data: *mut std::os::raw::c_void) {
    // SAFETY: data is the ModuleHook registered in `load`, which outlives the
    // module (it is only freed after the module is destroyed, see Drop).
    let hook = unsafe { &*(data as *const ModuleHook) };
    hook.alive.set(false);
}

impl LoadedModule {
    pub fn load(context: &ContextRc, name: &str, args: &str) -> Result<Self, ModuleError> {
        let cname = CString::new(name)?;
        let cargs = CString::new(args)?;
        // SAFETY: context pointer is valid for the lifetime of ContextRc, and
        // we keep a ContextRc clone alive for as long as the module exists.
        let ptr = unsafe {
            pipewire::sys::pw_context_load_module(
                context.as_raw_ptr(),
                cname.as_ptr(),
                cargs.as_ptr(),
                std::ptr::null_mut(),
            )
        };
        let ptr = NonNull::new(ptr).ok_or_else(|| ModuleError::LoadFailed(std::io::Error::last_os_error()))?;
        let mut hook = Box::new(ModuleHook {
            // SAFETY: spa_hook is a plain C struct; all-zero is its initial state.
            listener: unsafe { std::mem::zeroed() },
            alive: std::cell::Cell::new(true),
        });
        let data = &*hook as *const ModuleHook as *mut std::os::raw::c_void;
        // SAFETY: the module is live; the hook is boxed (stable address) and
        // kept until after the module is gone.
        unsafe {
            pipewire::sys::pw_impl_module_add_listener(ptr.as_ptr(), &mut hook.listener, &MODULE_EVENTS, data);
        }
        Ok(Self { ptr, hook, _context: context.clone() })
    }

    /// False once the module destroyed itself (its nodes are gone too).
    pub fn is_alive(&self) -> bool {
        self.hook.alive.get()
    }
}

impl Drop for LoadedModule {
    fn drop(&mut self) {
        if !self.hook.alive.get() {
            return; // already destroyed by PipeWire; its listener list is gone
        }
        // SAFETY: ptr came from pw_context_load_module, the module is still
        // alive (no destroy event yet) and the context is alive (we hold an
        // Rc on it). The destroy event fires into our hook, which is freed
        // only after this call returns.
        unsafe { pipewire::sys::pw_impl_module_destroy(self.ptr.as_ptr()) };
    }
}

const LV2_GATE: &str = "http://lsp-plug.in/plugins/lv2/gate_stereo";
const LV2_COMP: &str = "http://lsp-plug.in/plugins/lv2/compressor_stereo";
const LV2_EQ: &str = "http://lsp-plug.in/plugins/lv2/para_equalizer_x16_stereo";
const LV2_LIMITER: &str = "http://lsp-plug.in/plugins/lv2/limiter_stereo";

/// Module args for a virtual input strip: an `Audio/Sink` other apps play
/// into, processed through gate → comp → EQ.
///
/// `sink_name` becomes the visible device (e.g. `lm.strip.v1`); the processed
/// output appears as stream node `<sink_name>.out`.
///
/// When `autoconnect_output` is true the output stream connects to the default
/// sink (useful for testing a strip in isolation before buses exist). In the
/// real graph it stays false and the routing matrix links it to bus inputs.
pub fn virtual_strip_args(sink_name: &str, label: &str, autoconnect_output: bool) -> String {
    let mut playback_props = json!({
        "node.name": format!("{sink_name}.out"),
        "node.description": format!("{label} (out)"),
        "media.class": "Stream/Output/Audio",
        "audio.position": [ "FL", "FR" ],
        "node.virtual": true,
            "state.restore-props": false,
        "node.dont-reconnect": true,
    });
    if !autoconnect_output {
        playback_props["node.autoconnect"] = json!(false);
    }
    json!({
        "node.description": label,
        "media.name": label,
        "filter.graph": {
            "nodes": [
                { "type": "lv2", "name": "gate", "plugin": LV2_GATE },
                { "type": "lv2", "name": "comp", "plugin": LV2_COMP },
                { "type": "lv2", "name": "eq",   "plugin": LV2_EQ },
            ],
            "links": [
                { "output": "gate:out_l", "input": "comp:in_l" },
                { "output": "gate:out_r", "input": "comp:in_r" },
                { "output": "comp:out_l", "input": "eq:in_l" },
                { "output": "comp:out_r", "input": "eq:in_r" },
            ],
            "inputs":  [ "gate:in_l", "gate:in_r" ],
            "outputs": [ "eq:out_l", "eq:out_r" ],
        },
        "capture.props": {
            "node.name": sink_name,
            "node.description": label,
            "media.class": "Audio/Sink",
            "audio.position": [ "FL", "FR" ],
            // Explicitly not virtual (filter-chain defaults to true): with
            // node.virtual pipewire-pulse drops the HARDWARE flag and KDE's
            // volume applet hides the device unless "Show virtual devices" is on.
            "node.virtual": false,
            "state.restore-props": false,
        },
        "playback.props": playback_props,
    })
    .to_string()
}

/// Module args for a hardware input strip: captures from an existing source
/// node (`hw_target` = its `node.name`), processed through the same
/// gate → comp → EQ graph. Output appears as `<strip_name>.out`.
pub fn hardware_strip_args(strip_name: &str, label: &str, hw_target: &str) -> String {
    json!({
        "node.description": label,
        "media.name": label,
        "filter.graph": {
            "nodes": [
                { "type": "lv2", "name": "gate", "plugin": LV2_GATE },
                { "type": "lv2", "name": "comp", "plugin": LV2_COMP },
                { "type": "lv2", "name": "eq",   "plugin": LV2_EQ },
            ],
            "links": [
                { "output": "gate:out_l", "input": "comp:in_l" },
                { "output": "gate:out_r", "input": "comp:in_r" },
                { "output": "comp:out_l", "input": "eq:in_l" },
                { "output": "comp:out_r", "input": "eq:in_r" },
            ],
            "inputs":  [ "gate:in_l", "gate:in_r" ],
            "outputs": [ "eq:out_l", "eq:out_r" ],
        },
        "capture.props": {
            "node.name": format!("{strip_name}.cap"),
            "node.description": format!("{label} (capture)"),
            "audio.position": [ "FL", "FR" ],
            "target.object": hw_target,
            "stream.capture.sink": false,
            "node.dont-reconnect": true,
            "node.virtual": true,
            "state.restore-props": false,
        },
        "playback.props": {
            "node.name": format!("{strip_name}.out"),
            "node.description": format!("{label} (out)"),
            "media.class": "Stream/Output/Audio",
            "audio.position": [ "FL", "FR" ],
            "node.autoconnect": false,
            "node.dont-reconnect": true,
            "node.virtual": true,
            "state.restore-props": false,
        },
    })
    .to_string()
}

/// Module args for an output bus.
///
/// `hw_target` = Some(node.name of a hardware sink) makes an A-bus whose
/// output plays to that device; None makes a B-bus that appears as a
/// microphone (`media.class = Audio/Source`) for Discord/OBS/etc.
pub fn bus_args(bus_name: &str, label: &str, hw_target: Option<&str>) -> String {
    let playback_props = match hw_target {
        // The engine links the output to its device itself (LinkManager,
        // `sync_bus_outputs`). Left to the session manager, a missing target
        // made WirePlumber destroy this dont-reconnect stream — and with it
        // the whole bus — or, without dont-reconnect, play to the default.
        Some(_) => json!({
            "node.name": format!("{bus_name}.out"),
            "node.description": format!("{label} (out)"),
            "audio.position": [ "FL", "FR" ],
            "node.autoconnect": false,
            "node.dont-reconnect": true,
            "node.virtual": true,
            "state.restore-props": false,
        }),
        None => json!({
            "node.name": bus_name,
            "node.description": label,
            "media.class": "Audio/Source",
            "audio.position": [ "FL", "FR" ],
            // Explicitly not virtual: see virtual_strip_args.
            "node.virtual": false,
            "state.restore-props": false,
        }),
    };
    // A buses get an output EQ ahead of the limiter (room / headphone
    // correction, so the limiter still catches what a boost adds). B buses —
    // the virtual microphones — stay limiter-only.
    let graph = if hw_target.is_some() {
        json!({
            "nodes": [
                { "type": "lv2", "name": "eq",  "plugin": LV2_EQ },
                { "type": "lv2", "name": "lim", "plugin": LV2_LIMITER },
            ],
            "links": [
                { "output": "eq:out_l", "input": "lim:in_l" },
                { "output": "eq:out_r", "input": "lim:in_r" },
            ],
            "inputs":  [ "eq:in_l", "eq:in_r" ],
            "outputs": [ "lim:out_l", "lim:out_r" ],
        })
    } else {
        json!({
            "nodes": [
                { "type": "lv2", "name": "lim", "plugin": LV2_LIMITER },
            ],
            "inputs":  [ "lim:in_l", "lim:in_r" ],
            "outputs": [ "lim:out_l", "lim:out_r" ],
        })
    };
    json!({
        "node.description": label,
        "media.name": label,
        "filter.graph": graph,
        "capture.props": {
            "node.name": format!("{bus_name}.in"),
            "node.description": format!("{label} (in)"),
            "audio.position": [ "FL", "FR" ],
            "media.class": "Stream/Input/Audio",
            "node.autoconnect": false,
            "node.dont-reconnect": true,
            "node.virtual": true,
            "state.restore-props": false,
        },
        "playback.props": playback_props,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn parse(args: &str) -> Value {
        serde_json::from_str(args).expect("module args must be valid JSON")
    }

    fn every_props_block(v: &Value) -> Vec<&Value> {
        ["capture.props", "playback.props"].iter().filter_map(|k| v.get(k)).collect()
    }

    fn all_args() -> Vec<(&'static str, String)> {
        vec![
            ("virtual strip", virtual_strip_args("lm.strip.1", "System", false)),
            ("virtual strip autoconnected", virtual_strip_args("lm.strip.1", "System", true)),
            ("hardware strip", hardware_strip_args("lm.strip.2", "Mic", "alsa_input.usb-foo")),
            ("A bus", bus_args("lm.bus.a1", "Speakers", Some("alsa_output.usb-foo"))),
            ("B bus", bus_args("lm.bus.b1", "Stream Mic", None)),
        ]
    }

    /// WirePlumber's restore-stream overwrites volume/mute on node appearance.
    /// Every node we create must opt out, or the mixer fights the session
    /// manager on every device change.
    #[test]
    fn every_node_opts_out_of_wireplumber_restore() {
        for (what, args) in all_args() {
            let v = parse(&args);
            let blocks = every_props_block(&v);
            assert_eq!(blocks.len(), 2, "{what}: expected capture + playback props");
            for props in blocks {
                assert_eq!(
                    props.get("state.restore-props"),
                    Some(&Value::Bool(false)),
                    "{what}: node {:?} would let WirePlumber restore our volume",
                    props.get("node.name")
                );
            }
        }
    }

    #[test]
    fn internal_streams_are_virtual_but_devices_programs_pick_are_not() {
        for (what, args) in all_args() {
            let v = parse(&args);
            for props in every_props_block(&v) {
                let class = props.get("media.class").and_then(Value::as_str).unwrap_or("");
                let user_facing = class == "Audio/Sink" || class == "Audio/Source";
                assert_eq!(props.get("node.virtual"), Some(&Value::Bool(!user_facing)), "{what} ({class})");
            }
        }
    }

    /// Node names are the identity the profile, routing matrix, and meter taps
    /// all key on — they must match the helpers in lm-protocol exactly.
    #[test]
    fn virtual_strip_names_sink_and_output() {
        let v = parse(&virtual_strip_args("lm.strip.3", "Music", false));
        assert_eq!(v["capture.props"]["node.name"], "lm.strip.3");
        assert_eq!(v["capture.props"]["media.class"], "Audio/Sink", "apps must be able to play into it");
        assert_eq!(v["playback.props"]["node.name"], "lm.strip.3.out");
        assert_eq!(v["playback.props"]["media.class"], "Stream/Output/Audio");
    }

    #[test]
    fn hardware_strip_captures_from_its_target() {
        let v = parse(&hardware_strip_args("lm.strip.1", "Mic", "alsa_input.usb-zoom"));
        assert_eq!(v["capture.props"]["node.name"], "lm.strip.1.cap");
        assert_eq!(v["capture.props"]["target.object"], "alsa_input.usb-zoom");
        assert_eq!(v["capture.props"]["stream.capture.sink"], Value::Bool(false), "capture the source, not its monitor");
        assert_eq!(v["playback.props"]["node.name"], "lm.strip.1.out");
    }

    /// The routing matrix owns every link; letting the session manager
    /// autoconnect strip outputs would duplicate audio paths.
    /// Every stream names its channels, so its ports carry FL/FR and the
    /// link reconciler pairs them by channel rather than guessing.
    #[test]
    fn every_stream_declares_stereo_positions() {
        for (what, args) in all_args() {
            let v = parse(&args);
            for props in every_props_block(&v) {
                assert_eq!(props.get("audio.position"), Some(&serde_json::json!(["FL", "FR"])), "{what}");
            }
        }
    }

    #[test]
    fn strip_outputs_do_not_autoconnect() {
        for args in [
            virtual_strip_args("lm.strip.1", "System", false),
            hardware_strip_args("lm.strip.2", "Mic", "alsa_input.usb-foo"),
        ] {
            let v = parse(&args);
            assert_eq!(v["playback.props"]["node.autoconnect"], Value::Bool(false));
        }
    }

    /// The isolation escape hatch used by the spike example.
    #[test]
    fn autoconnect_flag_opens_the_output() {
        let v = parse(&virtual_strip_args("lm.strip.1", "System", true));
        assert!(v["playback.props"].get("node.autoconnect").is_none());
    }

    #[test]
    fn a_bus_plays_to_hardware() {
        let v = parse(&bus_args("lm.bus.a1", "Speakers", Some("alsa_output.hdmi")));
        assert_eq!(v["capture.props"]["node.name"], "lm.bus.a1.in");
        assert_eq!(v["playback.props"]["node.name"], "lm.bus.a1.out");
        assert!(v["playback.props"].get("target.object").is_none(), "the engine links it, not WirePlumber");
        assert_eq!(v["playback.props"]["node.autoconnect"], Value::Bool(false));
    }

    /// B buses are the virtual microphones Discord/OBS select; the node must
    /// carry the bus name itself, since that is what `tap_node` meters.
    #[test]
    fn b_bus_is_a_virtual_microphone() {
        let v = parse(&bus_args("lm.bus.b1", "Stream Mic", None));
        assert_eq!(v["playback.props"]["node.name"], "lm.bus.b1");
        assert_eq!(v["playback.props"]["media.class"], "Audio/Source");
        assert!(v["playback.props"].get("target.object").is_none());
    }

    #[test]
    fn strip_dsp_chain_is_gate_then_comp_then_eq() {
        let v = parse(&virtual_strip_args("lm.strip.1", "System", false));
        let names: Vec<&str> = v["filter.graph"]["nodes"]
            .as_array()
            .expect("nodes array")
            .iter()
            .map(|n| n["name"].as_str().expect("node name"))
            .collect();
        assert_eq!(names, ["gate", "comp", "eq"]);
        // The Props keys the engine writes are "<node>:<port>"; these prefixes
        // are the contract between filterchain.rs and engine.rs.
        assert_eq!(v["filter.graph"]["inputs"][0], "gate:in_l");
        assert_eq!(v["filter.graph"]["outputs"][0], "eq:out_l");
    }

    #[test]
    fn b_bus_dsp_is_a_limiter() {
        let v = parse(&bus_args("lm.bus.b1", "Stream Mic", None));
        assert_eq!(v["filter.graph"]["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(v["filter.graph"]["nodes"][0]["name"], "lim");
        assert_eq!(v["filter.graph"]["inputs"][0], "lim:in_l");
    }

    /// A buses: EQ, then the limiter — the "eq:" / "lim:" Props prefixes are
    /// the contract with engine.rs.
    #[test]
    fn a_bus_dsp_is_eq_then_limiter() {
        let v = parse(&bus_args("lm.bus.a1", "Speakers", Some("alsa_output.hdmi")));
        let g = &v["filter.graph"];
        assert_eq!(g["nodes"][0]["name"], "eq");
        assert_eq!(g["nodes"][1]["name"], "lim");
        assert_eq!(g["inputs"][0], "eq:in_l");
        assert_eq!(g["links"][1]["input"], "lim:in_r");
        assert_eq!(g["outputs"][1], "lim:out_r");
    }

    #[test]
    fn module_args_reject_interior_nul() {
        // LoadedModule::load builds a CString; a NUL must surface as BadArgs
        // rather than a panic. (Labels come from user-editable profiles.)
        let err = CString::new("has\0nul").unwrap_err();
        let module_err: ModuleError = err.into();
        assert!(matches!(module_err, ModuleError::BadArgs(_)));
    }
}
