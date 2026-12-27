//! In-world screen (SPEC S2, Decision 10): the 2D town, with the character sheet and the realm
//! chat beside it. Clicking another player opens a popup over them: who it is, trading, and becoming
//! friends. Staff also see the account behind the character there, with a shortcut to its moderator
//! page.
//!
//! Everything a player does goes through the world connection as an input; the server answers
//! after the realm primary has committed it. The badges show which node that was.

use std::time::{Duration, Instant};

use common::api::{CharacterInfo, CharacterOwner, ChatMessage, PublicCharacter, Sourced};
use common::game::{MAX_LEVEL, xp_for_level};
use common::static_data::skill;
use common::world_client::WorldConn;
use common::world_msg::{Bond, ClientMsg, SaveKind, ServerMsg};
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Stroke, Vec2, pos2};

use crate::api::Api;
use crate::entities::NPC_NAME;
use crate::requests::Requests;
use crate::screens::moderator::PlayerRef;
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

/// Space between a player and the popup, and between the popup and the edge of the town.
const POPUP_GAP: f32 = 6.0;

/// The popup over the player who was clicked.
struct PlayerCard {
    id: i64,
    /// Gold to give, as typed.
    amount: String,
    /// Filled in when the server has answered.
    details: Option<PublicCharacter>,
    /// Whose character it is; the server tells only staff.
    owner: Option<CharacterOwner>,
    /// They are friends already.
    friend: bool,
    /// Where the popup is; `None` until its size is known.
    rect: Option<Rect>,
}

/// Something an NPC said to this player. It appears in the chat panel only here.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NpcLine {
    /// The last chat message there was at that moment.
    after: i64,
    name: String,
    text: String,
}

/// What was clicked in the popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardAction {
    Close,
    /// Give this much gold.
    Trade(i64),
    /// Ask the player for something.
    Ask(Bond),
    /// Open the moderator page of this account.
    Moderate(i64),
}

impl PlayerCard {
    /// Opens the popup of a player. **Inputs:** `id`. **Output:** the popup, details still missing.
    fn new(id: i64) -> PlayerCard {
        PlayerCard {
            id,
            amount: "10".into(),
            details: None,
            owner: None,
            friend: false,
            rect: None,
        }
    }

    /// Where to draw the popup: over the player, wherever they walk. It holds still while the
    /// pointer is on it, or its buttons could not be clicked.
    ///
    /// **Inputs:** `player` – where they are on the screen; `town` – space there is; `pointer`.
    /// **Output:** the top left corner.
    fn place(&self, player: Rect, town: Rect, pointer: Option<Pos2>) -> Pos2 {
        match self.rect {
            Some(rect) if pointer.is_some_and(|p| rect.contains(p)) => rect.min,
            rect => popup_place(player, rect.map_or(Vec2::ZERO, |r| r.size()), town),
        }
    }

    /// Draws the popup over a player.
    ///
    /// **Inputs:** `ctx`; `player` – where they are on the screen; `town` – space there is; `name`,
    /// `gold` – as in [`PlayerCard::show`]. **Output:** what was clicked, if anything.
    fn popup(
        &mut self,
        ctx: &egui::Context,
        player: Rect,
        town: Rect,
        name: &str,
        gold: i64,
    ) -> Option<CardAction> {
        let corner = self.place(player, town, ctx.pointer_hover_pos());
        let expected = self.rect.map_or(Vec2::ZERO, |r| r.size());
        let mut action = None;
        let area = egui::Area::new(egui::Id::unique("player card"))
            .fixed_pos(corner)
            // The first frame is invisible and only finds out how large the popup is.
            .sizing_pass(self.rect.is_none())
            .show(ctx, |ui| {
                theme::card(ui, |ui| action = self.show(ui, name, gold));
            });
        let drawn = area.response.rect;
        let resized = (drawn.size() - expected).abs().max_elem() >= 1.0;
        // Placed for another size, it may be under the pointer by accident and must not stay there.
        self.rect = Some(if resized {
            Rect::from_min_size(popup_place(player, drawn.size(), town), drawn.size())
        } else {
            drawn
        });
        action
    }

    /// Draws what is in the popup.
    ///
    /// **Inputs:** `ui`; `name` – of the player; `gold` – the own gold.
    /// **Output:** what was clicked, if anything.
    fn show(&mut self, ui: &mut egui::Ui, name: &str, gold: i64) -> Option<CardAction> {
        let mut action = None;
        // Room for the longest character name and nickname side by side.
        ui.set_width(if self.owner.is_some() { 330.0 } else { 230.0 });
        ui.horizontal(|ui| {
            ui.label(theme::section(name));
            if let Some(owner) = &self.owner {
                ui.label(RichText::new(&owner.nickname).color(theme::BADGE))
                    .on_hover_text("Account");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("✖").clicked() {
                    action = Some(CardAction::Close);
                }
            });
        });
        ui.label(match &self.details {
            Some(d) => {
                let guild = d.guild.as_deref().unwrap_or("no guild");
                format!("Level {} · {guild}", d.total_level)
            }
            None => "…".into(),
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.scope(|ui| {
                // The outline shows that this is a field to type in, not a button.
                ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::GRAY);
                let field = egui::TextEdit::singleline(&mut self.amount);
                ui.add(field.desired_width(56.0).char_limit(9));
            });
            self.amount.retain(|c| c.is_ascii_digit());
            ui.label("gold");
            let amount = self.amount.parse().ok();
            let amount = amount.filter(|a| (1..=gold).contains(a));
            let trade = ui
                .add_enabled(amount.is_some(), egui::Button::new("Trade"))
                .on_hover_text("Give this much gold")
                .on_disabled_hover_text(format!("You can give 1 to {gold} gold"));
            if trade.clicked() {
                action = amount.map(CardAction::Trade);
            }
            if let Some(owner) = &self.owner {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(MODERATE).clicked() {
                        action = Some(CardAction::Moderate(owner.account_id));
                    }
                });
            }
        });
        ui.horizontal(|ui| {
            let ready = self.details.is_some() && !self.friend;
            let friend = ui
                .add_enabled(ready, egui::Button::new(ADD_FRIEND))
                .on_hover_text("They have to accept")
                .on_disabled_hover_text("You are friends already");
            if friend.clicked() {
                action = Some(CardAction::Ask(Bond::Friend));
            }
        });
        action
    }
}

/// The button in the popup for becoming friends.
const ADD_FRIEND: &str = "👥 Add friend";

/// The shortcut in the popup that staff get.
const MODERATE: &str = "🛡 Moderator page";

/// Where a popup goes: above a player, or below where there is no room, and always inside the town.
///
/// **Inputs:** `player`; `size` – of the popup; `town` – space there is.
/// **Output:** the popup's top left corner.
fn popup_place(player: Rect, size: Vec2, town: Rect) -> Pos2 {
    let room = town.shrink(POPUP_GAP);
    let above = player.top() - POPUP_GAP - size.y;
    let y = if above >= room.top() {
        above
    } else {
        player.bottom() + POPUP_GAP
    };
    let x = player.center().x - size.x / 2.0;
    // `min` before `max`: a window smaller than the popup shows its top left corner.
    pos2(
        x.min(room.right() - size.x).max(room.left()),
        y.min(room.bottom() - size.y).max(room.top()),
    )
}

/// State of the play screen.
pub struct PlayScreen {
    world: EnterWorld,
    conn: WorldConn,
    /// UDP packets are thrown away on purpose; the panel then counts them.
    lossy: bool,
    view: WorldView,
    keys: WalkKeys,
    /// Why the server ended the session, once it has.
    closed: Option<String>,
    /// Node that served the last read or write of the character.
    source: String,
    message: Option<(bool, String)>,
    card: Option<PlayerCard>,
    /// What others ask this player.
    requests: Requests,
    /// When to read the character again after a trade.
    reload_at: Option<Instant>,
    t_reload: Option<Task<Sourced<Vec<CharacterInfo>>>>,
    chat: Vec<ChatMessage>,
    npc_lines: Vec<NpcLine>,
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
        let conn = WorldConn::open_lossy(
            &world.game,
            &world.realm_id,
            api.token().unwrap_or_default(),
            id,
            api.udp_loss,
            move || wake.request_repaint(),
        );
        PlayScreen {
            conn,
            lossy: api.udp_loss > 0,
            view: WorldView::new(ctx, id),
            keys: WalkKeys::default(),
            closed: None,
            source: world.realm_primary.clone(),
            world,
            message: None,
            card: None,
            requests: Requests::default(),
            reload_at: None,
            t_reload: None,
            chat: Vec::new(),
            npc_lines: Vec::new(),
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
                self.view.clear();
                // The server sends it again if this is (still) an admin.
                self.view.crystals.update(None);
                self.catch_up_chat(ctx, api);
                self.world.character = *character;
                self.source = source;
            }
            ServerMsg::People { here, left } => self.view.meet(here, left),
            ServerMsg::Players(update) => self.view.update(update, Instant::now()),
            ServerMsg::Entities { entities } => self.view.set_entities(ctx, entities),
            ServerMsg::Trained {
                gained_xp,
                progress,
                source,
            } => {
                let skill = skill(progress.skill_id).map_or("?", |s| s.name);
                let how = self.view.crystals.describe_own(SaveKind::Training);
                self.view.float(format!("+{gained_xp} {skill}{how}"));
                progress.apply(&mut self.world.character);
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
            ServerMsg::Inspected {
                character,
                owner,
                friend,
                ..
            } => {
                if let Some(card) = &mut self.card
                    && card.id == character.character_id
                {
                    card.details = Some(character);
                    card.owner = owner;
                    card.friend = friend;
                }
            }
            ServerMsg::Asked { from, name, bond } => {
                self.requests.add(from, name, bond, Instant::now());
            }
            ServerMsg::Social { text, .. } => {
                self.message = Some((false, text));
                self.inspect();
            }
            ServerMsg::Chat { message } => {
                self.view.say(message.character_id, &message.body);
                self.add_messages(vec![message]);
            }
            ServerMsg::NpcSays {
                entity_id,
                name,
                text,
            } => {
                self.view.answer(entity_id, &text);
                self.npc_lines.push(NpcLine {
                    after: self.chat.last().map_or(0, |m| m.message_id),
                    name,
                    text,
                });
                if self.npc_lines.len() > CHAT_KEEP {
                    self.npc_lines.remove(0);
                }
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
    /// **Inputs:** `ui`, `api`. **Output:** the player whose moderator page was asked for, if any.
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api) -> Option<PlayerRef> {
        let ctx = ui.ctx().clone();
        self.poll(&ctx, api);
        self.play(&ctx, api);
        egui::Panel::right("sheet")
            .exact_size(PANEL)
            .resizable(false)
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(12.0))
            .show(ui, |ui| self.side(ui));
        let town = egui::CentralPanel::no_frame().show(ui, |ui| self.town(ui));
        town.inner
    }

    /// Draws the town, the popup of the clicked player, and a notice when the connection is down.
    ///
    /// **Inputs:** `ui`. **Output:** the player whose moderator page was asked for, if any.
    fn town(&mut self, ui: &mut egui::Ui) -> Option<PlayerRef> {
        let selected = self.card.as_ref().map(|c| c.id);
        if let Some(clicked) = self.view.show(ui, selected) {
            self.card = clicked.map(PlayerCard::new);
            self.inspect();
        }
        let moderate = self.player_card(ui);
        let town = ui.min_rect();
        if let Some(answer) = self.requests.show(ui.ctx(), town, Instant::now()) {
            self.conn.send(answer);
        }
        let notice = match &self.closed {
            Some(reason) => format!("{reason} (choose Realms to enter again)"),
            None if !self.conn.online() => "Connecting to the realm…".to_string(),
            None => return moderate,
        };
        let middle = ui.min_rect().center();
        label(ui.painter(), middle, &notice, 20.0, theme::AMBER);
        moderate
    }

    /// Asks the server about the player whose popup is open, if one is. **Inputs:** none.
    /// **Output:** none.
    fn inspect(&self) {
        if let Some(card) = &self.card {
            let character_id = card.id;
            self.conn.send(ClientMsg::Inspect { character_id });
        }
    }

    /// Draws the popup over the clicked player and does what was clicked in it.
    ///
    /// **Inputs:** `ui`. **Output:** the player whose moderator page was asked for, if any.
    fn player_card(&mut self, ui: &mut egui::Ui) -> Option<PlayerRef> {
        // It closes when the player leaves the realm.
        self.card = self.card.take().filter(|c| self.view.is_here(c.id));
        let card = self.card.as_mut()?;
        // Not drawn yet in the frame of the click.
        let player = self.view.marked()?;
        let (name, gold) = (self.view.name_of(card.id), self.world.character.gold);
        match card.popup(ui.ctx(), player, ui.min_rect(), &name, gold)? {
            CardAction::Close => self.card = None,
            CardAction::Trade(amount) => self.conn.send(ClientMsg::Trade {
                to: card.id,
                amount,
            }),
            CardAction::Ask(bond) => self.conn.send(ClientMsg::Ask { to: card.id, bond }),
            CardAction::Moderate(account_id) => {
                return Some(PlayerRef {
                    region: self.world.region.clone(),
                    realm_id: self.world.realm_id.clone(),
                    character_id: card.id,
                    account_id,
                });
            }
        }
        None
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
        if self.lossy {
            let (received, lost, _) = self.conn.counts.read();
            let text = format!("UDP: {received} packets arrived, {lost} thrown away on purpose");
            ui.label(RichText::new(text).color(theme::AMBER).strong());
        }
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
                messages(ui, &self.chat, &self.npc_lines, me);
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

/// Lists the chat, with what NPCs said to this player in between, where it was said.
///
/// **Inputs:** `ui`; `chat` – by message id; `npc_lines` – oldest first; `me` – the own character.
/// **Output:** none.
fn messages(ui: &mut egui::Ui, chat: &[ChatMessage], npc_lines: &[NpcLine], me: i64) {
    let npc = |ui: &mut egui::Ui, line: &NpcLine| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("only you").small().weak());
            ui.label(RichText::new(&line.name).color(NPC_NAME).strong());
            ui.label(&line.text);
        });
    };
    let mut lines = npc_lines.iter().peekable();
    for m in chat {
        while let Some(line) = lines.next_if(|l| l.after < m.message_id) {
            npc(ui, line);
        }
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
    lines.for_each(|line| npc(ui, line));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test::{click, frame, has};
    use eframe::egui::{Event, Key, Modifiers, vec2};

    /// The popup of a player the server has described. **Inputs:** none. **Output:** the popup.
    fn card() -> PlayerCard {
        PlayerCard {
            details: Some(PublicCharacter {
                character_id: 7,
                name: "Aria".into(),
                guild: Some("Dawnguard".into()),
                total_level: 42,
            }),
            ..PlayerCard::new(7)
        }
    }

    /// Everybody sees level and guild. The account and the shortcut appear only when the server
    /// has sent the account, which it does for staff.
    #[test]
    fn only_staff_get_the_account_and_the_shortcut() {
        let ctx = egui::Context::default();
        let mut card = card();
        let mut clicked = None;
        let texts = frame(
            &ctx,
            &mut |ui| {
                card.show(ui, "Aria", 100);
            },
            vec![],
        );
        assert!(has(&texts, "Aria") && has(&texts, "Level 42 · Dawnguard"));
        assert!(!has(&texts, MODERATE));

        card.owner = Some(CharacterOwner {
            account_id: 3,
            nickname: "AriaStormvale".into(),
        });
        let mut draw = |ui: &mut egui::Ui| clicked = card.show(ui, "Aria", 100).or(clicked);
        let texts = frame(&ctx, &mut draw, vec![]);
        assert!(has(&texts, "AriaStormvale"));
        click(&ctx, &mut draw, MODERATE);
        assert_eq!(clicked, Some(CardAction::Moderate(3)));
    }

    /// Everybody can be asked to be a friend once the server has described them, except friends.
    #[test]
    fn friends_are_asked_in_the_popup() {
        let ctx = egui::Context::default();
        let unknown = PlayerCard::new(7);
        let friend = PlayerCard {
            friend: true,
            ..card()
        };
        let ask = Some(CardAction::Ask(Bond::Friend));
        for (mut card, asks) in [(unknown, None), (friend, None), (card(), ask)] {
            let mut clicked = None;
            let mut draw = |ui: &mut egui::Ui| clicked = card.show(ui, "Aria", 100).or(clicked);
            click(&ctx, &mut draw, ADD_FRIEND);
            assert_eq!(clicked, asks);
        }
    }

    /// NPC lines stand between the chat messages where they were said, also when older or newer
    /// messages arrive later.
    #[test]
    fn npc_lines_keep_their_place_in_the_chat() {
        let said = |message_id: i64, body: &str| ChatMessage {
            message_id,
            character_id: 1,
            character_name: "Aria".into(),
            body: body.into(),
            time: "12:00:00".into(),
        };
        let line = |after, text: &str| NpcLine {
            after,
            name: "Soldier".into(),
            text: text.into(),
        };
        let chat = [said(5, "five"), said(8, "eight")];
        let lines = [line(0, "early"), line(5, "between"), line(8, "last")];
        let ctx = egui::Context::default();
        let texts = frame(&ctx, &mut |ui| messages(ui, &chat, &lines, 1), vec![]);
        let mut found: Vec<_> = ["last", "eight", "early", "between", "five"]
            .map(|t| texts.iter().find(|(x, _)| x == t).unwrap())
            .into();
        found.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
        let order: Vec<&str> = found.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(order, ["early", "five", "between", "eight", "last"]);
    }

    /// The amount is typed into a field that takes only digits, and only gold you have can be given.
    #[test]
    fn the_amount_is_typed_in() {
        let ctx = egui::Context::default();
        let mut card = card();
        let mut clicked = None;
        let mut draw = |ui: &mut egui::Ui| clicked = card.show(ui, "Aria", 100).or(clicked);
        click(&ctx, &mut draw, "10");
        let select_all = Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        frame(&ctx, &mut draw, vec![select_all]);
        frame(&ctx, &mut draw, vec![Event::Text("-2x5".into())]);
        click(&ctx, &mut draw, "Trade");
        assert_eq!(clicked, Some(CardAction::Trade(25)));

        for (typed, given) in [("", None), ("0", None), ("101", None), ("100", Some(100))] {
            card.amount = typed.into();
            let mut clicked = None;
            let mut draw = |ui: &mut egui::Ui| clicked = card.show(ui, "Aria", 100).or(clicked);
            click(&ctx, &mut draw, "Trade");
            assert_eq!(clicked, given.map(CardAction::Trade), "{typed:?}");
        }
    }

    /// The popup sits above the player, below at the upper edge, and never leaves the town.
    #[test]
    fn popup_stays_with_the_player_and_in_the_town() {
        let town = Rect::from_min_size(pos2(0.0, 30.0), vec2(900.0, 700.0));
        let size = vec2(200.0, 100.0);
        let player = |x, y| Rect::from_min_size(pos2(x, y), vec2(48.0, 64.0));
        assert_eq!(
            popup_place(player(400.0, 300.0), size, town),
            pos2(324.0, 194.0)
        );
        assert_eq!(
            popup_place(player(400.0, 40.0), size, town),
            pos2(324.0, 110.0)
        );
        // Also when the player has walked out of the window.
        for (x, y) in [(0.0, 300.0), (880.0, 300.0), (-500.0, -500.0), (2e3, 2e3)] {
            let popup = Rect::from_min_size(popup_place(player(x, y), size, town), size);
            assert!(town.contains_rect(popup), "{x}, {y}: {popup:?}");
        }
    }

    /// Every popup opens above its player, also the second one, when the pointer is still on the
    /// player who was clicked, and when it grows because the server tells whose character it is.
    #[test]
    fn every_popup_opens_above_its_player() {
        let ctx = egui::Context::default();
        let town = Rect::from_min_size(pos2(0.0, 30.0), vec2(900.0, 700.0));
        for x in [300.0, 850.0] {
            let player = Rect::from_min_size(pos2(x, 400.0), vec2(48.0, 64.0));
            let mut card = PlayerCard::new(7);
            let pointer = Event::PointerMoved(player.center() + vec2(4.0, -20.0));
            for owner in [None, Some("Aria"), Some("AriaStormvale")] {
                card.owner = owner.map(|nickname| CharacterOwner {
                    account_id: 3,
                    nickname: nickname.into(),
                });
                for _ in 0..3 {
                    let mut draw = |ui: &mut egui::Ui| {
                        card.popup(ui.ctx(), player, town, "Aria", 100);
                    };
                    frame(&ctx, &mut draw, vec![pointer.clone()]);
                }
                let rect = card.rect.unwrap();
                assert!(town.contains_rect(rect), "{x} {owner:?}: {rect:?}");
                assert_eq!(rect.bottom(), player.top() - POPUP_GAP, "{x} {owner:?}");
            }
        }
    }

    /// The popup follows a walking player, but not while the pointer is on it.
    #[test]
    fn popup_holds_still_under_the_pointer() {
        let town = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0));
        let player = Rect::from_min_size(pos2(400.0, 300.0), vec2(48.0, 64.0));
        let mut card = card();
        let first = card.place(player, town, None);
        card.rect = Some(Rect::from_min_size(first, vec2(200.0, 100.0)));
        let walked = player.translate(vec2(96.0, 0.0));
        let on_it = card.rect.unwrap().center();
        assert_eq!(card.place(walked, town, Some(on_it)), first);
        let follows = card.place(walked, town, Some(pos2(5.0, 5.0)));
        assert_eq!(follows.x, 420.0);
    }
}
