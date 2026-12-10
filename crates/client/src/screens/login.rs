//! Login screen with a small sign-up form (Fig 1, SPEC S1).
//!
//! Both forms talk to the account service, which reads and writes the global primary.

use common::api::AccountInfo;
use eframe::egui::{self, RichText};

use crate::api::Api;
use crate::task::{Task, take};
use crate::theme;

/// Which form is shown.
#[derive(PartialEq, Eq, Clone, Copy)]
enum Mode {
    SignIn,
    SignUp,
}

/// State of the login screen.
pub struct LoginScreen {
    mode: Mode,
    email: String,
    nickname: String,
    password: String,
    message: Option<(bool, String)>,
    login_task: Option<Task<(Api, AccountInfo)>>,
    signup_task: Option<Task<AccountInfo>>,
}

/// What the app should do after a frame of the login screen.
pub enum LoginOutcome {
    /// Stay on this screen.
    Stay,
    /// Login succeeded: continue with this API session and account.
    LoggedIn(Api, AccountInfo),
}

impl LoginScreen {
    /// A fresh login screen, optionally with a message (e.g. "logged out").
    ///
    /// **Inputs:** `message`. **Output:** the screen state.
    pub fn new(message: Option<(bool, String)>) -> LoginScreen {
        LoginScreen {
            mode: Mode::SignIn,
            email: String::new(),
            nickname: String::new(),
            password: String::new(),
            message,
            login_task: None,
            signup_task: None,
        }
    }

    /// Draws the screen and handles finished requests.
    ///
    /// **Inputs:** `ui`; `api` – client used for new requests (cloned into worker threads).
    /// **Output:** [`LoginOutcome`].
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api) -> LoginOutcome {
        if let Some(r) = take(&mut self.signup_task) {
            match r {
                Ok(acc) => {
                    self.message = Some((
                        false,
                        format!("Account {} created – you can sign in now.", acc.nickname),
                    ));
                    self.mode = Mode::SignIn;
                    self.password.clear();
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.login_task) {
            match r {
                Ok((api, acc)) => return LoginOutcome::LoggedIn(api, acc),
                Err(e) => self.message = Some((true, e)),
            }
        }
        let busy = self.login_task.is_some() || self.signup_task.is_some();

        ui.columns(2, |cols| {
            cols[0].add_space(80.0);
            cols[0].label(
                RichText::new("WORLD OF\nAMAZING HEROES")
                    .color(theme::GOLD)
                    .size(44.0)
                    .strong(),
            );
            cols[0].label(RichText::new("F O R G E   Y O U R   L E G E N D").size(14.0));
            cols[0].add_space(12.0);
            cols[0]
                .label("Level your skills, gather your guild and explore a living fantasy world.");

            cols[1].add_space(60.0);
            theme::card(&mut cols[1], |ui| {
                ui.set_max_width(380.0);
                let heading = if self.mode == Mode::SignIn {
                    "Sign In"
                } else {
                    "Create Account"
                };
                ui.label(theme::title(heading));
                ui.label("One account for every region and realm.");
                ui.add_space(10.0);

                ui.label("Email");
                ui.add(
                    egui::TextEdit::singleline(&mut self.email)
                        .hint_text("aria@woah.test")
                        .desired_width(f32::INFINITY),
                );
                if self.mode == Mode::SignUp {
                    ui.label("Nickname (3–16 letters, digits or _)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.nickname).desired_width(f32::INFINITY),
                    );
                }
                ui.label("Password");
                let pw = ui.add(
                    egui::TextEdit::singleline(&mut self.password)
                        .password(true)
                        .desired_width(f32::INFINITY),
                );
                let enter = pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.add_space(8.0);

                let label = if self.mode == Mode::SignIn {
                    "Log In"
                } else {
                    "Create account"
                };
                let clicked = ui
                    .add_enabled_ui(!busy, |ui| theme::primary_button(ui, label))
                    .inner
                    .clicked();
                if (clicked || enter) && !busy {
                    self.message = None;
                    let (api, email, nick, pw) = (
                        api.clone(),
                        self.email.clone(),
                        self.nickname.clone(),
                        self.password.clone(),
                    );
                    let ctx = ui.ctx().clone();
                    if self.mode == Mode::SignIn {
                        self.login_task = Some(Task::spawn(&ctx, move || {
                            let mut api = api;
                            let acc = api.login(&email, &pw)?;
                            Ok((api, acc))
                        }));
                    } else {
                        self.signup_task =
                            Some(Task::spawn(&ctx, move || api.register(&email, &nick, &pw)));
                    }
                }
                if busy {
                    ui.spinner();
                }
                theme::message(ui, &self.message);
                ui.add_space(8.0);
                let switch = if self.mode == Mode::SignIn {
                    "New to the realm? Create a free account"
                } else {
                    "Already have an account? Sign in"
                };
                if ui.link(switch).clicked() {
                    self.mode = if self.mode == Mode::SignIn {
                        Mode::SignUp
                    } else {
                        Mode::SignIn
                    };
                    self.message = None;
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").color(theme::GREEN));
                    ui.label(format!("Account service {}", api.account_url()));
                    theme::db_badge(ui, "global-primary");
                });
            });
        });
        LoginOutcome::Stay
    }
}
