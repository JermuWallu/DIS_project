//! The client application: holds the session and switches between screens.

use common::api::AccountInfo;
use common::auth::Role;
use eframe::egui;

use crate::api::Api;
use crate::friends::Friends;
use crate::logo::Logo;
use crate::screens::admin::AdminScreen;
use crate::screens::login::{LoginOutcome, LoginScreen};
use crate::screens::moderator::ModeratorScreen;
use crate::screens::play::{PlayOutcome, PlayScreen};
use crate::screens::realm_select::{RealmOutcome, RealmSelectScreen};
use crate::theme;

/// The screen currently shown.
enum Screen {
    Login(LoginScreen),
    RealmSelect(Box<RealmSelectScreen>),
    Play(Box<PlayScreen>),
    Moderator(Box<ModeratorScreen>),
    Admin(Box<AdminScreen>),
}

/// The eframe application.
pub struct WoahApp {
    api: Api,
    account: Option<AccountInfo>,
    /// Kept across all screens: in the menus, reading it tells the servers that the player is online.
    friends: Friends,
    screen: Screen,
    logo: Logo,
}

impl WoahApp {
    /// Creates the app and applies the theme.
    ///
    /// **Inputs:** `cc` – eframe creation context; `account_url` – account service URL; `udp_loss` –
    /// percentage of UDP packets to throw away. **Output:** the app.
    pub fn new(cc: &eframe::CreationContext<'_>, account_url: &str, udp_loss: u8) -> WoahApp {
        theme::apply(&cc.egui_ctx);
        let mut api = Api::new(account_url);
        api.udp_loss = udp_loss;
        WoahApp {
            api,
            account: None,
            friends: Friends::default(),
            screen: Screen::Login(LoginScreen::new(None)),
            logo: Logo::new(&cc.egui_ctx),
        }
    }

    /// Draws the top bar with navigation, the logged-in account and a log-out button.
    ///
    /// **Inputs:** `ui`. **Output:** the navigation the user asked for, if any.
    fn top_bar(&mut self, ui: &mut egui::Ui) -> Option<Nav> {
        let mut nav = None;
        egui::Panel::top("top").show(ui, |ui| {
            ui.horizontal(|ui| {
                self.logo.show(ui, 20.0);
                ui.label(
                    egui::RichText::new("World of Amazing Heroes")
                        .color(theme::GOLD)
                        .strong(),
                );
                if let Some(acc) = &self.account {
                    ui.separator();
                    if ui.button("Realms").clicked() {
                        nav = Some(Nav::Realms);
                    }
                    if acc.role >= Role::Moderator && ui.button("🛡 Moderator console").clicked()
                    {
                        nav = Some(Nav::Moderator);
                    }
                    if acc.role >= Role::Admin && ui.button("🌍 World editor").clicked() {
                        nav = Some(Nav::Admin);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Log out").clicked() {
                            nav = Some(Nav::Logout);
                        }
                        ui.label(format!("{} · {}", acc.nickname, acc.role.as_str()));
                    });
                }
            });
        });
        nav
    }
}

/// Navigation requested from the top bar.
enum Nav {
    Realms,
    Moderator,
    Admin,
    Logout,
}

impl eframe::App for WoahApp {
    /// Draws one frame of the current screen.
    ///
    /// **Inputs:** `ui` – root UI; `_frame` – eframe frame. **Output:** none.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        match self.top_bar(ui) {
            Some(Nav::Logout) => {
                self.api.logout();
                self.account = None;
                self.friends = Friends::default();
                self.screen = Screen::Login(LoginScreen::new(Some((false, "Logged out.".into()))));
            }
            Some(Nav::Realms) => {
                self.screen = Screen::RealmSelect(Box::new(RealmSelectScreen::new(&ctx, &self.api)))
            }
            Some(Nav::Moderator) => {
                if let Some(acc) = &self.account {
                    self.screen = Screen::Moderator(Box::new(ModeratorScreen::new(
                        &ctx,
                        &self.api,
                        acc.account_id,
                        acc.role,
                    )));
                }
            }
            Some(Nav::Admin) => {
                self.screen = Screen::Admin(Box::new(AdminScreen::new(&ctx, &self.api)));
            }
            None => {}
        }
        if self.account.is_some() {
            let needed = match &self.screen {
                Screen::Play(play) => play.shows_friends(),
                _ => true,
            };
            self.friends.poll(&ctx, &self.api, needed);
        }
        // The town fills the window; every other screen is a page that can scroll.
        if let Screen::Play(play) = &mut self.screen {
            match (play.show(ui, &self.api, &mut self.friends), &self.account) {
                (PlayOutcome::Moderate(player), Some(acc)) => {
                    self.screen = Screen::Moderator(Box::new(ModeratorScreen::for_player(
                        &ctx,
                        &self.api,
                        acc.account_id,
                        acc.role,
                        player,
                    )));
                }
                (PlayOutcome::Leave(from), _) => {
                    let back = RealmSelectScreen::back(&ctx, &self.api, from);
                    self.screen = Screen::RealmSelect(Box::new(back));
                }
                _ => {}
            }
            return;
        }
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match &mut self.screen {
                Screen::Login(login) => {
                    if let LoginOutcome::LoggedIn(api, acc) = login.show(ui, &self.api, &self.logo)
                    {
                        self.api = api;
                        self.account = Some(acc);
                        self.screen =
                            Screen::RealmSelect(Box::new(RealmSelectScreen::new(&ctx, &self.api)));
                    }
                }
                Screen::RealmSelect(rs) => {
                    if let RealmOutcome::Enter(e) = rs.show(ui, &self.api, &mut self.friends) {
                        self.screen = Screen::Play(Box::new(PlayScreen::new(&ctx, &self.api, *e)));
                    }
                }
                Screen::Play(_) => {}
                Screen::Moderator(m) => m.show(ui, &self.api),
                Screen::Admin(a) => a.show(ui, &self.api),
            });
        });
    }
}
