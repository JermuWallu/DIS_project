//! Moderator console (Part 1 Fig 3, SPEC S3).
//!
//! - Search: nicknames on the global primary, and character names on the realms of one region.
//! - Account card: the global primary (account service), email masked.
//! - Characters, activity log and chat: each realm's async replica (game server of the region).
//! - Actions: warn, mute/unmute, kick on the global primary; every action is audited.

use common::api::{
    ActivityRow, CharacterInfo, DeleteAccountResult, ModAccount, RealmModView, RegionInfo, Sourced,
};
use common::auth::{Role, can_act_on};
use eframe::egui::{self, RichText};

use crate::api::Api;
use crate::player_search::{Found, PlayerSearch};
use crate::task::{Task, take};
use crate::theme;

/// A player to open the console with, clicked in the town.
pub struct PlayerRef {
    pub region: RegionInfo,
    pub realm_id: String,
    pub character_id: i64,
    pub account_id: i64,
}

/// State of the moderator console.
pub struct ModeratorScreen {
    me_id: i64,
    me_role: Role,
    regions: Vec<RegionInfo>,
    region: usize,
    search: PlayerSearch,
    account: Option<ModAccount>,
    account_source: String,
    realms: Vec<RealmModView>,
    /// `(realm index, character index)` of the character shown in detail.
    selected: Option<(usize, usize)>,
    /// `(realm id, character id)` to show in detail when the account's characters have arrived.
    wanted: Option<(String, i64)>,
    reason: String,
    message: Option<(bool, String)>,
    t_regions: Option<Task<Vec<RegionInfo>>>,
    t_account: Option<Task<Sourced<ModAccount>>>,
    t_realms: Option<Task<Vec<RealmModView>>>,
    t_action: Option<Task<Sourced<ModAccount>>>,
    /// Admin only: the delete button is armed by ticking this first.
    confirm_delete: bool,
    t_delete: Option<Task<Sourced<DeleteAccountResult>>>,
}

impl ModeratorScreen {
    /// Creates the console and loads the region list.
    ///
    /// **Inputs:** `ctx`, `api`; `me_id`, `me_role` – the signed-in staff member.
    /// **Output:** the screen.
    pub fn new(ctx: &egui::Context, api: &Api, me_id: i64, me_role: Role) -> ModeratorScreen {
        let a = api.clone();
        ModeratorScreen {
            me_id,
            me_role,
            regions: Vec::new(),
            region: 0,
            search: PlayerSearch::default(),
            account: None,
            account_source: String::new(),
            realms: Vec::new(),
            selected: None,
            wanted: None,
            reason: String::new(),
            message: None,
            t_regions: Some(Task::spawn(ctx, move || a.regions())),
            t_account: None,
            t_realms: None,
            t_action: None,
            confirm_delete: false,
            t_delete: None,
        }
    }

    /// Creates the console with a player's page already open.
    ///
    /// **Inputs:** `ctx`, `api`, `me_id`, `me_role` – as in [`ModeratorScreen::new`]; `player`.
    /// **Output:** the screen.
    pub fn for_player(
        ctx: &egui::Context,
        api: &Api,
        me_id: i64,
        me_role: Role,
        player: PlayerRef,
    ) -> ModeratorScreen {
        let mut screen = ModeratorScreen::new(ctx, api, me_id, me_role);
        // Until the list with every region arrives.
        screen.regions = vec![player.region];
        let character = (player.realm_id, player.character_id);
        screen.open_character(ctx, api, player.account_id, character);
        screen
    }

    /// Opens the account behind a character, with that character in detail.
    ///
    /// **Inputs:** `ctx`, `api`; `account` – id; `character` – `(realm id, character id)` in the
    /// selected region. **Output:** none.
    fn open_character(
        &mut self,
        ctx: &egui::Context,
        api: &Api,
        account: i64,
        character: (String, i64),
    ) {
        let a = api.clone();
        self.wanted = Some(character);
        self.t_account = Some(Task::spawn(ctx, move || a.mod_account(account)));
    }

    /// Opens a player who was searched for. **Inputs:** `ctx`, `api`, `found`. **Output:** none.
    fn open_found(&mut self, ctx: &egui::Context, api: &Api, found: Found) {
        match found {
            Found::Account(account, source) => {
                self.wanted = None;
                self.open(ctx, api, account, source);
            }
            Found::Character(region, c) => {
                // The region may have been changed since the search.
                let region = self.regions.iter().position(|r| r.id == region);
                self.region = region.unwrap_or(self.region);
                self.open_character(ctx, api, c.account_id, (c.realm_id, c.character_id));
            }
        }
    }

    /// Name of the selected region. **Inputs:** `self`. **Output:** the name, empty if not loaded.
    fn region_name(&self) -> String {
        let region = self.regions.get(self.region);
        region.map(|r| r.name.clone()).unwrap_or_default()
    }

    /// Opens an account: shows its card and loads its realm data.
    ///
    /// **Inputs:** `ctx`, `api`, `acc`, `source`. **Output:** none.
    fn open(&mut self, ctx: &egui::Context, api: &Api, acc: ModAccount, source: String) {
        self.t_account = None;
        self.realms.clear();
        self.selected = None;
        self.account_source = source;
        let id = acc.account_id;
        if self.account.as_ref().is_none_or(|a| a.account_id != id) {
            // What was typed and ticked was meant for the account before.
            self.reason.clear();
            self.confirm_delete = false;
        }
        self.account = Some(acc);
        if let Some(region) = self.regions.get(self.region) {
            let (a, game) = (api.clone(), api.game_url(region));
            self.t_realms = Some(Task::spawn(ctx, move || a.mod_realms(&game, id)));
        }
    }

    /// Collects finished requests.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn poll(&mut self, ctx: &egui::Context, api: &Api) {
        if let Some(r) = take(&mut self.t_regions) {
            match r {
                Ok(regions) => {
                    let selected = self.regions.get(self.region).map(|r| r.id.clone());
                    let place = regions
                        .iter()
                        .position(|r| Some(&r.id) == selected.as_ref());
                    self.region = place.unwrap_or(0);
                    self.regions = regions;
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
        let (found, trouble) = self.search.poll(&self.region_name());
        if let Some(text) = trouble {
            self.message = Some((true, text));
        }
        if let Some(found) = found {
            self.open_found(ctx, api, found);
        }
        if let Some(r) = take(&mut self.t_account) {
            match r {
                Ok(acc) => self.open(ctx, api, acc.data, acc.source),
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.t_realms) {
            match r {
                Ok(realms) => {
                    let wanted = self.wanted.take();
                    let mut all = realms.iter().enumerate().flat_map(|(ri, r)| {
                        let ids = r.characters.iter().enumerate();
                        ids.map(move |(ci, c)| ((ri, ci), (&r.realm_id, c.character_id)))
                    });
                    let first = all.clone().next();
                    self.selected = wanted
                        .and_then(|(realm, id)| all.find(|(_, c)| *c == (&realm, id)))
                        .or(first)
                        .map(|(place, _)| place);
                    self.realms = realms;
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.t_delete) {
            match r {
                Ok(d) => {
                    let pending = if d.data.pending.is_empty() {
                        String::new()
                    } else {
                        format!(" (cleanup pending on {})", d.data.pending.join(", "))
                    };
                    self.message = Some((
                        false,
                        format!(
                            "Account {} deleted with 2PC {} on {} ({} characters){pending}",
                            d.data.account_id,
                            d.data.transaction,
                            d.data.participants.join(", "),
                            d.data.characters_deleted
                        ),
                    ));
                    self.account = None;
                    self.realms.clear();
                    self.search.forget();
                }
                Err(e) => self.message = Some((true, e)),
            }
            self.confirm_delete = false;
        }
        if let Some(r) = take(&mut self.t_action) {
            match r {
                Ok(acc) => {
                    self.message = Some((
                        false,
                        format!(
                            "Done: {} is now {} ({} warnings) — recorded in the audit log",
                            acc.data.nickname, acc.data.status, acc.data.warning_count
                        ),
                    ));
                    self.account_source = acc.source;
                    self.account = Some(acc.data);
                    self.reason.clear();
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
    }

    /// Draws the console.
    ///
    /// **Inputs:** `ui`, `api`. **Output:** none.
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx, api);

        ui.horizontal(|ui| {
            ui.label(theme::title("Player Lookup"));
            ui.add_space(20.0);
            let enter = self.search.field(ui);
            let before = self.region;
            egui::ComboBox::from_id_salt("mod_region")
                .selected_text(format!("Region: {}", self.region_name()))
                .show_ui(ui, |ui| {
                    for (i, r) in self.regions.iter().enumerate() {
                        ui.selectable_value(&mut self.region, i, &r.name);
                    }
                });
            // The open account's characters are those in the selected region.
            if self.region != before
                && let Some(acc) = self.account.clone()
            {
                self.open(&ctx, api, acc, self.account_source.clone());
            }
            if theme::primary_button(ui, "Search").clicked() || enter {
                self.message = None;
                self.search.start(&ctx, api, self.regions.get(self.region));
            }
            if self.search.busy() {
                ui.spinner();
            }
        });
        theme::message(ui, &self.message);

        let open = self.account.as_ref().map(|a| a.account_id);
        if let Some(found) = self.search.matches(ui, open) {
            self.open_found(&ctx, api, found);
        }
        ui.add_space(6.0);

        let Some(acc) = self.account.clone() else {
            ui.label("Search for a player by nickname or by the name of a character.");
            return;
        };

        ui.columns(2, |cols| {
            self.account_card(&mut cols[0], &acc);
            cols[0].add_space(8.0);
            self.characters_card(&mut cols[0]);
            self.character_detail(&mut cols[1]);
            cols[1].add_space(8.0);
            self.activity_card(&mut cols[1]);
        });
        ui.add_space(8.0);
        self.actions_bar(ui, &ctx, api, &acc);
    }

    /// The account card (global DB).
    ///
    /// **Inputs:** `ui`, `acc`. **Output:** none.
    fn account_card(&self, ui: &mut egui::Ui, acc: &ModAccount) {
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(theme::section("Account"));
                theme::db_badge(ui, &self.account_source);
            });
            egui::Grid::new("acc")
                .num_columns(2)
                .spacing([30.0, 6.0])
                .show(ui, |ui| {
                    let rows = [
                        ("Nickname", acc.nickname.clone()),
                        ("Account ID", acc.account_id.to_string()),
                        ("Email", acc.email_masked.clone()),
                        ("Role", acc.role.clone()),
                        ("Created", acc.created.clone()),
                        ("Status", acc.status.clone()),
                        ("Warnings", acc.warning_count.to_string()),
                        (
                            "Last kick",
                            acc.kicked_at.clone().unwrap_or_else(|| "—".into()),
                        ),
                        ("Friends", acc.friends.to_string()),
                    ];
                    for (k, v) in rows {
                        ui.label(k);
                        let text = RichText::new(v).strong();
                        let text = match (k, acc.status.as_str()) {
                            ("Status", "active") => text.color(theme::GREEN),
                            ("Status", "muted") => text.color(theme::AMBER),
                            ("Status", _) => text.color(theme::RED),
                            _ => text,
                        };
                        ui.label(text);
                        ui.end_row();
                    }
                });
        });
    }

    /// The account's characters in the selected region (one row per character).
    ///
    /// **Inputs:** `ui`. **Output:** none.
    fn characters_card(&mut self, ui: &mut egui::Ui) {
        let region = self
            .regions
            .get(self.region)
            .map(|r| r.id.to_uppercase())
            .unwrap_or_default();
        theme::card(ui, |ui| {
            ui.label(theme::section(&format!("Characters ({region})")));
            if self.t_realms.is_some() {
                ui.spinner();
            }
            let mut pick = None;
            egui::Grid::new("mod_chars")
                .striped(true)
                .num_columns(3)
                .spacing([24.0, 6.0])
                .show(ui, |ui| {
                    for h in ["NAME", "REALM", "TOTAL LVL"] {
                        ui.label(RichText::new(h).small().strong());
                    }
                    ui.end_row();
                    for (ri, realm) in self.realms.iter().enumerate() {
                        if let Some(err) = &realm.error {
                            ui.label(
                                RichText::new(format!("{}: unavailable ({err})", realm.realm_name))
                                    .color(theme::RED),
                            );
                            ui.end_row();
                        }
                        for (ci, ch) in realm.characters.iter().enumerate() {
                            if ui
                                .selectable_label(
                                    self.selected == Some((ri, ci)),
                                    RichText::new(&ch.name).strong(),
                                )
                                .clicked()
                            {
                                pick = Some((ri, ci));
                            }
                            ui.label(&realm.realm_name);
                            ui.label(ch.total_level.to_string());
                            ui.end_row();
                        }
                    }
                });
            if let Some(p) = pick {
                self.selected = Some(p);
            }
        });
    }

    /// The selected character: totals and skills (realm replica).
    ///
    /// **Inputs:** `ui`. **Output:** none.
    fn character_detail(&self, ui: &mut egui::Ui) {
        let Some((ri, ci)) = self.selected else {
            return;
        };
        let Some(realm) = self.realms.get(ri) else {
            return;
        };
        let Some(ch): Option<&CharacterInfo> = realm.characters.get(ci) else {
            return;
        };
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(theme::section(&format!("Character: {}", ch.name)));
                if let Some(g) = &ch.guild {
                    ui.label(RichText::new(format!("Guild: {g}")).color(theme::BADGE));
                }
                theme::db_badge(ui, &realm.source);
            });
            ui.horizontal(|ui| {
                for (k, v) in [
                    ("Total XP", ch.total_xp.to_string()),
                    ("Total level", ch.total_level.to_string()),
                    ("Gold", ch.gold.to_string()),
                ] {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(k).small());
                        ui.label(RichText::new(v).size(20.0).strong().color(if k == "Gold" {
                            theme::GOLD
                        } else {
                            egui::Color32::WHITE
                        }));
                    });
                    ui.add_space(24.0);
                }
            });
            egui::Grid::new("mod_skills")
                .num_columns(6)
                .spacing([18.0, 4.0])
                .show(ui, |ui| {
                    for (i, s) in ch.skills.iter().enumerate() {
                        ui.label(&s.name);
                        ui.label(
                            RichText::new(s.level.to_string())
                                .strong()
                                .color(theme::GOLD),
                        );
                        if i % 3 == 2 {
                            ui.end_row();
                        }
                    }
                });
        });
    }

    /// Recent activity and chat over all realms of the region (realm replicas), read-only.
    ///
    /// **Inputs:** `ui`. **Output:** none.
    fn activity_card(&self, ui: &mut egui::Ui) {
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(theme::section("Recent activity log"));
                ui.label(RichText::new("read-only · from the realm replicas").small());
            });
            let mut rows: Vec<(&str, &ActivityRow)> = self
                .realms
                .iter()
                .flat_map(|r| r.activity.iter().map(move |a| (r.realm_name.as_str(), a)))
                .collect();
            rows.sort_by(|a, b| b.1.time.cmp(&a.1.time));
            egui::ScrollArea::vertical()
                .id_salt("mod_activity")
                .max_height(200.0)
                .show(ui, |ui| {
                    egui::Grid::new("mod_act")
                        .striped(true)
                        .num_columns(4)
                        .spacing([14.0, 4.0])
                        .show(ui, |ui| {
                            for h in ["TIME (UTC)", "CHARACTER", "EVENT", "DETAILS"] {
                                ui.label(RichText::new(h).small().strong());
                            }
                            ui.end_row();
                            for (realm, a) in rows.iter().take(40) {
                                ui.label(RichText::new(&a.time).monospace().small());
                                ui.label(format!("{} ({realm})", a.character_name));
                                ui.label(RichText::new(&a.kind).color(theme::BADGE));
                                ui.label(&a.detail);
                                ui.end_row();
                            }
                        });
                });
            ui.add_space(6.0);
            ui.label(theme::section("💬 Recent chat"));
            egui::ScrollArea::vertical()
                .id_salt("mod_chat")
                .max_height(140.0)
                .show(ui, |ui| {
                    for realm in &self.realms {
                        for m in &realm.chat {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(&m.time).monospace().small());
                                ui.label(
                                    RichText::new(format!(
                                        "{} @ {}",
                                        m.character_name, realm.realm_name
                                    ))
                                    .color(theme::BADGE),
                                );
                                ui.label(&m.body);
                            });
                        }
                    }
                });
        });
    }

    /// The action bar: warn, mute/unmute, kick, with an audit reason.
    ///
    /// **Inputs:** `ui`, `ctx`, `api`, `acc`. **Output:** none.
    fn actions_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, api: &Api, acc: &ModAccount) {
        let target_role = Role::parse(&acc.role).unwrap_or(Role::Admin);
        let allowed = can_act_on(self.me_id, self.me_role, acc.account_id, target_role);
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Moderator actions:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.reason)
                        .hint_text("Reason (audit log)")
                        .desired_width(200.0),
                );
                let busy = self.t_action.is_some();
                let mute = if acc.status == "muted" {
                    ("🔊 Unmute", "unmute")
                } else {
                    ("🔇 Mute chat", "mute")
                };
                for (label, action) in [("✉ Send warning", "warn"), mute, ("⤴ Kick", "kick")] {
                    if ui
                        .add_enabled(allowed && !busy, egui::Button::new(label))
                        .clicked()
                    {
                        let (a, id, reason) = (api.clone(), acc.account_id, self.reason.clone());
                        self.t_action =
                            Some(Task::spawn(ctx, move || a.mod_action(id, action, &reason)));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let note = if allowed {
                        "All actions are recorded in the audit log".to_string()
                    } else {
                        format!(
                            "A {} can't act on a {} or on themselves",
                            self.me_role.as_str(),
                            target_role.as_str()
                        )
                    };
                    ui.label(RichText::new(note).small());
                });
            });
            if self.me_role == Role::Admin {
                ui.add_space(4.0);
                self.admin_row(ui, ctx, api, acc, allowed);
            }
        });
    }

    /// Admin-only actions: ban/unban, role change, and account deletion with 2PC.
    ///
    /// **Inputs:** `ui`, `ctx`, `api`, `acc`; `allowed` – role rule result. **Output:** none.
    fn admin_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        api: &Api,
        acc: &ModAccount,
        allowed: bool,
    ) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Admin actions:").color(theme::RED));
            let busy = self.t_action.is_some() || self.t_delete.is_some();
            let (a, id, reason) = (api.clone(), acc.account_id, self.reason.clone());
            let ban = if acc.status == "banned" {
                ("Unban", "unban")
            } else {
                ("⛔ Ban", "ban")
            };
            if ui
                .add_enabled(allowed && !busy, egui::Button::new(ban.0))
                .clicked()
            {
                let action = ban.1;
                self.t_action = Some(Task::spawn(ctx, move || {
                    a.admin_action(id, action, &reason)
                }));
            }
            let role = if acc.role == "moderator" {
                ("Make player", "player")
            } else {
                ("Make moderator", "moderator")
            };
            if ui
                .add_enabled(allowed && !busy, egui::Button::new(role.0))
                .clicked()
            {
                let (a, new_role) = (api.clone(), role.1);
                self.t_action = Some(Task::spawn(ctx, move || a.set_role(id, new_role)));
            }
            ui.separator();
            ui.checkbox(
                &mut self.confirm_delete,
                "I really want to delete this account",
            );
            let delete =
                egui::Button::new(RichText::new("🗑 Delete account (2PC)").color(theme::RED));
            if ui
                .add_enabled(allowed && !busy && self.confirm_delete, delete)
                .clicked()
            {
                let a = api.clone();
                self.t_delete = Some(Task::spawn(ctx, move || a.delete_account(id)));
            }
            if self.t_delete.is_some() {
                ui.spinner();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player_search::tests::{account, character};
    use crate::ui_test::{click, frame, has};
    use common::api::CharacterSearch;

    /// A region. **Inputs:** `id`. **Output:** the region, without realms.
    fn region(id: &str) -> RegionInfo {
        RegionInfo {
            id: id.into(),
            name: id.to_uppercase(),
            game_server_port: 1,
            game_server_host: None,
            realms: vec![],
        }
    }

    /// One realm's part of a moderator page. **Inputs:** `realm`; `ids` – characters.
    /// **Output:** the view.
    fn view(realm: &str, ids: &[i64]) -> RealmModView {
        let character = |id: &i64| CharacterInfo {
            character_id: *id,
            realm_id: realm.into(),
            name: format!("{realm} {id}"),
            gold: 0,
            total_xp: 0,
            total_level: 10,
            guild: None,
            skills: vec![],
        };
        RealmModView {
            realm_id: realm.into(),
            realm_name: realm.into(),
            source: format!("{realm}-replica"),
            error: None,
            characters: ids.iter().map(character).collect(),
            activity: vec![],
            chat: vec![],
        }
    }

    /// A finished request. **Inputs:** `ctx`, `data`. **Output:** the task.
    fn done<T: Send + 'static>(ctx: &egui::Context, data: T) -> Option<Task<T>> {
        Some(Task::spawn(ctx, move || Ok(data)))
    }

    /// Draws frames until a condition holds. **Inputs:** `ctx`, `s`, `want`. **Output:** none; panics
    /// after 5 s.
    fn until(
        ctx: &egui::Context,
        s: &mut ModeratorScreen,
        want: impl Fn(&ModeratorScreen) -> bool,
    ) {
        let api = Api::new("http://localhost:1");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !want(s) {
            assert!(std::time::Instant::now() < end, "took too long");
            frame(ctx, &mut |ui| s.show(ui, &api), vec![]);
        }
    }

    /// Coming from the town, the console shows that player's account, the region they play in and
    /// the character that was clicked, not just the account's first one.
    #[test]
    fn opens_on_the_player_from_the_town() {
        let ctx = egui::Context::default();
        let api = Api::new("http://localhost:1");
        let player = PlayerRef {
            region: region("na"),
            realm_id: "stonebrook".into(),
            character_id: 21,
            account_id: 2,
        };
        let mut s = ModeratorScreen::for_player(&ctx, &api, 1, Role::Moderator, player);
        s.t_regions = done(&ctx, vec![region("eu"), region("na")]);
        s.t_account = done(
            &ctx,
            Sourced {
                source: "global-primary".into(),
                data: account(2, "AriaStormvale"),
            },
        );
        until(&ctx, &mut s, |s| {
            s.account.is_some() && s.t_regions.is_none()
        });
        assert_eq!(s.region_name(), "NA");
        s.t_realms = done(
            &ctx,
            vec![view("other", &[21]), view("stonebrook", &[20, 21])],
        );
        until(&ctx, &mut s, |s| s.t_realms.is_none());
        assert_eq!(s.selected, Some((1, 1)));
    }

    /// Several matches are listed with the account behind each character, and one click opens it.
    #[test]
    fn matches_can_be_picked() {
        let ctx = egui::Context::default();
        let api = Api::new("http://localhost:1");
        let mut s = ModeratorScreen::new(&ctx, &api, 1, Role::Moderator);
        until(&ctx, &mut s, |s| s.t_regions.is_none());
        s.regions = vec![region("eu"), region("na")];
        s.message = None;
        let found = CharacterSearch {
            matches: vec![character(2, "Aria"), character(3, "Ariadne")],
            unavailable: vec![],
        };
        s.search = PlayerSearch::answered(&ctx, "ar", vec![account(1, "Arlo")], "na", found);
        until(&ctx, &mut s, |s| !s.search.busy());
        assert!(s.account.is_none() && s.t_account.is_none(), "not clear");
        let mut draw = |ui: &mut egui::Ui| s.show(ui, &api);
        let texts = frame(&ctx, &mut draw, vec![]);
        assert!(has(&texts, "Arlo") && has(&texts, "Aria · Silverpine (Nick2)"));
        click(&ctx, &mut draw, "Ariadne · Silverpine (Nick3)");
        assert_eq!(s.region, 1, "the region that was searched");
        assert_eq!(s.wanted, Some(("silverpine".into(), 30)));
    }

    /// Without any match the console says where it has looked; if a search failed, it says that.
    #[test]
    fn no_match_and_no_answer_are_different() {
        let ctx = egui::Context::default();
        let api = Api::new("http://localhost:1");
        for (unavailable, expected) in [
            (vec![], "No account, and no character in EU, matches \"zz\""),
            (
                vec!["Silverpine".to_string()],
                "Characters on Silverpine can't be searched right now",
            ),
        ] {
            let mut s = ModeratorScreen::new(&ctx, &api, 1, Role::Moderator);
            until(&ctx, &mut s, |s| s.t_regions.is_none());
            (s.regions, s.message) = (vec![region("eu")], None);
            let found = CharacterSearch {
                matches: vec![],
                unavailable,
            };
            s.search = PlayerSearch::answered(&ctx, "zz", vec![], "eu", found);
            until(&ctx, &mut s, |s| !s.search.busy());
            assert_eq!(s.message, Some((true, expected.to_string())));
        }
    }

    /// The tick that arms the delete button, and the reason, count for one account only.
    #[test]
    fn another_account_starts_with_a_clean_slate() {
        let ctx = egui::Context::default();
        let api = Api::new("http://localhost:1");
        let mut s = ModeratorScreen::new(&ctx, &api, 1, Role::Admin);
        s.open(&ctx, &api, account(2, "Arlo"), "global-primary".into());
        (s.confirm_delete, s.reason) = (true, "spamming".into());
        // The same account again, e.g. in another region.
        s.open(&ctx, &api, account(2, "Arlo"), "global-primary".into());
        assert_eq!((s.confirm_delete, s.reason.as_str()), (true, "spamming"));
        s.open(&ctx, &api, account(3, "Aria"), "global-primary".into());
        assert_eq!((s.confirm_delete, s.reason.as_str()), (false, ""));
    }

    /// Choosing another region reads the open account's characters there.
    #[test]
    fn another_region_shows_its_characters() {
        let ctx = egui::Context::default();
        let api = Api::new("http://localhost:1");
        let mut s = ModeratorScreen::new(&ctx, &api, 1, Role::Moderator);
        until(&ctx, &mut s, |s| s.t_regions.is_none());
        s.regions = vec![region("eu"), region("na")];
        s.open(&ctx, &api, account(2, "Arlo"), "global-primary".into());
        s.t_realms = done(&ctx, vec![view("silverpine", &[20])]);
        until(&ctx, &mut s, |s| s.t_realms.is_none());
        assert_eq!(s.realms.len(), 1);
        let mut draw = |ui: &mut egui::Ui| s.show(ui, &api);
        click(&ctx, &mut draw, "Region: EU");
        click(&ctx, &mut draw, "NA");
        assert_eq!(s.region_name(), "NA");
        assert!(s.realms.is_empty(), "Silverpine is not in this region");
    }
}
