//! The crew board: a text box for new tasks, a column per stage with a card
//! per task, and the open task's plan, changes and log beside it.

use std::time::Duration;

use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, UiBuilder, Vec2};
use rustudio_core::merge::Kind;
use rustudio_engine::{theme, ti};

use super::claude::Status;
use super::run::LineKind;
use super::servers;
use super::{Act, Column, Crew, Stage, Task};
use crate::app::Editor;

/// The model choices: label and what Claude Code calls it. Exact versions,
/// since a name like "opus" means whatever the installed Claude Code thinks
/// is newest (2.1.309: Opus 5.5). Each one answered on 2027-01-01.
pub(super) const MODELS: [(&str, Option<&str>); 11] = [
    ("Default model", None),
    ("Fable 5.2", Some("claude-fable-5-2")),
    ("Fable 5.1", Some("claude-fable-5-1")),
    ("Fable 5", Some("claude-fable-5")),
    ("Opus 5.6", Some("claude-opus-5-6")),
    ("Opus 5.5", Some("claude-opus-5-5")),
    ("Opus 5", Some("claude-opus-5")),
    ("Sonnet 5.6", Some("claude-sonnet-5-6")),
    ("Sonnet 5.5", Some("claude-sonnet-5-5")),
    ("Sonnet 5", Some("claude-sonnet-5")),
    ("Haiku 5.5", Some("claude-haiku-5-5")),
];

const COLUMNS: [(Column, &str); 5] =
    [(Column::Planned, "Planned"), (Column::Building, "Building"), (Column::Checking, "Checking"), (Column::NeedsYou, "Needs you"), (Column::Done, "Done")];

const GAP: f32 = 8.0;
const COLUMN_MIN: f32 = 136.0;
const DETAIL: f32 = 380.0;
/// Under this width the open task takes the board's place.
const SIDE_BY_SIDE: f32 = 1120.0;
/// Changes listed at once in a review.
const ROWS: usize = 300;

fn icon(ui: &mut Ui, name: &str, size: f32, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ti::paint(ui.painter(), r, name, color);
}

fn primary(ui: &mut Ui, label: &str) -> bool {
    let fill = theme::accent();
    let text = RichText::new(label).color(theme::text_on(fill));
    ui.add(egui::Button::new(text).fill(fill).min_size(Vec2::new(0.0, 26.0))).clicked()
}

fn plain(ui: &mut Ui, label: &str) -> bool {
    ui.add(egui::Button::new(label).min_size(Vec2::new(0.0, 26.0))).clicked()
}

/// The frame of a text box.
fn field() -> Frame {
    Frame::new().fill(theme::bg()).stroke(Stroke::new(1.0, theme::divider())).corner_radius(CornerRadius::same(4)).inner_margin(Margin::symmetric(8, 6))
}

fn clock(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).strong().color(theme::text()));
}

fn dim(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).color(theme::text_dim())).wrap());
}

impl Stage {
    /// The card's line, its icon and colour.
    fn line(&self, t: &Task) -> (String, &'static str, Color32) {
        let now = || if t.now.1.is_empty() { "Starting".to_string() } else { format!("{}: {}", t.now.0.label(), t.now.1) };
        match self {
            Stage::Queued => ("Waits for another task".into(), "clock", theme::text_dim()),
            Stage::Planning | Stage::Building | Stage::Checking => (now(), t.now.0.icon(), theme::text_dim()),
            Stage::PlanReady => ("Plan is ready".into(), "clipboard-list", theme::accent()),
            Stage::Review => match &t.verdict {
                Some(v) if !v.passed => ("Done, but the test found problems".into(), "alert-triangle", theme::warn()),
                _ => ("Ready to add to your place".into(), "eye", theme::accent()),
            },
            Stage::Done(_) => ("In your place".into(), "circle-check", theme::success()),
            Stage::Failed(_) => ("Didn't work".into(), "alert-circle", theme::error()),
            Stage::SignedOut => ("Claude isn't signed in".into(), "plug", theme::warn()),
            Stage::Stopped => ("Stopped".into(), "player-stop", theme::text_dim()),
        }
    }
}

impl Editor {
    pub fn crew_ui(&mut self, ui: &mut Ui) {
        let full = ui.available_rect_before_wrap();
        self.ui_rects.insert("crew.panel", full);
        ui.painter().rect_filled(full, 0.0, theme::panel_dark());
        if self.crew.status == Status::Unknown {
            self.crew.check_claude(ui.ctx());
        }
        if self.crew.servers.is_none() {
            self.crew.read_servers();
        }
        let cannot = self.crew_cannot_start();
        let mut act = None;
        ui.scope_builder(UiBuilder::new().max_rect(full.shrink2(Vec2::new(10.0, 8.0))), |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            composer(ui, &mut self.crew, cannot, &mut act);
            claude_line(ui, &self.crew, &mut act);
            ui.add_space(2.0);
            let body = ui.available_rect_before_wrap();
            if body.height() < 40.0 {
                return;
            }
            let open = self.crew.selected.is_some_and(|id| self.crew.tasks.iter().any(|t| t.id == id));
            let side = body.width() >= SIDE_BY_SIDE;
            let (board_rect, detail_rect) = match (open, side) {
                (false, _) => (Some(body), None),
                (true, false) => (None, Some(body)),
                (true, true) => {
                    let x = body.right() - DETAIL;
                    (Some(Rect::from_min_max(body.min, egui::pos2(x - GAP, body.bottom()))), Some(Rect::from_min_max(egui::pos2(x, body.top()), body.max)))
                }
            };
            if let Some(r) = board_rect {
                ui.scope_builder(UiBuilder::new().max_rect(r).id_salt("crew board"), |ui| board(ui, &self.crew, &mut act));
            }
            if let Some(r) = detail_rect {
                ui.scope_builder(UiBuilder::new().max_rect(r).id_salt("crew task"), |ui| detail(ui, &mut self.crew, !side, &mut act));
            }
        });
        if let Some(a) = act {
            let ctx = ui.ctx().clone();
            self.crew_act(&ctx, a);
            ctx.request_repaint();
        }
    }
}

fn composer(ui: &mut Ui, crew: &mut Crew, cannot: Option<&str>, act: &mut Option<Act>) {
    let ready = cannot.is_none() && !crew.input.trim().is_empty() && !matches!(crew.status, Status::Missing | Status::SignedOut);
    let mut go = false;
    ui.horizontal(|ui| {
        let tail = 276.0;
        let edit = TextEdit::multiline(&mut crew.input)
            .id(egui::Id::new("crew input"))
            .hint_text("What should the crew make or change?")
            .frame(field())
            .desired_rows(2)
            .desired_width((ui.available_width() - tail).max(120.0))
            // (Enter plans, Shift+Enter is a new line)
            .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter));
        let r = ui.add(edit);
        if std::mem::take(&mut crew.focus_input) {
            r.request_focus();
        }
        go |= r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
        egui::ComboBox::from_id_salt("crew model").width(112.0).height(320.0).selected_text(MODELS[crew.model.min(MODELS.len() - 1)].0).show_ui(ui, |ui| {
            for (i, (label, _)) in MODELS.iter().enumerate() {
                ui.selectable_value(&mut crew.model, i, *label);
            }
        });
        own_tools(ui, crew);
        ui.add_enabled_ui(ready, |ui| {
            let r = ui.scope(|ui| primary(ui, "Make a plan"));
            go |= r.inner;
            if let Some(why) = cannot {
                r.response.on_disabled_hover_text(why);
            }
        });
    });
    if go && ready {
        *act = Some(Act::Start);
    }
    if let Some(n) = crew.notice.as_deref().or(cannot) {
        ui.label(RichText::new(n).color(theme::warn()));
    }
}

/// The menu of the person's own MCP servers that the crew may use.
fn own_tools(ui: &mut Ui, crew: &mut Crew) {
    let on = crew.servers_in_use().len();
    let label = if on == 0 { "Tools".to_string() } else { format!("Tools ({on})") };
    let button = egui::Button::new(label).min_size(Vec2::new(0.0, 26.0));
    let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let (r, _) = egui::containers::menu::MenuButton::from_button(button).config(config).ui(ui, |ui| {
        ui.set_width(260.0);
        let mut names: Vec<String> = crew.servers.iter().flatten().map(|s| s.name.clone()).collect();
        names.sort_by_key(|n| n.to_lowercase());
        if names.is_empty() {
            dim(ui, "No MCP servers found. Add one to Claude Code or the Claude desktop app and it shows up here.");
            return;
        }
        ui.label(RichText::new("Your MCP servers").strong().color(theme::text()));
        dim(ui, "The crew uses the ones you turn on. They work in your real programs, not in a copy, and can do everything the server allows.");
        ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            for n in names {
                let mut on = crew.chosen.contains(&n);
                if ui.checkbox(&mut on, n.as_str()).changed() {
                    crew.chosen.retain(|c| *c != n);
                    if on {
                        crew.chosen.push(n);
                    }
                    crew.notice = servers::keep_chosen(&crew.chosen).err();
                }
            }
        });
    });
    if r.clicked() {
        crew.read_servers();
    }
}

fn claude_line(ui: &mut Ui, crew: &Crew, act: &mut Option<Act>) {
    let (text, button) = match &crew.status {
        Status::Ready(_) => return,
        Status::Unknown => ("Looking for Claude Code", None),
        Status::Missing => ("The crew runs on Claude Code, which isn't on this computer yet.", Some("Get Claude Code")),
        Status::SignedOut => ("Claude Code isn't signed in. Sign in to your own Claude account to use the crew.", Some("Sign in")),
    };
    ui.horizontal_wrapped(|ui| {
        icon(ui, "plug", 16.0, theme::warn());
        ui.label(RichText::new(text).color(theme::text()));
        match button {
            Some("Sign in") if crew.sign_in.is_some() => dim(ui, "Finish signing in in the window that opened"),
            Some("Sign in") => {
                if plain(ui, "Sign in") {
                    *act = Some(Act::SignIn);
                }
            }
            Some(b) => {
                if plain(ui, b) {
                    ui.ctx().open_url(egui::OpenUrl::new_tab("https://claude.com/claude-code"));
                }
            }
            None => {}
        }
        if button.is_some() {
            if crew.checking.is_some() {
                ui.spinner();
            } else if plain(ui, "Check again") {
                *act = Some(Act::CheckClaude);
            }
        }
    });
}

fn board(ui: &mut Ui, crew: &Crew, act: &mut Option<Act>) {
    let h = ui.available_height();
    let n = COLUMNS.len() as f32;
    let w = ((ui.available_width() - GAP * (n - 1.0)) / n).max(COLUMN_MIN).floor();
    ScrollArea::horizontal().id_salt("crew columns").auto_shrink(false).show(ui, |ui| {
        let (all, _) = ui.allocate_exact_size(Vec2::new(w * n + GAP * (n - 1.0), h), Sense::hover());
        for (i, (col, label)) in COLUMNS.into_iter().enumerate() {
            let r = Rect::from_min_size(all.min + Vec2::new(i as f32 * (w + GAP), 0.0), Vec2::new(w, h));
            ui.painter().rect_filled(r, CornerRadius::same(6), theme::panel());
            ui.scope_builder(UiBuilder::new().max_rect(r.shrink(8.0)).id_salt(label).layout(Layout::top_down(Align::Min)), |ui| {
                let tasks: Vec<&Task> = crew.tasks.iter().filter(|t| t.stage.column() == col).collect();
                ui.horizontal(|ui| {
                    let waiting = col == Column::NeedsYou && !tasks.is_empty();
                    ui.label(RichText::new(label).strong().color(if waiting { theme::accent() } else { theme::text() }));
                    if !tasks.is_empty() {
                        ui.label(RichText::new(tasks.len().to_string()).color(theme::text_dim()));
                    }
                });
                if crew.tasks.is_empty() && col == Column::Planned {
                    dim(ui, "Write what you want above. You get a plan first, and nothing in your place changes until you say so.");
                }
                ScrollArea::vertical().id_salt("cards").auto_shrink(false).show(ui, |ui| {
                    for t in tasks {
                        if card(ui, t, crew.selected == Some(t.id)) {
                            *act = Some(Act::Select((crew.selected != Some(t.id)).then_some(t.id)));
                        }
                    }
                });
            });
        }
    });
}

fn card(ui: &mut Ui, t: &Task, open: bool) -> bool {
    let stroke = Stroke::new(1.0, if open { theme::accent() } else { theme::divider() });
    let r = Frame::new().fill(theme::panel_alt()).stroke(stroke).corner_radius(CornerRadius::same(5)).inner_margin(Margin::same(8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 5.0;
        ui.add(egui::Label::new(RichText::new(&t.title).strong().color(theme::text())).truncate().selectable(false));
        if let Some(p) = &t.picture {
            picture(ui, p);
        }
        let (line, name, color) = t.stage.line(t);
        ui.horizontal(|ui| {
            icon(ui, name, 14.0, color);
            ui.add(egui::Label::new(RichText::new(line).small().color(color)).truncate().selectable(false));
        });
        ui.label(RichText::new(clock(t.elapsed())).small().color(theme::text_dim()));
    });
    r.response.interact(Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn picture(ui: &mut Ui, p: &egui::TextureHandle) {
    let size = p.size_vec2();
    let w = ui.available_width();
    ui.add(egui::Image::new(p).fit_to_exact_size(Vec2::new(w, w * size.y / size.x.max(1.0))).corner_radius(CornerRadius::same(3)));
}

fn detail(ui: &mut Ui, crew: &mut Crew, back: bool, act: &mut Option<Act>) {
    let Some(i) = crew.tasks.iter().position(|t| Some(t.id) == crew.selected) else { return };
    let t = &crew.tasks[i];
    let feedback = &mut crew.feedback;
    let r = ui.available_rect_before_wrap();
    ui.painter().rect_filled(r, CornerRadius::same(6), theme::panel());
    ui.scope_builder(UiBuilder::new().max_rect(r.shrink(10.0)).id_salt(t.id), |ui| {
        ui.horizontal(|ui| {
            if back && plain(ui, "Board") {
                *act = Some(Act::Select(None));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if t.stage.working() || t.stage == Stage::Queued {
                    if plain(ui, "Stop") {
                        *act = Some(Act::Stop);
                    }
                } else if plain(ui, if matches!(t.stage, Stage::Review | Stage::PlanReady) { "Throw away" } else { "Remove" }) {
                    *act = Some(Act::Remove);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(&t.title).heading().color(theme::text())).truncate());
                });
            });
        });
        let (line, name, color) = t.stage.line(t);
        ui.horizontal(|ui| {
            icon(ui, name, 16.0, color);
            ui.label(RichText::new(line).color(color));
            ui.label(RichText::new(clock(t.elapsed())).color(theme::text_dim()));
            if t.cost > 0.0 {
                ui.label(RichText::new(format!("about ${:.2}", t.cost)).color(theme::text_dim()))
                    .on_hover_text("What this would cost at API prices. With a Claude subscription it counts toward your plan's limits instead.");
            }
        });
        ScrollArea::vertical().id_salt("crew detail").auto_shrink(false).show(ui, |ui| {
            match &t.stage {
                Stage::PlanReady => plan_choice(ui, t, feedback, act),
                Stage::Review => review(ui, t, feedback, act),
                Stage::Done(said) => dim(ui, said),
                Stage::Failed(why) => {
                    ui.add(egui::Label::new(RichText::new(why).color(theme::error())).wrap());
                    if plain(ui, "Try again") {
                        *act = Some(Act::Retry);
                    }
                }
                Stage::SignedOut | Stage::Stopped => {
                    if plain(ui, if t.plans_next() { "Plan it again" } else { "Start the work again" }) {
                        *act = Some(Act::Retry);
                    }
                }
                _ => {}
            }
            if let Some(p) = &t.picture {
                ui.add_space(6.0);
                picture(ui, p);
            }
            if t.stage != Stage::PlanReady {
                plan(ui, t);
            }
            heading(ui, "You asked");
            dim(ui, &t.request);
            log(ui, t);
        });
    });
}

fn plan(ui: &mut Ui, t: &Task) {
    let Some(p) = &t.plan else { return };
    heading(ui, "Plan");
    dim(ui, &p.summary);
    for (i, s) in p.steps.iter().enumerate() {
        ui.push_id(("step", i), |ui| {
            egui::CollapsingHeader::new(RichText::new(format!("{}. {}: {}", i + 1, s.role.label(), s.title)).color(theme::text()))
                .default_open(false)
                .show(ui, |ui| dim(ui, &s.detail));
        });
    }
    if !p.checks.is_empty() {
        heading(ui, "The tester checks");
        for c in &p.checks {
            ui.horizontal_top(|ui| {
                icon(ui, "checklist", 14.0, theme::text_dim());
                dim(ui, c);
            });
        }
    }
}

fn plan_choice(ui: &mut Ui, t: &Task, feedback: &mut String, act: &mut Option<Act>) {
    plan(ui, t);
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        if primary(ui, "Approve, ask before changes") {
            *act = Some(Act::Approve { accept: false });
        }
        if plain(ui, "Approve and accept edits") {
            *act = Some(Act::Approve { accept: true });
        }
    });
    reply(ui, feedback, "What should be different?", "Keep planning", act, Act::Replan);
}

fn reply(ui: &mut Ui, text: &mut String, hint: &str, button: &str, act: &mut Option<Act>, make: fn(String) -> Act) {
    ui.add_space(4.0);
    ui.add(TextEdit::multiline(text).id_salt("crew reply").hint_text(hint).frame(field()).desired_rows(2).desired_width(f32::INFINITY));
    ui.add_enabled_ui(!text.trim().is_empty(), |ui| {
        if plain(ui, button) {
            *act = Some(make(text.trim().to_string()));
        }
    });
}

fn review(ui: &mut Ui, t: &Task, feedback: &mut String, act: &mut Option<Act>) {
    if let Some(why) = &t.trouble {
        ui.add(egui::Label::new(RichText::new(format!("{why}. This is the work from before it.")).color(theme::warn())).wrap());
        if plain(ui, "Try the change again") {
            *act = Some(Act::Retry);
        }
        ui.add_space(6.0);
    }
    if !t.summary.is_empty() {
        dim(ui, &t.summary);
    }
    if let Some(v) = &t.verdict {
        heading(ui, if v.passed { "The test passed" } else { "The test found problems" });
        dim(ui, &v.summary);
        for p in &v.problems {
            ui.horizontal_top(|ui| {
                icon(ui, "alert-triangle", 14.0, theme::warn());
                dim(ui, p);
            });
        }
    }
    let Some(w) = &t.work else { return };
    let clashes = w.rows.iter().filter(|r| r.conflict.is_some()).count();
    heading(ui, &match w.rows.len() {
        0 => "No changes to your place".to_string(),
        1 => "1 change to your place".to_string(),
        n => format!("{n} changes to your place"),
    });
    for r in w.rows.iter().take(ROWS) {
        let (name, color, what) = match r.kind {
            Kind::Added => ("plus", theme::success(), format!("{} ({})", r.path, r.class)),
            Kind::Removed => ("trash", theme::error(), format!("{} ({})", r.path, r.class)),
            Kind::Moved => ("send", theme::text_dim(), format!("{} ({})", r.path, r.detail)),
            Kind::Renamed => ("pencil", theme::text_dim(), format!("{} ({})", r.path, r.detail)),
            Kind::Changed => ("pencil", theme::text_dim(), format!("{}: {}", r.path, r.detail)),
        };
        ui.horizontal_top(|ui| {
            icon(ui, name, 14.0, color);
            ui.add(egui::Label::new(RichText::new(what).color(theme::text())).wrap());
        });
        if let Some(c) = &r.conflict {
            ui.label(RichText::new(c).small().color(theme::warn()));
        }
    }
    if w.rows.len() > ROWS {
        dim(ui, &format!("and {} more", w.rows.len() - ROWS));
    }
    for n in &w.notes {
        ui.add(egui::Label::new(RichText::new(format!("Left out: {n}")).color(theme::warn())).wrap());
    }
    if clashes > 0 {
        let mut theirs = t.theirs;
        if ui.checkbox(&mut theirs, format!("Use the crew's version for the {clashes} that you changed too")).changed() {
            *act = Some(Act::Theirs(theirs));
        }
    }
    ui.add_space(8.0);
    if let Some(b) = &t.blocked {
        ui.add(egui::Label::new(RichText::new(b).color(theme::warn())).wrap());
    } else if primary(ui, if w.rows.is_empty() { "Finish" } else { "Add to my place" }) {
        *act = Some(Act::Merge);
    }
    reply(ui, feedback, "What should the crew change?", "Send back", act, Act::Change);
}

fn log(ui: &mut Ui, t: &Task) {
    if t.lines.is_empty() {
        return;
    }
    ui.add_space(8.0);
    egui::CollapsingHeader::new(RichText::new("What the crew did").strong().color(theme::text())).default_open(true).show(ui, |ui| {
        // The newest first, so that it is in sight while they work.
        for l in t.lines.iter().rev() {
            let (name, color) = match l.kind {
                LineKind::Say => ("message", theme::text()),
                LineKind::Do => (l.role.icon(), theme::text_dim()),
                LineKind::Problem => ("alert-triangle", theme::warn()),
            };
            ui.horizontal_top(|ui| {
                icon(ui, name, 14.0, color);
                let text: String = l.text.chars().take(600).collect();
                ui.add(egui::Label::new(RichText::new(text).small().color(color)).wrap());
            })
            .response
            .on_hover_text(l.role.label());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_of_the_board_exists() {
        use super::super::run::Role;
        let roles = [Role::Planner, Role::Builder, Role::Scripter, Role::Tester].map(|r| r.icon());
        for n in ["clock", "eye", "alert-triangle", "circle-check", "alert-circle", "plug", "player-stop", "plus", "trash", "send", "pencil", "message", "checklist", "layout-kanban", "robot"].iter().chain(&roles) {
            assert!(ti::has(n), "{n}");
        }
        assert_eq!(clock(Duration::from_secs(125)), "2:05");
    }
}
