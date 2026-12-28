//! Acoustic simulation of AudioEmitters heard by AudioListeners: walls muffle
//! (occlusion), sound comes around their edges (diffraction), and the
//! listener's surroundings echo (reverb).
//!
//! It runs for an emitter and a listener that both have
//! AcousticSimulationEnabled (new ones have), while
//! SoundService.AcousticSimulationEnabled is on (it is off in a new place).
//! OcclusionEnabled, DiffractionEnabled and ReverbEnabled
//! (Enum.SimulationMode) turn one part on or off on either of them; Default
//! asks SoundService's property of that name. SimulationFidelity None,
//! the deprecated spelling, is off too. Parts take part by AudioCanCollide
//! and their material's AcousticAbsorption.
//!
//! The rays are cast on the game thread, at most ACOUSTIC_RAYS_PER_FRAME a
//! frame, the longest waiting first, and what they find is approached
//! smoothly while rendering. With the simulation off nothing is cast and
//! `render_listener` renders exactly as without it.
//!
//! Roblox documents the switches, not the model. Walls muffle by their mass
//! and the way around one costs little and no treble, as measured in Studio
//! 0.751; mech.rs has the numbers and what wasn't measured. The reverb is an
//! estimate.
use glam::Vec3;

use rustudio_core::mech;

use super::*;

/// Above this pitch a lowpass changes nothing worth hearing.
const OPEN_HZ: f32 = 20000.0;

/// How an emitter reaches a listener, beyond distance and direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Path {
    pub gain: f32,
    /// The lowpass on it.
    pub hz: f32,
    /// Where it seems to come from: the emitter, or an edge it bends around.
    pub from: Vec3,
    /// How much of the emitter the listener's reverb gets.
    pub send: f32,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Parts {
    occlusion: bool,
    diffraction: bool,
    reverb: bool,
}

struct Pair {
    parts: Parts,
    ends: [Vec3; 2],
    traced_at: f64,
    /// Which side of an obstacle is searched next.
    side: usize,
    /// The side the best way around found so far is on.
    detour: Option<usize>,
    goal: Path,
    now: Path,
    low: f32,
}

/// What a listener's surroundings do to sound.
struct Room {
    at: Vec3,
    traced_at: f64,
    /// By direction: (distance, absorption) of the wall there, None for air.
    walls: [Option<(f32, f32)>; mech::ACOUSTIC_ROOM_RAYS],
    next: usize,
    measured: usize,
    decay: f32,
    wet: f32,
    fx: dsp::Reverb,
}

#[derive(Default)]
pub(super) struct Acoustics {
    pairs: rustc_hash::FxHashMap<(Ref, Ref), Pair>,
    rooms: rustc_hash::FxHashMap<Ref, Room>,
}

impl Acoustics {
    pub fn path(&self, em: Ref, li: Ref) -> Option<Path> {
        self.pairs.get(&(em, li)).map(|p| p.now)
    }

    #[cfg(test)]
    pub fn is_all_traced(&self) -> bool {
        self.pairs.len() > 60 && self.pairs.values().all(|p| p.traced_at.is_finite())
    }

    /// The path's lowpass over a block, from the pitch it ended the last
    /// one at.
    pub fn muffle(&mut self, em: Ref, li: Ref, block: &mut [f32]) {
        let Some(p) = self.pairs.get_mut(&(em, li)) else { return };
        let k = if p.now.hz >= OPEN_HZ { 1.0 } else { 1.0 - (-std::f32::consts::TAU * p.now.hz / dsp::RATE).exp() };
        for s in block {
            p.low += k * (*s - p.low);
            *s = p.low;
        }
    }

    /// The reverb of `li`'s surroundings for what its emitters `sent` (none
    /// now: what still rings), added to `out`.
    pub fn echo(&mut self, li: Ref, sent: Option<Vec<f32>>, out: &mut Option<Buf>, n: usize) {
        let Some(room) = self.rooms.get_mut(&li) else { return };
        if sent.is_none() && !room.fx.is_ringing() {
            return;
        }
        let mono = sent.unwrap_or_else(|| vec![0.0; n]);
        let mut wet = vec![mono.clone(), mono];
        room.fx.process(&RoomParams { decay: room.decay }, &mut wet);
        let out = out.get_or_insert_with(|| dsp::silence(2, n));
        for (o, w) in out.iter_mut().zip(&wet) {
            for (o, w) in o.iter_mut().zip(w) {
                *o += w * room.wet;
            }
        }
    }
}

/// AudioReverb's parameters for a measured room: wet only.
struct RoomParams {
    decay: f32,
}

impl dsp::Params for RoomParams {
    fn f(&self, k: &str) -> f32 {
        match k {
            "DecayTime" => self.decay,
            "DryLevel" => -200.0,
            "WetLevel" => 0.0,
            _ => default_f("AudioReverb", k),
        }
    }
    fn b(&self, _: &str) -> bool {
        false
    }
    fn range(&self, _: &str) -> (f32, f32) {
        (0.0, 0.0)
    }
    fn e(&self, _: &str) -> u32 {
        0
    }
}

fn is_on(d: &Document, r: Ref) -> bool {
    pb(d, r, "AcousticSimulationEnabled", true) && pe(d, r, "SimulationFidelity", 1) == 1
}

/// Which parts run between `em` and `li`, `defaults` being SoundService's.
fn parts(d: &Document, defaults: Parts, em: Ref, li: Ref) -> Parts {
    let part = |k: &str, default: bool| {
        [em, li].into_iter().all(|r| match pe(d, r, k, 0) {
            1 => true,
            2 => false,
            _ => default,
        })
    };
    Parts {
        occlusion: part("OcclusionEnabled", defaults.occlusion),
        diffraction: part("DiffractionEnabled", defaults.diffraction),
        reverb: part("ReverbEnabled", defaults.reverb),
    }
}

/// The instance whose own parts don't stand between it and its sound: the
/// model `r` is in (a character), else its part.
fn body(d: &Document, r: Ref) -> Ref {
    let mut cur = r;
    let mut part = Ref::none();
    while let Some(i) = d.dom.get_by_ref(cur) {
        match i.class.as_str() {
            "Workspace" | "DataModel" => break,
            "Model" => return cur,
            c if part.is_none() && rustudio_core::doc::is_a(c, "BasePart") => part = cur,
            _ => {}
        }
        cur = i.parent();
    }
    part
}

/// A ray left to cast this frame, or none.
struct Rays<'a> {
    lua: &'a Lua,
    left: usize,
}

impl Rays<'_> {
    fn cast(&mut self, from: Vec3, to: Vec3, skip: &[Ref]) -> mlua::Result<Option<(Ref, Vec3, f32)>> {
        self.left = self.left.saturating_sub(1);
        ext::sound_ray(self.lua, from, to - from, skip)
    }

    /// Whether `by` is in sight of both `a` and `b`, with a hand's width
    /// around it: a point on a wall's face is not.
    fn passes_by(&mut self, a: Vec3, by: Vec3, b: Vec3, skip: &[Ref]) -> mlua::Result<bool> {
        let past = |from: Vec3| by + (by - from).normalize_or_zero() * 0.2;
        Ok(self.cast(a, past(a), skip)?.is_none() && self.cast(b, past(b), skip)?.is_none())
    }

    fn absorbs(&self, r: Ref) -> mlua::Result<f32> {
        Ok(rustudio_physics::physics::phys_props(world(self.lua)?.d(), r).acoustic_absorption.clamp(0.0, 1.0))
    }

    /// The mass (density times studs) of the walls straight between `from` and
    /// `to`, and where the first one starts.
    fn through(&mut self, from: Vec3, to: Vec3, skip: &[Ref]) -> mlua::Result<(f32, Option<Vec3>)> {
        let step = (to - from).normalize_or_zero() * 0.01;
        let (mut at, mut mass, mut first) = (from, 0.0, None);
        for _ in 0..mech::ACOUSTIC_WALLS {
            let Some((wall, hit, _)) = self.cast(at, to, skip)? else { break };
            first = first.or(Some(hit));
            // (from inside, a ray leaves a part without meeting it)
            at = hit + step;
            // Its other face is met on the way back, from the ears or from
            // where the same part is entered again.
            let end = self.cast_at(at, to, wall)?.map_or(to, |again| again - step);
            let out = self.cast_at(end, hit, wall)?.unwrap_or(end);
            let density = rustudio_physics::physics::phys_props(world(self.lua)?.d(), wall).density;
            mass += density * hit.distance(out);
        }
        Ok((mass, first))
    }

    fn cast_at(&mut self, from: Vec3, to: Vec3, wall: Ref) -> mlua::Result<Option<Vec3>> {
        self.left = self.left.saturating_sub(1);
        Ok(ext::sound_ray_at(self.lua, from, to - from, wall)?.map(|(_, at, _)| at))
    }
}

/// Rays one pair needs at most: three for each wall, and two sides of the
/// first one searched for a way around.
const PAIR_RAYS: usize = 3 * mech::ACOUSTIC_WALLS + 2 * 2 * (mech::ACOUSTIC_DETOUR_RADII.len() + mech::ACOUSTIC_DETOUR_HALVINGS);

/// Traces what is due and moves every path a frame on. `dt`: the frame.
pub(super) fn step(lua: &Lua, lists: &NodeLists, dt: f64) -> mlua::Result<()> {
    let wanted = wanted(lua, lists)?;
    if wanted.is_empty() {
        let mut m = media(lua)?;
        if !m.acoustics.pairs.is_empty() || !m.acoustics.rooms.is_empty() {
            m.acoustics = Acoustics::default();
        }
        return Ok(());
    }
    let mut a = std::mem::take(&mut media(lua)?.acoustics);
    let done = trace(lua, &mut a, &wanted);
    let k = 1.0 - (-dt as f32 / mech::ACOUSTIC_SETTLE_SECS).exp();
    for p in a.pairs.values_mut() {
        p.now.gain += (p.goal.gain - p.now.gain) * k;
        p.now.send += (p.goal.send - p.now.send) * k;
        p.now.from += (p.goal.from - p.now.from) * k;
        // (pitch is heard by ratio)
        p.now.hz *= (p.goal.hz / p.now.hz).powf(k);
    }
    media(lua)?.acoustics = a;
    done
}

/// (emitter, its position, its body), (the same of a listener), and what
/// runs between them.
type Wanted = ((Ref, Vec3, Ref), (Ref, Vec3, Ref), Parts);

/// The pairs that are simulated and close enough to be heard.
fn wanted(lua: &Lua, lists: &NodeLists) -> mlua::Result<Vec<Wanted>> {
    let defaults = {
        let w = world(lua)?;
        let d = w.d();
        let listens = lists.listeners.iter().any(|&li| is_on(d, li)) && lists.emitters.iter().any(|&em| is_on(d, em));
        if !listens {
            return Ok(Vec::new());
        }
        let Some(ss) = d.find_child(d.dom.root_ref(), "SoundService") else { return Ok(Vec::new()) };
        if !pb(d, ss, "AcousticSimulationEnabled", false) {
            return Ok(Vec::new());
        }
        Parts {
            occlusion: pb(d, ss, "OcclusionEnabled", true),
            diffraction: pb(d, ss, "DiffractionEnabled", true),
            reverb: pb(d, ss, "ReverbEnabled", true),
        }
    };
    let mut out = Vec::new();
    let place = |r: Ref| -> mlua::Result<Option<(Xform, Ref)>> {
        if !is_on(world(lua)?.d(), r) {
            return Ok(None);
        }
        let Some(f) = node_frame(lua, r, false)? else { return Ok(None) };
        let w = world(lua)?;
        let at = pref(w.d(), r, "PositionInstance").filter(|_| pe(w.d(), r, "PositionType", 0) == 1).unwrap_or(r);
        Ok(Some((f, body(w.d(), at))))
    };
    for &li in &lists.listeners {
        let Some((fl, ears)) = place(li)? else { continue };
        for &em in &lists.emitters {
            let Some((fe, source)) = place(em)? else { continue };
            let w = world(lua)?;
            let p = parts(w.d(), defaults, em, li);
            if p != Parts::default() && gain_between(w.d(), (em, &fe), (li, &fl)) > 1e-4 {
                out.push(((em, fe.pos, source), (li, fl.pos, ears), p));
            }
        }
    }
    Ok(out)
}

fn trace(lua: &Lua, a: &mut Acoustics, wanted: &[Wanted]) -> mlua::Result<()> {
    let now = world(lua)?.time;
    let live: rustc_hash::FxHashSet<(Ref, Ref)> = wanted.iter().map(|((e, ..), (l, ..), _)| (*e, *l)).collect();
    a.pairs.retain(|k, _| live.contains(k));
    a.rooms.retain(|l, _| wanted.iter().any(|(_, (li, ..), p)| li == l && p.reverb));
    let mut rays = Rays { lua, left: mech::ACOUSTIC_RAYS_PER_FRAME };
    // Rooms first: a few directions of each a frame.
    for (_, (li, ears, own), p) in wanted {
        if p.reverb && rays.left > mech::ACOUSTIC_RAYS_PER_FRAME / 2 {
            let room = a.rooms.entry(*li).or_insert_with(|| Room::new(*ears));
            if room.traced_at < now {
                room.traced_at = now;
                room.look(&mut rays, *ears, *own)?;
            }
        }
    }
    let mut due: Vec<&Wanted> = wanted.iter().collect();
    let age = |a: &Acoustics, w: &Wanted| a.pairs.get(&(w.0 .0, w.1 .0)).map_or(f64::INFINITY, |p| now - p.traced_at);
    due.retain(|w| age(a, w) >= mech::ACOUSTIC_REFRESH_SECS || a.pairs.get(&(w.0 .0, w.1 .0)).is_some_and(|p| p.parts != w.2));
    due.sort_by(|x, y| age(a, y).total_cmp(&age(a, x)));
    for ((em, source, body_e), (li, ears, body_l), parts) in due {
        let open = Path { gain: 1.0, hz: OPEN_HZ, from: *source, send: 0.0 };
        let is_new = !a.pairs.contains_key(&(*em, *li));
        let pair = a.pairs.entry((*em, *li)).or_insert_with(|| Pair {
            parts: *parts,
            ends: [*source, *ears],
            traced_at: f64::NEG_INFINITY,
            side: 0,
            detour: None,
            goal: open,
            now: open,
            low: 0.0,
        });
        if rays.left < PAIR_RAYS {
            // (heard as in the open until its turn comes)
            continue;
        }
        pair.parts = *parts;
        pair.traced_at = now;
        pair.ends = [*source, *ears];
        pair.look(&mut rays, &[*body_e, *body_l])?;
        if is_new || pair.now == open {
            pair.now = pair.goal;
        }
    }
    Ok(())
}

impl Pair {
    fn look(&mut self, rays: &mut Rays, skip: &[Ref]) -> mlua::Result<()> {
        let [source, ears] = self.ends;
        let (mut gain, mut hz, mut from) = (1.0, OPEN_HZ, source);
        let len = source.distance(ears);
        let mut wall = None;
        if self.parts.occlusion && len > 0.5 {
            let mass;
            (mass, wall) = rays.through(source, ears, skip)?;
            hz = (mech::ACOUSTIC_MUFFLE_HZ * mass.powf(-mech::ACOUSTIC_MUFFLE_POWER)).clamp(mech::ACOUSTIC_MUFFLE_MIN_HZ, OPEN_HZ);
        }
        match wall {
            Some(at) if self.parts.diffraction => {
                if let Some(edge) = self.way_around(rays, at, skip)? {
                    let longer = source.distance(edge) + edge.distance(ears) - len;
                    let bent = dsp::db(-mech::ACOUSTIC_DETOUR_LOSS_DB * longer / (longer + 1.0));
                    let straight = (1.0 + (mech::ACOUSTIC_JUDGE_HZ / hz).powi(2)).sqrt().recip();
                    if bent > straight {
                        (gain, hz, from) = (bent, OPEN_HZ, edge);
                    }
                }
            }
            _ => self.detour = None,
        }
        self.goal = Path { gain, hz, from, send: if self.parts.reverb { gain.sqrt() } else { 0.0 } };
        Ok(())
    }

    /// The shortest way found so far from the source to the ears past the
    /// wall at `at`: on the side known, or on the next one if that is shorter.
    fn way_around(&mut self, rays: &mut Rays, at: Vec3, skip: &[Ref]) -> mlua::Result<Option<Vec3>> {
        let [source, ears] = self.ends;
        let known = match self.detour {
            Some(side) => self.edge(rays, at, side, skip)?,
            None => None,
        };
        let next = self.side;
        self.side = (next + 1) % 8;
        if known.is_some() && self.detour == Some(next) {
            return Ok(known);
        }
        let other = self.edge(rays, at, next, skip)?;
        let length = |p: Vec3| source.distance(p) + p.distance(ears);
        Ok(match (known, other) {
            (Some(k), Some(o)) if length(o) > length(k) - 0.1 => Some(k),
            (k, None) => {
                self.detour = self.detour.filter(|_| k.is_some());
                k
            }
            (_, o) => {
                self.detour = Some(next);
                o
            }
        })
    }

    /// The wall's edge from `at` towards `side`: to one side, up, to the
    /// other, down, then the ways between them.
    fn edge(&self, rays: &mut Rays, at: Vec3, side: usize, skip: &[Ref]) -> mlua::Result<Option<Vec3>> {
        let [source, ears] = self.ends;
        let ahead = (ears - source).normalize_or_zero();
        let across = ahead.cross(Vec3::Y).normalize_or(Vec3::X);
        let turn = (side % 4) as f32 * std::f32::consts::FRAC_PI_2 + (side / 4) as f32 * std::f32::consts::FRAC_PI_4;
        let way = across * turn.cos() + across.cross(ahead) * turn.sin();
        let mut behind = at;
        for r in mech::ACOUSTIC_DETOUR_RADII {
            let mut past = at + way * r;
            if !rays.passes_by(source, past, ears, skip)? {
                behind = past;
                continue;
            }
            for _ in 0..mech::ACOUSTIC_DETOUR_HALVINGS {
                let mid = (behind + past) * 0.5;
                if rays.passes_by(source, mid, ears, skip)? {
                    past = mid;
                } else {
                    behind = mid;
                }
            }
            return Ok(Some(past));
        }
        Ok(None)
    }
}

impl Room {
    fn new(at: Vec3) -> Self {
        Room {
            at,
            traced_at: f64::NEG_INFINITY,
            walls: [None; mech::ACOUSTIC_ROOM_RAYS],
            next: 0,
            measured: 0,
            decay: mech::ACOUSTIC_ROOM_DECAY[0],
            wet: 0.0,
            fx: dsp::Reverb::new(),
        }
    }

    /// Measures the next eight directions and what the room is by now.
    fn look(&mut self, rays: &mut Rays, ears: Vec3, own: Ref) -> mlua::Result<()> {
        self.at = ears;
        let count = mech::ACOUSTIC_ROOM_RAYS;
        for _ in 0..8 {
            // Directions spread evenly over the sphere (golden angle), taken
            // eleven apart so each eight look all around.
            let i = self.next * 11 % count;
            self.next = (self.next + 1) % count;
            self.measured = (self.measured + 1).min(count);
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / count as f32;
            let (s, c) = (i as f32 * 2.399_963).sin_cos();
            let way = Vec3::new(c, 0.0, s) * (1.0 - y * y).sqrt() + Vec3::Y * y;
            let hit = rays.cast(ears, ears + way * mech::ACOUSTIC_ROOM_REACH, &[own])?;
            self.walls[i] = match hit {
                Some((wall, _, far)) => Some((far, rays.absorbs(wall)?)),
                None => None,
            };
        }
        let (decay, wet) = room_of(&self.walls, self.measured);
        let k = 0.2;
        self.decay += (decay - self.decay) * k;
        self.wet += (wet - self.wet) * k;
        Ok(())
    }
}

/// (reverb time, wet gain) of surroundings, by Sabine: a room's reverb is as
/// long as its walls are far apart and as little as they, and the open air,
/// take. Few directions measured yet count little.
fn room_of(walls: &[Option<(f32, f32)>], measured: usize) -> (f32, f32) {
    let hits: Vec<(f32, f32)> = walls.iter().flatten().copied().collect();
    if hits.is_empty() {
        return (mech::ACOUSTIC_ROOM_DECAY[0], 0.0);
    }
    let n = hits.len() as f32;
    let closed = (n / measured.max(1) as f32).min(1.0);
    let far = hits.iter().map(|h| h.0).sum::<f32>() / n * 0.28;
    let soft = hits.iter().map(|h| h.1).sum::<f32>() / n;
    let taken = (1.0 - closed) + closed * soft.max(0.02);
    // (0.161 V / (S a), with V / S about a third of the mean distance)
    let decay = 0.161 * far / 3.0 / taken * 4.0;
    let wet = dsp::db(mech::ACOUSTIC_ROOM_WET_DB) * closed * closed * (1.0 - soft);
    (decay.clamp(mech::ACOUSTIC_ROOM_DECAY[0], mech::ACOUSTIC_ROOM_DECAY[1]), wet)
}
