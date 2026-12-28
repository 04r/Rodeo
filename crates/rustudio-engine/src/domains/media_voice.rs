//! Voice: AudioDeviceInput, the voice chat between the players of a rustudio
//! session, and VoiceChatService's default voice. (Roblox's own voice
//! servers are closed to other clients, so rustudio's players only ever hear
//! each other.)
//!
//! - A client whose player has an unmuted voice that can be heard asks for
//!   the microphone (microphone.rs decides). It plays into the graph and goes
//!   to the server as [`Packet`]s; AudioDeviceInput.Active says it is on.
//! - The server passes a player's packets on to those who may hear them
//!   ([`hearers`]: Muted, AccessType and the access list of the player's
//!   AudioDeviceInputs). A client's AudioDeviceInput plays the voice of its
//!   Player, checking the same again for its own copy.
//! - Default voice with UseAudioApi Enabled is voice_default.luau. Otherwise
//!   it has no instances: each voice is played from its character
//!   ([`mix_default`]).
//! - Players don't hear themselves out of their own character
//!   ([`is_own_voice`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mlua::{Lua, MultiValue, Value};
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::ustr;

use super::{arg, in_dm, local_player, media, one, pb, pe, pf, pref};
use crate::microphone::{self, Microphone};
use crate::runtime::*;
use crate::voice_stream::{Packet, Speaker};
use rustudio_core::doc::Document;
use rustudio_core::mech;

pub struct Voice {
    microphone: microphone::User,
    /// Whether this client was being recorded at its last step.
    is_open: bool,
    /// Every AudioDeviceInput in the DataModel, from `nodes`.
    inputs: Vec<Ref>,
    nodes: Arc<[(Ref, String)]>,
    /// The other players, by Player, as their packets come in.
    speakers: HashMap<Ref, Speaker>,
    /// This block of each player's voice: their AudioDeviceInputs share it.
    blocks: HashMap<Ref, Option<Vec<f32>>>,
    /// The left and right gain each default voice ended its last block on.
    gains: HashMap<Ref, (f32, f32)>,
    outgoing: Outgoing,
    /// On the server: the players whose microphone is on.
    speaking: HashSet<Ref>,
    is_default_begun: bool,
    /// The browser version said that it has no microphone.
    is_web_told: bool,
}

/// What a client has for the server.
#[derive(Default)]
pub struct Outgoing {
    pub packets: Vec<Packet>,
    /// The player's microphone went on or off.
    pub active: Option<bool>,
}

impl Voice {
    fn new(microphone: &Arc<Microphone>) -> Self {
        Self {
            microphone: microphone.user(),
            is_open: false,
            inputs: Vec::new(),
            nodes: Arc::from(Vec::new()),
            speakers: HashMap::new(),
            blocks: HashMap::new(),
            gains: HashMap::new(),
            outgoing: Outgoing::default(),
            speaking: HashSet::new(),
            is_default_begun: false,
            is_web_told: false,
        }
    }
}

pub fn install(lua: &Lua) {
    use_microphone(lua, microphone::shared());
}

fn voice(lua: &Lua) -> mlua::Result<mlua::AppDataRefMut<'_, Voice>> {
    lua.app_data_mut::<Voice>().ok_or_else(|| rt_err("voice state missing"))
}

/// Gives this VM another microphone than the computer's (tests).
pub fn use_microphone(lua: &Lua, microphone: &Arc<Microphone>) {
    lua.set_app_data(Voice::new(microphone));
}

// ---------------------------------------------------------- who hears whom

const DENY: u32 = 1; // Enum.AccessModifierType.Deny

fn access_list(d: &Document, input: Ref) -> Vec<i64> {
    match d.prop(input, "AccessList") {
        Some(Variant::BinaryString(b)) => {
            let bytes: &[u8] = b.as_ref();
            bytes.as_chunks::<8>().0.iter().map(|id| i64::from_le_bytes(*id)).collect()
        }
        _ => Vec::new(),
    }
}

/// Whether the player with `user_id` may hear this AudioDeviceInput.
fn may_hear(d: &Document, input: Ref, user_id: i64) -> bool {
    let is_listed = access_list(d, input).contains(&user_id);
    // (everyone may by default: Deny with an empty list)
    is_listed != (pe(d, input, "AccessType", DENY) == DENY)
}

fn user_id(d: &Document, player: Ref) -> i64 {
    match d.prop(player, "UserId") {
        Some(Variant::Int64(id)) => id,
        _ => 0,
    }
}

fn players(d: &Document) -> impl Iterator<Item = Ref> + '_ {
    let service = d.find_child(d.dom.root_ref(), "Players").and_then(|r| d.dom.get_by_ref(r));
    let children = service.map_or(&[][..], |s| s.children());
    children.iter().copied().filter(|r| d.class_of(*r).as_deref() == Some("Player"))
}

/// (default voice is on, and is made of instances)
fn default_voice(d: &Document) -> (bool, bool) {
    let Some(service) = d.find_child(d.dom.root_ref(), "VoiceChatService") else { return (true, false) };
    const ENABLED: u32 = 2; // Enum.AudioApiRollout.Enabled
    (pb(d, service, "EnableDefaultVoice", true), pe(d, service, "UseAudioApi", 0) == ENABLED)
}

/// Whether `player` has the default voice that has no instances.
fn has_hidden_voice(d: &Document, inputs: &[Ref], player: Ref) -> bool {
    default_voice(d) == (true, false) && !inputs.iter().any(|i| pref(d, *i, "Player") == Some(player))
}

/// On the server: the other players who may hear `speaker` now.
pub fn hearers(lua: &Lua, speaker: Ref) -> mlua::Result<Vec<Ref>> {
    let v = voice(lua)?;
    let w = world(lua)?;
    let d = w.d();
    let own: Vec<Ref> = v.inputs.iter().copied().filter(|i| pref(d, *i, "Player") == Some(speaker)).collect();
    let is_hidden = has_hidden_voice(d, &own, speaker);
    Ok(players(d)
        .filter(|p| *p != speaker)
        .filter(|p| {
            let id = user_id(d, *p);
            is_hidden || own.iter().any(|i| in_dm(d, *i) && !pb(d, *i, "Muted", false) && may_hear(d, *i, id))
        })
        .collect())
}

/// Whether a wire from `source` to `target` is the local player speaking out
/// of its own character, which it doesn't hear.
pub fn is_own_voice(lua: &Lua, source: Ref, target: Ref) -> mlua::Result<bool> {
    if !voice(lua)?.inputs.contains(&source) {
        return Ok(false);
    }
    let w = world(lua)?;
    Ok(local_player(&w).is_some_and(|me| is_own_mouth(w.d(), me, source, target)))
}

fn is_own_mouth(d: &Document, me: Ref, source: Ref, target: Ref) -> bool {
    pref(d, source, "Player") == Some(me)
        && d.dom.get_by_ref(target).is_some_and(|t| {
            t.class == "AudioEmitter" && pref(d, me, "Character").is_some_and(|c| c == t.parent())
        })
}

// -------------------------------------------------------------------- step

/// Once a frame of a running place, before the graph renders.
pub fn step(lua: &Lua) -> mlua::Result<()> {
    debug_assert!(world(lua)?.mode != RunMode::Edit, "Edit mode has no voice");
    let nodes = media(lua)?.nodes.clone();
    let (is_client, is_server, has_peer) = {
        let mut v = voice(lua)?;
        v.blocks.clear();
        let w = world(lua)?;
        let is_client = (w.side == Side::Client || !w.has_peer) && w.play_peer.is_none();
        (is_client, w.side == Side::Server || !w.has_peer, w.has_peer)
    };
    if !Arc::ptr_eq(&nodes, &voice(lua)?.nodes) {
        note_nodes(lua, nodes)?;
    }
    if is_server {
        begin_default(lua)?;
    }
    if is_client {
        step_client(lua, has_peer)?;
    }
    if is_server {
        let speaking = voice(lua)?.speaking.clone();
        let inputs = voice(lua)?.inputs.clone();
        set_active(lua, &inputs, |p| Some(speaking.contains(&p)))?;
    }
    Ok(())
}

/// The scan found other nodes than before.
fn note_nodes(lua: &Lua, nodes: Arc<[(Ref, String)]>) -> mlua::Result<()> {
    let added: Vec<(Ref, bool)> = {
        let mut v = voice(lua)?;
        let old: HashSet<Ref> = v.nodes.iter().map(|(r, _)| *r).collect();
        let is_input = |class: &str| class == "AudioDeviceInput";
        v.inputs = nodes.iter().filter(|(_, c)| is_input(c)).map(|(r, _)| *r).collect();
        v.nodes = Arc::clone(&nodes);
        let w = world(lua)?;
        let d = w.d();
        v.speakers.retain(|p, _| d.exists(*p));
        v.gains.retain(|p, _| d.exists(*p));
        v.speaking.retain(|p| d.exists(*p));
        nodes
            .iter()
            .filter(|(r, c)| c.starts_with("Audio") && !old.contains(r))
            .map(|(r, c)| (*r, is_input(c)))
            .collect()
    };
    let service = {
        let w = world(lua)?;
        w.d().find_child(w.d().dom.root_ref(), "SoundService")
    };
    let Some(service) = service else { return Ok(()) };
    for (r, is_input) in added {
        let node = inst_value(lua, r)?;
        let mut w = world(lua)?;
        w.fire(service, "AudioInstanceAdded", vec![node.clone()]);
        if is_input {
            w.fire(service, "AudioDeviceInputAdded", vec![node]);
        }
    }
    Ok(())
}

fn begin_default(lua: &Lua) -> mlua::Result<()> {
    if std::mem::replace(&mut voice(lua)?.is_default_begun, true) || default_voice(world(lua)?.d()) != (true, true) {
        return Ok(());
    }
    let f = lua.load(include_str!("voice_default.luau")).set_name("=VoiceChatService").into_function()?;
    let thread = lua.create_thread(f)?;
    security::set(&thread, security::CORE);
    let (min, max) = mech::VOICE_LEGACY_BOUNDS;
    resume(lua, &thread, vec![Value::Number(min.into()), Value::Number(max.into())]);
    Ok(())
}

fn step_client(lua: &Lua, has_peer: bool) -> mlua::Result<()> {
    let Some(me) = local_player(&*world(lua)?) else {
        voice(lua)?.microphone.release();
        return Ok(());
    };
    let (own, is_needed, has_company) = {
        let v = voice(lua)?;
        let w = world(lua)?;
        let m = media(lua)?;
        let d = w.d();
        let own: Vec<Ref> = v.inputs.iter().copied().filter(|i| pref(d, *i, "Player") == Some(me)).collect();
        let has_company = players(d).any(|p| p != me);
        let goes_somewhere = |i: &Ref| reaches_sink(d, &m, me, *i);
        let is_heard = own
            .iter()
            .any(|i| in_dm(d, *i) && !pb(d, *i, "Muted", false) && (has_company || goes_somewhere(i)));
        // (the client that has the speakers has the microphone: the focused one)
        let is_needed = !w.input.audio_muted && (is_heard || has_company && has_hidden_voice(d, &own, me));
        (own, is_needed, has_company)
    };
    if cfg!(target_arch = "wasm32") && is_needed && !std::mem::replace(&mut voice(lua)?.is_web_told, true) {
        let why = "AudioDeviceInput and voice chat are not available in the web version";
        world(lua)?.output.push((rustudio_core::log::Level::Warn, why.into()));
    }
    let is_open = {
        let mut v = voice(lua)?;
        if is_needed {
            v.microphone.claim(has_peer && has_company);
        } else {
            v.microphone.release();
        }
        let packets = v.microphone.take_packets();
        v.outgoing.packets.extend(packets);
        let is_open = v.microphone.is_open();
        if is_open != v.is_open {
            v.is_open = is_open;
            v.outgoing.active = Some(is_open);
            if is_open {
                v.speaking.insert(me);
            } else {
                v.speaking.remove(&me);
            }
        }
        is_open
    };
    set_active(lua, &own, |p| (p == me).then_some(is_open))
}

/// Whether `input` is wired to something that is actually listening (skipping
/// the player's own mouth and any AudioSpeechToText that is disabled or not
/// yet allowed, so neither opens the microphone).
fn reaches_sink(d: &Document, m: &super::Media, me: Ref, input: Ref) -> bool {
    let mut stack = vec![input];
    let mut seen = HashSet::new();
    seen.insert(input);
    while let Some(cur) = stack.pop() {
        let outgoing = m.endpoint_wires.get(&cur).into_iter().flatten().filter_map(|wire| {
            let ends = m.wires.get(wire).filter(|w| w.connected).and_then(|w| w.ends.as_ref())?;
            (ends.0 == cur).then_some(ends.2)
        });
        for target in outgoing {
            if is_own_mouth(d, me, input, target) {
                continue;
            }
            if d.class_of(target).as_deref() == Some("AudioSpeechToText") {
                let allowed = matches!(
                    rustudio_core::speech::speech_to_text(),
                    rustudio_core::speech::Access::Yes(_)
                );
                if pb(d, target, "Enabled", false) && allowed && crate::speech::signed_in() != Some(false) {
                    return true;
                }
                continue;
            }
            let has_more = m.endpoint_wires.get(&target).into_iter().flatten().any(|wire| {
                m.wires.get(wire).filter(|w| w.connected).and_then(|w| w.ends.as_ref()).is_some_and(|e| e.0 == target)
            });
            if !has_more {
                return true;
            }
            if seen.insert(target) {
                stack.push(target);
            }
        }
    }
    false
}

/// AudioDeviceInput.Active, which only the engine writes.
fn set_active(lua: &Lua, inputs: &[Ref], active: impl Fn(Ref) -> Option<bool>) -> mlua::Result<()> {
    for &i in inputs {
        let change = {
            let w = world(lua)?;
            let d = w.d();
            let want = pref(d, i, "Player").and_then(&active);
            want.filter(|on| d.exists(i) && *on != pb(d, i, "Active", false))
        };
        if let Some(on) = change {
            store_prop(lua, i, "Active", Variant::Bool(on))?;
        }
    }
    Ok(())
}

/// What the client's player said since the last call.
pub fn take_outgoing(lua: &Lua) -> Outgoing {
    voice(lua).map(|mut v| std::mem::take(&mut v.outgoing)).unwrap_or_default()
}

/// A client receives what `speaker` (a Player) says.
pub fn receive(lua: &Lua, speaker: Ref, packet: Packet) {
    if let Ok(mut v) = voice(lua) {
        v.speakers.entry(speaker).or_default().receive(packet);
    }
}

/// The server learns that `player`'s microphone went on or off.
pub fn set_speaking(lua: &Lua, player: Ref, is_on: bool) {
    let Ok(mut v) = voice(lua) else { return };
    if is_on {
        v.speaking.insert(player);
    } else {
        v.speaking.remove(&player);
    }
}

// --------------------------------------------------------------- the graph

/// `player`'s voice for this block of `n` frames.
fn block(v: &mut Voice, me: Option<Ref>, player: Ref, n: usize) -> Option<&Vec<f32>> {
    let Voice { blocks, speakers, microphone, .. } = v;
    let block = blocks.entry(player).or_insert_with(|| {
        if Some(player) == me {
            microphone.read(n)
        } else {
            speakers.get_mut(&player)?.read(n)
        }
    });
    block.as_ref()
}

/// What comes out of an AudioDeviceInput: its Player's voice, for a listener
/// who may hear it. Nothing on the server.
pub fn output(lua: &Lua, node: Ref, n: usize) -> mlua::Result<Option<super::dsp::Buf>> {
    let w = world(lua)?;
    let d = w.d();
    let me = local_player(&w);
    let (Some(player), Some(me)) = (pref(d, node, "Player"), me) else { return Ok(None) };
    if pb(d, node, "Muted", false) || !may_hear(d, node, user_id(d, me)) {
        return Ok(None);
    }
    let volume = pf(d, node, "Volume", 1.0);
    let mut v = voice(lua)?;
    Ok(block(&mut v, Some(me), player, n).map(|b| vec![b.iter().map(|s| s * volume).collect()]))
}

/// Whether [`mix_default`] has something to play.
pub fn is_default_heard(lua: &Lua) -> mlua::Result<bool> {
    let v = voice(lua)?;
    Ok(!v.speakers.is_empty() && default_voice(world(lua)?.d()) == (true, false))
}

/// The default voice without instances: adds the other players, each from
/// its character, to the device's block, whose first `drop` frames are skipped.
pub fn mix_default(lua: &Lua, drop: usize, stereo: &mut [f32]) -> mlua::Result<()> {
    if !is_default_heard(lua)? {
        return Ok(());
    }
    let w = world(lua)?;
    let d = w.d();
    let mut v = voice(lua)?;
    let (ears, right) = super::misc::listener(&w);
    let speakers: Vec<Ref> = v.speakers.keys().copied().collect();
    for player in speakers {
        if !has_hidden_voice(d, &v.inputs, player) {
            continue;
        }
        let mouth = pref(d, player, "Character")
            .and_then(|c| d.find_named(c, "Head").or_else(|| pref(d, c, "PrimaryPart")))
            .and_then(|part| rustudio_core::doc::xform_of(d, part));
        let target = mouth.map_or((0.0, 0.0), |mouth| {
            let to = mouth.pos - ears;
            const LINEAR_SQUARED: u32 = 3; // Enum.DistanceAttenuationMode
            let gain = super::dsp::distance_gain(LINEAR_SQUARED, &[], mech::VOICE_LEGACY_BOUNDS, to.length());
            let (left, right) = super::dsp::pan(to.dot(right), to.length());
            (gain * left, gain * right)
        });
        // Glides from the last block's gain, so a moving voice doesn't click.
        let from = v.gains.insert(player, target).unwrap_or(target);
        let n = drop + stereo.len() / 2;
        let Some(b) = block(&mut v, None, player, n) else { continue };
        for (i, (out, s)) in stereo.as_chunks_mut::<2>().0.iter_mut().zip(&b[drop..]).enumerate() {
            let k = (drop + i + 1) as f32 / n as f32;
            out[0] += s * (from.0 + (target.0 - from.0) * k);
            out[1] += s * (from.1 + (target.1 - from.1) * k);
        }
    }
    Ok(())
}

// ------------------------------------------------------------- the methods

pub fn get_access(lua: &Lua, r: Ref) -> mlua::Result<MultiValue> {
    let ids = access_list(world(lua)?.d(), r);
    Ok(one(Value::Table(lua.create_sequence_from(ids.into_iter().map(crate::lua_int))?)))
}

pub fn set_access(lua: &Lua, r: Ref, args: &MultiValue) -> mlua::Result<MultiValue> {
    let t = match arg(args, 1) {
        Value::Table(t) => t,
        v => {
            let ty = match v {
                Value::Number(_) | Value::Integer(_) => "double",
                Value::String(_) => "string",
                Value::Boolean(_) => "bool",
                Value::Nil => "nil",
                _ => v.type_name(),
            };
            return Err(rt_err(format!("Unable to cast {ty} to Array")));
        }
    };
    // Studio keeps the numbers (rounded), drops anything else.
    let mut ids: Vec<i64> = Vec::new();
    for v in t.sequence_values::<Value>() {
        if let Some(n) = match v? {
            Value::Number(n) => Some(n.round() as i64),
            Value::Integer(i) => Some(i as i64),
            _ => None,
        } {
            if !ids.contains(&n) {
                ids.push(n);
            }
        }
    }
    // Into the instance, so that it replicates. No Changed signal: scripts
    // can't see the property.
    let list: Vec<u8> = ids.iter().flat_map(|id| id.to_le_bytes()).collect();
    let mut w = world(lua)?;
    if let Some(i) = w.dm().dom.get_by_ref_mut(r) {
        i.properties.insert(ustr("AccessList"), Variant::BinaryString(list.into()));
    }
    w.dm().mark_prop(r, ustr("AccessList"));
    w.record(RepOp::Prop(r, "AccessList".to_string()));
    Ok(MultiValue::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::microphone::{Device, Ring};
    use rbx_dom_weak::InstanceBuilder;
    use rustudio_core::rustudio_settings::Permission;
    use rustudio_core::time::{Duration, Instant};

    /// A person's allowed microphone with a steady sound.
    fn humming() -> Arc<Microphone> {
        let open = |ring: Arc<Ring>| {
            let (start, mut made) = (Instant::now(), 0);
            Ok(Device {
                rate: 48_000,
                is_lost: Box::new(move || {
                    let due = (start.elapsed().as_secs_f64() * 48_000.0) as usize;
                    ring.push((made..due).map(|i| if i / 100 % 2 == 0 { 0.25 } else { -0.25 }));
                    made = due;
                    false
                }),
                stream: Box::new(()),
            })
        };
        let microphone = Microphone::new(open, || Permission::Allowed);
        microphone.arm();
        microphone
    }

    /// A client's VM whose player is "Me", and `lua` run in it.
    fn client(lua: &str) -> (Runtime, Arc<Microphone>) {
        let rt = Runtime::new().unwrap();
        let mut d = Document::new_place();
        d.ensure_services();
        let players = d.find_child(d.dom.root_ref(), "Players").unwrap();
        let me = d.dom.insert(players, InstanceBuilder::new("Player").with_name("Me").with_property("UserId", 7i64));
        d.dom.get_by_ref_mut(players).unwrap().properties.insert(ustr("LocalPlayer"), Variant::Ref(me));
        let mut w = World::new(d, RunMode::Play);
        w.side = Side::Client;
        rt.enter(w);
        rt.bind_globals().unwrap();
        let microphone = humming();
        use_microphone(&rt.lua, &microphone);
        rt.lua.load(lua).set_name("=t").exec().unwrap();
        (rt, microphone)
    }

    fn run(rt: &Runtime, seconds: f64) {
        let start = Instant::now();
        while start.elapsed().as_secs_f64() < seconds {
            rt.step(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    const WIRED: &str = r#"
        me = game:GetService("Players").LocalPlayer
        input = Instance.new("AudioDeviceInput")
        input.Player = me
        input.Parent = me
        meter = Instance.new("AudioAnalyzer")
        meter.Parent = me
        wire = Instance.new("Wire")
        wire.SourceInstance, wire.TargetInstance, wire.Parent = input, meter, me
        function level() return math.floor(meter.RmsLevel * 100 + 0.5) / 100 end
    "#;

    #[test]
    fn the_microphone_plays_into_the_graph() {
        let (rt, microphone) = client(WIRED);
        let check = |code: &str| rt.lua.load(code).exec().unwrap_or_else(|e| panic!("{code}: {e}"));
        run(&rt, 0.5);
        check("assert(input.Active and level() == 0.25, level())");
        check("input.Volume = 2");
        run(&rt, 0.15);
        check("assert(level() == 0.5, level())");
        // Not on the access list: not even the speaker hears it.
        check("input.AccessType = Enum.AccessModifierType.Allow");
        run(&rt, 0.15);
        check("assert(level() == 0, level())");
        check("input:SetUserIdAccessList({ 7, 'x', 8.6, 7 })");
        check("local l = input:GetUserIdAccessList() assert(#l == 2 and l[1] == 7 and l[2] == 9)");
        run(&rt, 0.15);
        check("assert(level() == 0.5, level())");
        // Muted: closed, not just silent.
        check("input.Muted = true");
        run(&rt, 0.15);
        assert!(!microphone.status().is_open);
        check("assert(not input.Active and level() == 0)");
    }

    /// Without UseAudioApi: no instances, the other player heard from where
    /// its character is.
    #[test]
    fn the_hidden_default_voice_comes_from_the_character() {
        let (rt, microphone) = client(
            r#"
            local other = Instance.new("Model")
            head = Instance.new("Part")
            head.Name = "Head"
            head.Anchored = true
            head.Parent = other
            other.Parent = workspace
            workspace.CurrentCamera.CFrame = CFrame.identity
            function put(x) head.CFrame = CFrame.new(x, 0, 0) end
        "#,
        );
        let other = {
            let mut w = world(&rt.lua).unwrap();
            let d = w.dm();
            let players = d.find_child(d.dom.root_ref(), "Players").unwrap();
            let head = d.find_named(d.workspace().unwrap(), "Model").unwrap();
            d.dom.insert(players, InstanceBuilder::new("Player").with_name("Other").with_property("Character", head))
        };
        // There is somebody to speak to now.
        run(&rt, 0.4);
        assert!(microphone.status().is_open);
        let mut encoder = crate::opus::Encoder::new();
        let mut seq = 0;
        let mut heard = |x: f32| {
            rt.lua.load(format!("put({x})")).exec().unwrap();
            let mut level = (0.0f32, 0.0f32);
            for _ in 0..12 {
                let frame = std::array::from_fn(|i| (i as f32 * 0.0524).sin() * 0.5);
                let opus = encoder.encode(&frame).unwrap().to_vec();
                receive(&rt.lua, other, Packet { seq, opus });
                seq += 1;
                voice(&rt.lua).unwrap().blocks.clear();
                let mut stereo = [0.0; crate::opus::FRAME * 2];
                mix_default(&rt.lua, 0, &mut stereo).unwrap();
                level = stereo.as_chunks::<2>().0.iter().fold((0.0, 0.0), |m, s| (m.0.max(s[0].abs()), m.1.max(s[1].abs())));
            }
            level
        };
        let (left, right) = heard(6.0);
        assert!(right > 0.2 && right > left, "to the right: {left} {right}");
        let (_, far) = heard(43.5);
        assert!((0.15..0.35).contains(&(far / right)), "half way a quarter: {far} of {right}");
        assert_eq!(heard(90.0), (0.0, 0.0));
    }

    #[test]
    fn a_voice_nobody_hears_leaves_the_microphone_closed() {
        // Alone, and only wired to the player's own character.
        let (rt, microphone) = client(
            r#"
            local me = game:GetService("Players").LocalPlayer
            local input = Instance.new("AudioDeviceInput")
            input.Player = me
            input.Parent = me
            local character = Instance.new("Model")
            character.Parent = workspace
            me.Character = character
            local emitter = Instance.new("AudioEmitter")
            emitter.Parent = character
            local wire = Instance.new("Wire")
            wire.SourceInstance, wire.TargetInstance, wire.Parent = input, emitter, emitter
        "#,
        );
        run(&rt, 0.4);
        assert!(!microphone.status().is_wanted && !microphone.status().is_open);
    }
}
