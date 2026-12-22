//! Routing-matrix link reconciliation.
//!
//! Desired routes are pairs of *node names* (stable identity); the reconciler
//! resolves them against the live [`GraphModel`], matches ports by
//! `audio.channel` (mono fans out to every input channel), creates missing
//! links through `link-factory`, and destroys removed ones by dropping the
//! proxies (our links don't linger, so proxy drop == link teardown).

use std::collections::{HashMap, HashSet};

use pipewire::core::CoreRc;
use pipewire::link::Link;
use pipewire::properties::properties;

use crate::registry::{GraphModel, PortDirection, PortInfo};

/// A desired connection between two nodes. `pair` pins a route between one
/// of our stereo nodes and a multi-channel hardware device to two of the
/// device's channels (0-based, e.g. `(2, 3)` = physical channels 3–4);
/// [`CH_NULL`] on a side leaves that side of the stereo node unlinked.
/// `None` uses the standard position mapping (FL→first channel, FR→second).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Route {
    pub out: String,
    pub input: String,
    pub pair: Option<(u32, u32)>,
}

#[derive(Default)]
pub struct LinkManager {
    desired: HashSet<Route>,
    /// (out node name, in node name, out port id, in port id) -> proxy
    held: HashMap<(String, String, u32, u32), Link>,
}

impl LinkManager {
    pub fn set_route(&mut self, output_node: &str, input_node: &str, enabled: bool) {
        self.set_route_pair(output_node, input_node, None, enabled);
    }

    pub fn set_route_pair(
        &mut self,
        output_node: &str,
        input_node: &str,
        pair: Option<(u32, u32)>,
        enabled: bool,
    ) {
        let route = Route {
            out: output_node.to_string(),
            input: input_node.to_string(),
            pair,
        };
        if enabled {
            self.desired.insert(route);
        } else {
            self.desired.remove(&route);
        }
    }

    pub fn desired(&self) -> impl Iterator<Item = &Route> {
        self.desired.iter()
    }

    /// Bring actual links in line with desired routes. Call after any relevant
    /// registry change. Safe to call repeatedly; only diffs are applied, and
    /// stale links (e.g. from a port-arrival race) are torn down.
    pub fn reconcile(&mut self, core: &CoreRc, model: &GraphModel) {
        // Compute the full wanted set of (route, out port, in port).
        let mut wanted: HashMap<(String, String, u32, u32), (u32, u32)> = HashMap::new();
        for route in &self.desired {
            let (Some(out_node), Some(in_node)) =
                (model.node_by_name(&route.out), model.node_by_name(&route.input))
            else {
                continue; // node offline; retried on next reconcile
            };
            let outs = model.node_ports(out_node.id, PortDirection::Out);
            let ins = model.node_ports(in_node.id, PortDirection::In);
            for (op, ip) in match_ports(&outs, &ins, route.pair) {
                wanted.insert(
                    (route.out.clone(), route.input.clone(), op.id, ip.id),
                    (out_node.id, in_node.id),
                );
            }
        }

        // Destroy held links that are no longer wanted (route removed, or the
        // port pairing changed as ports settled). Dropping the proxy destroys
        // the link server-side.
        self.held.retain(|key, _| wanted.contains_key(key));

        // Create what's missing.
        for (key, (out_node, in_node)) in wanted {
            if self.held.contains_key(&key) || model.link_between(key.2, key.3).is_some() {
                continue;
            }
            let props = properties! {
                "link.output.node" => out_node.to_string(),
                "link.output.port" => key.2.to_string(),
                "link.input.node" => in_node.to_string(),
                "link.input.port" => key.3.to_string(),
                "object.linger" => "false",
            };
            match core.create_object::<Link>("link-factory", &props) {
                Ok(link) => {
                    tracing::debug!("linked {}:{} -> {}:{}", key.0, key.2, key.1, key.3);
                    self.held.insert(key, link);
                }
                Err(e) => tracing::warn!("link {} -> {} failed: {e}", key.0, key.1),
            }
        }
    }

    /// Forget proxies for links the server already removed (e.g. node died).
    pub fn prune_dead(&mut self, model: &GraphModel) {
        self.held.retain(|(.., op, ip), _| {
            // If both ports still exist, keep the proxy even if the Link global
            // hasn't appeared in the model yet (creation is async).
            model.ports.contains_key(op) && model.ports.contains_key(ip)
        });
    }
}

/// Channel-strict matching: FL→FL / FR→FR. Fallbacks, in order:
/// - Pro Audio devices number their channels `AUX0`, `AUX1`, … instead of
///   naming them. A named channel links to the AUX channel at its standard
///   (ALSA) position — FL→AUX0, FR→AUX1 — and, from a multi-port output,
///   `AUXn` links to the named input at position n (or the n-th input while
///   the input's channels are still unknown);
/// - a *single* output port with no matching input channel (a true mono
///   source: MONO/AUX0) fans out to every input port;
/// - no channel matched at all but both sides have as many ports (streams
///   expose `UNK` channels before format negotiation): pair by sorted index —
///   pre-negotiation port order is creation order, which is channel order.
/// - a true mono input (its only port is `MONO`: a Bluetooth headset in call
///   mode, or a bus set to one device channel on both sides) takes every
///   output, so neither side goes missing.
///
/// Never fans out multi-port outputs — during port arrival a stereo node
/// briefly has one port, and fanning out then cross-links FL→FR. AUX pairing
/// goes by channel number, not port order, so it is safe during arrival too.
///
/// `pair` selects two channels of a multi-channel hardware device on one side
/// of the route (a hardware strip's capture device, an A bus's sink, a pre-tap
/// source): the device's channel `pair.0` is treated as FL and `pair.1` as FR,
/// all other device channels are ignored. [`CH_NULL`] on a side links nothing
/// on that side (`(k, CH_NULL)` = left only). `pair = Some((k, k))` captures
/// channel k+1 as mono (it fans out to both sides). `None` keeps the standard
/// mapping (channels 1–2).
fn match_ports<'a>(
    outs: &[&'a PortInfo],
    ins: &[&'a PortInfo],
    pair: Option<(u32, u32)>,
) -> Vec<(&'a PortInfo, &'a PortInfo)> {
    let pair = pair.map(|(a, b)| (sel(a), sel(b)));
    let mut outs: Vec<(&str, &PortInfo)> = outs.iter().map(|p| (p.channel.as_str(), *p)).collect();
    let mut ins: Vec<(&str, &PortInfo)> = ins.iter().map(|p| (p.channel.as_str(), *p)).collect();
    if let Some((a, b)) = pair {
        relabel_device_side(&mut outs, a, b);
        relabel_device_side(&mut ins, a, b);
        // Forget device channels outside the selected pair, so a half-arrived
        // device (only AUX0/AUX1 present while a later pair is selected) links
        // nothing instead of fanning a single port out, and a mono choice
        // (a == b) really is the only remaining port.
        outs.retain(|(c, _)| *c != "\u{0}drop");
        ins.retain(|(c, _)| *c != "\u{0}drop");
    }
    let mut pairs = Vec::new();
    let ins_unknown = ins.iter().all(|(c, _)| *c == "UNK");
    for (oc, o) in &outs {
        // "UNK" is the absence of a channel, not a channel: two unknowns must
        // not match each other, or every output links to every input (stereo
        // collapses to mono at +6 dB). They fall through to index pairing.
        let matched: Vec<_> =
            ins.iter().filter(|(c, _)| *c == *oc && *oc != "UNK").collect();
        if !matched.is_empty() {
            pairs.extend(matched.into_iter().map(|(_, i)| (*o, *i)));
            continue;
        }
        if let [("MONO", i)] = ins.as_slice() {
            pairs.push((*o, *i));
            continue;
        }
        // Named output → Pro Audio input (bus → TV on the Pro Audio profile).
        if let Some(pos) = position(oc) {
            if let Some((_, i)) = ins.iter().find(|(c, _)| aux_index(c) == Some(pos)) {
                pairs.push((*o, *i));
                continue;
            }
        }
        // Pro Audio output → named input (a Pro Audio capture device).
        if outs.len() > 1 {
            if let Some(n) = aux_index(oc) {
                let target = if ins_unknown {
                    ins.get(n)
                } else {
                    ins.iter().find(|(c, _)| position(c) == Some(n))
                };
                if let Some((_, i)) = target {
                    pairs.push((*o, *i));
                }
                continue;
            }
        }
        if outs.len() == 1 {
            pairs.extend(ins.iter().map(|(_, i)| (*o, *i)));
        }
    }
    if pairs.is_empty() && !outs.is_empty() && outs.len() == ins.len() {
        pairs.extend(outs.iter().zip(ins.iter()).map(|((_, o), (_, i))| (*o, *i)));
    }
    pairs
}

/// Wire value → optional channel index: `CH_NULL` means "unlinked side".
fn sel(v: u32) -> Option<usize> {
    (v != lm_protocol::CH_NULL).then_some(v as usize)
}

/// If `side` is a hardware device's port list (Pro Audio `AUXn` channels, or
/// more than two named channels), relabel its channels so that device channel
/// `a` becomes FL and channel `b` becomes FR; every other device channel gets
/// a name that matches nothing. A `None` side relabels nothing to that name,
/// so that side of the route stays unlinked. The side that belongs to one of
/// our own stereo nodes (FL/FR/UNK, at most two ports) is left alone. With
/// `a == b == Some(k)` the one selected channel becomes MONO, which fans out
/// to both stereo inputs.
fn relabel_device_side(side: &mut [(&str, &PortInfo)], a: Option<usize>, b: Option<usize>) {
    let is_device = side.iter().any(|(c, _)| aux_index(c).is_some())
        || (side.len() > 2 && side.iter().all(|(c, _)| position(c).is_some()));
    if !is_device {
        return;
    }
    for (c, _) in side.iter_mut() {
        let idx = aux_index(c).or_else(|| position(c));
        *c = match idx {
            Some(n) if Some(n) == a && a == b => "MONO",
            Some(n) if Some(n) == a => "FL",
            Some(n) if Some(n) == b => "FR",
            _ => "\u{0}drop",
        };
    }
}

/// `AUX3` → 3.
fn aux_index(channel: &str) -> Option<usize> {
    channel.strip_prefix("AUX")?.parse().ok()
}

/// A named channel's index in ALSA's default channel order, which is the
/// order Pro Audio devices number their `AUX` channels in.
fn position(channel: &str) -> Option<usize> {
    const ORDER: [&str; 8] = ["FL", "FR", "RL", "RR", "FC", "LFE", "SL", "SR"];
    ORDER.iter().position(|c| *c == channel)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(id: u32, direction: PortDirection, channel: &str) -> PortInfo {
        PortInfo { id, node_id: 1, direction, channel: channel.into(), name: channel.into() }
    }

    fn out(id: u32, channel: &str) -> PortInfo {
        port(id, PortDirection::Out, channel)
    }

    fn inp(id: u32, channel: &str) -> PortInfo {
        port(id, PortDirection::In, channel)
    }

    /// (out port id, in port id) pairs, sorted for stable comparison.
    fn pairs(outs: &[PortInfo], ins: &[PortInfo]) -> Vec<(u32, u32)> {
        pairs_with(outs, ins, None)
    }

    fn pairs_with(outs: &[PortInfo], ins: &[PortInfo], pair: Option<(u32, u32)>) -> Vec<(u32, u32)> {
        let o: Vec<&PortInfo> = outs.iter().collect();
        let i: Vec<&PortInfo> = ins.iter().collect();
        let mut v: Vec<(u32, u32)> =
            match_ports(&o, &i, pair).into_iter().map(|(a, b)| (a.id, b.id)).collect();
        v.sort_unstable();
        v
    }

    #[test]
    fn stereo_pairs_by_channel() {
        let outs = [out(10, "FL"), out(11, "FR")];
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(pairs(&outs, &ins), vec![(10, 20), (11, 21)]);
    }

    /// Ports do not arrive in channel order; matching must not rely on it.
    #[test]
    fn channel_matching_ignores_port_order() {
        let outs = [out(10, "FR"), out(11, "FL")];
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(pairs(&outs, &ins), vec![(10, 21), (11, 20)]);
    }

    #[test]
    fn true_mono_source_fans_out_to_every_input() {
        let outs = [out(10, "MONO")];
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(pairs(&outs, &ins), vec![(10, 20), (10, 21)]);
    }

    /// REGRESSION: a stereo node briefly exposes a single port while its ports
    /// are still arriving. Fanning that port out would cross-link FL into FR
    /// and permanently mis-wire the strip. The channel match must win.
    #[test]
    fn half_arrived_stereo_output_does_not_fan_out() {
        let outs = [out(10, "FL")]; // FR has not appeared yet
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(
            pairs(&outs, &ins),
            vec![(10, 20)],
            "FL must link only to FL; the missing FR link appears on a later reconcile"
        );
    }

    /// A meter tap's stream ports report channel UNK until the format is
    /// negotiated, while the node it taps already reports FL/FR. No channel
    /// matches, so the index fallback pairs them in port order — which is
    /// creation order, which is channel order.
    #[test]
    fn unmatched_channels_pair_by_index() {
        let outs = [out(10, "FL"), out(11, "FR")];
        let ins = [inp(20, "UNK"), inp(21, "UNK")];
        assert_eq!(pairs(&outs, &ins), vec![(10, 20), (11, 21)]);
    }

    /// Index fallback is only safe when the counts agree; guessing otherwise
    /// would silently mis-map channels.
    #[test]
    fn index_fallback_requires_equal_counts() {
        let outs = [out(10, "FL"), out(11, "FR")];
        let ins = [inp(20, "UNK"), inp(21, "UNK"), inp(22, "UNK")];
        assert!(pairs(&outs, &ins).is_empty());
    }

    /// REGRESSION: when BOTH sides report "UNK", the two unknowns used to
    /// compare equal, so every output linked to every input — a full
    /// cross-product. That did not heal: the model reads a port's channel once,
    /// when the port appears, so ports that never get a channel (filter-chain
    /// streams without `audio.position`) stayed cross-linked, summing L+R into
    /// both sides (+6 dB, mono). Unknowns now pair by index like any other
    /// mismatch.
    #[test]
    fn both_sides_unknown_pair_by_index() {
        let outs = [out(10, "UNK"), out(11, "UNK")];
        let ins = [inp(20, "UNK"), inp(21, "UNK")];
        assert_eq!(pairs(&outs, &ins), vec![(10, 20), (11, 21)]);
    }

    /// A single unknown output is still treated as mono and fans out.
    #[test]
    fn single_unknown_output_fans_out() {
        let outs = [out(10, "UNK")];
        let ins = [inp(20, "UNK"), inp(21, "UNK")];
        assert_eq!(pairs(&outs, &ins), vec![(10, 20), (10, 21)]);
    }

    fn aux_ins(n: u32) -> Vec<PortInfo> {
        (0..n).map(|k| inp(20 + k, &format!("AUX{k}"))).collect()
    }

    /// REGRESSION: a bus playing to a TV whose card is on the Pro Audio
    /// profile got no links at all — FL/FR match no AUX channel and the
    /// counts (2 vs 8) differ — so the TV stayed silent.
    #[test]
    fn stereo_output_plays_to_pro_audio_aux_channels() {
        let outs = [out(10, "FL"), out(11, "FR")];
        assert_eq!(pairs(&outs, &aux_ins(8)), vec![(10, 20), (11, 21)]);
    }

    /// A half-arrived stereo output must not fan out over the AUX inputs.
    #[test]
    fn half_arrived_stereo_output_to_aux_links_by_position() {
        assert_eq!(pairs(&[out(11, "FR")], &aux_ins(8)), vec![(11, 21)]);
        assert_eq!(pairs(&[out(10, "FL")], &aux_ins(8)), vec![(10, 20)]);
    }

    /// AUX inputs arriving out of order still get FL on AUX0.
    #[test]
    fn aux_pairing_goes_by_channel_number() {
        let outs = [out(10, "FL"), out(11, "FR")];
        let ins = [inp(20, "AUX1"), inp(21, "AUX0")];
        assert_eq!(pairs(&outs, &ins), vec![(10, 21), (11, 20)]);
    }

    /// A Pro Audio capture device into a stereo stream: AUX0→FL, AUX1→FR,
    /// the remaining channels are dropped.
    #[test]
    fn pro_audio_capture_feeds_stereo_input() {
        let outs: Vec<PortInfo> = (0..4).map(|k| out(10 + k, &format!("AUX{k}"))).collect();
        let ins = [inp(20, "FR"), inp(21, "FL")];
        assert_eq!(pairs(&outs, &ins), vec![(10, 21), (11, 20)]);
        let unk = [inp(20, "UNK"), inp(21, "UNK")];
        assert_eq!(pairs(&outs, &unk), vec![(10, 20), (11, 21)]);
    }

    /// A single-channel AUX0 device is mono and still fans out.
    #[test]
    fn single_aux_output_fans_out() {
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(pairs(&[out(10, "AUX0")], &ins), vec![(10, 20), (10, 21)]);
    }

    #[test]
    fn no_inputs_yields_no_links() {
        assert!(pairs(&[out(10, "FL")], &[]).is_empty());
        assert!(pairs(&[], &[inp(20, "FL")]).is_empty());
    }

    /// Two strips feeding one bus is the normal mixing case: each strip's FL
    /// lands on the same bus FL input.
    #[test]
    fn many_outputs_may_share_one_input_channel() {
        let outs = [out(10, "FL")];
        let ins = [inp(20, "FL")];
        assert_eq!(pairs(&outs, &ins), vec![(10, 20)]);
    }

    /// A hardware strip capturing channels 3–4 of a Pro Audio device:
    /// AUX2 becomes FL, AUX3 becomes FR, all other channels are ignored.
    #[test]
    fn pair_selects_device_channels_on_output_side() {
        let outs: Vec<PortInfo> = (0..8).map(|k| out(10 + k, &format!("AUX{k}"))).collect();
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(pairs_with(&outs, &ins, Some((2, 3))), vec![(12, 20), (13, 21)]);
        // Default (no pair) still means channels 1–2.
        assert_eq!(pairs(&outs, &ins), vec![(10, 20), (11, 21)]);
    }

    /// Arbitrary stereo pairing: the two selected channels need not be
    /// adjacent — here channel 2 is left and channel 6 is right.
    #[test]
    fn pair_allows_arbitrary_channel_combination() {
        let outs: Vec<PortInfo> = (0..8).map(|k| out(10 + k, &format!("AUX{k}"))).collect();
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(pairs_with(&outs, &ins, Some((1, 5))), vec![(11, 20), (15, 21)]);
        // Swapped sides swap left/right (results are sorted by port id).
        assert_eq!(pairs_with(&outs, &ins, Some((5, 1))), vec![(11, 21), (15, 20)]);
        // Same on the input side (bus playing to a multi-channel sink).
        let outs2 = [out(10, "FL"), out(11, "FR")];
        assert_eq!(pairs_with(&outs2, &aux_ins(8), Some((1, 5))), vec![(10, 21), (11, 25)]);
    }

    /// A `CH_NULL` side leaves that side of the route unlinked: `(0, CH_NULL)`
    /// links only the left channel (device channel 1 → FL).
    #[test]
    fn null_side_leaves_that_side_unlinked() {
        let outs: Vec<PortInfo> = (0..8).map(|k| out(10 + k, &format!("AUX{k}"))).collect();
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(pairs_with(&outs, &ins, Some((0, lm_protocol::CH_NULL))), vec![(10, 20)]);
        assert_eq!(pairs_with(&outs, &ins, Some((lm_protocol::CH_NULL, 5))), vec![(15, 21)]);
        // Same on the input side (bus playing to a multi-channel sink).
        let outs2 = [out(10, "FL"), out(11, "FR")];
        assert_eq!(pairs_with(&outs2, &aux_ins(8), Some((0, lm_protocol::CH_NULL))), vec![(10, 20)]);
        assert_eq!(pairs_with(&outs2, &aux_ins(8), Some((lm_protocol::CH_NULL, 5))), vec![(11, 25)]);
    }

    /// An A bus playing to channels 5–6 of a Pro Audio sink (device on the
    /// input side of the route).
    #[test]
    fn pair_selects_device_channels_on_input_side() {
        let outs = [out(10, "FL"), out(11, "FR")];
        assert_eq!(pairs_with(&outs, &aux_ins(8), Some((4, 5))), vec![(10, 24), (11, 25)]);
    }

    /// While the tap's ports still report UNK, the selected pair falls back
    /// to index pairing on our side.
    #[test]
    fn pair_with_unknown_inputs_pairs_by_index() {
        let outs: Vec<PortInfo> = (0..8).map(|k| out(10 + k, &format!("AUX{k}"))).collect();
        let ins = [inp(20, "UNK"), inp(21, "UNK")];
        assert_eq!(pairs_with(&outs, &ins, Some((6, 7))), vec![(16, 20), (17, 21)]);
    }

    /// `Some((k, k))` is a mono choice: the single selected channel fans out
    /// to both stereo inputs.
    #[test]
    fn mono_pair_fans_out() {
        let outs: Vec<PortInfo> = (0..4).map(|k| out(10 + k, &format!("AUX{k}"))).collect();
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(pairs_with(&outs, &ins, Some((2, 2))), vec![(12, 20), (12, 21)]);
    }

    /// REGRESSION: a bus set to the same device channel on both sides got no
    /// links at all (two outputs, one input, no matching name) — silence.
    #[test]
    fn mono_pair_takes_both_bus_sides() {
        let outs = [out(10, "FL"), out(11, "FR")];
        assert_eq!(pairs_with(&outs, &aux_ins(8), Some((2, 2))), vec![(10, 22), (11, 22)]);
    }

    /// REGRESSION: the same for a sink that is mono itself, such as a
    /// Bluetooth headset in call mode.
    #[test]
    fn stereo_output_plays_to_a_mono_sink() {
        let outs = [out(10, "FL"), out(11, "FR")];
        assert_eq!(pairs(&outs, &[inp(20, "MONO")]), vec![(10, 20), (11, 20)]);
    }

    /// A named multi-channel device (surround profile: FL/FR/RL/RR) is
    /// selectable by ALSA position too — pair (2, 3) = RL/RR.
    #[test]
    fn pair_selects_named_multichannel_device() {
        let outs = [out(10, "FL"), out(11, "FR"), out(12, "RL"), out(13, "RR")];
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(pairs_with(&outs, &ins, Some((2, 3))), vec![(12, 20), (13, 21)]);
    }

    /// The pair only affects the device side; our own stereo node is never
    /// relabeled (two FL/FR ports are not a "device").
    #[test]
    fn pair_leaves_own_stereo_node_alone() {
        let outs = [out(10, "FL"), out(11, "FR")];
        let ins = [inp(20, "FL"), inp(21, "FR")];
        assert_eq!(pairs_with(&outs, &ins, Some((0, 1))), vec![(10, 20), (11, 21)]);
    }

    #[test]
    fn set_route_toggles_desired_state() {
        let mut lm = LinkManager::default();
        lm.set_route("a.out", "b.in", true);
        assert_eq!(lm.desired().count(), 1);
        // Re-enabling is idempotent, not additive.
        lm.set_route("a.out", "b.in", true);
        assert_eq!(lm.desired().count(), 1);
        lm.set_route("a.out", "b.in", false);
        assert_eq!(lm.desired().count(), 0);
    }

    #[test]
    fn set_route_pair_is_a_distinct_route() {
        let mut lm = LinkManager::default();
        lm.set_route_pair("dev", "lm.cap", Some((2, 3)), true);
        lm.set_route_pair("dev", "lm.cap", Some((0, 1)), true);
        assert_eq!(lm.desired().count(), 2, "different pairs are different routes");
        lm.set_route_pair("dev", "lm.cap", Some((2, 3)), false);
        assert_eq!(lm.desired().count(), 1);
        assert_eq!(lm.desired().next().unwrap().pair, Some((0, 1)));
    }

    #[test]
    fn routes_are_directional() {
        let mut lm = LinkManager::default();
        lm.set_route("a.out", "b.in", true);
        lm.set_route("b.in", "a.out", true);
        assert_eq!(lm.desired().count(), 2, "reversed pair is a distinct route");
    }
}
