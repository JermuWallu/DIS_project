//! In-world screen (SPEC S2, Decision 10): the 2D town, with the character sheet and the realm
//! chat beside it. Clicking another player opens a card to inspect or trade.
//!
//! Everything a player does goes through the world connection as an input; the server answers
//! after the realm primary has committed it. The badges show which node that was.

use std::time::{Duration, Instant};

use common::api::{CharacterInfo, ChatMessage, PublicCharacter, Sourced};
use common::game::{MAX_LEVEL, xp_for_level};
use common::static_data::skill;
use common::world_client::WorldConn;
use common::world_msg::{ClientMsg, SaveKind, ServerMsg};
use eframe::egui::{self, RichText};

use crate::api::Api;
use crate::screens::realm_select::EnterWorld;
use crate::task::{Task, take};
use crate::theme;
use crate::world_view::{WalkKeys, WorldView, action_pressed, crystals_pressed, label, read_keys};

/// Messages kept on screen.
const CHAT_KEEP: usize = 100;

/// Width of the panel beside the town.
const PANEL: f32 = 380.0;

/// After the last trade of a rush the character is read again: the answers of trades that finish
/// together can arrive in any order, so the last one doesn't always carry the final gold.
const SETTLE: Duration = Duration::from_millis(400);

/// The card of the player who was clicked.
struct PlayerCard {
    id: i64,
    amount: i64,
    /// Filled in after *Inspect*.
    details: Option<PublicCharacter>,
}

/// State of the play screen.
pub struct PlayScreen {
    world: EnterWorld,
    conn: WorldConn,
    view: WorldView,
    keys: WalkKeys,
    /// Why the server ended the session, once it has.
    closed: Option<String>,
    /// Node that served the last read or write of the character.
    source: String,
    message: Option<(bool, String)>,
    card: Option<PlayerCard>,
    /// When to read the character again after a trade.
    reload_at: Option<Instant>,
    t_reload: Option<Task<Sourced<Vec<CharacterInfo>>>>,
    chat: Vec<ChatMessage>,
    chat_source: String,
    chat_input: String,
    /// Put the cursor into the chat field (Enter was pressed in the town).
    focus_chat: bool,
    t_chat_read: Option<Task<Sourced<Vec<ChatMessage>>>>,
}

impl PlayScreen {
    /// Enters the world with a character: connects and creates the screen. The connection closes
    /// when the screen is left.
    ///
    /// **Inputs:** `ctx`; `api` – for the session token; `world` – character, realm and server.
    /// **Output:** the screen.
    pub fn new(ctx: &egui::Context, api: &Api, world: EnterWorld) -> PlayScreen {
        let id = world.character.character_id;
        let wake = ctx.clone();
        let conn = WorldConn::open(
            &world.game,
            &world.realm_id,
            api.token().unwrap_or_default(),
            id,
            move || wake.request_repaint(),
        );
        PlayScreen {
            conn,
            view: WorldView::new(ctx, id),
            keys: WalkKeys::default(),
            closed: None,
            source: world.realm_primary.clone(),
            world,
            message: None,
            card: None,
            reload_at: None,
            t_reload: None,
            chat: Vec::new(),
            chat_source: String::new(),
            chat_input: String::new(),
            focus_chat: false,
            t_chat_read: None,
        }
    }

    /// Collects finished HTTP requests and starts the ones that are due.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn poll(&mut self, ctx: &egui::Context, api: &Api) {
        if let Some(r) = take(&mut self.t_chat_read) {
            match r {
                Ok(msgs) => {
                    self.chat_source = msgs.source;
                    self.add_messages(msgs.data);
                }
                Err(e) => self.chat_source = format!("chat unavailable: {e}"),
            }
        }
        if let Some(Ok(list)) = take(&mut self.t_reload) {
            let me = self.world.character.character_id;
            if let Some(c) = list.data.into_iter().find(|c| c.character_id == me) {
                self.world.character = c;
                self.source = list.source;
            }
        }
        if self.reload_at.is_some_and(|t| t <= Instant::now()) {
            self.reload_at = None;
            self.reload(ctx, api);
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

    /// Reads the messages since the last one shown, after entering or reconnecting.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn catch_up_chat(&mut self, ctx: &egui::Context, api: &Api) {
        let after = self.chat.last().map_or(0, |m| m.message_id);
        let (a, game, realm) = (
            api.clone(),
            self.world.game.clone(),
            self.world.realm_id.clone(),
        );
        self.t_chat_read = Some(Task::spawn(ctx, move || a.read_chat(&game, &realm, after)));
    }

    /// Takes messages from the world connection and sends the player's keys.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn play(&mut self, ctx: &egui::Context, api: &Api) {
        while let Some(msg) = self.conn.try_recv() {
            self.receive(msg, ctx, api);
        }
        let (pressed, down) = read_keys(ctx);
        for dir in self.keys.update(&pressed, &down) {
            self.conn.send(ClientMsg::Walk { dir });
        }
        if action_pressed(ctx) {
            self.conn.send(ClientMsg::Interact);
        }
        if crystals_pressed(ctx) {
            self.view.crystals.toggle();
        }
        let enter = ctx.input(|i| i.key_pressed(egui::Key::Enter));
        if enter && !ctx.egui_wants_keyboard_input() {
            self.focus_chat = true;
        }
    }

    /// Handles one message from the server.
    ///
    /// **Inputs:** `msg`, `ctx`, `api`. **Output:** none.
    fn receive(&mut self, msg: ServerMsg, ctx: &egui::Context, api: &Api) {
        match msg {
            ServerMsg::Welcome {
                character, source, ..
            } => {
                self.keys.reset();
                // The server sends it again if this is (still) an admin.
                self.view.crystals.update(None);
                self.catch_up_chat(ctx, api);
                self.world.character = *character;
                self.source = source;
            }
            ServerMsg::Players { players, .. } => self.view.update(players, Instant::now()),
            ServerMsg::Trained {
                skill_id,
                gained_xp,
                character,
                source,
            } => {
                let skill = skill(skill_id).map_or("?", |s| s.name);
                let how = self.view.crystals.describe_own(SaveKind::Training);
                self.view.float(format!("+{gained_xp} {skill}{how}"));
                self.world.character = *character;
                self.source = source;
                self.message = None;
            }
            ServerMsg::Traded {
                from,
                to,
                amount,
                gold,
                source,
                ..
            } => {
                let text = if to == self.world.character.character_id {
                    self.view.float(format!("+{amount} gold"));
                    format!("{} gave you {amount} gold", self.view.name_of(from))
                } else {
                    let how = self.view.crystals.describe_own(SaveKind::Trade);
                    self.view.float(format!("-{amount} gold{how}"));
                    format!("You gave {} {amount} gold", self.view.name_of(to))
                };
                self.message = Some((false, text));
                self.world.character.gold = gold;
                self.source = source;
                self.reload_at = Some(Instant::now() + SETTLE);
            }
            ServerMsg::Inspected { character, .. } => {
                if let Some(card) = &mut self.card
                    && card.id == character.character_id
                {
                    card.details = Some(character);
                }
            }
            ServerMsg::Chat { message } => {
                self.view.say(message.character_id, &message.body);
                self.add_messages(vec![message]);
            }
            ServerMsg::Cluster { realm } => self.view.crystals.update(Some(realm)),
            ServerMsg::Save {
                id,
                character_id,
                kind,
                state,
            } => self.view.save(id, character_id, kind, &state),
            ServerMsg::Notice { text } => self.message = Some((true, text)),
            ServerMsg::Closed { reason } => self.closed = Some(reason),
        }
    }

    /// Adds chat messages in order (skipping ones already shown) and trims old ones.
    ///
    /// **Inputs:** `msgs`. **Output:** none.
    fn add_messages(&mut self, msgs: Vec<ChatMessage>) {
        // Live messages and the ones read on entering can overlap, in any order.
        for m in msgs {
            if let Err(i) = self
                .chat
                .binary_search_by_key(&m.message_id, |c| c.message_id)
            {
                self.chat.insert(i, m);
            }
        }
        if self.chat.len() > CHAT_KEEP {
            self.chat.drain(..self.chat.len() - CHAT_KEEP);
        }
    }

    /// Draws the screen.
    ///
    /// **Inputs:** `ui`, `api`. **Output:** none.
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx, api);
        self.play(&ctx, api);
        egui::Panel::right("sheet")
            .exact_size(PANEL)
            .resizable(false)
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(12.0))
            .show(ui, |ui| self.side(ui));
        egui::CentralPanel::no_frame().show(ui, |ui| self.town(ui));
    }

    /// Draws the town, the card of the clicked player, and a notice when the connection is down.
    ///
    /// **Inputs:** `ui`. **Output:** none.
    fn town(&mut self, ui: &mut egui::Ui) {
        let selected = self.card.as_ref().map(|c| c.id);
        if let Some(clicked) = self.view.show(ui, selected) {
            self.card = clicked.map(|id| PlayerCard {
                id,
                amount: 10,
                details: None,
            });
        }
        self.player_card(ui);
        let notice = match &self.closed {
            Some(reason) => format!("{reason} (choose Realms to enter again)"),
            None if !self.conn.online() => "Connecting to the realm…".to_string(),
            None => return,
        };
        let middle = ui.min_rect().center();
        label(ui.painter(), middle, &notice, 20.0, theme::AMBER);
    }

    /// Draws the card of the clicked player: inspect and trade.
    ///
    /// **Inputs:** `ui`. **Output:** none.
    fn player_card(&mut self, ui: &mut egui::Ui) {
        // The card closes when the player leaves the realm.
        self.card = self.card.take().filter(|c| self.view.is_here(c.id));
        let Some(card) = &mut self.card else { return };
        let mut close = false;
        let corner = ui.min_rect().left_top() + egui::vec2(12.0, 12.0);
        egui::Area::new(egui::Id::unique("player card"))
            .fixed_pos(corner)
            .show(ui.ctx(), |ui| {
                theme::card(ui, |ui| {
                    ui.set_width(230.0);
                    ui.horizontal(|ui| {
                        ui.label(theme::section(&self.view.name_of(card.id)));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            close = ui.button("✖").clicked();
                        });
                    });
                    match &card.details {
                        Some(d) => {
                            ui.label(format!("Total level {}", d.total_level));
                            ui.label(
                                d.guild
                                    .as_deref()
                                    .map_or("No guild".into(), |g| format!("Guild: {g}")),
                            );
                        }
                        None => {
                            if ui.button("Inspect").clicked() {
                                self.conn.send(ClientMsg::Inspect {
                                    character_id: card.id,
                                });
                            }
                        }
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        let most = self.world.character.gold.max(1);
                        ui.add(
                            egui::DragValue::new(&mut card.amount)
                                .range(1..=most)
                                .suffix(" gold"),
                        );
                        if ui
                            .button("Trade")
                            .on_hover_text("Give this much gold")
                            .clicked()
                        {
                            self.conn.send(ClientMsg::Trade {
                                to: card.id,
                                amount: card.amount,
                            });
                        }
                    });
                });
            });
        if close {
            self.card = None;
        }
    }

    /// Draws the panel beside the town: character, skills and chat.
    ///
    /// **Inputs:** `ui`. **Output:** none.
    fn side(&mut self, ui: &mut egui::Ui) {
        let ch = &self.world.character;
        ui.horizontal(|ui| {
            ui.label(theme::title(&ch.name));
            theme::db_badge(ui, &self.source);
        });
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("💰 {} gold", ch.gold))
                    .color(theme::GOLD)
                    .size(18.0)
                    .strong(),
            );
            ui.label(format!("· level {} · {} XP", ch.total_level, ch.total_xp));
        });
        let guild = ch
            .guild
            .as_deref()
            .map(|g| format!(" · {g}"))
            .unwrap_or_default();
        ui.label(
            RichText::new(format!(
                "{}, {} · {} player(s) here{guild}",
                self.world.realm_name,
                self.world.region.name,
                self.view.population()
            ))
            .small(),
        );
        // Always one line high, so the panel doesn't jump when a message appears.
        ui.horizontal(|ui| {
            ui.set_height(20.0);
            theme::message(ui, &self.message);
        });
        theme::card(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("skills")
                .striped(true)
                .num_columns(3)
                .spacing([14.0, 3.0])
                .show(ui, |ui| {
                    for s in &ch.skills {
                        ui.label(&s.name);
                        ui.label(RichText::new(s.level.to_string()).strong());
                        let progress = if s.level >= MAX_LEVEL {
                            1.0
                        } else {
                            let lo = xp_for_level(s.level);
                            let hi = xp_for_level(s.level + 1);
                            (s.xp - lo) as f32 / (hi - lo).max(1) as f32
                        };
                        ui.add(
                            egui::ProgressBar::new(progress)
                                .desired_width(160.0)
                                .desired_height(12.0),
                        );
                        ui.end_row();
                    }
                });
            ui.label(
                RichText::new("WASD: walk · E on a golden plate: train · click a player").small(),
            );
            if self.view.crystals.allowed() {
                ui.label(
                    RichText::new("Admin · C: show or hide the databases")
                        .small()
                        .color(theme::GOLD),
                );
            }
        });
        ui.add_space(6.0);
        theme::card(ui, |ui| {
            ui.set_width(ui.available_width());
            self.chat_panel(ui);
        });
    }

    /// Draws the realm chat in the space that is left.
    ///
    /// **Inputs:** `ui`. **Output:** none.
    fn chat_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(theme::section(&format!(
                "💬 {} chat",
                self.world.realm_name
            )));
            if !self.chat_source.is_empty() {
                theme::db_badge(ui, &self.chat_source);
            }
        });
        let me = self.world.character.character_id;
        egui::ScrollArea::vertical()
            .id_salt("chat")
            .max_height((ui.available_height() - 36.0).max(80.0))
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for m in &self.chat {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&m.time).small().weak());
                        let color = if m.character_id == me {
                            theme::GOLD
                        } else {
                            theme::BADGE
                        };
                        ui.label(RichText::new(&m.character_name).color(color).strong());
                        ui.label(&m.body);
                    });
                }
            });
        ui.horizontal(|ui| {
            let input = ui.add(
                egui::TextEdit::singleline(&mut self.chat_input)
                    .hint_text("Enter: say something")
                    .char_limit(200)
                    .desired_width(ui.available_width() - 60.0),
            );
            if std::mem::take(&mut self.focus_chat) {
                input.request_focus();
            }
            // Enter sends and hands the keyboard back to walking.
            let enter = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let send = ui.button("Send").clicked() || enter;
            if send && !self.chat_input.trim().is_empty() {
                let body = std::mem::take(&mut self.chat_input);
                self.conn.send(ClientMsg::Chat { body });
            }
        });
    }
}
