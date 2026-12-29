//! First-run pack choice and maintenance share one worker and progress display.
use super::{Launcher, accent, egui};
use crate::pack_store::PackCheck;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Install,
    Import,
    Verify,
}

struct Progress {
    phase: Operation,
    done: u64,
    total: u64,
    sample: Option<(Instant, u64)>,
    speed: f64,
    // Disk work must not advance the download counter or affect its ETA.
    disk: Option<(PackCheck, u64, u64)>,
}

impl Progress {
    fn new(phase: Operation) -> Self {
        Self { phase, done: 0, total: 0, sample: None, speed: 0., disk: None }
    }

    fn check(&mut self, stage: PackCheck, done: u64, total: u64) {
        if stage == PackCheck::Final {
            self.update(Operation::Verify, done, total);
        } else {
            self.disk = Some((stage, done, total));
        }
    }

    fn update(&mut self, phase: Operation, n: u64, total: u64) {
        // Exclude time spent verifying and bytes already on disk.
        if phase != self.phase || n < self.done {
            *self = Self::new(phase);
        }
        self.done = n;
        self.total = total;
        if matches!(self.disk, Some((PackCheck::Existing, ..))) {
            self.disk = None;
        }
        if phase != Operation::Install {
            return;
        }
        let now = Instant::now();
        let (last, bytes) = *self.sample.get_or_insert((now, n));
        let dt = now.duration_since(last).as_secs_f64();
        if dt >= 0.75 {
            let rate = (n - bytes) as f64 / dt;
            self.speed = if self.speed == 0. { rate } else { self.speed * 0.65 + rate * 0.35 };
            self.sample = Some((now, n));
        }
    }

    fn estimate(&self) -> Option<String> {
        if self.speed <= 0. || self.done >= self.total || self.sample?.0.elapsed().as_secs() >= 4 {
            return None;
        }
        let secs = ((self.total - self.done) as f64 / self.speed).ceil() as u64;
        let rate = self.speed / 1e6;
        let rate = if rate < 1. { format!("{:.0} kB/s", rate * 1000.) } else { format!("{rate:.1} MB/s") };
        Some(format!("{rate}   ·   ETA {}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60))
    }
}

#[derive(Clone)]
pub(super) struct PackProgress {
    operation: Operation,
    bytes: Arc<Mutex<Progress>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

// Direct starts borrow disc paths from the host. Never save the whole launcher
// form here, or those paths and unrelated defaults would leak into Game Settings.
fn remember_original(path: &std::path::Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut doc = text.parse::<toml_edit::DocumentMut>().map_err(Error::other)?;
    match doc.get("video") {
        None => doc["video"] = toml_edit::table(),
        Some(item) if !item.is_table_like() => return Err(Error::other("expected a video settings table")),
        _ => {}
    }
    let mut original = toml_edit::Value::from(true);
    if let Some(old) = doc.get("video").and_then(|v| v.get("original_presentation")).and_then(|v| v.as_value()) {
        *original.decor_mut() = old.decor().clone();
    }
    doc["video"]["original_presentation"] = toml_edit::Item::Value(original);
    super::replace_text(path, &doc.to_string())
}

impl Launcher {
    pub(super) fn setup_header(&self, ui: &mut egui::Ui, step: u8) {
        let lang = self.lang();
        let steps = super::setup_steps(step, self.edit.original_presentation);
        ui.horizontal(|ui| {
            ui.heading(lang.t("Setup", "Configuração inicial"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = format!("{} {} / {steps}", lang.t("Step", "Passo"), step + 1);
                ui.label(egui::RichText::new(label).color(accent(ui)));
            });
        });
        ui.add_space(5.0);
        let (line, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 3.0), egui::Sense::hover());
        let width = (line.width() - 4. * (steps - 1) as f32) / steps as f32;
        for i in 0..steps {
            let segment =
                egui::Rect::from_min_size(line.min + egui::vec2((width + 4.) * i as f32, 0.), egui::vec2(width, 3.));
            let color = if i <= step { accent(ui) } else { ui.visuals().widgets.noninteractive.bg_stroke.color };
            ui.painter().rect_filled(segment, 1., color);
        }
    }

    pub(super) fn poll_pack_update(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let Some(check) = &self.update_check else { return };
        match check.try_recv() {
            Ok(next) => {
                // Keep Exit selected if the new row arrives during navigation.
                if self.screen == super::Screen::Main && self.menu_focus >= 4 && !crate::recomplauncher::managed() {
                    self.menu_focus += 1;
                }
                self.saved_download = crate::pack_store::saved_bytes(Some(&next));
                self.pack_update = Some(next);
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {}
        }
        self.update_check = None;
    }

    pub(super) fn begin_update(&mut self, ctx: &egui::Context) {
        self.edit = self.saved.clone();
        self.message = None;
        self.recheck();
        if !self.both_discs_ready() {
            self.go(super::Screen::Setup(1));
            return;
        }
        self.go(super::Screen::PackUpdate);
        self.start_install(ctx, Operation::Install);
    }

    pub(super) fn finish_offer(&mut self, ctx: &egui::Context) {
        if super::needs_sign_in() {
            self.go(super::Screen::SignIn);
        } else {
            self.finish_startup(ctx, 0);
        }
    }

    /// Direct starts have no launcher menu to go back to. Continue only on
    /// Play or after a verified install. A failed or paused job stays here.
    pub(super) fn offer_screen(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        if self.hd_installed && self.install_status.as_ref().is_some_and(Result::is_ok) {
            self.finish_offer(ui.ctx());
            return;
        }
        let updating = self.pack_update.is_some();
        ui.add_space(14.);
        ui.colored_label(accent(ui), "DIVERGENT EVOLUTION");
        ui.add_space(8.);
        ui.heading(if updating {
            lang.t("HD Pack update available", "Atualização do Pacote HD disponível")
        } else {
            lang.t("Optional HD Pack", "Pacote HD opcional")
        });
        ui.add_space(12.);
        if let Some(next) = &self.pack_update {
            ui.label(egui::RichText::new(format!("v{}  →  v{}", self.hd_version, next.version())).strong());
        } else {
            ui.label(lang.t(
                "Choosing original graphics skips this prompt on future starts. You can change Presentation Style in Settings.",
                "Escolher os gráficos originais pula esta pergunta nas próximas vezes. Você pode mudar o estilo de apresentação nas configurações.",
            ));
        }
        ui.add_space(12.);
        if self.install_job.is_some() {
            self.pack_controls(ui);
            return;
        }
        if self.saved_download > 0 {
            ui.weak(format!("{:.2} GiB {}", self.saved_download as f64 / 1073741824., lang.t("saved", "salvos")));
        }
        if self.edit.scale <= 1 {
            ui.weak(lang.t(
                "Select a resolution above 1× for HD artwork.",
                "Selecione uma resolução acima de 1× para usar a arte HD.",
            ));
        }
        if let Some(Err(error)) = &self.install_status {
            egui::ScrollArea::vertical().max_height(78.).show(ui, |ui| {
                ui.colored_label(ui.visuals().error_fg_color, error);
            });
        }
        ui.add_space(16.);
        ui.spacing_mut().item_spacing.y = 12.;
        ui.spacing_mut().button_padding = egui::vec2(16., 10.);
        // Default to playing. A held controller button must never start a download.
        let skip = if updating {
            lang.t("Play now, update later", "Jogar agora, atualizar depois")
        } else {
            lang.t("Play with original graphics", "Jogar com os gráficos originais")
        };
        if self.focus.button(ui, skip, true) {
            if !updating && let Err(e) = remember_original(&self.file) {
                // A read-only profile must still be able to play without a download.
                eprintln!("pe2: could not remember Original presentation: {e}");
            }
            self.finish_offer(ui.ctx());
            return;
        }
        let ready = self.both_discs_ready();
        if crate::pack_store::available() {
            let install = if self.saved_download > 0 {
                lang.t("Resume download", "Retomar download")
            } else if updating {
                lang.t("Update and play", "Atualizar e jogar")
            } else {
                lang.t("Download HD Pack and play", "Baixar o Pacote HD e jogar")
            };
            if self.focus.primary(ui, install, ready) {
                self.start_install(ui.ctx(), Operation::Install);
            }
        }
        if self.focus.button(ui, lang.t("Browse for pack ZIP...", "Procurar pacote ZIP..."), ready) {
            self.start_install(ui.ctx(), Operation::Import);
        }
        if !ready {
            ui.weak(lang.t("Select both US discs in Setup to install.", "Selecione os dois discos dos EUA para instalar."));
        }
    }

    pub(super) fn update_screen(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        ui.heading("HD Pack");
        ui.add_space(12.);
        if crate::recomplauncher::managed() {
            ui.weak(lang.t(
                "PE2DE manages HD artwork. RecompLauncher updates the application.",
                "O PE2DE gerencia a arte HD. O RecompLauncher atualiza o aplicativo.",
            ));
        }
        if let Some(next) = &self.pack_update {
            ui.label(format!("v{}   ·   {:.2} GiB", next.version(), next.size as f64 / 1073741824.));
        }
        let from_graphics = self.screen == super::Screen::GraphicsDownload;
        if from_graphics && self.install_job.is_none() && !self.both_discs_ready() {
            self.files(ui, false);
        }
        self.pack_controls(ui);
        if self.install_job.is_none() {
            super::to_bottom(ui);
            if self.focus.button(ui, lang.t("Back", "Voltar"), true) {
                self.go(if from_graphics { super::Screen::Settings } else { super::Screen::Main });
            }
        }
    }

    pub(super) fn start_install(&mut self, ctx: &egui::Context, action: Operation) {
        if self.install_job.is_some() {
            return;
        }
        if action != Operation::Verify {
            self.recheck();
            if !self.both_discs_ready() {
                self.install_status = Some(Err("Select both US discs in Setup before installing.".into()));
                return;
            }
        }
        let local = if action == Operation::Import {
            let home = crate::paths::user_dir();
            let offline = crate::pack_store::offline_source_dir(home);
            let Some(path) = rfd::FileDialog::new()
                .set_directory(if offline.is_dir() { &offline } else { home })
                .add_filter("PE2DE HD Pack", &["zip"])
                .pick_file()
            else {
                return;
            };
            Some(path)
        } else {
            None
        };
        let job = Arc::new(Mutex::new(None));
        let (done, ctx) = (job.clone(), ctx.clone());
        let bytes = Arc::new(Mutex::new(Progress::new(action)));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.hd_progress = Some(PackProgress { operation: action, bytes: bytes.clone(), stop: stop.clone() });
        let discs = self.edit.discs.clone();
        let target = self.pack_update.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(|| {
                let report = |n, total| bytes.lock().unwrap().update(action, n, total);
                match action {
                    Operation::Verify => crate::pack_store::verify(report),
                    Operation::Import => crate::pack_store::import_zip(
                        local.as_deref().ok_or("Choose a ZIP.")?,
                        target.as_ref(),
                        &stop,
                        report,
                        |n, total| bytes.lock().unwrap().update(Operation::Verify, n, total),
                    ),
                    Operation::Install => crate::pack_store::download(target, discs, &stop, report, |stage, n, total| {
                        bytes.lock().unwrap().check(stage, n, total)
                    }),
                }
            })
            .unwrap_or_else(|_| Err("The installer stopped unexpectedly.".to_owned()));
            *done.lock().unwrap() = Some(result);
            ctx.request_repaint();
        });
        self.install_job = Some(job);
        self.install_status = None;
    }

    pub(super) fn both_discs_ready(&self) -> bool {
        self.checks.iter().all(|c| matches!(c, Some(Ok(()))))
    }

    pub(super) fn install_finished(&mut self) {
        let Some(job) = &self.install_job else { return };
        let Some(result) = job.lock().unwrap().take() else { return };
        self.install_job = None;
        if result.is_ok()
            && self.hd_progress.as_ref().is_some_and(|p| {
                p.operation == Operation::Install
                    || (p.operation == Operation::Import
                        && self
                            .pack_update
                            .as_ref()
                            .is_some_and(|r| r.version() == crate::pack_store::installed_version()))
            })
        {
            self.update_check = None;
            self.pack_update = None;
            self.menu_focus = 0;
        }
        let failed_verify = result.is_err() && self.hd_progress.as_ref().is_some_and(|p| p.operation == Operation::Verify);
        let installed = result.is_ok() && self.hd_progress.as_ref().is_some_and(|p| p.operation != Operation::Verify);
        self.hd_progress = None;
        self.hd_installed = !failed_verify && crate::pack_store::installed();
        self.hd_version = crate::pack_store::installed_version();
        if installed && self.hd_installed {
            self.news.pack_installed(&self.hd_version, self.edit.language);
        }
        self.saved_download = crate::pack_store::saved_bytes(self.pack_update.as_ref());
        self.install_status = Some(result);
        self.focus.reset();
    }

    pub(super) fn pack_controls(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        if let Some(p) = &self.hd_progress {
            let (phase, n, total, eta, disk) = {
                let progress = p.bytes.lock().unwrap();
                (progress.phase, progress.done, progress.total, progress.estimate(), progress.disk)
            };
            let downloading = phase == Operation::Install && n < total;
            let (action, n, total) = match (phase, disk) {
                (_, Some((PackCheck::Existing, checked, size))) =>
                    (lang.t("Checking existing files", "Verificando arquivos existentes"), checked, size),
                (_, Some((PackCheck::Reusing, built, size))) if n == total =>
                    (lang.t("Copying and verifying files", "Copiando e verificando arquivos"), built, size),
                (Operation::Verify, _) => (lang.t("Verifying pack", "Verificando pacote"), n, total),
                (Operation::Install, _) if n == total && total > 0 =>
                    (lang.t("Finishing download", "Concluindo download"), n, total),
                (Operation::Install, _) if total == 0 =>
                    (lang.t("Preparing download", "Preparando download"), n, total),
                (Operation::Install, _) =>
                    (lang.t("Downloading and verifying", "Baixando e verificando"), n, total),
                (Operation::Import, _) => (lang.t("Copying pack", "Copiando pacote"), n, total),
            };
            if total == 0 {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("{action}…"));
                });
            } else {
                let label = format!("{action}   {:.1}%", 100. * n as f64 / total as f64);
                ui.add(egui::ProgressBar::new(n as f32 / total as f32).text(label).animate(n == total));
                let mut detail = format!("{:.2} / {:.2} GiB", n as f64 / 1073741824., total as f64 / 1073741824.);
                if let Some(eta) = eta {
                    detail.push_str(&format!("   ·   {eta}"));
                }
                ui.label(detail);
                if downloading && let Some((PackCheck::Reusing, built, size)) = disk {
                    let label = lang.t("Pack assembled", "Pacote montado");
                    ui.weak(format!("{label}   {:.1}%", 100. * built as f64 / size as f64));
                }
            }
            if phase != Operation::Verify
                && self.focus.button(
                    ui,
                    if phase == Operation::Import {
                        lang.t("Cancel", "Cancelar")
                    } else {
                        lang.t("Pause download", "Pausar download")
                    },
                    !p.stop.load(std::sync::atomic::Ordering::Relaxed),
                )
            {
                p.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        } else {
            let ready = self.both_discs_ready();
            if self.hd_installed {
                ui.label(format!(
                    "{}  ·  v{}",
                    lang.t("HD Pack installed", "Pacote HD instalado"),
                    self.hd_version
                ));
            } else {
                ui.label(lang.t(
                    "The HD Pack is optional. You can play with the original artwork.",
                    "O Pacote HD é opcional. Você pode jogar com a arte original.",
                ));
            }
            ui.add_space(6.);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = 32.0;
                if self.hd_installed && self.focus.button(ui, lang.t("Verify", "Verificar"), true) {
                    self.start_install(ui.ctx(), Operation::Verify);
                }
                if (matches!(self.screen, super::Screen::Setup(4) | super::Screen::GraphicsDownload) || crate::recomplauncher::managed())
                    && self.focus.button(ui, lang.t("Browse for pack ZIP...", "Procurar pacote ZIP..."), ready)
                {
                    self.start_install(ui.ctx(), Operation::Import);
                }
                if !crate::pack_store::available() {
                    return;
                }
                let label = if self.saved_download > 0 {
                    lang.t("Resume download", "Retomar download")
                } else if self.pack_update.is_some() {
                    lang.t("Update pack", "Atualizar pacote")
                } else if self.hd_installed {
                    lang.t("Update / Repair", "Atualizar / Reparar")
                } else {
                    lang.t("Download HD Pack", "Baixar pacote HD")
                };
                if self.focus.button(ui, label, ready) {
                    self.start_install(ui.ctx(), Operation::Install);
                }
            });
            if self.saved_download > 0 {
                ui.weak(format!("{:.2} GiB {}", self.saved_download as f64 / 1073741824., lang.t("saved", "salvos")));
            }
            if self.saved_download == 0 && !self.hd_installed {
                ui.weak(format!("{:.2} GiB", crate::pack_store::release_size() as f64 / 1073741824.));
            }
            if !ready {
                ui.weak(
                    lang.t(
                        "Select both US discs in Setup to install.",
                        "Selecione os dois discos dos EUA para instalar.",
                    ),
                );
            } else if !self.hd_installed {
                ui.weak(lang.t(
                    "Choose a ZIP to verify and install it. The original is kept.",
                    "Escolha um ZIP para verificar e instalar. O original será mantido.",
                ));
            }
            if self.edit.scale <= 1 {
                ui.weak(lang.t(
                    "Select a resolution above 1× for HD artwork.",
                    "Selecione uma resolução acima de 1× para usar a arte HD.",
                ));
            }
        }
        if let Some(status) = &self.install_status {
            let (color, msg) = match status {
                Ok(s) => (accent(ui), s),
                Err(e) => (ui.visuals().error_fg_color, e),
            };
            egui::ScrollArea::vertical().id_salt("install_result").max_height(58.).show(ui, |ui| {
                ui.colored_label(color, msg);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_original_choice_only_saves_presentation() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("pe2-original-{}", std::process::id()));
        let path = dir.join("pe2.toml");
        remember_original(&path).unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(toml::from_str::<crate::config::Config>(&saved).unwrap().original_presentation());
        assert_eq!(saved.trim(), "[video]\noriginal_presentation = true");

        let before = "# user settings\n[video]\noriginal_presentation = false # style\nscale = 3\n[input]\ncontroller = 'auto'\n";
        fs::write(&path, before).unwrap();
        remember_original(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), before.replace("false", "true"));
        for invalid in ["[broken", "video = 3"] {
            fs::write(&path, invalid).unwrap();
            assert!(remember_original(&path).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn disk_work_is_separate_from_download_and_final_verification() {
        let mut p = Progress::new(Operation::Install);
        p.check(PackCheck::Existing, 42, 100);
        assert_eq!(p.disk, Some((PackCheck::Existing, 42, 100)));
        assert!(p.sample.is_none());
        p.update(Operation::Install, 1, 20);
        assert!(p.disk.is_none());
        p.check(PackCheck::Reusing, 74, 100);
        assert_eq!((p.done, p.total), (1, 20));
        p.check(PackCheck::Final, 0, 100);
        assert!(p.phase == Operation::Verify && p.disk.is_none() && p.sample.is_none());
    }

    #[test]
    fn speed_excludes_resume_bytes_and_resets_on_retry_or_verification() {
        let mut p = Progress::new(Operation::Install);
        p.update(Operation::Install, 800_000_000, 900_000_000);
        assert!(p.estimate().is_none());
        p.sample = Some((Instant::now() - std::time::Duration::from_secs(1), p.done));
        p.update(Operation::Install, 810_000_000, 900_000_000);
        assert!(p.speed > 0. && p.speed <= 10_000_000.);
        assert!(p.estimate().unwrap().contains("MB/s"));
        p.update(Operation::Install, 805_000_000, 900_000_000);
        assert!(p.estimate().is_none());
        p.update(Operation::Verify, 0, 900_000_000);
        assert!(p.estimate().is_none() && p.sample.is_none());
    }
}
