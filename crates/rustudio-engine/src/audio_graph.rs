//! The output device of the Audio* graph (AudioDeviceOutput): a queue the
//! game fills once a frame and the device drains on its own clock.
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

use rodio::{ChannelCount, SampleRate, Source};
use rustudio_core::time::{Duration, Instant};

use crate::audio::{graph_fill, graph_peak, out_gain, GRAPH_LATENCY_MAX};
use crate::audio_dsp::{self as dsp, LimiterState};
use crate::audio_output;

/// AudioDeviceOutput's device: the Audio* graph's interleaved 48 kHz blocks
/// ([`graph_channels`] wide: stereo, or the surround layout the device has),
/// played on the default device (opened on first use, and again when it goes
/// away, by a thread of its own: audio_output.rs) or, with
/// RUSTUDIO_GRAPH_CAPTURE=path.wav, written to a float WAV by a thread that
/// pulls them in real time like a device (silent; for parity captures). Never opened with RUSTUDIO_NO_AUDIO and no capture.
/// Muted / master volume apply as for Sounds.
///
/// The graph runs on the device's clock, as Studio's mixer thread does: each
/// game frame asks [`graph_demand`] how much to render (the queue is kept
/// [`crate::audio::GRAPH_LATENCY`] ahead of the device), so slow or uneven frames neither
/// starve the device (dropouts and clicks every period) nor slow the sound
/// down. Time the device played as silence while the game stalled is
/// rendered and dropped, so a sound resumes where Studio's would be.
struct GraphDevice {
    q: Mutex<std::collections::VecDeque<f32>>,
    /// Frames the device took from an empty queue since the last demand.
    starved: AtomicU64,
    /// The game has fed the queue since it opened (startup silence isn't a stall).
    fed: AtomicBool,
    /// True once the output device (or capture thread) is actively draining `q`.
    ready: AtomicBool,
    /// Channels in a frame of `q`: the device's when it has a layout of the
    /// graph's, else 2.
    channels: AtomicUsize,
    /// (last demand, recent peak frame time).
    last: Mutex<(Option<Instant>, f64)>,
}

fn graph_device() -> Option<&'static Arc<GraphDevice>> {
    static DEV: OnceLock<Option<Arc<GraphDevice>>> = OnceLock::new();
    DEV.get_or_init(|| {
        let capture = std::env::var_os("RUSTUDIO_GRAPH_CAPTURE").filter(|v| !v.is_empty());
        let off = std::env::var_os("RUSTUDIO_NO_AUDIO").is_some_and(|v| !v.is_empty() && v != "0");
        // Unit tests never open the speakers.
        if (off || cfg!(test)) && capture.is_none() {
            return None;
        }
        let dev = Arc::new(GraphDevice {
            q: Mutex::new(std::collections::VecDeque::new()),
            starved: AtomicU64::new(0),
            fed: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            channels: AtomicUsize::new(2),
            last: Mutex::new((None, 0.0)),
        });
        let ok = match capture {
            Some(path) => {
                let src = GraphSource::new(dev.clone(), false);
                let (tx, rx) = mpsc::channel::<()>();
                // The sender lives as long as the process: the capture runs until exit
                // and the WAV header is rewritten every second.
                std::mem::forget(tx);
                dev.ready.store(true, Ordering::Release);
                std::thread::Builder::new()
                    .name("rustudio-graph-capture".into())
                    .spawn(move || {
                        if let Err(e) = crate::audio_capture::run(path.into(), src, rx) {
                            eprintln!("graph capture: {e}");
                        }
                    })
                    .is_ok()
            }
            None => {
                let device = dev.clone();
                std::thread::Builder::new()
                    .name("rustudio-graph-audio".into())
                    .spawn(move || {
                        // The sender lives as long as this thread: the process.
                        let (_hold, stop) = mpsc::channel::<()>();
                        audio_output::keep_open(audio_output::SystemDevices, &stop, Default::default(), |s| match s {
                            Ok(sink) => {
                                let has = sink.config().channel_count().get() as usize;
                                device.channels.store(if device_order(has).is_some() { has } else { 2 }, Ordering::Relaxed);
                                sink.mixer().add(GraphSource::new(device.clone(), true));
                                device.ready.store(true, Ordering::Release);
                            }
                            Err(why) => {
                                eprintln!("rustudio: {why}; the Audio* graph is silent until there is one");
                                device.close();
                            }
                        });
                    })
                    .is_ok()
            }
        };
        ok.then_some(dev)
    })
    .as_ref()
}

/// How many channels a frame of [`graph_output`] has: Left, Right and so on in
/// the order of the AudioChannelLayout with that many.
pub fn graph_channels() -> usize {
    #[cfg(test)]
    if let Some(n) = TEST_CHANNELS.get() {
        return n;
    }
    graph_device().filter(|d| d.ready.load(Ordering::Acquire)).map_or(2, |d| d.channels.load(Ordering::Relaxed))
}

#[cfg(test)]
thread_local! {
    /// The device's channels, for the graph's tests.
    pub(crate) static TEST_CHANNELS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Where each speaker of a device with `n` channels is in the graph's layout
/// with that many (media_dsp.rs `layout_of`), None when the graph has none.
/// ALSA puts the rear pair before the centre and the subwoofer, the others
/// follow the WAVE order (rears before the sides).
fn device_order(n: usize) -> Option<&'static [usize]> {
    const ALSA: bool = cfg!(any(target_os = "linux", target_os = "freebsd"));
    Some(match n {
        2 => &[0, 1],
        4 => &[0, 1, 2, 3],
        5 if ALSA => &[0, 1, 3, 4, 2],
        5 => &[0, 1, 2, 3, 4],
        6 if ALSA => &[0, 1, 4, 5, 2, 3],
        6 => &[0, 1, 2, 3, 4, 5],
        8 if ALSA => &[0, 1, 6, 7, 2, 3, 4, 5],
        8 => &[0, 1, 2, 3, 6, 7, 4, 5],
        12 if !ALSA => &[0, 1, 2, 3, 6, 7, 4, 5, 8, 9, 10, 11],
        _ => return None,
    })
}

/// How many frames the graph renders this game frame for the device:
/// `(drop, keep)`: render `drop + keep` frames, discard the first `drop`
/// (the device already played that time as silence during a stall) and queue
/// the rest. `None` without a device: the caller renders by game time.
pub fn graph_demand() -> Option<(usize, usize)> {
    let dev = graph_device()?;
    if !dev.ready.load(Ordering::Acquire) {
        return None;
    }
    let now = Instant::now();
    let (frame, peak) = {
        let mut last = dev.last.lock().ok()?;
        let f = last.0.map_or(0.0, |l| now.duration_since(l).as_secs_f64());
        last.1 = graph_peak(last.1, f);
        last.0 = Some(now);
        (f, last.1)
    };
    let queued = dev.q.lock().ok()?.len() / dev.channels.load(Ordering::Relaxed);
    let starved = dev.starved.swap(0, Ordering::Relaxed) as usize;
    let fill = graph_fill(queued, starved, dev.fed.load(Ordering::Relaxed), frame, peak);
    if fill.0 > 0 && std::env::var_os("RUSTUDIO_GRAPH_CAPTURE").is_some() {
        // Parity captures: say where a gap comes from (a game-thread stall).
        eprintln!(
            "graph audio: the game stalled {:.0} ms; {:.1} ms the device played as silence were dropped",
            frame * 1000.0,
            fill.0 as f64 / dsp::RATE as f64 * 1000.0
        );
    }
    Some(fill)
}

/// Queues interleaved frames of [`graph_channels`] for the device (see
/// [`graph_demand`]).
pub fn graph_output(frames: &[f32]) {
    let Some(dev) = graph_device() else { return };
    if !dev.ready.load(Ordering::Acquire) {
        return;
    }
    let channels = dev.channels.load(Ordering::Relaxed);
    if frames.len() % channels != 0 {
        // (rendered for a device that has just been changed)
        return;
    }
    dev.fed.store(true, Ordering::Relaxed);
    if let Ok(mut q) = dev.q.lock() {
        q.extend(frames.iter().copied());
        // A stalled device must not grow it without bound.
        let max = (GRAPH_LATENCY_MAX * 2.0 * dsp::RATE as f64) as usize * channels;
        let extra = q.len().saturating_sub(max);
        if extra > 0 {
            q.drain(..extra);
        }
    }
}

struct GraphSource {
    dev: Arc<GraphDevice>,
    /// Samples taken from the queue in one lock (the device pulls per sample).
    buf: Vec<f32>,
    at: usize,
    limit: bool,
    limiter: LimiterState,
    frames: u32,
    cur_gain: f32,
    step_gain: f32,
    ramp_left: u32,
    initialized: bool,
    /// The frame being given out, and how far it is.
    frame: Vec<f32>,
    given: usize,
}

impl GraphDevice {
    /// The device is gone: the graph runs on game time until the next one,
    /// which starts with what is rendered then.
    fn close(&self) {
        self.ready.store(false, Ordering::Release);
        self.fed.store(false, Ordering::Relaxed);
        self.starved.store(0, Ordering::Relaxed);
        if let Ok(mut q) = self.q.lock() {
            q.clear();
        }
    }
}

impl GraphSource {
    fn new(dev: Arc<GraphDevice>, limit: bool) -> Self {
        let channels = dev.channels.load(Ordering::Relaxed);
        GraphSource {
            dev,
            frame: vec![0.0; channels],
            given: channels,
            buf: Vec::new(),
            at: 0,
            limit,
            limiter: LimiterState::new(),
            frames: 0,
            cur_gain: 1.0,
            step_gain: 0.0,
            ramp_left: 0,
            initialized: false,
        }
    }

    /// The next frame of the queue into `frame`, the speakers in the
    /// device's order.
    #[inline]
    fn next_raw_frame(&mut self) {
        let ch = self.frame.len();
        if self.at + ch > self.buf.len() {
            self.buf.clear();
            self.at = 0;
            if let Ok(mut q) = self.dev.q.lock() {
                let n = (q.len() / ch).min(128) * ch;
                self.buf.extend(q.drain(..n));
            }
            if self.buf.is_empty() {
                // Starved: a frame of silence.
                self.dev.starved.fetch_add(1, Ordering::Relaxed);
                self.buf.resize(ch, 0.0);
            }
        }
        let from = &self.buf[self.at..self.at + ch];
        match device_order(ch) {
            Some(order) if ch > 2 => {
                for (o, &i) in self.frame.iter_mut().zip(order) {
                    *o = from[i];
                }
            }
            _ => self.frame.copy_from_slice(from),
        }
        self.at += ch;
    }
}

impl Iterator for GraphSource {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if let Some(&s) = self.frame.get(self.given) {
            self.given += 1;
            return Some(s);
        }
        const BLOCK: u32 = 128;
        if self.frames % BLOCK == 0 {
            let g = out_gain();
            let target = if g.is_finite() { g.max(0.0) } else { 0.0 };
            if !self.initialized {
                self.initialized = true;
                self.cur_gain = target;
                self.step_gain = 0.0;
                self.ramp_left = 0;
            } else {
                self.step_gain = (target - self.cur_gain) / BLOCK as f32;
                self.ramp_left = BLOCK;
            }
        }
        self.next_raw_frame();
        if self.ramp_left > 0 {
            self.cur_gain += self.step_gain;
            self.ramp_left -= 1;
        }
        for s in &mut self.frame {
            *s *= self.cur_gain;
        }
        if self.limit {
            self.limiter.process(&mut self.frame);
        }
        self.frames = self.frames.wrapping_add(1);
        self.given = 1;
        Some(self.frame[0])
    }
}

impl Source for GraphSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        ChannelCount::new(self.frame.len() as u16).unwrap()
    }
    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(48000).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 5.1 device's speakers each get their own channel of the graph, and
    /// a stereo one the two samples as they are.
    #[test]
    fn graph_source_gives_each_speaker_its_channel() {
        for channels in [2usize, 6] {
            let dev = Arc::new(GraphDevice {
                q: Mutex::new((0..channels * 300).map(|i| (i % channels) as f32 / 10.0).collect()),
                starved: AtomicU64::new(0),
                fed: AtomicBool::new(true),
                ready: AtomicBool::new(true),
                channels: AtomicUsize::new(channels),
                last: Mutex::new((None, 0.0)),
            });
            let src = GraphSource::new(dev.clone(), true);
            assert_eq!(src.channels().get() as usize, channels);
            let got: Vec<f32> = src.take(channels * 301).collect();
            let order = device_order(channels).unwrap();
            let want: Vec<f32> = order.iter().map(|&i| i as f32 / 10.0).collect();
            assert!(got[..channels * 300].chunks(channels).all(|f| f == want), "{channels}: {:?}", &got[..channels]);
            assert!(got[channels * 300..].iter().all(|s| *s == 0.0));
            assert_eq!(dev.starved.load(Ordering::Relaxed), 1);
        }
    }
}
