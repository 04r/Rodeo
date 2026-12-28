//! The graph rendered to samples: what the AudioDeviceOutputs play.
use std::cell::RefCell;

use super::*;
use crate::runtime::{RunMode, Runtime, Side, World};

thread_local! {
    static HEARD: RefCell<Buf> = const { RefCell::new(Vec::new()) };
}

/// `render`'s sum for the speakers, before it goes to the device.
pub(super) fn hear(block: &Buf) {
    HEARD.with_borrow_mut(|h| {
        h.resize_with(block.len(), Vec::new);
        for (all, c) in h.iter_mut().zip(block) {
            all.extend_from_slice(c);
        }
    });
}

/// 800 frames a step.
const DT: f64 = 1.0 / 60.0;

const SETUP: &str = r#"
    function node(class, props, parent)
        local n = Instance.new(class)
        for k, v in props or {} do n[k] = v end
        n.Parent = parent or workspace
        return n
    end
    function wire(a, b, pin)
        local w = Instance.new("Wire")
        w.SourceInstance, w.TargetInstance = a, b
        if pin then w.TargetName = pin end
        w.Parent = b
        return w
    end
    function at(x, y, z)
        return node("Part", { Anchored = true, CFrame = CFrame.new(x, y, z) })
    end
"#;

fn session(mode: RunMode, side: Side, code: &str) -> Runtime {
    HEARD.take();
    let rt = Runtime::new().unwrap();
    let mut w = World::new(Document::new_place(), mode);
    w.side = side;
    rt.enter(w);
    rt.bind_globals().unwrap();
    run(&rt, SETUP);
    run(&rt, code);
    rt
}

fn client(code: &str) -> Runtime {
    session(RunMode::Play, Side::Client, code)
}

fn run(rt: &Runtime, code: &str) {
    rt.lua.load(code).set_name("=t").exec().unwrap();
}

/// What `frames` steps play.
fn listen(rt: &Runtime, frames: usize) -> Buf {
    HEARD.take();
    for _ in 0..frames {
        rt.step(DT);
    }
    HEARD.take()
}

fn rms(c: &[f32]) -> f32 {
    (c.iter().map(|s| s * s).sum::<f32>() / c.len().max(1) as f32).sqrt()
}

/// PositionInstance moves an emitter and a listener for the volume and the
/// angle curve too, not only for the panning, also when the parent has no
/// position. GetAudibilityFor keeps reading the parents, as measured.
#[test]
fn position_instance_places_emitters_and_listeners() {
    tests_store_tone("rbxassetid://9900014001", 5.0);
    let rt = client(
        r#"
        here, near, far = at(0, 0, 0), at(0, 0, -8), at(0, 0, -80)
        ear = node("AudioListener", {}, here)
        out = node("AudioDeviceOutput")
        wire(ear, out)
        em = node("AudioEmitter", {}, node("Folder"))
        p = node("AudioPlayer", { Asset = "rbxassetid://9900014001", Looping = true })
        wire(p, em)
        p:Play()
        "#,
    );
    let mut loud = |code: &str| {
        run(&rt, code);
        listen(&rt, 3);
        listen(&rt, 3).first().map_or(0.0, |c| rms(c))
    };
    assert_eq!(loud(""), 0.0, "a Folder has no position");
    let near = loud("em.PositionType = Enum.EmitterPositionType.Instance em.PositionInstance = near");
    let far = loud("em.PositionInstance = far");
    assert!(near > 0.05 && (near / far - 10.0).abs() < 0.3, "8 studs {near}, 80 studs {far}");
    // The listener goes to where the emitter was near.
    let moved = loud("ear.PositionType = Enum.ListenerPositionType.Instance ear.PositionInstance = at(0, 0, -72)");
    assert!((moved / near - 1.0).abs() < 0.02, "{moved} {near}");
    // Turned away, with a curve that only hears ahead.
    let behind = loud("far.CFrame = CFrame.new(0, 0, -80) em:SetAngleAttenuation({ [0] = 1, [90] = 0 })");
    assert!(behind < 1e-4, "{behind}");
    let ahead = loud("far.CFrame = CFrame.new(0, 0, -80) * CFrame.Angles(0, math.pi, 0)");
    assert!((ahead / near - 1.0).abs() < 0.02, "{ahead} {near}");
}

/// A sound shorter than DelayTime still gets every echo, and once the delay
/// line is empty the effect ends.
#[test]
fn echoes_of_a_short_sound_play_out() {
    tests_store_tone("rbxassetid://9900014002", 0.05);
    let rt = client(
        r#"
        out = node("AudioDeviceOutput")
        echo = node("AudioEcho", { DelayTime = 0.3, Feedback = 0.1 })
        p = node("AudioPlayer", { Asset = "rbxassetid://9900014002" })
        wire(p, echo)
        wire(echo, out)
        p:Play()
        "#,
    );
    // Until the first block, then 1.5 s from it.
    let mut heard = Vec::new();
    for _ in 0..100 {
        heard.extend(listen(&rt, 1).into_iter().next().unwrap_or_default());
    }
    let from = heard.iter().position(|s| s.abs() > 0.01).unwrap();
    let burst = |secs: f64| rms(&heard[from + (secs * 48000.0) as usize..][..2000]);
    let dry = burst(0.0);
    assert!(dry > 0.2);
    assert!(burst(0.15) < 1e-6, "a gap before the echo");
    assert!((burst(0.3) / dry - 1.0).abs() < 0.05, "the first echo at full level");
    assert!((burst(0.6) / dry - 0.1).abs() < 0.02, "the second fed back");
    // 0.1^6 of it is silence: nothing runs after 2.1 s.
    listen(&rt, 60);
    assert!(listen(&rt, 1).is_empty(), "the tail has ended");
    let m = media(&rt.lua).unwrap();
    assert!(m.fx_tail.is_empty() && m.fx.is_empty(), "an idle echo keeps no delay line");
}

/// A synthesizer up high hears more wind than one on the ground, and one
/// without a position GlobalWind itself.
#[test]
fn a_wind_synthesizer_is_where_its_position_says() {
    let rt = client(
        r#"
        workspace.GlobalWind = Vector3.new(20, 0, 0)
        out = node("AudioDeviceOutput")
        wind = node("AudioWindSynthesizer", { Enabled = true, Volume = 1 }, node("Folder"))
        wire(wind, out)
        "#,
    );
    let mut loud = |code: &str| {
        run(&rt, code);
        listen(&rt, 5);
        rms(&listen(&rt, 30)[0])
    };
    let plain = loud("");
    let ground = loud("wind.PositionType = Enum.AudioPositionType.Instance wind.PositionInstance = at(0, 5, 0)");
    let high = loud("wind.PositionInstance = at(0, 500, 0)");
    assert!((ground / plain - 1.0).abs() < 0.3, "{ground} {plain}");
    assert!(high > ground * 1.8, "{high} {ground}");
}

/// A surround device gets the graph's own channels, a stereo one the fold.
#[test]
fn a_surround_device_plays_every_channel() {
    let rt = client(
        r#"
        out = node("AudioDeviceOutput")
        writer = node("AudioStreamWriter")
        mixer = node("AudioChannelMixer", { Layout = Enum.AudioChannelLayout.Surround_5_1 })
        wire(writer, mixer, "SurroundLeft")
        wire(mixer, out)
        b = buffer.create(256 * 4)
        for i = 0, 255 do buffer.writef32(b, i * 4, 0.5) end
        "#,
    );
    let mut levels = |channels| {
        crate::audio::TEST_CHANNELS.set(channels);
        run(&rt, "writer:Write({ b })");
        let heard = listen(&rt, 1);
        crate::audio::TEST_CHANNELS.set(None);
        heard.iter().map(|c| c[100]).collect::<Vec<f32>>()
    };
    assert_eq!(levels(Some(6)), [0.0, 0.0, 0.0, 0.0, 0.5, 0.0]);
    assert_eq!(levels(None), [0.5, 0.0]);
}

/// In Edit mode a plugin's graph sounds, and the place's own audio doesn't,
/// not even when the plugin's wakes the graph up.
#[test]
fn edit_mode_plays_what_plugins_made() {
    use rbx_dom_weak::InstanceBuilder;
    tests_store_tone("rbxassetid://9900014004", 5.0);
    HEARD.take();
    let rt = Runtime::new().unwrap();
    let mut doc = Document::new_place();
    let ws = doc.workspace().unwrap();
    let mut add = |class: &str, props: Vec<(&str, Variant)>| {
        let b = props.into_iter().fold(InstanceBuilder::new(class), |b, (k, v)| b.with_property(k, v));
        doc.dom.insert(ws, b)
    };
    let asset = || Variant::String("rbxassetid://9900014004".into());
    let theirs = add("AudioPlayer", vec![("Asset", asset()), ("AutoPlay", Variant::Bool(true))]);
    let wind = add("AudioWindSynthesizer", vec![("Enabled", Variant::Bool(true))]);
    let out = add("AudioDeviceOutput", vec![]);
    for from in [theirs, wind] {
        add("Wire", vec![("SourceInstance", Variant::Ref(from)), ("TargetInstance", Variant::Ref(out))]);
    }
    let mut w = World::new(doc, RunMode::Edit);
    w.side = Side::Server;
    rt.enter(w);
    rt.bind_globals().unwrap();
    run(&rt, SETUP);
    run(&rt, "workspace.GlobalWind = Vector3.new(40, 0, 0)");
    let loud = |code: &str| {
        run(&rt, code);
        listen(&rt, 20);
        listen(&rt, 3).first().map_or(0.0, |c| rms(c))
    };
    assert_eq!(loud("assert(workspace.AudioPlayer.IsReady ~= nil)"), 0.0, "read by a plugin");
    let make = r#"
        mine = node("AudioPlayer", { Asset = "rbxassetid://9900014004", Name = "Mine" })
        speakers = node("AudioDeviceOutput")
        fader = node("AudioFader", { Volume = 0.5 })
        wire(mine, fader)
        wire(fader, speakers)
    "#;
    assert_eq!(loud(make), 0.0, "made, not played");
    let on = loud("mine:Play()");
    // (0.5 tone, 0.5 fader, mono to stereo)
    assert!((on - 0.5 * 0.5 * 0.5).abs() < 0.01, "only the plugin's: {on}");
    assert_eq!(loud("mine:Destroy() speakers:Destroy() fader:Destroy()"), 0.0);
}

/// A Clone of a playing AudioPlayer, alone or inside of something, is silent
/// until it is played.
#[test]
fn a_clone_of_a_playing_player_is_silent() {
    tests_store_tone("rbxassetid://9900014006", 5.0);
    let rt = client(
        r#"
        out = node("AudioDeviceOutput")
        box = node("Folder")
        p = node("AudioPlayer", { Asset = "rbxassetid://9900014006", Looping = true }, box)
        p:Play()
        "#,
    );
    listen(&rt, 2);
    run(&rt, "copies = { p:Clone(), box:Clone() } p:Stop() for _, c in copies do c.Parent = workspace end");
    run(&rt, "for _, c in { copies[1], copies[2].AudioPlayer } do assert(not c.IsPlaying) wire(c, out) end");
    assert_eq!(listen(&rt, 3).first().map_or(0.0, |c| rms(c)), 0.0);
}
