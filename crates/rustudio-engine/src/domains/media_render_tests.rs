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
