//! Account actions are immediate. Casual tracking and popup preferences
//! participate in Settings' Save/Cancel and pe2.toml.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use super::{Focus, Lang, accent, egui};
use crate::ra::credentials;

// Do not clone, log or persist the password. Wipe the owned input buffer
// (including deleted characters) and any token discarded on cancellation.
#[derive(Default)]
struct Secret(String);

impl Drop for Secret {
    fn drop(&mut self) {
        // SAFETY: exclusively owned storage. Zero bytes are valid UTF-8,
        // and the string is not accessed again until the wipe is complete.
        let bytes = unsafe { self.0.as_mut_vec() };
        for i in 0..bytes.capacity() {
            unsafe { bytes.as_mut_ptr().add(i).write_volatile(0) };
        }
    }
}

#[derive(Default)]
enum Status {
    #[default]
    Unchecked,
    SignedOut,
    Pending(Receiver<Option<(String, Secret)>>),
    SignedIn(String),
    Unavailable,
}

#[derive(Default)]
pub(super) struct Account {
    status: Status,
    username: String,
    password: Secret,
    error: Option<&'static str>,
}

impl Account {
    pub(super) fn signing_in(&self) -> bool {
        matches!(self.status, Status::Pending(_))
    }

    fn load(&mut self) {
        self.error = None;
        // Automated launcher pictures must not read or display an account.
        if std::env::var_os("PE2_LAUNCHER_SHOT").is_some() {
            self.status = Status::SignedOut;
            return;
        }
        self.status = match credentials::read() {
            Ok(Some((user, token))) => {
                drop(Secret(token));
                Status::SignedIn(user)
            }
            Ok(None) => Status::SignedOut,
            Err(_) => Status::Unavailable,
        };
    }

    fn sign_in(&mut self) {
        if std::env::var_os("PE2_LAUNCHER_SHOT").is_some() {
            return;
        }
        let user = self.username.trim().to_owned();
        let password = std::mem::take(&mut self.password);
        let (tx, rx) = mpsc::channel();
        // The launcher already repaints every 50 ms. The worker owns no
        // UI handle and has no way to commit a late or canceled sign-in.
        let worker = std::thread::Builder::new().name("ra-login".into()).spawn(move || {
            let result = crate::ra::authenticate(&user, &password.0);
            drop(password);
            let _ = tx.send(result.ok().map(|(name, token)| (name, Secret(token))));
        });
        if worker.is_ok() {
            self.error = None;
            self.status = Status::Pending(rx);
        } else {
            self.error = Some("Could not start sign-in. Please try again.");
        }
    }

    pub(super) fn poll(&mut self) {
        let Status::Pending(rx) = &self.status else { return };
        match rx.try_recv() {
            Err(TryRecvError::Empty) => {}
            Ok(Some((user, token))) => {
                if credentials::write(&user, &token.0).is_ok() {
                    self.username.clear();
                    self.status = Status::SignedIn(user);
                } else {
                    self.status = Status::SignedOut;
                    self.error = Some("Windows Credential Manager could not save your sign-in. Please try again.");
                }
            }
            Ok(None) | Err(TryRecvError::Disconnected) => {
                self.status = Status::SignedOut;
                self.error = Some("Sign-in failed. Check your username, password and connection.");
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, focus: &mut Focus, enabled: &mut bool, lang: Lang) {
        ui.horizontal(|ui| {
            focus.checkbox(ui, enabled, "RetroAchievements", true);
            ui.colored_label(
                accent(ui),
                lang.t("Casual · Saves achievements to your account", "Casual · Salva conquistas na sua conta"),
            );
        });
        if !*enabled {
            if !matches!(self.status, Status::Unchecked) {
                *self = Self::default();
            }
            return;
        }
        if matches!(self.status, Status::Unchecked) {
            self.load();
        }
        match &self.status {
            Status::Unchecked => {}
            Status::SignedOut => {
                self.form(ui, focus, lang);
                ui.weak(lang.t(
                    "Windows Credential Manager saves your username and token on this PC. Choose Save to enable Casual mode.",
                    "Entrar salva usuário e token no Gerenciador de Credenciais do Windows neste PC. Salvar ativa o modo Casual.",
                ));
            }
            Status::Pending(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(lang.t("Signing in…", "Entrando…"));
                    if focus.button(ui, lang.t("Cancel sign-in", "Cancelar entrada"), true) {
                        self.status = Status::SignedOut;
                    }
                });
            }
            Status::SignedIn(_) | Status::Unavailable => {
                ui.horizontal(|ui| {
                    if let Status::SignedIn(user) = &self.status {
                        ui.label(lang.t("Signed in as", "Conectado como"));
                        ui.add_sized([200.0, 20.0], egui::Label::new(egui::RichText::new(user).strong()).truncate());
                    } else {
                        ui.label("Could not read the saved sign-in in Windows Credential Manager.");
                        if focus.button(ui, lang.t("Retry", "Tentar de novo"), true) {
                            self.status = Status::Unchecked;
                        }
                    }
                    if focus.button(ui, lang.t("Sign out", "Sair da conta"), true) {
                        if credentials::delete().is_ok() {
                            *self = Self::default();
                            self.status = Status::SignedOut;
                        } else {
                            self.error = Some("Could not remove the saved sign-in. Please try signing out again.");
                        }
                    }
                });
                ui.weak(lang.t(
                    "Signing out removes the saved login immediately. Turning off RetroAchievements keeps it.",
                    "Sair da conta remove o login salvo na hora. Desativar RetroAchievements mantém o login.",
                ));
            }
        }
        if let Some(message) = self.error {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
    }

    fn form(&mut self, ui: &mut egui::Ui, focus: &mut Focus, lang: Lang) {
        ui.horizontal(|ui| {
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let label = ui.label(lang.t("Username", "Usuário"));
            let name = ui
                .add(egui::TextEdit::singleline(&mut self.username).id_salt("ra-user").desired_width(170.0))
                .labelled_by(label.id);
            if focus.item(ui, &name, false) && std::mem::take(&mut focus.accept) {
                name.request_focus();
            }
            let label = ui.label(lang.t("Password", "Senha"));
            // Avoid reallocating the input buffer as each character arrives.
            if self.password.0.capacity() == 0 {
                self.password.0.reserve(128);
            }
            let mut edit = egui::TextEdit::singleline(&mut self.password.0)
                .id_salt("ra-password")
                .password(true)
                .desired_width(190.0)
                .show(ui);
            // Masking alone still leaves an undo history in egui's memory.
            edit.state.clear_undoer();
            let pass = egui::Response::clone(&edit.response).labelled_by(label.id);
            if (focus.item(ui, &pass, false) && std::mem::take(&mut focus.accept)) || (name.lost_focus() && enter) {
                pass.request_focus();
            }
            // Use the same single, masked TextEdit path as Ctrl+V / Shift+Insert.
            // The platform supplies the paste event on the next frame.
            pass.context_menu(|menu| {
                if menu.button(lang.t("Paste", "Colar")).clicked() {
                    menu.close();
                    pass.request_focus();
                    menu.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                }
            });
            let ready = !self.username.trim().is_empty() && !self.password.0.is_empty();
            if focus.button(ui, lang.t("Sign in", "Entrar"), ready) || (ready && pass.lost_focus() && enter) {
                self.sign_in();
            }
        });
    }
}

pub(crate) fn needs_sign_in() -> bool {
    if crate::config::get().general.retroachievements != Some(true) {
        return false;
    }
    let mut account = Account::default();
    account.load();
    matches!(account.status, Status::SignedOut)
}

impl super::Launcher {
    pub(super) fn finish_startup(&self, ctx: &egui::Context, code: u8) {
        self.startup_result.store(code, std::sync::atomic::Ordering::SeqCst);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    pub(super) fn sign_in_screen(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        ui.heading("RetroAchievements");
        ui.colored_label(accent(ui), lang.t("Casual · Saves achievements to your account", "Casual · Salva conquistas na sua conta"));
        ui.add_space(14.);
        ui.label(lang.t(
            "Sign in to start tracking. Windows Credential Manager stores your username and token on this PC.",
            "Entre para registrar conquistas. O Gerenciador de Credenciais do Windows salva seu usuário e token neste PC.",
        ));
        ui.add_space(18.);
        if self.ra_account.signing_in() {
            ui.spinner();
            ui.label(lang.t("Signing in…", "Entrando…"));
        } else {
            self.ra_account.form(ui, &mut self.focus, lang);
            if let Some(message) = self.ra_account.error {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
        }
        ui.add_space(20.);
        if self.focus.button(ui, lang.t("Play without tracking", "Jogar sem registrar conquistas"), true) {
            self.finish_startup(ui.ctx(), crate::recomplauncher::WITHOUT_TRACKING);
            return;
        }
        // A cancelled or closed prompt must never save a late login response.
        if !ui.input(|i| i.viewport().close_requested()) {
            self.ra_account.poll();
            if matches!(self.ra_account.status, Status::SignedIn(_)) {
                self.finish_startup(ui.ctx(), 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, RawInput, ViewportCommand};

    // A headless context cannot read the user's clipboard or sign into an account.
    fn frame(ctx: &Context, account: &mut Account, mut focus: Focus, events: Vec<Event>) -> egui::FullOutput {
        ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
            focus.counting = 0;
            account.form(ui, &mut focus, Lang::En);
        })
    }

    #[test]
    fn paste_action_targets_password_only_and_masks_the_result() {
        let ctx = Context::default();
        let mut account = Account::default();
        let label = |out: &egui::FullOutput, name: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == name => Some(t.galley.rect.translate(t.pos.to_vec2())),
                _ => None,
            })
        };
        let click = |pos, button| {
            let press = |pressed| Event::PointerButton { pos, button, pressed, modifiers: Default::default() };
            vec![Event::PointerMoved(pos), press(true), press(false)]
        };
        let out = frame(&ctx, &mut account, Focus::default(), vec![]);
        assert!(label(&out, "Paste").is_none());
        let field = label(&out, "Password").unwrap().right_center() + egui::vec2(32.0, 0.0);
        frame(&ctx, &mut account, Focus::default(), click(field, egui::PointerButton::Secondary));
        let menu = frame(&ctx, &mut account, Focus::default(), vec![]);
        let paste = label(&menu, "Paste").unwrap().center();
        let output = frame(&ctx, &mut account, Focus::default(), click(paste, egui::PointerButton::Primary));
        let requests = output.viewport_output.values().flat_map(|v| &v.commands);
        assert_eq!(requests.filter(|c| matches!(c, ViewportCommand::RequestPaste)).count(), 1);
        let dummy = "  Démo!4$+演  ";
        let output = frame(&ctx, &mut account, Focus::default(), vec![Event::Paste(dummy.into())]);
        assert!(account.username.is_empty());
        assert!(account.password.0 == dummy);
        assert!(!format!("{:?}", output.shapes).contains("Démo"));
        let select_all = Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        let output = frame(&ctx, &mut account, Focus::default(), vec![select_all, Event::Copy]);
        assert!(!output.platform_output.commands.iter().any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(_))));
        frame(&ctx, &mut account, Focus::default(), vec![Event::Paste("replacement".into())]);
        assert!(account.password.0 == "replacement");
    }

    #[test]
    fn paste_requires_focus_and_disabling_drops_the_input() {
        let ctx = Context::default();
        let mut account = Account { status: Status::SignedOut, ..Default::default() };
        let paste = || vec![Event::Paste("test-only".into())];
        frame(&ctx, &mut account, Focus::default(), paste());
        assert!(account.password.0.is_empty() && account.username.is_empty());
        frame(&ctx, &mut account, Focus { at: 1, accept: true, ..Default::default() }, vec![]);
        frame(&ctx, &mut account, Focus::default(), paste());
        assert!(account.password.0 == "test-only");
        let mut enabled = false;
        let _ = ctx.run_ui(RawInput::default(), |ui| {
            account.show(ui, &mut Focus::default(), &mut enabled, Lang::En);
        });
        assert!(account.password.0.is_empty());
    }
}
