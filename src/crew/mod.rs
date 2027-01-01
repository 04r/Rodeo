//! The crew: a team of agents that works on the open place. The person says
//! what they want, a planner (their own Claude Code, claude.rs) makes a plan,
//! and once it is approved a builder, a scripter and a tester work through
//! it (run.rs) in a hidden editor of their own, open on a copy of the place
//! (worker.rs). What they changed is merged into the open place as one undo
//! step (rustudio_core::merge). The board (ui.rs) shows every task.
//!
//! The open place is only ever changed here, in [`Editor::crew_merge`].

pub mod claude;
mod run;
mod servers;
mod ui;
pub mod worker;

use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rbx_dom_weak::types::Variant;
use rbx_dom_weak::WeakDom;
use rustudio_core::doc::DocKind;
use rustudio_core::merge::{self, Kind, Stamp};

use crate::app::Editor;
use claude::{Fail, Status};
use run::{Event, Job, LineKind, Plan, Role, Runner, Verdict};
use worker::Worker;

/// Tasks that work at the same time; the others wait.
const AT_ONCE: usize = 3;
/// A task that works longer than this is stopped.
const WORK_LIMIT: Duration = Duration::from_secs(60 * 60);
const LINES: usize = 400;
/// Left-over task folders (the editor was closed meanwhile) are kept this long.
const KEEP_FOLDERS: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Stops a task's agent from another thread.
#[derive(Default)]
pub struct Cancel {
    set: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Cancel {
    pub fn is_set(&self) -> bool {
        self.set.load(Ordering::Acquire)
    }

    /// Keeps the running agent, to end it on `stop`. False: stopped already.
    fn hold(&self, mut c: Child) -> bool {
        let mut slot = self.child.lock().unwrap();
        if self.is_set() {
            let _ = c.kill();
            let _ = c.wait();
            return false;
        }
        *slot = Some(c);
        true
    }

    /// The agent has closed its output: waits for its end.
    fn release(&self) {
        let c = self.child.lock().unwrap().take();
        if let Some(mut c) = c {
            let _ = c.wait();
        }
    }

    fn stop(&self) {
        let mut slot = self.child.lock().unwrap();
        self.set.store(true, Ordering::Release);
        if let Some(c) = slot.as_mut() {
            let _ = c.kill();
        }
    }
}

/// How long the place must stay as it is before reviews are compared again.
const SETTLE: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq)]
enum Stage {
    /// Waits for another task to end.
    Queued,
    Planning,
    PlanReady,
    Building,
    Checking,
    /// The work is done and waits for the person's OK.
    Review,
    Done(String),
    Failed(String),
    SignedOut,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Column {
    Planned,
    Building,
    Checking,
    NeedsYou,
    Done,
}

impl Stage {
    fn working(&self) -> bool {
        matches!(self, Stage::Planning | Stage::Building | Stage::Checking)
    }

    fn column(&self) -> Column {
        match self {
            Stage::Queued | Stage::Planning => Column::Planned,
            Stage::Building => Column::Building,
            Stage::Checking => Column::Checking,
            Stage::PlanReady | Stage::Review | Stage::Failed(_) | Stage::SignedOut => Column::NeedsYou,
            Stage::Done(_) | Stage::Stopped => Column::Done,
        }
    }
}

struct Line {
    role: Role,
    kind: LineKind,
    text: String,
}

/// One change, for the review list.
struct Row {
    kind: Kind,
    path: String,
    class: String,
    detail: String,
    conflict: Option<String>,
}

/// Finished work, and how it compares with the open place.
struct Work {
    base: Box<WeakDom>,
    result: Box<WeakDom>,
    rows: Vec<Row>,
    notes: Vec<String>,
    /// The document state `rows` was made for.
    seen: Option<(u64, u64)>,
    /// A newer document state, and since when it is the newest.
    newer: Option<((u64, u64), Instant)>,
}

struct Task {
    id: u64,
    request: String,
    title: String,
    stage: Stage,
    /// Merge without asking when nothing clashes.
    accept: bool,
    plan: Option<Plan>,
    /// The planner's conversation.
    session: String,
    now: (Role, String),
    lines: Vec<Line>,
    picture: Option<egui::TextureHandle>,
    cost: f64,
    since: Instant,
    worked: Duration,
    summary: String,
    verdict: Option<Verdict>,
    work: Option<Work>,
    theirs: bool,
    /// Why finished work can't be merged right now.
    blocked: Option<String>,
    // ---- its place and agents
    doc_id: u64,
    stamp: Stamp,
    dir: PathBuf,
    worker: Option<Arc<Worker>>,
    cancel: Arc<Cancel>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    job: Option<Job>,
    /// What it did last or does now, for another try.
    last: Option<Job>,
    /// Why the last change to finished work didn't come about.
    trouble: Option<String>,
}

impl Task {
    fn elapsed(&self) -> Duration {
        self.worked + if self.stage.working() { self.since.elapsed() } else { Duration::ZERO }
    }

    /// Ends a stretch of work.
    fn rest(&mut self, stage: Stage) {
        self.worked = self.elapsed();
        self.stage = stage;
    }

    fn queue(&mut self, job: Job) {
        self.cancel = Arc::new(Cancel::default());
        // (so that nothing an earlier, stopped run still says counts for this one)
        (self.tx, self.rx) = channel();
        self.last = Some(job.clone());
        self.job = Some(job);
        self.trouble = None;
        self.stage = Stage::Queued;
    }

    /// The last job ended without a result. Work that was finished before it
    /// is still there to add; a half-changed editor isn't used again.
    fn fell_short(&mut self, stage: Stage) {
        self.close();
        self.job = None;
        if self.work.is_none() {
            return self.rest(stage);
        }
        self.trouble = Some(match stage {
            Stage::Failed(e) => format!("The change didn't work out: {e}"),
            Stage::SignedOut => "The change didn't work out: Claude Code is signed out".into(),
            _ => "The change was stopped".into(),
        });
        self.rest(Stage::Review);
    }

    /// Whether another try starts with a plan rather than with the work.
    fn plans_next(&self) -> bool {
        !matches!(self.last, Some(Job::Build(_) | Job::Change(..)))
    }

    fn close(&mut self) {
        self.cancel.stop();
        self.worker = None;
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.close();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[derive(Default)]
pub struct Crew {
    tasks: Vec<Task>,
    selected: Option<u64>,
    made: u64,
    status: Status,
    checking: Option<Receiver<Status>>,
    /// The terminal Claude Code signs in with.
    sign_in: Option<Child>,
    /// The chosen model (ui::MODELS).
    model: usize,
    /// The person's own servers, and the names of those they let the crew use.
    /// None: not looked up yet.
    servers: Option<Vec<servers::Server>>,
    chosen: Vec<String>,
    input: String,
    feedback: String,
    notice: Option<String>,
    focus_input: bool,
    /// The graphics this window runs on (WGPU_BACKEND), for the agents' editors.
    graphics: Option<String>,
}

/// What the person asked for on the board.
enum Act {
    Start,
    Select(Option<u64>),
    Approve { accept: bool },
    Replan(String),
    Change(String),
    Merge,
    Retry,
    Stop,
    Remove,
    Theirs(bool),
    CheckClaude,
    SignIn,
}

fn folder() -> PathBuf {
    rustudio_core::paths::cache().join("rustudio").join("crew")
}

fn sweep_folders() {
    let old = |e: &std::fs::DirEntry| e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a > KEEP_FOLDERS);
    for e in std::fs::read_dir(folder()).into_iter().flatten().flatten().filter(old) {
        let _ = std::fs::remove_dir_all(e.path());
    }
}

impl Crew {
    /// Opens the board on its text box at the next frame.
    pub fn focus(&mut self) {
        self.focus_input = true;
    }

    /// Whether any task works or waits for its turn.
    pub fn working(&self) -> bool {
        self.tasks.iter().any(|t| t.stage.working() || t.stage == Stage::Queued)
    }

    /// Tasks whose work is lost when the editor closes.
    pub fn unfinished(&self) -> usize {
        self.tasks.iter().filter(|t| t.stage.working() || matches!(t.stage, Stage::Queued | Stage::PlanReady | Stage::Review)).count()
    }

    /// Tasks that wait for the person.
    pub fn needs_you(&self) -> usize {
        self.tasks.iter().filter(|t| t.stage.column() == Column::NeedsYou).count()
    }

    fn check_claude(&mut self, ctx: &egui::Context) {
        if self.checking.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        self.checking = Some(rx);
        let _ = std::thread::Builder::new().name("crew claude status".into()).spawn(move || {
            let _ = tx.send(claude::status());
            ctx.request_repaint();
        });
    }

    /// Looks up the person's servers and which of them they turned on.
    fn read_servers(&mut self) {
        self.servers = Some(servers::find());
        self.chosen = servers::chosen();
    }

    fn servers_in_use(&self) -> Vec<servers::Server> {
        self.servers.iter().flatten().filter(|s| self.chosen.contains(&s.name)).cloned().collect()
    }

    fn selected(&mut self) -> Option<&mut Task> {
        let id = self.selected?;
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    /// Starts what waits, as far as there is room.
    fn start_queued(&mut self, ctx: &egui::Context) {
        let mut room = AT_ONCE.saturating_sub(self.tasks.iter().filter(|t| t.stage.working()).count());
        let servers = self.servers_in_use();
        let model = ui::MODELS[self.model.min(ui::MODELS.len() - 1)].1;
        for t in self.tasks.iter_mut().filter(|t| t.stage == Stage::Queued) {
            if room == 0 {
                return;
            }
            let Some(job) = t.job.take() else { continue };
            let Some(exe) = claude::find() else {
                self.status = Status::Missing;
                t.stage = Stage::Failed("Claude Code isn't installed".into());
                continue;
            };
            room -= 1;
            t.since = Instant::now();
            let (stage, role) = if matches!(job, Job::Plan(_)) { (Stage::Planning, Role::Planner) } else { (Stage::Building, Role::Builder) };
            t.stage = stage;
            t.now = (role, String::new());
            let runner = Runner {
                tx: t.tx.clone(),
                ctx: ctx.clone(),
                cancel: t.cancel.clone(),
                worker: t.worker.clone(),
                exe,
                model: model.map(String::from),
                dir: t.dir.clone(),
                request: t.request.clone(),
                graphics: self.graphics.clone(),
                servers: servers.clone(),
            };
            if let Err(e) = runner.spawn(job) {
                t.stage = Stage::Failed(e.to_string());
            }
        }
    }
}

impl Editor {
    /// Takes a copy of the open place and plans `request` in it.
    fn crew_start(&mut self, request: String) -> Result<(), String> {
        if let Some(why) = self.crew_cannot_start() {
            return Err(why.into());
        }
        if self.crew.made == 0 {
            sweep_folders();
        }
        let (stamp, bytes) = merge::stamp(&self.game.doc)?;
        self.crew.graphics = self.game.render_state.as_ref().map(|rs| rs.adapter.get_info().backend.to_string());
        self.crew.made += 1;
        let id = self.crew.made;
        let dir = folder().join(format!("{}-{}", std::process::id(), id));
        let io = |e: std::io::Error| format!("{}: {e}", dir.display());
        std::fs::create_dir_all(&dir).map_err(io)?;
        std::fs::write(dir.join("place.rbxl"), &bytes).map_err(io)?;
        let (tx, rx) = channel();
        let title = request.lines().next().unwrap_or_default().to_string();
        self.crew.tasks.push(Task {
            id,
            request,
            title,
            stage: Stage::Queued,
            accept: false,
            plan: None,
            session: String::new(),
            now: (Role::Planner, String::new()),
            lines: Vec::new(),
            picture: None,
            cost: 0.0,
            since: Instant::now(),
            worked: Duration::ZERO,
            summary: String::new(),
            verdict: None,
            work: None,
            theirs: false,
            blocked: None,
            doc_id: self.game.doc.id,
            stamp,
            dir,
            worker: None,
            cancel: Arc::default(),
            tx,
            rx,
            job: Some(Job::Plan(None)),
            last: Some(Job::Plan(None)),
            trouble: None,
        });
        self.crew.selected = Some(id);
        Ok(())
    }

    fn crew_cannot_start(&self) -> Option<&'static str> {
        if self.game.play.is_some() || self.game.is_play_starting() {
            Some("Stop the game first: the crew copies the place as you edit it")
        } else if self.place_loading() {
            Some("The place is still loading")
        } else if self.game.doc.kind != DocKind::Place {
            Some("Open a place first: this is a model file")
        } else if self.live_team_create_ids().is_some() {
            Some("The crew can't work in a live Team Create session yet. Save a copy to a file and open that")
        } else {
            None
        }
    }

    /// The crew's part of every frame.
    pub fn crew_tick(&mut self, ctx: &egui::Context) {
        if let Some(Ok(s)) = self.crew.checking.as_ref().map(|rx| rx.try_recv()) {
            self.crew.status = s;
            self.crew.checking = None;
        }
        if let Some(c) = &mut self.crew.sign_in {
            if !matches!(c.try_wait(), Ok(None)) {
                self.crew.sign_in = None;
                self.crew.check_claude(ctx);
            } else {
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        if self.crew.tasks.is_empty() {
            return;
        }
        let mut merge = Vec::new();
        for t in &mut self.crew.tasks {
            while let Ok(e) = t.rx.try_recv() {
                if matches!(e, Event::Failed(Fail::SignedOut)) {
                    self.crew.status = Status::SignedOut;
                }
                t.take(e, ctx);
            }
            if t.stage.working() {
                // (the time on the card)
                ctx.request_repaint_after(Duration::from_secs(1));
                if t.since.elapsed() > WORK_LIMIT {
                    t.fell_short(Stage::Failed("It worked for an hour without finishing, so it was stopped".into()));
                }
            }
            if t.stage == Stage::Review && t.accept {
                merge.push(t.id);
            }
        }
        if self.crew_compare(false) {
            ctx.request_repaint_after(SETTLE);
        }
        let now = Some((self.game.doc.id, self.game.doc.place_revision));
        for id in merge {
            let clean = self.crew.tasks.iter().find(|t| t.id == id).is_some_and(|t| {
                t.blocked.is_none() && t.work.as_ref().is_some_and(|w| w.seen == now) && t.verdict.as_ref().is_none_or(|v| v.passed) && t.work.as_ref().is_some_and(|w| w.rows.iter().all(|r| r.conflict.is_none()) && w.notes.is_empty())
            });
            if clean {
                self.crew_merge(id);
            }
        }
        self.crew.start_queued(ctx);
    }

    /// Brings the review lists up to the open place as it is now. While the
    /// person edits, that waits for a pause (true: it does) unless `at_once`.
    fn crew_compare(&mut self, at_once: bool) -> bool {
        let mut waits = false;
        let doc = &self.game.doc;
        let playing = self.game.play.is_some() || self.game.is_play_starting();
        for t in self.crew.tasks.iter_mut().filter(|t| t.stage == Stage::Review) {
            t.blocked = if playing {
                Some("Stop the game to add this to your place".into())
            } else if doc.id != t.doc_id {
                Some(format!("The place this was made for isn't open any more. The crew's version is {}", run::result_file(&t.dir).display()))
            } else {
                None
            };
            let Some(w) = &mut t.work else { continue };
            let now = (doc.id, doc.place_revision);
            if t.blocked.is_some() || w.seen == Some(now) {
                continue;
            }
            if w.seen.is_some() && !at_once {
                let since = w.newer.filter(|(n, _)| *n == now).map_or_else(Instant::now, |(_, s)| s);
                w.newer = Some((now, since));
                if since.elapsed() < SETTLE {
                    waits = true;
                    continue;
                }
            }
            let plan = merge::plan(&t.stamp, &w.base, (*w.result).clone(), doc);
            w.seen = Some(now);
            w.notes = plan.notes;
            w.rows = plan.items.into_iter().map(|i| Row { kind: i.kind, path: i.path, class: i.class, detail: i.detail, conflict: i.conflict }).collect();
        }
        waits
    }

    /// Merges a task's finished work into the open place, as one undo step.
    fn crew_merge(&mut self, id: u64) {
        self.crew_compare(true);
        let Some(t) = self.crew.tasks.iter_mut().find(|t| t.id == id && t.stage == Stage::Review && t.blocked.is_none()) else { return };
        let Some(w) = t.work.take() else { return };
        let plan = merge::plan(&t.stamp, &w.base, *w.result, &self.game.doc);
        let done = merge::apply(plan, &mut self.game.doc, &format!("Crew: {}", t.title), t.theirs);
        let mut said = match done.applied {
            0 => "Nothing in your place changed".to_string(),
            1 => "1 change is in your place. Ctrl+Z takes it back".to_string(),
            n => format!("{n} changes are in your place. Ctrl+Z takes them back in one step"),
        };
        if done.kept > 0 {
            said += &format!(". {} stayed as you have them", done.kept);
        }
        if done.skipped > 0 {
            said += &format!(". {} had nowhere to go", done.skipped);
        }
        t.rest(Stage::Done(said));
        t.close();
        // Open script tabs show the new text.
        for (r, buf) in self.scripts.bufs.iter_mut() {
            if let Some(Variant::String(src)) = self.game.doc.prop(*r, "Source") {
                if buf.text != src {
                    buf.text = src;
                }
            }
        }
    }

    fn crew_act(&mut self, ctx: &egui::Context, act: Act) {
        match act {
            Act::Start => {
                let request = self.crew.input.trim().to_string();
                self.crew.notice = self.crew_start(request).err();
                if self.crew.notice.is_none() {
                    self.crew.input.clear();
                    self.crew.feedback.clear();
                }
            }
            Act::Select(id) => {
                self.crew.selected = id;
                self.crew.feedback.clear();
            }
            Act::CheckClaude => self.crew.check_claude(ctx),
            Act::SignIn => match claude::sign_in() {
                Ok(c) => self.crew.sign_in = Some(c),
                Err(e) => self.crew.notice = Some(e),
            },
            Act::Merge => {
                if let Some(id) = self.crew.selected {
                    self.crew_merge(id);
                }
            }
            Act::Remove => {
                let id = self.crew.selected.take();
                self.crew.tasks.retain(|t| Some(t.id) != id);
            }
            Act::Approve { .. } | Act::Replan(_) | Act::Change(_) | Act::Retry | Act::Stop | Act::Theirs(_) => {
                if let Some(t) = self.crew.selected() {
                    t.act(act);
                }
                self.crew.feedback.clear();
            }
        }
    }
}

impl Task {
    fn act(&mut self, act: Act) {
        match act {
            Act::Approve { accept } => {
                let Some(p) = self.plan.clone() else { return };
                self.accept = accept;
                self.queue(Job::Build(p));
            }
            Act::Replan(text) => {
                let session = self.session.clone();
                self.queue(Job::Plan(Some((session, text))));
            }
            Act::Change(text) => {
                let Some(p) = self.plan.clone() else { return };
                // (what is finished stays until the change is)
                self.accept = false;
                self.queue(Job::Change(p, text));
            }
            // What failed, again. A stopped editor is opened anew.
            Act::Retry => {
                let job = self.last.clone().unwrap_or(Job::Plan(None));
                self.worker = None;
                self.queue(job);
            }
            Act::Stop => self.fell_short(Stage::Stopped),
            Act::Theirs(on) => self.theirs = on,
            _ => {}
        }
    }

    fn take(&mut self, e: Event, ctx: &egui::Context) {
        // (a stopped task's thread may still have things to say)
        let live = self.stage.working();
        match e {
            Event::Worker(w) if live => self.worker = Some(w),
            Event::Now(role, what) if live => {
                if self.stage != Stage::Planning {
                    self.stage = if role == Role::Tester { Stage::Checking } else { Stage::Building };
                }
                self.now = (role, what);
            }
            Event::Line(role, kind, text) => {
                if self.lines.len() >= LINES {
                    self.lines.drain(..LINES / 4);
                }
                self.lines.push(Line { role, kind, text });
            }
            Event::Picture(img) => match &mut self.picture {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => self.picture = Some(ctx.load_texture(format!("crew {}", self.id), img, egui::TextureOptions::LINEAR)),
            },
            Event::Cost(c) => self.cost += c,
            Event::Plan(p, session) if live => {
                self.title = p.title.clone();
                self.plan = Some(p);
                self.session = session;
                self.rest(Stage::PlanReady);
            }
            Event::Done { base, result, verdict, summary } if live => {
                self.verdict = verdict;
                self.summary = summary;
                self.work = Some(Work { base, result, rows: Vec::new(), notes: Vec::new(), seen: None, newer: None });
                self.rest(Stage::Review);
            }
            Event::Failed(f) if live => {
                let stage = match f {
                    Fail::Stopped => Stage::Stopped,
                    Fail::SignedOut => Stage::SignedOut,
                    Fail::Other(e) => Stage::Failed(e),
                };
                self.fell_short(stage);
            }
            _ => {}
        }
    }
}
