//! The guild tab beside the town (SPEC Decision 13): the guild of the character being played, with
//! what its rank may do, or a form to found one.
//!
//! The members are read when the tab opens and whenever the server says that something has changed.
//! Who of them is in the town costs nothing extra: the client knows everybody there.

use std::cmp::Reverse;

use common::api::{FoundGuildRequest, GuildInfo, GuildMember, GuildRank, SetRankRequest, Sourced};
use eframe::egui::{self, Color32, RichText};

use crate::api::Api;
use crate::task::{Task, take};
use crate::theme;

/// Something the player wants to change in the guild.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// Give a member another rank; `Leader` hands the guild over.
    Rank(i64, GuildRank),
    /// Send a member away.
    Remove(i64),
    Leave,
    Disband,
}

impl Change {
    /// What to ask before doing it, if it can't easily be undone.
    ///
    /// **Inputs:** `name` – of the member it is about. **Output:** the question.
    fn question(&self, name: &str) -> Option<String> {
        match self {
            Change::Rank(_, GuildRank::Leader) => {
                Some(format!("Make {name} the leader, and yourself a Warden?"))
            }
            Change::Rank(..) => None,
            Change::Remove(_) => Some(format!("Send {name} away?")),
            Change::Leave => Some("Leave the guild?".into()),
            Change::Disband => Some("Disband the guild for everybody?".into()),
        }
    }
}

/// The guild of one character.
pub struct Guild {
    /// Game server, realm and character this is about.
    game: String,
    realm: String,
    me: i64,
    /// As last read; `None` until then.
    info: Option<Sourced<Option<GuildInfo>>>,
    /// Why the last request failed.
    error: Option<String>,
    /// The name for a new guild, as typed.
    name: String,
    /// A change that waits for a yes, with the question.
    sure: Option<(Change, String)>,
    t_read: Option<Task<Sourced<Option<GuildInfo>>>>,
    t_change: Option<Task<()>>,
}

impl Guild {
    /// Creates the tab; nothing is read yet.
    ///
    /// **Inputs:** `game` – server URL; `realm` – id; `me` – the character. **Output:** the tab.
    pub fn new(game: &str, realm: &str, me: i64) -> Guild {
        Guild {
            game: game.to_string(),
            realm: realm.to_string(),
            me,
            info: None,
            error: None,
            name: String::new(),
            sure: None,
            t_read: None,
            t_change: None,
        }
    }

    /// Reads the guild again. **Inputs:** `ctx`, `api`. **Output:** none.
    pub fn read(&mut self, ctx: &egui::Context, api: &Api) {
        let (a, game, realm, me) = (api.clone(), self.game.clone(), self.realm.clone(), self.me);
        self.t_read = Some(Task::spawn(ctx, move || a.guild(&game, &realm, me)));
    }

    /// Collects finished requests. A change that worked is announced by the server, which leads to
    /// [`Guild::read`].
    ///
    /// **Inputs:** none. **Output:** none.
    pub fn poll(&mut self) {
        if let Some(read) = take(&mut self.t_read) {
            match read {
                Ok(info) => (self.info, self.error) = (Some(info), None),
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(changed) = take(&mut self.t_change) {
            self.error = changed.err();
        }
    }

    /// The guild, if the character has one and it has been read. **Inputs:** `self`.
    /// **Output:** the guild.
    pub fn info(&self) -> Option<&GuildInfo> {
        self.info.as_ref()?.data.as_ref()
    }

    /// Draws the tab, and does what is clicked in it.
    ///
    /// **Inputs:** `ui`, `api`; `is_here` – whether a character is in the town. **Output:** none.
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api, is_here: impl Fn(i64) -> bool) {
        if let Some(e) = &self.error {
            ui.colored_label(theme::RED, e);
        }
        let Some(read) = &self.info else {
            ui.label("…");
            return;
        };
        let source = read.source.clone();
        match &read.data {
            Some(guild) => {
                heading(ui, &guild.name, &source);
                let clicked = members(ui, guild, self.me, is_here);
                if let Some(change) = self.confirmed(ui, clicked) {
                    self.change(ui.ctx(), api, change);
                }
            }
            None => {
                heading(ui, "No guild", &source);
                if self.form(ui) {
                    let req = FoundGuildRequest {
                        character_id: self.me,
                        name: std::mem::take(&mut self.name),
                    };
                    let (a, game, realm) = (api.clone(), self.game.clone(), self.realm.clone());
                    let found = move || a.found_guild(&game, &realm, &req);
                    self.t_change = Some(Task::spawn(ui.ctx(), found));
                }
            }
        }
    }

    /// Asks before a change that can't easily be undone.
    ///
    /// **Inputs:** `ui`; `clicked` – what was clicked just now, with the question.
    /// **Output:** the change to make, once it is certain.
    fn confirmed(
        &mut self,
        ui: &mut egui::Ui,
        clicked: Option<(Change, Option<String>)>,
    ) -> Option<Change> {
        match clicked {
            Some((change, Some(question))) => self.sure = Some((change, question)),
            Some((change, None)) => {
                self.sure = None;
                return Some(change);
            }
            None => {}
        }
        let (change, question) = self.sure.clone()?;
        let mut answer = None;
        // Over the list, so it is seen wherever the list has been scrolled to.
        egui::Window::new("guild question")
            .title_bar(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-40.0, 210.0))
            .show(ui.ctx(), |ui| {
                ui.label(RichText::new(question).strong());
                ui.horizontal(|ui| {
                    if ui.button(RichText::new(YES).color(theme::RED)).clicked() {
                        answer = Some(true);
                    }
                    if ui.button("No").clicked() {
                        answer = Some(false);
                    }
                });
            });
        let yes = answer?;
        self.sure = None;
        yes.then_some(change)
    }

    /// Sends a change to the server. **Inputs:** `ctx`, `api`, `change`. **Output:** none.
    fn change(&mut self, ctx: &egui::Context, api: &Api, change: Change) {
        let (a, game, realm, me) = (api.clone(), self.game.clone(), self.realm.clone(), self.me);
        self.t_change = Some(Task::spawn(ctx, move || match change {
            Change::Rank(member, rank) => {
                let req = SetRankRequest {
                    character_id: me,
                    rank,
                };
                a.set_guild_rank(&game, &realm, member, &req)
            }
            Change::Remove(member) => a.leave_guild(&game, &realm, me, member),
            Change::Leave => a.leave_guild(&game, &realm, me, me),
            Change::Disband => a.disband_guild(&game, &realm, me),
        }));
    }

    /// Draws the form for a new guild. **Inputs:** `ui`. **Output:** `true` if it is to be founded.
    fn form(&mut self, ui: &mut egui::Ui) -> bool {
        ui.label("Somebody can invite you, or you found your own and lead it.");
        ui.horizontal(|ui| {
            let field = egui::TextEdit::singleline(&mut self.name)
                .hint_text("Name of the guild")
                .char_limit(32)
                .desired_width(210.0);
            ui.add(field);
            let long_enough = self.name.trim().chars().count() >= 3;
            let ready = long_enough && self.t_change.is_none();
            ui.add_enabled(ready, egui::Button::new(FOUND))
                .on_disabled_hover_text("3 to 32 letters, digits, spaces, ' or -")
                .clicked()
        })
        .inner
    }
}

/// The button that confirms a change.
const YES: &str = "Yes";

/// The menu beside a member.
const MENU: &str = "⚙";

/// The button that founds a guild.
const FOUND: &str = "Found guild";

/// Draws the heading with the database it was read from.
///
/// **Inputs:** `ui`, `name`, `source`. **Output:** none.
fn heading(ui: &mut egui::Ui, name: &str, source: &str) {
    ui.horizontal(|ui| {
        ui.label(theme::section(&format!("🏰 {name}")));
        theme::db_badge(ui, source);
    });
}

/// How a rank is shown. **Inputs:** `rank`. **Output:** its name and colour.
fn title(rank: GuildRank) -> (&'static str, Color32) {
    match rank {
        GuildRank::Leader => ("Leader", theme::GOLD),
        GuildRank::Warden => ("Warden", theme::BADGE),
        GuildRank::Member => ("Member", Color32::GRAY),
    }
}

/// Draws the menu with what the own rank may do to a member; nothing if that is nothing.
///
/// **Inputs:** `ui`; `rank` – the own; `member`. **Output:** what was clicked.
fn menu(ui: &mut egui::Ui, rank: GuildRank, member: &GuildMember) -> Option<Change> {
    let id = member.character_id;
    let mut all = Vec::new();
    if rank.may_lead() {
        all.push(match member.rank {
            GuildRank::Member => ("Make a Warden", Change::Rank(id, GuildRank::Warden)),
            _ => ("Make a normal member", Change::Rank(id, GuildRank::Member)),
        });
        all.push(("Hand the guild over", Change::Rank(id, GuildRank::Leader)));
    }
    if rank.may_remove(member.rank) {
        all.push(("Send away", Change::Remove(id)));
    }
    if all.is_empty() {
        return None;
    }
    let shown = ui.menu_button(MENU, |ui| {
        let clicked = |(text, _): &(&str, Change)| ui.button(*text).clicked();
        all.into_iter().find(clicked).map(|(_, change)| change)
    });
    shown.inner.flatten()
}

/// Draws the members: by rank, and in each rank those who are in the town first.
///
/// **Inputs:** `ui`, `guild`; `me` – the own character; `is_here`.
/// **Output:** the change that was clicked, with the question to ask first, if there is one.
fn members(
    ui: &mut egui::Ui,
    guild: &GuildInfo,
    me: i64,
    is_here: impl Fn(i64) -> bool,
) -> Option<(Change, Option<String>)> {
    let mut clicked = None;
    let mut all: Vec<(bool, &GuildMember)> = guild
        .members
        .iter()
        .map(|m| (is_here(m.character_id), m))
        .collect();
    all.sort_by_key(|(here, m)| (Reverse(m.rank), !here));
    let here = all.iter().filter(|(here, _)| *here).count();
    ui.horizontal(|ui| {
        let members = if all.len() == 1 { "member" } else { "members" };
        let count = format!("{} {members}, {here} in the town", all.len());
        ui.label(RichText::new(count).small());
        let (text, change) = if guild.rank.may_lead() {
            ("Disband", Change::Disband)
        } else {
            ("Leave", Change::Leave)
        };
        if ui.small_button(text).clicked() {
            clicked = Some((change, change.question("")));
        }
    });
    egui::Grid::new("guild")
        .striped(true)
        .num_columns(3)
        .show(ui, |ui| {
            for (here, m) in all {
                ui.horizontal(|ui| {
                    theme::light(ui, here);
                    let name = RichText::new(&m.name).strong();
                    let own = m.character_id == me;
                    ui.label(if own { name.color(theme::GOLD) } else { name });
                });
                let (rank, color) = title(m.rank);
                ui.label(RichText::new(rank).color(color));
                if m.character_id != me
                    && let Some(change) = menu(ui, guild.rank, m)
                {
                    clicked = Some((change, change.question(&m.name)));
                }
                ui.end_row();
            }
        });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test::{Texts, click, frame, has};

    /// A guild tab that has been read. **Inputs:** `guild`. **Output:** the tab of character 1.
    fn tab(guild: Option<GuildInfo>) -> Guild {
        Guild {
            info: Some(Sourced {
                source: "silverpine-primary".into(),
                data: guild,
            }),
            ..Guild::new("http://localhost:1", "silverpine", 1)
        }
    }

    /// A guild of four in which character 1 has a certain rank.
    ///
    /// **Inputs:** `rank`. **Output:** the guild.
    fn dawnguard(rank: GuildRank) -> GuildInfo {
        let member = |character_id, name: &str, rank| GuildMember {
            character_id,
            name: name.into(),
            rank,
        };
        GuildInfo {
            name: "Dawnguard".into(),
            rank,
            members: vec![
                member(1, "Aria", rank),
                member(2, "Brann", GuildRank::Warden),
                member(3, "Cora", GuildRank::Member),
                member(4, "Dorn", GuildRank::Member),
            ],
        }
    }

    /// Where a text is on the screen, from the top. **Inputs:** `texts`, `text`.
    /// **Output:** the height.
    fn height(texts: &Texts, text: &str) -> f32 {
        let found = texts.iter().find(|(t, _)| t == text);
        found.unwrap_or_else(|| panic!("{text}: {texts:?}")).1.y
    }

    /// Members are listed by rank, and those in the town before the others.
    #[test]
    fn members_are_listed_by_rank() {
        let ctx = egui::Context::default();
        let api = Api::new("http://localhost:1");
        let mut guild = tab(Some(dawnguard(GuildRank::Leader)));
        let mut draw = |ui: &mut egui::Ui| guild.show(ui, &api, |id| id == 1 || id == 4);
        let texts = frame(&ctx, &mut draw, vec![]);
        assert!(has(&texts, "4 members, 2 in the town"), "{texts:?}");
        assert!(has(&texts, "Leader") && has(&texts, "Warden") && has(&texts, "Member"));
        let order = ["Aria", "Brann", "Dorn", "Cora"].map(|name| height(&texts, name));
        assert!(order.is_sorted(), "{order:?}");
    }

    /// Clicks through the tab. **Inputs:** `rank` – the own; `path` – the texts to click in turn.
    /// **Output:** the texts on the screen after the last click, and the changes to be made.
    fn clicks(rank: GuildRank, path: &[&str]) -> (Texts, Vec<Change>) {
        let ctx = egui::Context::default();
        let mut guild = tab(None);
        // One Warden and one member besides the own character.
        let mut info = dawnguard(rank);
        info.members.truncate(3);
        let mut changes = Vec::new();
        let mut draw = |ui: &mut egui::Ui| {
            let clicked = members(ui, &info, 1, |_| true);
            changes.extend(guild.confirmed(ui, clicked));
        };
        let mut texts = frame(&ctx, &mut draw, vec![]);
        for text in path {
            texts = click(&ctx, &mut draw, text);
        }
        (texts, changes)
    }

    /// Every rank finds exactly what it may do. What can't easily be undone needs a yes.
    #[test]
    fn each_rank_has_its_buttons() {
        use GuildRank::{Leader, Member, Warden};
        let (texts, _) = clicks(Member, &[]);
        assert!(!has(&texts, MENU) && has(&texts, "Leave") && !has(&texts, "Disband"));

        // `click` takes the last menu, which is the normal member's.
        let (texts, _) = clicks(Warden, &[MENU]);
        assert!(has(&texts, "Send away") && !has(&texts, "Make a Warden"));
        assert_eq!(texts.iter().filter(|(t, _)| t == MENU).count(), 1);
        let (texts, changes) = clicks(Warden, &[MENU, "Send away"]);
        assert!(has(&texts, "Send Cora away?") && changes.is_empty());
        let (texts, changes) = clicks(Warden, &[MENU, "Send away", "No"]);
        assert!(!has(&texts, "Send Cora away?") && changes.is_empty());
        let (_, changes) = clicks(Warden, &[MENU, "Send away", YES]);
        assert_eq!(changes, [Change::Remove(3)]);

        let (_, changes) = clicks(Leader, &[MENU, "Make a Warden"]);
        assert_eq!(changes, [Change::Rank(3, Warden)], "can be undone");
        let (_, changes) = clicks(Leader, &[MENU, "Hand the guild over", YES]);
        assert_eq!(changes, [Change::Rank(3, Leader)]);
        let (texts, changes) = clicks(Leader, &["Disband", YES]);
        assert!(!has(&texts, "Leave"));
        assert_eq!(changes, [Change::Disband]);
    }

    /// Without a guild there is a form, and a name that is too short can't be sent.
    #[test]
    fn a_guild_is_founded_with_a_name() {
        let ctx = egui::Context::default();
        let mut guild = tab(None);
        for (name, sent) in [("", false), (" ab ", false), ("Ash", true)] {
            guild.name = name.into();
            let mut found = false;
            let mut draw = |ui: &mut egui::Ui| found |= guild.form(ui);
            click(&ctx, &mut draw, FOUND);
            assert_eq!(found, sent, "{name:?}");
        }
    }
}
