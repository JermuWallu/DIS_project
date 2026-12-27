//! The player's friends and who of them is online (SPEC Decision 13), shown on the realm selection
//! and in the town.
//!
//! In the menus the list is read again every few seconds, whatever screen is open: that is also how
//! the servers know that this player is online. In a town the connection says so, and the list is
//! read only while it is on the screen, to save traffic.

use std::time::{Duration, Instant};

use common::api::{FriendInfo, Sourced};
use eframe::egui::{self, Color32, RichText};

use crate::api::Api;
use crate::task::{Task, take};
use crate::theme;

/// How often the list is read. Servers count a player as gone after 15 s without it.
const READ_EVERY: Duration = Duration::from_secs(10);

/// Changes need a moment to reach the regional copy that the list is read from.
const SETTLE: Duration = Duration::from_millis(700);

/// The friends list.
#[derive(Default)]
pub struct Friends {
    /// Game server to ask; none before a region is known.
    game: Option<String>,
    list: Option<Sourced<Vec<FriendInfo>>>,
    /// Why the last attempt failed.
    error: Option<String>,
    /// When to read the list again.
    due: Option<Instant>,
    t_list: Option<Task<Sourced<Vec<FriendInfo>>>>,
    t_remove: Option<Task<()>>,
    /// The friend whose removal was clicked and waits for a second click.
    sure: Option<i64>,
}

impl Friends {
    /// Chooses the game server to ask. **Inputs:** `game` – its URL. **Output:** none.
    pub fn use_server(&mut self, game: &str) {
        if self.game.as_deref() != Some(game) {
            self.game = Some(game.to_string());
            self.t_list = None;
            self.due = Some(Instant::now());
        }
    }

    /// Has the list read again after something has changed. **Inputs:** none. **Output:** none.
    pub fn changed(&mut self) {
        self.due = Some(Instant::now() + SETTLE);
    }

    /// Reads the list when it is time. Called in every frame while somebody is signed in.
    ///
    /// **Inputs:** `ctx`, `api`; `needed` – `false` in a town while the list isn't shown.
    /// **Output:** none.
    pub fn poll(&mut self, ctx: &egui::Context, api: &Api, needed: bool) {
        if let Some(read) = take(&mut self.t_list) {
            match read {
                Ok(list) => (self.list, self.error) = (Some(list), None),
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(removed) = take(&mut self.t_remove) {
            self.error = removed.err();
            self.changed();
        }
        let (true, Some(game), Some(due)) = (needed, &self.game, self.due) else {
            return;
        };
        let now = Instant::now();
        if due <= now && self.t_list.is_none() {
            let (a, game) = (api.clone(), game.clone());
            self.t_list = Some(Task::spawn(ctx, move || a.friends(&game)));
            self.due = Some(now + READ_EVERY);
        }
        ctx.request_repaint_after(self.due.unwrap_or(due).saturating_duration_since(now));
    }

    /// Draws the heading with the database the list was read from.
    ///
    /// **Inputs:** `ui`. **Output:** none.
    pub fn heading(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(theme::section("👥 Friends"));
            if let Some(list) = &self.list {
                theme::db_badge(ui, &list.source);
            }
        });
    }

    /// Draws the friends with their status, and removes one if asked to.
    ///
    /// **Inputs:** `ui`, `api`. **Output:** none.
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api) {
        if let Some(id) = self.rows(ui)
            && let Some(game) = &self.game
        {
            // Gone at once; if it fails, the next reading brings the friend back.
            if let Some(list) = &mut self.list {
                list.data.retain(|f| f.account_id != id);
            }
            let (a, game) = (api.clone(), game.clone());
            self.t_remove = Some(Task::spawn(ui.ctx(), move || a.unfriend(&game, id)));
        }
    }

    /// Draws the rows. **Inputs:** `ui`. **Output:** the friend to remove, after a second click.
    fn rows(&mut self, ui: &mut egui::Ui) -> Option<i64> {
        if let Some(e) = &self.error {
            ui.colored_label(theme::RED, e);
        }
        let list = self.list.as_ref()?;
        if list.data.is_empty() {
            ui.label("Nobody yet. Click a player in the town to ask them.");
        }
        let mut remove = None;
        egui::Grid::new("friends")
            .striped(true)
            .num_columns(3)
            .show(ui, |ui| {
                for f in &list.data {
                    ui.horizontal(|ui| {
                        theme::light(ui, f.online);
                        ui.label(RichText::new(&f.nickname).strong());
                    });
                    let (text, color) = whereabouts(f);
                    ui.label(RichText::new(text).color(color))
                        .on_hover_text(plays_on(f));
                    if self.sure == Some(f.account_id) {
                        let sure = RichText::new("Remove?").color(theme::RED);
                        if ui.button(sure).clicked() {
                            remove = Some(f.account_id);
                            self.sure = None;
                        }
                    } else if ui.small_button("✖").on_hover_text("Remove").clicked() {
                        self.sure = Some(f.account_id);
                    }
                    ui.end_row();
                }
            });
        remove
    }
}

/// Where a friend is, and the colour to say it in. **Inputs:** `f`. **Output:** text and colour.
fn whereabouts(f: &FriendInfo) -> (String, Color32) {
    match (&f.place, f.online) {
        (Some(p), _) => (format!("{} · {}", p.realm, p.character), theme::GREEN),
        (None, true) => ("online".into(), theme::GREEN),
        (None, false) => ("offline".into(), Color32::GRAY),
    }
}

/// What else is known about a friend. **Inputs:** `f`. **Output:** the text.
fn plays_on(f: &FriendInfo) -> String {
    let realms = if f.realms.is_empty() {
        "No characters in this region".to_string()
    } else {
        format!("Plays on {}", f.realms.join(", "))
    };
    if f.status == "active" {
        realms
    } else {
        format!("{realms} · {}", f.status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test::{click, frame, has};
    use common::api::FriendPlace;

    /// A friends list as read from the server: one friend in a town, one in the menus, one offline.
    ///
    /// **Inputs:** none. **Output:** the list.
    fn three() -> Friends {
        let friend = |account_id, nickname: &str, online| FriendInfo {
            account_id,
            nickname: nickname.into(),
            status: "active".into(),
            realms: vec![],
            online,
            place: None,
        };
        let mut kelvorn = friend(1, "Kelvorn", true);
        kelvorn.place = Some(FriendPlace {
            realm: "Stonebrook".into(),
            character: "Kel".into(),
        });
        Friends {
            list: Some(Sourced {
                source: "global-replica-eu".into(),
                data: vec![
                    kelvorn,
                    friend(2, "Grimtusk", true),
                    friend(3, "Eira", false),
                ],
            }),
            ..Friends::default()
        }
    }

    /// Every friend is listed with the status; the realm and the character only in a town.
    #[test]
    fn the_status_is_shown() {
        let ctx = egui::Context::default();
        let mut friends = three();
        let texts = frame(
            &ctx,
            &mut |ui| {
                friends.rows(ui);
            },
            vec![],
        );
        for text in [
            "Kelvorn",
            "Stonebrook · Kel",
            "Grimtusk",
            "online",
            "Eira",
            "offline",
        ] {
            assert!(has(&texts, text), "{text}: {texts:?}");
        }
    }

    /// The list is read when it is needed and due, and not again before its time.
    #[test]
    fn it_is_read_only_when_needed() {
        let (ctx, api) = (egui::Context::default(), Api::new("http://localhost:1"));
        let mut friends = Friends::default();
        friends.poll(&ctx, &api, true);
        assert!(friends.t_list.is_none(), "no server yet");
        friends.use_server("http://localhost:1");
        friends.poll(&ctx, &api, false);
        assert!(friends.t_list.is_none(), "not on the screen");
        friends.poll(&ctx, &api, true);
        assert!(friends.t_list.take().is_some());
        friends.poll(&ctx, &api, true);
        assert!(friends.t_list.is_none(), "too early");
    }

    /// One click on the cross removes nobody; the second click, on the question, does.
    #[test]
    fn removing_takes_two_clicks() {
        let ctx = egui::Context::default();
        let mut friends = three();
        friends.list.as_mut().unwrap().data.truncate(1);
        let mut removed = None;
        let mut draw = |ui: &mut egui::Ui| removed = friends.rows(ui).or(removed);
        let texts = click(&ctx, &mut draw, "✖");
        assert!(has(&texts, "Remove?"));
        click(&ctx, &mut draw, "Remove?");
        assert_eq!(removed, Some(1));
    }
}
