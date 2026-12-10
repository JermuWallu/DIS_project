//! The client application: holds the session and switches between screens.

use common::api::AccountInfo;
use eframe::egui;

use crate::api::Api;
use crate::screens::login::{LoginOutcome, LoginScreen};
use crate::theme;

/// The screen currently shown.
enum Screen {
    Login(LoginScreen),
    /// Logged in; later tasks replace this with region/realm select and the staff consoles.
    Home,
}

/// The eframe application.
pub struct WoahApp {
    api: Api,
    account: Option<AccountInfo>,
    screen: Screen,
}

impl WoahApp {
    /// Creates the app and applies the theme.
    ///
    /// **Inputs:** `cc` – eframe creation context; `account_url` – account service URL.
    /// **Output:** the app.
    pub fn new(cc: &eframe::CreationContext<'_>, account_url: &str) -> WoahApp {
        theme::apply(&cc.egui_ctx);
        WoahApp {
            api: Api::new(account_url),
            account: None,
            screen: Screen::Login(LoginScreen::new(None)),
        }
    }

    /// Draws the top bar with the logged-in account and a log-out button.
    ///
    /// **Inputs:** `ui`. **Output:** `true` if the user clicked "Log out".
    fn top_bar(&mut self, ui: &mut egui::Ui) -> bool {
        let mut logout = false;
        egui::Panel::top("top").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("🛡 World of Amazing Heroes")
                        .color(theme::GOLD)
                        .strong(),
                );
                if let Some(acc) = &self.account {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        logout = ui.button("Log out").clicked();
                        ui.label(format!("{} · {}", acc.nickname, acc.role.as_str()));
                    });
                }
            });
        });
        logout
    }
}

impl eframe::App for WoahApp {
    /// Draws one frame of the current screen.
    ///
    /// **Inputs:** `ui` – root UI; `_frame` – eframe frame. **Output:** none.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.top_bar(ui) {
            self.api.logout();
            self.account = None;
            self.screen = Screen::Login(LoginScreen::new(Some((false, "Logged out.".into()))));
        }
        egui::CentralPanel::default().show(ui, |ui| match &mut self.screen {
            Screen::Login(login) => {
                if let LoginOutcome::LoggedIn(api, acc) = login.show(ui, &self.api) {
                    self.api = api;
                    self.account = Some(acc);
                    self.screen = Screen::Home;
                }
            }
            Screen::Home => {
                if let Some(acc) = &self.account {
                    ui.label(theme::title(&format!("Welcome, {}", acc.nickname)));
                    ui.label(format!(
                        "Role: {} · status: {}",
                        acc.role.as_str(),
                        acc.status
                    ));
                }
            }
        });
    }
}
