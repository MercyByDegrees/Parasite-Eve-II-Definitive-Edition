//! First-run pack choice and maintenance share one worker and progress display.
use super::{Launcher, accent, egui};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Install,
    Import,
    Verify,
}

#[derive(Clone)]
pub(super) struct PackProgress {
    operation: Operation,
    bytes: Arc<Mutex<(Operation, u64, u64)>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Launcher {
    pub(super) fn setup_header(&self, ui: &mut egui::Ui, step: u8) {
        let lang = self.lang();
        if step != 3
            && let Some(art) = &self.art
        {
            let size = art.logo.size_vec2();
            let h = 138.0_f32.min(ui.available_width() * size.y / size.x);
            ui.vertical_centered(|ui| {
                ui.image((art.logo.id(), egui::vec2(h * size.x / size.y, h)));
            });
            ui.add_space(14.0);
        }
        ui.horizontal(|ui| {
            ui.heading(lang.t("Setup", "Configuração inicial"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = format!("{} {} / 5", lang.t("Step", "Passo"), step + 1);
                ui.label(egui::RichText::new(label).color(accent(ui)));
            });
        });
        ui.add_space(5.0);
        let (line, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 3.0), egui::Sense::hover());
        let width = (line.width() - 16.0) / 5.0;
        for i in 0..5 {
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
                if self.screen == super::Screen::Main && self.menu_focus == 4 {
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

    pub(super) fn update_screen(&mut self, ui: &mut egui::Ui) {
        self.install_finished();
        let lang = self.lang();
        ui.heading("Definitive Pack");
        ui.add_space(12.);
        if let Some(next) = &self.pack_update {
            ui.label(format!("v{}   ·   {:.2} GiB", next.version(), next.size as f64 / 1073741824.));
        }
        self.pack_controls(ui);
        if self.install_job.is_none() {
            super::to_bottom(ui);
            if self.focus.button(ui, lang.t("Back", "Voltar"), true) {
                self.go(super::Screen::Main);
            }
        }
    }

    fn start_install(&mut self, ctx: &egui::Context, action: Operation) {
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
        let bytes = Arc::new(Mutex::new((action, 0, 0)));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.hd_progress = Some(PackProgress { operation: action, bytes: bytes.clone(), stop: stop.clone() });
        let discs = self.edit.discs.clone();
        let target = self.pack_update.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(|| {
                let report = |n, total| *bytes.lock().unwrap() = (action, n, total);
                match action {
                    Operation::Verify => crate::pack_store::verify(report),
                    Operation::Import => crate::pack_store::import_zip(
                        local.as_deref().ok_or("Choose a ZIP.")?,
                        target.as_ref(),
                        &stop,
                        report,
                        |n, total| *bytes.lock().unwrap() = (Operation::Verify, n, total),
                    ),
                    Operation::Install => crate::pack_store::download(target, discs, &stop, report, |n, total| {
                        *bytes.lock().unwrap() = (Operation::Verify, n, total)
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

    fn both_discs_ready(&self) -> bool {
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
        self.hd_progress = None;
        self.hd_installed = crate::pack_store::installed();
        self.hd_version = crate::pack_store::installed_version();
        self.saved_download = crate::pack_store::saved_bytes(self.pack_update.as_ref());
        self.install_status = Some(result);
        self.focus.reset();
    }

    pub(super) fn pack_controls(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        if let Some(p) = &self.hd_progress {
            let (phase, n, total) = *p.bytes.lock().unwrap();
            let action = match phase {
                Operation::Verify => lang.t("Verifying", "Verificando"),
                Operation::Install => lang.t("Downloading", "Baixando"),
                Operation::Import => lang.t("Copying pack", "Copiando pacote"),
            };
            let label = if total == 0 {
                format!("{action}…")
            } else {
                format!(
                    "{action}   {:.1}%   ·   {:.2} / {:.2} GiB",
                    100. * n as f64 / total as f64,
                    n as f64 / 1073741824.,
                    total as f64 / 1073741824.
                )
            };
            ui.add(egui::ProgressBar::new(n as f32 / total.max(1) as f32).text(label));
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
                    lang.t("Definitive Pack installed", "Pacote Definitive instalado"),
                    self.hd_version
                ));
            } else {
                ui.label(lang.t(
                    "Add HD environments, characters, equipment, menus and cinematics.",
                    "Adicione cenários, personagens, equipamentos, menus e vídeos em HD.",
                ));
            }
            ui.add_space(6.);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = 32.0;
                if self.hd_installed && self.focus.button(ui, lang.t("Verify", "Verificar"), true) {
                    self.start_install(ui.ctx(), Operation::Verify);
                }
                if self.screen == super::Screen::Setup(4)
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
                    lang.t("Download Definitive Pack", "Baixar pacote Definitive")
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
