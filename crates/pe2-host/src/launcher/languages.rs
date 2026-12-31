//! Import regional dialogue locally. Changing the selection follows the usual
//! Save/Cancel flow. Installed language files persist across launches.
use super::{Lang, Launcher, accent, card, egui};
use crate::game_language::{self, Progress, Step};
use std::{path::PathBuf, sync::Arc, thread::JoinHandle};

const IMPORT_TIME: &str = "Allow about 3–5 minutes for the first import of each language.";

/// Shown before, during and after an import: what matches no text of the US
/// game is left in English.
fn warning(ui: &mut egui::Ui, lang: Lang) {
    ui.colored_label(
        ui.visuals().warn_fg_color,
        lang.t(
            "Some text may be missed. Parts of the menus, signs, maps and movies can stay in English.",
            "Alguns textos podem faltar. Partes dos menus, placas, mapas e vídeos podem continuar em inglês.",
        ),
    );
}

pub(super) struct Languages {
    options: Vec<(String, String)>,
    job: Option<JoinHandle<Result<(&'static str, usize), String>>>,
    progress: Arc<Progress>,
    status: Option<Result<(&'static str, usize), String>>,
}

impl Default for Languages {
    fn default() -> Self {
        Self { options: game_language::installed(), job: None, progress: Arc::default(), status: None }
    }
}

impl Languages {
    pub(super) fn busy(&self) -> bool {
        self.job.is_some()
    }
}

impl Launcher {
    pub(super) fn language_progress(&mut self, ui: &mut egui::Ui) -> bool {
        if self.languages.job.as_ref().is_some_and(|j| j.is_finished()) {
            let result = self
                .languages
                .job
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err("The language import stopped unexpectedly.".into()));
            self.languages.status = Some(result.map(|(code, count)| {
                self.languages.options = game_language::installed();
                self.edit.game_language = code.into();
                (game_language::name(code), count)
            }));
        }
        if !self.languages.busy() {
            return false;
        }
        ui.add_space(28.);
        ui.heading("Importing game language");
        ui.add_space(8.);
        for (text, step) in self.languages.progress.steps() {
            ui.horizontal(|ui| {
                let (mark, _) = ui.allocate_exact_size(egui::vec2(20., 20.), egui::Sense::hover());
                match step {
                    Step::Running => {
                        ui.put(mark, egui::Spinner::new().size(16.));
                        ui.strong(text);
                    }
                    Step::Done => {
                        ui.painter().circle_filled(mark.center(), 5., accent(ui));
                        ui.label(text);
                    }
                    Step::Waiting => {
                        ui.painter().circle_stroke(mark.center(), 5., (1.0, ui.visuals().weak_text_color()));
                        ui.weak(text);
                    }
                }
            });
        }
        ui.add_space(8.);
        ui.strong(IMPORT_TIME);
        ui.label("Keep the launcher open and the disc files available until the import finishes.");
        warning(ui, self.lang());
        // the steps change without any input
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        true
    }

    pub(super) fn game_language_card(&mut self, ui: &mut egui::Ui) {
        let ready = self.both_discs_ready() && !self.ra_account.signing_in();
        let ui_lang = self.lang();
        card(ui, "Game language", |ui| {
            let lang = &mut self.edit.game_language;
            let options = &self.languages.options;
            let missing = !options.iter().any(|(c, _)| c == lang);
            if missing {
                ui.colored_label(ui.visuals().warn_fg_color, "Selected language unavailable. Using disc default.");
                *lang = "en".into();
            }
            let mut import = false;
            ui.horizontal(|ui| {
                self.focus.choice(ui, "", lang, options, options.len() > 1);
                ui.add_space(12.);
                import = self.focus.button(ui, "Import both discs…", ready);
            });
            ui.strong("Select Disc 1 and Disc 2 together. Hold Ctrl and click both files before choosing Open.");
            ui.label(IMPORT_TIME);
            ui.weak("Use CHD or CUE files from the same French, German, Italian, Spanish or Japanese release. Keep both US discs set for play.");
            warning(ui, ui_lang);
            if lang == "en-GB" {
                ui.weak("English PAL dialogue appears identical to US English. Menus stay in English.");
            } else if lang == "ja" {
                ui.weak("Dialogue only. Menus and unmatched lines use the US discs.");
            }
            if let Some(result) = &self.languages.status {
                match result {
                    Ok((name, count)) => {
                        ui.colored_label(
                            accent(ui),
                            format!("{name} is ready, with {count} translated dialogue texts. Save to apply it."),
                        );
                    }
                    Err(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                }
            }
            if import {
                let Some(files) = rfd::FileDialog::new()
                    .set_title("Select Disc 1 and Disc 2 together (Ctrl+click)")
                    .add_filter("CD images", &["chd", "cue"])
                    .pick_files()
                else {
                    return;
                };
                let single = files.len() == 1;
                let Ok(pair) = <[PathBuf; 2]>::try_from(files) else {
                    let reason = if single { "Only one disc was selected." } else { "Select exactly two files." };
                    self.languages.status = Some(Err(format!("{reason} Hold Ctrl and click Disc 1 and Disc 2, then choose Open.")));
                    return;
                };
                let game = self.edit.discs.clone().map(|s| PathBuf::from(s.trim()));
                self.languages.status = None;
                let progress = Arc::new(Progress::default());
                self.languages.progress = progress.clone();
                self.languages.job = Some(std::thread::spawn(move || game_language::install(game, pair, None, &progress)));
            }
        });
    }
}
