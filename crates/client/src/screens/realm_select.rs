//! Region and realm selection (Fig 2): switching databases and reading several at once.
//!
//! - Region cards: picking a region switches to that region's game server.
//! - Realm table and characters: read from the selected realm's primary database.
//! - Friends and leaderboard: read from the region's replica of the global database.
//!
//! Every panel shows a badge with the database node its data came from.

use common::api::{CharacterInfo, FriendInfo, Leaderboard, RealmStatus, RegionInfo, Sourced};
use eframe::egui::{self, RichText};

use crate::api::Api;
use crate::task::{Task, take};
use crate::theme;

/// State of the region/realm screen.
pub struct RealmSelectScreen {
    regions: Vec<RegionInfo>,
    region: usize,
    realms: Vec<RealmStatus>,
    realm: Option<String>,
    characters: Option<Sourced<Vec<CharacterInfo>>>,
    friends: Option<Sourced<Vec<FriendInfo>>>,
    leaderboard: Option<Sourced<Leaderboard>>,
    selected_character: Option<i64>,
    new_name: String,
    message: Option<(bool, String)>,
    t_regions: Option<Task<Vec<RegionInfo>>>,
    t_realms: Option<Task<Vec<RealmStatus>>>,
    t_chars: Option<Task<Sourced<Vec<CharacterInfo>>>>,
    t_friends: Option<Task<Sourced<Vec<FriendInfo>>>>,
    t_board: Option<Task<Sourced<Leaderboard>>>,
    t_create: Option<Task<Sourced<CharacterInfo>>>,
}

/// Everything the play screen needs when a character enters the world.
pub struct EnterWorld {
    /// Game-server base URL of the region.
    pub game: String,
    pub region: RegionInfo,
    pub realm_id: String,
    pub realm_name: String,
    /// Node currently acting as the realm's primary.
    pub realm_primary: String,
    pub character: CharacterInfo,
}

/// What the app should do after a frame of this screen.
pub enum RealmOutcome {
    /// Stay on this screen.
    Stay,
    /// Enter the world with a character.
    Enter(Box<EnterWorld>),
}

impl RealmSelectScreen {
    /// Creates the screen and starts loading the region list.
    ///
    /// **Inputs:** `ctx` – egui context; `api` – logged-in client. **Output:** the screen.
    pub fn new(ctx: &egui::Context, api: &Api) -> RealmSelectScreen {
        let a = api.clone();
        RealmSelectScreen {
            regions: Vec::new(),
            region: 0,
            realms: Vec::new(),
            realm: None,
            characters: None,
            friends: None,
            leaderboard: None,
            selected_character: None,
            new_name: String::new(),
            message: None,
            t_regions: Some(Task::spawn(ctx, move || a.regions())),
            t_realms: None,
            t_chars: None,
            t_friends: None,
            t_board: None,
            t_create: None,
        }
    }

    /// The game-server URL of the selected region, if regions are loaded.
    ///
    /// **Inputs:** `api`. **Output:** the URL.
    fn game(&self, api: &Api) -> Option<String> {
        self.regions.get(self.region).map(|r| api.game_url(r))
    }

    /// Starts loading realms, friends and leaderboard for the selected region.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn load_region(&mut self, ctx: &egui::Context, api: &Api) {
        let Some(game) = self.game(api) else { return };
        let (a, g) = (api.clone(), game.clone());
        self.t_realms = Some(Task::spawn(ctx, move || a.realms(&g)));
        let (a, g) = (api.clone(), game.clone());
        self.t_friends = Some(Task::spawn(ctx, move || a.friends(&g)));
        let (a, g) = (api.clone(), game);
        self.t_board = Some(Task::spawn(ctx, move || a.leaderboard(&g, 10)));
    }

    /// Starts loading the caller's characters on the selected realm.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn load_characters(&mut self, ctx: &egui::Context, api: &Api) {
        let (Some(game), Some(realm)) = (self.game(api), self.realm.clone()) else {
            return;
        };
        let a = api.clone();
        self.t_chars = Some(Task::spawn(ctx, move || a.characters(&game, &realm)));
    }

    /// Collects finished requests into the screen state.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn poll(&mut self, ctx: &egui::Context, api: &Api) {
        if let Some(r) = take(&mut self.t_regions) {
            match r {
                Ok(regions) => {
                    self.regions = regions;
                    self.load_region(ctx, api);
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.t_realms) {
            match r {
                Ok(realms) => {
                    if self.realm.is_none() {
                        self.realm = realms.first().map(|r| r.id.clone());
                        self.load_characters(ctx, api);
                    }
                    self.realms = realms;
                }
                Err(e) => self.message = Some((true, format!("game server: {e}"))),
            }
        }
        if let Some(r) = take(&mut self.t_chars) {
            match r {
                Ok(c) => {
                    if !c
                        .data
                        .iter()
                        .any(|ch| Some(ch.character_id) == self.selected_character)
                    {
                        self.selected_character = c.data.first().map(|ch| ch.character_id);
                    }
                    self.characters = Some(c);
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.t_friends) {
            match r {
                Ok(f) => self.friends = Some(f),
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.t_board) {
            match r {
                Ok(b) => self.leaderboard = Some(b),
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.t_create) {
            match r {
                Ok(c) => {
                    self.message =
                        Some((false, format!("{} created on {}", c.data.name, c.source)));
                    self.selected_character = Some(c.data.character_id);
                    self.new_name.clear();
                    self.load_characters(ctx, api);
                    self.load_region(ctx, api);
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
    }

    /// Draws the screen.
    ///
    /// **Inputs:** `ui`, `api`. **Output:** [`RealmOutcome`].
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api) -> RealmOutcome {
        let ctx = ui.ctx().clone();
        self.poll(&ctx, api);
        let mut outcome = RealmOutcome::Stay;

        ui.horizontal(|ui| {
            ui.label(theme::title("Choose Your Region & Realm"));
            if ui.button("⟳ Refresh").clicked() {
                self.load_region(&ctx, api);
                self.load_characters(&ctx, api);
            }
        });
        theme::message(ui, &self.message);
        ui.add_space(6.0);

        // Region cards.
        let mut clicked_region = None;
        ui.horizontal(|ui| {
            for (i, r) in self.regions.iter().enumerate() {
                let selected = i == self.region;
                let text = RichText::new(format!(
                    "{}\n{} realm(s) · game-server-{}",
                    r.name,
                    r.realms.len(),
                    r.id
                ))
                .size(15.0)
                .color(if selected {
                    theme::GOLD
                } else {
                    egui::Color32::LIGHT_GRAY
                });
                if ui
                    .add(egui::Button::selectable(selected, text).min_size(egui::vec2(260.0, 54.0)))
                    .clicked()
                {
                    clicked_region = Some(i);
                }
            }
        });
        if let Some(i) = clicked_region
            && i != self.region
        {
            self.region = i;
            self.realm = None;
            self.realms.clear();
            self.characters = None;
            self.selected_character = None;
            self.load_region(&ctx, api);
        }
        ui.add_space(8.0);

        ui.columns(2, |cols| {
            // Realm table.
            theme::card(&mut cols[0], |ui| {
                let region_name = self.regions.get(self.region).map(|r| r.name.clone()).unwrap_or_default();
                ui.label(theme::section(&format!("{region_name} — Realms")));
                let mut pick = None;
                egui::Grid::new("realms").striped(true).num_columns(6).spacing([14.0, 6.0]).show(ui, |ui| {
                    for h in ["REALM", "TYPE", "POPULATION", "STATUS", "DATABASE", "YOUR CHARS"] {
                        ui.label(RichText::new(h).small().strong());
                    }
                    ui.end_row();
                    for r in &self.realms {
                        let selected = self.realm.as_deref() == Some(r.id.as_str());
                        if ui.selectable_label(selected, RichText::new(&r.name).strong()).clicked() {
                            pick = Some(r.id.clone());
                        }
                        ui.label(&r.kind);
                        ui.label(r.population.to_string());
                        let color = match r.status.as_str() {
                            "online" => theme::GREEN,
                            "failover" => theme::BADGE,
                            _ => theme::RED,
                        };
                        ui.colored_label(color, &r.status);
                        theme::db_badge(ui, &r.primary_node);
                        ui.label(r.your_characters.to_string());
                        ui.end_row();
                    }
                });
                if let Some(id) = pick {
                    self.realm = Some(id);
                    self.characters = None;
                    self.load_characters(&ctx, api);
                }
            });

            // Characters on the selected realm.
            theme::card(&mut cols[1], |ui| {
                let realm_name = self
                    .realms
                    .iter()
                    .find(|r| Some(&r.id) == self.realm.as_ref())
                    .map(|r| r.name.clone())
                    .unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.label(theme::section(&format!("Characters on {realm_name}")));
                    if let Some(c) = &self.characters {
                        theme::db_badge(ui, &c.source);
                    }
                });
                if let Some(c) = &self.characters {
                    for ch in &c.data {
                        let selected = self.selected_character == Some(ch.character_id);
                        let text = format!(
                            "{}   ·   total level {} · {} XP · {} gold{}",
                            ch.name,
                            ch.total_level,
                            ch.total_xp,
                            ch.gold,
                            ch.guild.as_ref().map(|g| format!(" · {g}")).unwrap_or_default()
                        );
                        if ui.selectable_label(selected, text).clicked() {
                            self.selected_character = Some(ch.character_id);
                        }
                    }
                    if c.data.is_empty() {
                        ui.label("No characters on this realm yet.");
                    }
                }
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.new_name).hint_text("New character name").desired_width(180.0));
                    let busy = self.t_create.is_some();
                    if ui.add_enabled(!busy && !self.new_name.trim().is_empty(), egui::Button::new("+ Create new character")).clicked()
                        && let (Some(game), Some(realm)) = (self.game(api), self.realm.clone())
                    {
                        let (a, name) = (api.clone(), self.new_name.clone());
                        self.t_create = Some(Task::spawn(&ctx, move || a.create_character(&game, &realm, &name)));
                    }
                });
                ui.add_space(6.0);
                let chosen = self
                    .characters
                    .as_ref()
                    .and_then(|c| c.data.iter().find(|ch| Some(ch.character_id) == self.selected_character).cloned());
                if ui.add_enabled(chosen.is_some(), egui::Button::new(RichText::new("Enter World ▶").strong())).clicked()
                    && let (Some(ch), Some(game), Some(realm)) = (chosen, self.game(api), self.realm.clone())
                {
                    let info = self.realms.iter().find(|r| r.id == realm);
                    let realm_name = info.map(|r| r.name.clone()).unwrap_or_else(|| realm.clone());
                    let realm_primary = info.map(|r| r.primary_node.clone()).unwrap_or_default();
                    outcome = RealmOutcome::Enter(Box::new(EnterWorld {
                        game,
                        region: self.regions[self.region].clone(),
                        realm_id: realm,
                        realm_name,
                        realm_primary,
                        character: ch,
                    }));
                }
                ui.label(RichText::new("Friends & leaderboards are shared across all realms (global database). Characters stay on their realm.").small());
            });
        });
        ui.add_space(8.0);

        ui.columns(2, |cols| {
            theme::card(&mut cols[0], |ui| {
                ui.horizontal(|ui| {
                    ui.label(theme::section("👥 Friends"));
                    if let Some(f) = &self.friends {
                        theme::db_badge(ui, &f.source);
                    }
                });
                if let Some(f) = &self.friends {
                    egui::Grid::new("friends").striped(true).show(ui, |ui| {
                        for fr in &f.data {
                            ui.label(RichText::new(&fr.nickname).strong());
                            let region = self
                                .regions
                                .get(self.region)
                                .map(|r| r.id.to_uppercase())
                                .unwrap_or_default();
                            let realms = if fr.realms.is_empty() {
                                "—".to_string()
                            } else {
                                format!("{region} · {}", fr.realms.join(", "))
                            };
                            ui.label(realms);
                            ui.label(&fr.status);
                            ui.end_row();
                        }
                    });
                }
            });
            theme::card(&mut cols[1], |ui| {
                ui.horizontal(|ui| {
                    ui.label(theme::section("🏆 Global leaderboard — Total XP"));
                    if let Some(b) = &self.leaderboard {
                        theme::db_badge(ui, &b.source);
                    }
                });
                if let Some(b) = &self.leaderboard {
                    egui::Grid::new("board").striped(true).show(ui, |ui| {
                        let mut rows: Vec<_> = b.data.top.iter().collect();
                        if let Some(me) = &b.data.me
                            && !rows.iter().any(|r| r.account_id == me.account_id)
                        {
                            rows.push(me);
                        }
                        for r in rows {
                            let me = b
                                .data
                                .me
                                .as_ref()
                                .is_some_and(|m| m.account_id == r.account_id);
                            let name = if me {
                                format!("{} (you)", r.nickname)
                            } else {
                                r.nickname.clone()
                            };
                            ui.label(format!("#{}", r.rank));
                            ui.label(RichText::new(name).strong());
                            ui.label(r.region.to_uppercase());
                            ui.label(format!("{} XP", r.total_xp));
                            ui.end_row();
                        }
                    });
                }
            });
        });
        outcome
    }
}
