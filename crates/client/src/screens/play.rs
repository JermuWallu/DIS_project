//! In-world screen (SPEC S2, Decision 10): the 2D town, with the character sheet and the realm
//! chat beside it. Clicking another player opens a popup over them ([`PlayerCard`]).
//!
//! Everything a player does goes through the world connection as an input; the server answers
//! after the realm primary has committed it. The badges show which node that was.

use std::time::{Duration, Instant};

use common::api::{CharacterInfo, ChatMessage, Sourced};
use common::game::{MAX_LEVEL, xp_for_level};
use common::static_data::skill;
use common::world_client::WorldConn;
use common::world_msg::{Bond, ClientMsg, SaveKind, ServerMsg};
use eframe::egui::{self, RichText};

use crate::api::Api;
use crate::entities::NPC_NAME;
use crate::friends::Friends;
use crate::guild::Guild;
use crate::requests::Requests;
use crate::screens::moderator::PlayerRef;
use crate::screens::player_card::{CardAction, Me, PlayerCard};
use crate::screens::realm_select::{BackTo, EnterWorld};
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

/// Something an NPC said to this player. It appears in the chat panel only here.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NpcLine {
    /// The last chat message there was at that moment.
    after: i64,
    name: String,
    text: String,
    /// The server says it to everybody, and not an NPC to this player.
    to_all: bool,
}

/// What the panel beside the town shows above the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Skills,
    Friends,
    Guild,
}

/// Height of a tab's contents; the same for all, so the chat keeps its place.
const TAB: f32 = 252.0;

/// What the app should do after a frame of this screen.
pub enum PlayOutcome {
    /// Stay in the town.
    Stay,
    /// Open the moderator page of a player.
    Moderate(PlayerRef),
    /// The realm has closed: go to the realm selection.
    Leave(BackTo),
}

/// The warning before a realm closes. **Inputs:** `reason`; `seconds` – that are left.
/// **Output:** the text.
fn closing_text(reason: &str, seconds: u64) -> String {
    format!("{reason} in {seconds} s. What you do now won't be kept.")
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
    /// Because the realm has closed, so there is nothing to stay for.
    sent_out: bool,
    /// The realm is about to close: why, and when.
    closing: Option<(String, Instant)>,
    /// Node that served the last read or write of the character.
    source: String,
    message: Option<(bool, String)>,
    card: Option<PlayerCard>,
    /// What others ask this player.
    requests: Requests,
    guild: Guild,
    tab: Tab,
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
            sent_out: false,
            closing: None,
            source: world.realm_primary.clone(),
            guild: Guild::new(&world.game, &world.realm_id, id),
            world,
            message: None,
            card: None,
            requests: Requests::default(),
            tab: Tab::Skills,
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

    /// Whether the friends tab is open. **Inputs:** `self`. **Output:** `true` if so.
    pub fn shows_friends(&self) -> bool {
        self.tab == Tab::Friends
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
        self.guild.poll();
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
    /// **Inputs:** `ctx`, `api`, `friends`. **Output:** none.
    fn play(&mut self, ctx: &egui::Context, api: &Api, friends: &mut Friends) {
        while let Some(msg) = self.conn.try_recv() {
            if let ServerMsg::Social { bond, .. } = &msg
                && *bond == Bond::Friend
            {
                friends.changed();
            }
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
                self.guild.read(ctx, api);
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
            ServerMsg::Asked {
                from,
                name,
                bond,
                guild,
            } => self.requests.add(from, name, bond, guild, Instant::now()),
            ServerMsg::Social { bond, text } => {
                if bond == Bond::Guild {
                    self.guild.read(ctx, api);
                }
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
                    to_all: false,
                });
                if self.npc_lines.len() > CHAT_KEEP {
                    self.npc_lines.remove(0);
                }
            }
            ServerMsg::Closing { reason, seconds } => {
                let end = Instant::now() + Duration::from_secs(seconds);
                self.npc_lines.push(NpcLine {
                    after: self.chat.last().map_or(0, |m| m.message_id),
                    name: self.world.realm_name.clone(),
                    text: closing_text(&reason, seconds),
                    to_all: true,
                });
                self.closing = Some((reason, end));
            }
            ServerMsg::Cluster { realm } => self.view.crystals.update(Some(realm)),
            ServerMsg::Save {
                id,
                character_id,
                kind,
                state,
            } => self.view.save(id, character_id, kind, &state),
            ServerMsg::Notice { text } => self.message = Some((true, text)),
            ServerMsg::Closed {
                reason,
                realm_closed,
            } => {
                self.closed = Some(reason);
                self.sent_out = realm_closed;
            }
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
    /// **Inputs:** `ui`, `api`; `friends` – of the player. **Output:** [`PlayOutcome`].
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api, friends: &mut Friends) -> PlayOutcome {
        let ctx = ui.ctx().clone();
        self.poll(&ctx, api);
        self.play(&ctx, api, friends);
        if self.sent_out {
            return PlayOutcome::Leave(BackTo {
                region: self.world.region.id.clone(),
                realm: self.world.realm_id.clone(),
                reason: self.closed.clone().unwrap_or_default(),
            });
        }
        egui::Panel::right("sheet")
            .exact_size(PANEL)
            .resizable(false)
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(12.0))
            .show(ui, |ui| self.side(ui, api, friends));
        let town = egui::CentralPanel::no_frame().show(ui, |ui| self.town(ui));
        town.inner.map_or(PlayOutcome::Stay, PlayOutcome::Moderate)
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
        if let Some((reason, end)) = &self.closing {
            let left = end.saturating_duration_since(Instant::now());
            let text = closing_text(reason, left.as_secs_f32().ceil() as u64);
            // A line for each sentence, so they fit into a small window.
            for (i, line) in text.split_inclusive(". ").enumerate() {
                let place = town.center_top() + egui::vec2(0.0, 120.0 + 28.0 * i as f32);
                label(ui.painter(), place, line.trim(), 18.0, theme::AMBER);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(200));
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
        let name = self.view.name_of(card.id);
        let me = Me {
            gold: self.world.character.gold,
            rank: self.guild.info().map(|g| g.rank),
        };
        match card.popup(ui.ctx(), player, ui.min_rect(), &name, me)? {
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

    /// Draws the panel beside the town: character, tabs and chat.
    ///
    /// **Inputs:** `ui`, `api`, `friends`. **Output:** none.
    fn side(&mut self, ui: &mut egui::Ui, api: &Api, friends: &mut Friends) {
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
        let guild = self.guild.info();
        let guild = guild.map_or(String::new(), |g| format!(" · {}", g.name));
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
        ui.horizontal(|ui| {
            for (tab, name) in [
                (Tab::Skills, "Skills"),
                (Tab::Friends, "Friends"),
                (Tab::Guild, "Guild"),
            ] {
                let opened = ui.selectable_value(&mut self.tab, tab, name).changed();
                if opened && tab == Tab::Guild {
                    self.guild.read(ui.ctx(), api);
                }
            }
        });
        theme::card(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_height(TAB);
            match self.tab {
                Tab::Skills => self.skills(ui),
                Tab::Friends => {
                    friends.heading(ui);
                    egui::ScrollArea::vertical()
                        .id_salt("friends")
                        .auto_shrink(false)
                        .show(ui, |ui| friends.show(ui, api));
                }
                Tab::Guild => {
                    egui::ScrollArea::vertical()
                        .id_salt("guild")
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            self.guild.show(ui, api, |id| self.view.is_here(id));
                        });
                }
            }
        });
        ui.add_space(6.0);
        theme::card(ui, |ui| {
            ui.set_width(ui.available_width());
            self.chat_panel(ui);
        });
    }

    /// Draws the skills with their progress, and what the keys do.
    ///
    /// **Inputs:** `ui`. **Output:** none.
    fn skills(&self, ui: &mut egui::Ui) {
        egui::Grid::new("skills")
            .striped(true)
            .num_columns(3)
            .spacing([14.0, 3.0])
            .show(ui, |ui| {
                for s in &self.world.character.skills {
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
        ui.label(RichText::new("WASD: walk · E on a golden plate: train · click a player").small());
        if self.view.crystals.allowed() {
            ui.label(
                RichText::new("Admin · C: show or hide the databases")
                    .small()
                    .color(theme::GOLD),
            );
        }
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
            let (whom, color) = if line.to_all {
                ("everybody", theme::AMBER)
            } else {
                ("only you", NPC_NAME)
            };
            ui.label(RichText::new(whom).small().weak());
            ui.label(RichText::new(&line.name).color(color).strong());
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
    use crate::ui_test::frame;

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
            to_all: false,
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
}
