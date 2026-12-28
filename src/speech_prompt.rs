//! The question a place's first AudioSpeechToText puts to the person: may
//! sound from this place go to Roblox? (rustudio-core's speech.rs keeps the
//! answer; Studio Settings > rustudio changes it.)

use egui::RichText;
use rustudio_core::speech::{self, Answer};

/// A game's clicks go on for a moment after the question appears: they don't
/// answer it.
const SETTLE_S: f64 = 0.7;

pub fn show(ctx: &egui::Context) {
    let mic_is_asking = rustudio_engine::microphone::shared().status().is_asking;
    show_with(ctx, mic_is_asking);
}

fn show_with(ctx: &egui::Context, mic_is_asking: bool) {
    let since = egui::Id::new("speech_prompt_since");
    if mic_is_asking {
        ctx.data_mut(|d| d.remove::<f64>(since));
        return;
    }
    let Some(place) = speech::question() else {
        ctx.data_mut(|d| d.remove::<f64>(since));
        return;
    };
    let now = ctx.input(|i| i.time);
    let shown = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(since, || now));
    let ready = now - shown > SETTLE_S;
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::new("speech_prompt")).show(ctx, |ui| {
        ui.set_max_width(460.0);
        ui.label(RichText::new("Send sound from this place to Roblox?").strong());
        ui.add_space(4.0);
        ui.label(format!(
            "\"{}\" uses speech-to-text. If you allow it, sound from this place, possibly including your voice, is sent to Roblox under your account and turned into text the place can read.",
            place.name
        ));
        ui.label(RichText::new("You can change this in Studio Settings > rustudio > Roblox speech services.").weak());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(ready, |ui| {
                if ui.button("Don't Allow").clicked() {
                    answer = Some(Answer::Never);
                }
                if ui.button("Allow for This Place").clicked() {
                    answer = Some(Answer::Allow);
                }
            });
        });
    });
    if !ready {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    } else if answer.is_none() && modal.should_close() {
        answer = Some(Answer::NotNow);
    }
    if let Some(answer) = answer {
        speech::answer(&place, answer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustudio_core::speech::{Access, Place};
    use std::sync::{Mutex, MutexGuard};

    /// The question is the process's: one test at a time.
    fn alone() -> MutexGuard<'static, ()> {
        static ALONE: Mutex<()> = Mutex::new(());
        ALONE.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One frame at `time`, with Escape pressed.
    fn escape(ctx: &egui::Context, time: f64) {
        let key = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let input = egui::RawInput { time: Some(time), events: vec![key], ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| show(ui.ctx()));
        out.textures_delta.clear();
    }

    #[test]
    fn a_keypress_of_the_game_does_not_answer_and_closing_is_a_no() {
        let _alone = alone();
        speech::allow_run();
        speech::set_place(Place { key: None, name: "Castle".into() });
        speech::ask();
        let ctx = egui::Context::default();
        escape(&ctx, 1.0);
        escape(&ctx, 1.2);
        assert_eq!(speech::speech_to_text(), Access::Ask);
        escape(&ctx, 3.0);
        assert!(matches!(speech::speech_to_text(), Access::No(_)));
        assert!(speech::question().is_none());
    }

    #[test]
    fn waits_while_the_microphone_question_is_open() {
        let _alone = alone();
        speech::allow_run();
        speech::set_place(Place { key: None, name: "Stage".into() });
        speech::ask();
        let ctx = egui::Context::default();
        let run_frame = |time: f64, mic_asking: bool, esc: bool| {
            let events = if esc {
                vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }]
            } else {
                Vec::new()
            };
            let input = egui::RawInput { time: Some(time), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| show_with(ui.ctx(), mic_asking));
            out.textures_delta.clear();
        };
        // Even past the settle delay, Escape does not touch speech_prompt while
        // the microphone dialog owns the screen.
        run_frame(1.0, true, false);
        run_frame(3.0, true, true);
        assert_eq!(speech::speech_to_text(), Access::Ask);
        assert!(speech::question().is_some());
        // Once the microphone question is gone, speech_prompt starts fresh and settles.
        run_frame(4.0, false, false);
        run_frame(4.2, false, true);
        assert_eq!(speech::speech_to_text(), Access::Ask);
        run_frame(5.5, false, true);
        assert!(matches!(speech::speech_to_text(), Access::No(_)));
    }
}
