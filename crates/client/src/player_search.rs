//! Finding a player for the moderator console: by nickname on the global primary, and by the name of
//! a character on the realms of one region (their async replicas). Both are asked at the same time.

use common::api::{CharacterMatch, CharacterSearch, ModAccount, RegionInfo, Sourced};
use eframe::egui;

use crate::api::Api;
use crate::task::{Task, take};

/// A player that was found.
#[derive(Debug, Clone)]
pub enum Found {
    /// An account and the database node it was read from.
    Account(ModAccount, String),
    /// The id of a region and a character there.
    Character(String, CharacterMatch),
}

/// A search result, by its place in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Account(usize),
    Character(usize),
}

/// What a search clearly means, so that it opens by itself: the account with exactly this
/// nickname, else the character with exactly this name, else any match. Several matches count only
/// if they all belong to one account.
///
/// **Inputs:** `query`; `accounts`, `characters` – found so far; `complete` – nothing more will
/// come. **Output:** the match, or `None` if the moderator has to choose or wait.
fn clear_hit(
    query: &str,
    accounts: &[ModAccount],
    characters: &[CharacterMatch],
    complete: bool,
) -> Option<Hit> {
    let same = |name: &str| name.to_lowercase() == query.to_lowercase();
    if let Some(i) = accounts.iter().position(|a| same(&a.nickname)) {
        return Some(Hit::Account(i));
    }
    if !complete {
        return None;
    }
    let of_characters = |exact: bool| {
        characters
            .iter()
            .enumerate()
            .filter(move |(_, c)| !exact || same(&c.name))
            .map(|(i, c)| (c.account_id, Hit::Character(i)))
    };
    let mut hits: Vec<(i64, Hit)> = of_characters(true).collect();
    if hits.is_empty() {
        hits.extend(of_characters(false));
        let accounts = accounts.iter().enumerate();
        hits.extend(accounts.map(|(i, a)| (a.account_id, Hit::Account(i))));
    }
    let (account, hit) = *hits.first()?;
    hits.iter().all(|h| h.0 == account).then_some(hit)
}

/// The search field and what it has found.
#[derive(Default)]
pub struct PlayerSearch {
    query: String,
    /// What was searched for last.
    searched: String,
    /// The last search has neither led to a player nor ended yet.
    undecided: bool,
    /// A part of the last search has failed, which has been reported.
    failed: bool,
    accounts: Option<Sourced<Vec<ModAccount>>>,
    /// Characters found, with the id of the region they are in.
    characters: Option<(String, CharacterSearch)>,
    t_accounts: Option<Task<Sourced<Vec<ModAccount>>>>,
    t_characters: Option<Task<(String, CharacterSearch)>>,
}

impl PlayerSearch {
    /// Draws the search field. **Inputs:** `ui`. **Output:** `true` when Enter was pressed in it.
    pub fn field(&mut self, ui: &mut egui::Ui) -> bool {
        let edit = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text("🔍 Nickname or character name")
                .desired_width(240.0),
        );
        edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
    }

    /// Searches for what is in the field; nothing happens if it is empty.
    ///
    /// **Inputs:** `ctx`, `api`; `region` – where to look for characters, if known already.
    /// **Output:** none.
    pub fn start(&mut self, ctx: &egui::Context, api: &Api, region: Option<&RegionInfo>) {
        if self.query.trim().is_empty() {
            return;
        }
        self.forget();
        self.searched = self.query.trim().to_string();
        self.undecided = true;
        let (a, q) = (api.clone(), self.searched.clone());
        self.t_accounts = Some(Task::spawn(ctx, move || a.mod_search(&q)));
        self.t_characters = region.map(|region| {
            let (a, q) = (api.clone(), self.searched.clone());
            let (id, game) = (region.id.clone(), api.game_url(region));
            Task::spawn(ctx, move || Ok((id, a.mod_characters(&game, &q)?)))
        });
    }

    /// Whether answers are still missing. **Inputs:** `self`. **Output:** `true` if so.
    pub fn busy(&self) -> bool {
        self.t_accounts.is_some() || self.t_characters.is_some()
    }

    /// Forgets the last search, but not what is in the field. **Inputs:** `self`. **Output:** none.
    pub fn forget(&mut self) {
        *self = PlayerSearch {
            query: std::mem::take(&mut self.query),
            ..PlayerSearch::default()
        };
    }

    /// The accounts and characters found so far. **Inputs:** `self`. **Output:** both lists.
    fn hits(&self) -> (&[ModAccount], &[CharacterMatch]) {
        (
            self.accounts.as_ref().map_or(&[], |a| &a.data),
            self.characters.as_ref().map_or(&[], |c| &c.1.matches),
        )
    }

    /// Hands out a match; the search is over then.
    ///
    /// **Inputs:** `hit`. **Output:** the player, or `None` if it isn't there.
    fn take(&mut self, hit: Hit) -> Option<Found> {
        self.undecided = false;
        match hit {
            Hit::Account(i) => {
                let found = self.accounts.as_ref()?;
                let account = found.data.get(i)?.clone();
                Some(Found::Account(account, found.source.clone()))
            }
            Hit::Character(i) => {
                let (region, found) = self.characters.as_ref()?;
                let character = found.matches.get(i)?.clone();
                Some(Found::Character(region.clone(), character))
            }
        }
    }

    /// Collects answers.
    ///
    /// **Inputs:** `region` – name of the region, for the message that nobody was found.
    /// **Output:** the player to open, once it is clear who is meant; and what went wrong, if
    /// anything did.
    pub fn poll(&mut self, region: &str) -> (Option<Found>, Option<String>) {
        let mut trouble = None;
        match take(&mut self.t_accounts) {
            Some(Ok(found)) => self.accounts = Some(found),
            Some(Err(e)) => trouble = Some(e),
            None => {}
        }
        match take(&mut self.t_characters) {
            Some(Ok(found)) => {
                if !found.1.unavailable.is_empty() {
                    let realms = found.1.unavailable.join(", ");
                    trouble = Some(format!(
                        "Characters on {realms} can't be searched right now"
                    ));
                }
                self.characters = Some(found);
            }
            Some(Err(e)) => trouble = Some(format!("Character search: {e}")),
            None => {}
        }
        self.failed |= trouble.is_some();
        if !self.undecided {
            return (None, trouble);
        }
        let complete = !self.busy();
        let (accounts, characters) = self.hits();
        let nobody = accounts.is_empty() && characters.is_empty();
        if let Some(hit) = clear_hit(&self.searched, accounts, characters, complete) {
            return (self.take(hit), trouble);
        }
        if complete {
            self.undecided = false;
            if nobody && !self.failed {
                trouble = Some(format!(
                    "No account, and no character in {region}, matches \"{}\"",
                    self.searched
                ));
            }
        }
        (None, trouble)
    }

    /// Several matches: lets the moderator pick one.
    ///
    /// **Inputs:** `ui`; `open` – the account that is shown now. **Output:** the one that was
    /// clicked, if any.
    pub fn matches(&mut self, ui: &mut egui::Ui, open: Option<i64>) -> Option<Found> {
        let (accounts, characters) = self.hits();
        if accounts.len() + characters.len() < 2 {
            return None;
        }
        let mut pick = None;
        if !accounts.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("Accounts:");
                for (i, acc) in accounts.iter().enumerate() {
                    let current = open == Some(acc.account_id);
                    if ui.selectable_label(current, &acc.nickname).clicked() {
                        pick = Some(Hit::Account(i));
                    }
                }
            });
        }
        if !characters.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("Characters:");
                for (i, c) in characters.iter().enumerate() {
                    let text = format!("{} · {} ({})", c.name, c.realm_name, c.nickname);
                    if ui
                        .selectable_label(open == Some(c.account_id), text)
                        .clicked()
                    {
                        pick = Some(Hit::Character(i));
                    }
                }
            });
        }
        self.take(pick?)
    }

    /// A search whose answers have arrived.
    ///
    /// **Inputs:** `ctx`, `searched`, `accounts`; `characters`, found in `region`.
    /// **Output:** the search.
    #[cfg(test)]
    pub fn answered(
        ctx: &egui::Context,
        searched: &str,
        accounts: Vec<ModAccount>,
        region: &str,
        characters: CharacterSearch,
    ) -> PlayerSearch {
        let accounts = Sourced {
            source: "global-primary".into(),
            data: accounts,
        };
        let characters = (region.to_string(), characters);
        PlayerSearch {
            searched: searched.into(),
            undecided: true,
            t_accounts: Some(Task::spawn(ctx, move || Ok(accounts))),
            t_characters: Some(Task::spawn(ctx, move || Ok(characters))),
            ..PlayerSearch::default()
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// An account. **Inputs:** `account_id`, `nickname`. **Output:** the card.
    pub fn account(account_id: i64, nickname: &str) -> ModAccount {
        ModAccount {
            account_id,
            nickname: nickname.into(),
            email_masked: "a***@woah.test".into(),
            role: "player".into(),
            status: "active".into(),
            warning_count: 0,
            created: "2026-12-01".into(),
            kicked_at: None,
            friends: 0,
        }
    }

    /// A character found on Silverpine. **Inputs:** `account_id`, `name`. **Output:** the match; its
    /// id is ten times the account's.
    pub fn character(account_id: i64, name: &str) -> CharacterMatch {
        CharacterMatch {
            character_id: account_id * 10,
            name: name.into(),
            realm_id: "silverpine".into(),
            realm_name: "Silverpine".into(),
            account_id,
            nickname: format!("Nick{account_id}"),
        }
    }

    /// A search opens by itself only when it is clear who is meant.
    #[test]
    fn clear_searches_open_by_themselves() {
        let accounts = [account(1, "Aria"), account(2, "AriaStormvale")];
        let characters = [character(2, "Aria"), character(3, "Ariadne")];
        let hit = |q, a: &[ModAccount], c: &[CharacterMatch]| clear_hit(q, a, c, true);
        // The nickname wins, and needn't wait for the realms.
        assert_eq!(
            clear_hit("aria", &accounts, &[], false),
            Some(Hit::Account(0))
        );
        assert_eq!(
            hit("ARIA", &accounts[1..], &characters),
            Some(Hit::Character(0))
        );
        assert_eq!(hit("ar", &accounts, &characters), None);
        assert_eq!(hit("aris", &accounts[1..], &[]), Some(Hit::Account(0)));
        assert_eq!(clear_hit("aris", &accounts[1..], &[], false), None);
        // The account and its character are the same person.
        assert_eq!(
            hit("ar", &accounts[1..], &characters[..1]),
            Some(Hit::Character(0))
        );
        // Two people with the same character name on different realms.
        let twins = [character(2, "Aria"), character(3, "Aria")];
        assert_eq!(hit("aria", &[], &twins), None);
        assert_eq!(hit("aria", &[], &[]), None);
    }
}
