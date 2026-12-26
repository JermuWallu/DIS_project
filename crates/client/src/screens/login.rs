//! Login screen with a small sign-up form (Fig 1, SPEC S1).
//!
//! Both forms talk to the account service, which reads and writes the global primary.

use common::api::AccountInfo;
use eframe::egui::{self, RichText};

use crate::api::Api;
use crate::emails::EmailHistory;
use crate::logo::Logo;
use crate::task::{Task, take};
use crate::theme;

/// The button that opens the list of emails.
const DROP_DOWN: &str = "⏷";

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
    emails: EmailHistory,
    login_task: Option<Task<(Api, AccountInfo, String)>>,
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
            emails: EmailHistory::open(EmailHistory::default_path()),
            login_task: None,
            signup_task: None,
        }
    }

    /// Draws the screen and handles finished requests.
    ///
    /// **Inputs:** `ui`; `api` – client used for new requests (cloned into worker threads); `logo`.
    /// **Output:** [`LoginOutcome`].
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api, logo: &Logo) -> LoginOutcome {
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
                Ok((api, acc, email)) => {
                    self.emails.remember(&email);
                    return LoginOutcome::LoggedIn(api, acc);
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
        let busy = self.login_task.is_some() || self.signup_task.is_some();

        ui.columns(2, |cols| {
            cols[0].add_space(40.0);
            logo.show(&mut cols[0], 240.0);
            cols[0].add_space(16.0);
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
                let picked = self.email_field(ui);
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
                if picked {
                    pw.request_focus();
                }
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
                            Ok((api, acc, email))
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

    /// Draws the email field, with a list of known emails when signing in.
    ///
    /// **Inputs:** `ui`. **Output:** true in the frame in which an email was picked from the list.
    fn email_field(&mut self, ui: &mut egui::Ui) -> bool {
        let field = egui::TextEdit::singleline(&mut self.email)
            .hint_text("aria@woah.test")
            .desired_width(f32::INFINITY);
        if self.mode == Mode::SignUp {
            ui.add(field);
            return false;
        }
        // Right to left, so that Tab still goes from the email to the password.
        let row_size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        let row = ui.allocate_ui_with_layout(row_size, layout, |ui| {
            let open = ui.button(DROP_DOWN).on_hover_text("Choose an email");
            ui.add(field);
            open
        });
        let mut picked = None;
        egui::Popup::menu(&row.inner)
            .anchor(row.response.rect)
            .width(row.response.rect.width())
            .show(|ui| {
                // As wide as the field, whatever the longest email is.
                let margin = ui.spacing().menu_margin.sum().x;
                ui.set_min_width(row.response.rect.width() - margin);
                for email in self.emails.choices() {
                    if ui.selectable_label(email == self.email, &email).clicked() {
                        picked = Some(email);
                    }
                }
            });
        match picked {
            Some(email) => {
                self.email = email;
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emails::{
        DEMO_EMAILS,
        tests::{temp_file, temp_file_path},
    };
    use common::auth::Role;
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2, Rect, Shape, vec2};

    /// A login screen that keeps its emails in a file of its own.
    ///
    /// **Inputs:** `name` – unique per test. **Output:** the screen.
    fn screen(name: &str) -> LoginScreen {
        LoginScreen {
            emails: EmailHistory::open(Some(temp_file(name))),
            ..LoginScreen::new(None)
        }
    }

    /// Draws one frame. **Inputs:** `ctx`, `s`; `events` – what the user does.
    /// **Output:** the texts on the screen with the centre of each.
    fn frame(ctx: &egui::Context, s: &mut LoginScreen, events: Vec<Event>) -> Vec<(String, Pos2)> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
            focused: true,
            events,
            ..Default::default()
        };
        let (api, logo) = (Api::new("http://localhost:1"), Logo::new(ctx));
        let mut out = ctx.run_ui(input, |ui| {
            s.show(ui, &api, &logo);
        });
        out.textures_delta.clear(); // nothing is painted
        let mut texts = vec![];
        for clipped in out.shapes {
            let shapes = match clipped.shape {
                Shape::Vec(v) => v,
                one => vec![one],
            };
            for shape in shapes {
                if let Shape::Text(t) = shape {
                    texts.push((
                        t.galley.text().to_string(),
                        t.visual_bounding_rect().center(),
                    ));
                }
            }
        }
        texts
    }

    /// Clicks on a text and lets the screen settle. **Inputs:** `ctx`, `s`; `text` – exact text.
    /// **Output:** the texts on the screen afterwards. **Errors:** panics if it isn't there.
    fn click(ctx: &egui::Context, s: &mut LoginScreen, text: &str) -> Vec<(String, Pos2)> {
        let texts = frame(ctx, s, vec![]);
        let pos = texts.iter().rfind(|(t, _)| t == text);
        let pos = pos.unwrap_or_else(|| panic!("no {text:?} in {texts:?}")).1;
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(ctx, s, vec![Event::PointerMoved(pos), button(true)]);
        frame(ctx, s, vec![button(false)]);
        frame(ctx, s, vec![]);
        frame(ctx, s, vec![])
    }

    /// Picking an email fills it in, closes the list and moves on to the password.
    #[test]
    fn picking_an_email_leaves_only_the_password() {
        let (ctx, mut s) = (egui::Context::default(), screen("pick"));
        let has = |texts: &[(String, Pos2)], text: &str| texts.iter().any(|(t, _)| t == text);
        let closed = frame(&ctx, &mut s, vec![]);
        assert!(!has(&closed, "rowan@woah.test"), "closed at first");
        let open = click(&ctx, &mut s, DROP_DOWN);
        for email in DEMO_EMAILS {
            assert!(has(&open, email), "{email} is offered");
        }
        let after = click(&ctx, &mut s, "rowan@woah.test");
        assert_eq!(s.email, "rowan@woah.test");
        assert!(!has(&after, "eira@woah.test"), "closed again");
        frame(&ctx, &mut s, vec![Event::Text("woah-demo".into())]);
        assert_eq!(s.password, "woah-demo");
    }

    /// Tab goes from the email straight to the password, as before the list existed.
    #[test]
    fn tab_goes_from_email_to_password() {
        let (ctx, mut s) = (egui::Context::default(), screen("tab"));
        click(&ctx, &mut s, "aria@woah.test"); // the hint text of the empty email field
        frame(&ctx, &mut s, vec![Event::Text("a@b.test".into())]);
        let tab = |pressed| Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(&ctx, &mut s, vec![tab(true), tab(false)]);
        frame(&ctx, &mut s, vec![]);
        frame(&ctx, &mut s, vec![Event::Text("secret".into())]);
        assert_eq!(
            (s.email.as_str(), s.password.as_str()),
            ("a@b.test", "secret")
        );
    }

    /// A new account needs a new email, so the sign-up form has no list.
    #[test]
    fn sign_up_has_no_list() {
        let (ctx, mut s) = (egui::Context::default(), screen("signup"));
        assert!(
            frame(&ctx, &mut s, vec![])
                .iter()
                .any(|(t, _)| t == DROP_DOWN)
        );
        s.mode = Mode::SignUp;
        assert!(
            !frame(&ctx, &mut s, vec![])
                .iter()
                .any(|(t, _)| t == DROP_DOWN)
        );
    }

    /// An email is remembered when its login succeeds, and not when it is refused.
    #[test]
    fn only_successful_logins_are_remembered() {
        let ctx = egui::Context::default();
        let account = AccountInfo {
            account_id: 2,
            nickname: "Kelvorn".into(),
            role: Role::Player,
            status: "active".into(),
        };
        for (name, ok) in [("accepted", true), ("refused", false)] {
            let mut s = screen(name);
            let account = account.clone();
            s.email = "typed-later@woah.test".into();
            s.login_task = Some(Task::spawn(&ctx, move || match ok {
                true => Ok((
                    Api::new("http://localhost:1"),
                    account,
                    "kelvorn@woah.test".into(),
                )),
                false => Err("invalid email or password".into()),
            }));
            while s.login_task.is_some() {
                frame(&ctx, &mut s, vec![]);
            }
            let stored = EmailHistory::open(Some(temp_file_path(name))).choices();
            assert_eq!(
                stored.contains(&"kelvorn@woah.test".to_string()),
                ok,
                "{name}"
            );
            assert!(!stored.contains(&"typed-later@woah.test".to_string()));
        }
    }
}
