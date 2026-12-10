//! In-world screen (SPEC S2): the character sheet with *train* buttons, and a gold *trade* form.
//! Every write goes to the realm primary; the badge shows which node answered.

use common::api::{CharacterInfo, Sourced, TradeResult};
use common::game::{MAX_LEVEL, xp_for_level};
use eframe::egui::{self, RichText};

use crate::api::Api;
use crate::screens::realm_select::EnterWorld;
use crate::task::{Task, take};
use crate::theme;

/// State of the play screen.
pub struct PlayScreen {
    world: EnterWorld,
    /// Node that served the last read or write of the character.
    source: String,
    trade_to: String,
    trade_amount: String,
    message: Option<(bool, String)>,
    t_train: Option<Task<Sourced<CharacterInfo>>>,
    t_trade: Option<Task<Sourced<TradeResult>>>,
    t_reload: Option<Task<Sourced<Vec<CharacterInfo>>>>,
}

impl PlayScreen {
    /// Creates the screen for the character that entered the world.
    ///
    /// **Inputs:** `world` – character, realm and game server. **Output:** the screen.
    pub fn new(world: EnterWorld) -> PlayScreen {
        PlayScreen {
            source: world.realm_primary.clone(),
            world,
            trade_to: String::new(),
            trade_amount: "10".into(),
            message: None,
            t_train: None,
            t_trade: None,
            t_reload: None,
        }
    }

    /// Collects finished requests.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn poll(&mut self, ctx: &egui::Context, api: &Api) {
        if let Some(r) = take(&mut self.t_train) {
            match r {
                Ok(c) => {
                    let gained = c.data.total_xp - self.world.character.total_xp;
                    self.message = Some((false, format!("+{gained} XP, written to {}", c.source)));
                    self.source = c.source;
                    self.world.character = c.data;
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.t_trade) {
            match r {
                Ok(t) => {
                    let retried = if t.data.attempts > 1 {
                        format!(" after {} attempts", t.data.attempts)
                    } else {
                        String::new()
                    };
                    self.message = Some((
                        false,
                        format!(
                            "Sent {} gold to {}{retried} ({})",
                            t.data.amount,
                            self.trade_to.trim(),
                            t.source
                        ),
                    ));
                    self.world.character.gold = t.data.from_gold;
                    self.source = t.source;
                    self.reload(ctx, api);
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(Ok(list)) = take(&mut self.t_reload)
            && let Some(c) = list
                .data
                .into_iter()
                .find(|c| c.character_id == self.world.character.character_id)
        {
            self.world.character = c;
            self.source = list.source;
        }
    }

    /// Re-reads the character from the realm primary.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn reload(&mut self, ctx: &egui::Context, api: &Api) {
        let (a, game, realm) = (
            api.clone(),
            self.world.game.clone(),
            self.world.realm_id.clone(),
        );
        self.t_reload = Some(Task::spawn(ctx, move || a.characters(&game, &realm)));
    }

    /// Draws the screen.
    ///
    /// **Inputs:** `ui`, `api`. **Output:** none.
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx, api);
        let ch = self.world.character.clone();

        ui.horizontal(|ui| {
            ui.label(theme::title(&ch.name));
            ui.label(format!(
                "{} · {}",
                self.world.realm_name, self.world.region.name
            ));
            theme::db_badge(ui, &self.source);
            if ui
                .button("⟳")
                .on_hover_text("Reload from the realm primary")
                .clicked()
            {
                self.reload(&ctx, api);
            }
        });
        ui.label(format!(
            "Total level {} · {} XP · {} gold{}",
            ch.total_level,
            ch.total_xp,
            ch.gold,
            ch.guild
                .as_ref()
                .map(|g| format!(" · guild {g}"))
                .unwrap_or_default()
        ));
        theme::message(ui, &self.message);
        ui.add_space(8.0);

        ui.columns(2, |cols| {
            theme::card(&mut cols[0], |ui| {
                ui.label(theme::section("Skills"));
                let busy = self.t_train.is_some();
                egui::Grid::new("skills")
                    .striped(true)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        for h in ["SKILL", "LEVEL", "XP", "PROGRESS", ""] {
                            ui.label(RichText::new(h).small().strong());
                        }
                        ui.end_row();
                        for s in &ch.skills {
                            ui.label(&s.name);
                            ui.label(RichText::new(s.level.to_string()).strong());
                            ui.label(s.xp.to_string());
                            let progress = if s.level >= MAX_LEVEL {
                                1.0
                            } else {
                                let lo = xp_for_level(s.level);
                                let hi = xp_for_level(s.level + 1);
                                (s.xp - lo) as f32 / (hi - lo).max(1) as f32
                            };
                            ui.add(egui::ProgressBar::new(progress).desired_width(120.0));
                            if ui.add_enabled(!busy, egui::Button::new("Train")).clicked() {
                                let (a, game, realm) = (
                                    api.clone(),
                                    self.world.game.clone(),
                                    self.world.realm_id.clone(),
                                );
                                let (id, skill) = (ch.character_id, s.skill_id);
                                self.t_train = Some(Task::spawn(&ctx, move || {
                                    a.train(&game, &realm, id, skill)
                                }));
                            }
                            ui.end_row();
                        }
                    });
            });

            theme::card(&mut cols[1], |ui| {
                ui.label(theme::section("💰 Trade gold"));
                ui.label(format!(
                    "Send gold to another character on {}. Both rows are locked in a fixed order, \
                     so concurrent trades can't deadlock.",
                    self.world.realm_name
                ));
                ui.add_space(4.0);
                egui::Grid::new("trade").show(ui, |ui| {
                    ui.label("To character");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.trade_to).hint_text("e.g. Kelvorn"),
                    );
                    ui.end_row();
                    ui.label("Amount");
                    ui.add(egui::TextEdit::singleline(&mut self.trade_amount).desired_width(80.0));
                    ui.end_row();
                });
                let busy = self.t_trade.is_some();
                if ui
                    .add_enabled(!busy, egui::Button::new("Send gold"))
                    .clicked()
                {
                    match self.trade_amount.trim().parse::<i64>() {
                        Ok(amount) if !self.trade_to.trim().is_empty() => {
                            let (a, game, realm) = (
                                api.clone(),
                                self.world.game.clone(),
                                self.world.realm_id.clone(),
                            );
                            let (from, to) = (ch.character_id, self.trade_to.trim().to_string());
                            self.t_trade = Some(Task::spawn(&ctx, move || {
                                a.trade(&game, &realm, from, &to, amount)
                            }));
                        }
                        _ => {
                            self.message = Some((
                                true,
                                "Enter a character name and a whole number of gold".into(),
                            ))
                        }
                    }
                }
            });
        });
    }
}
