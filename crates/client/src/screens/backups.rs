//! The backups of a realm, below the map of the world editor (SPEC Decision 14): admins see them,
//! make one, delete one, and restore the realm from one.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::api::{BackupInfo, BackupKind, BackupList};
use eframe::egui::{self, RichText};

use crate::api::Api;
use crate::task::{Task, take};
use crate::theme;

/// How often the list is read again.
const POLL: Duration = Duration::from_secs(3);

/// What an admin wants to do with the backups.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Wish {
    Create,
    Delete(String),
    Restore(String),
}

/// The card with the backups of one realm.
#[derive(Default)]
pub struct Backups {
    /// Game server and realm the list is of.
    target: Option<(String, String)>,
    list: Option<BackupList>,
    /// How the last wish ended, or why the list can't be read.
    message: Option<(bool, String)>,
    read_at: Option<Instant>,
    t_list: Option<Task<BackupList>>,
    t_wish: Option<Task<String>>,
    /// A wish that waits for a yes, with the question.
    sure: Option<(Wish, String)>,
}

/// A time as text. **Inputs:** `secs` – since 1970. **Output:** `YYYY-MM-DD HH:MM` UTC.
fn utc(secs: i64) -> String {
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days since 1 March of the year 0, so a leap day is the last day of its year.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day = z.rem_euclid(146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let (d, m) = (day - (153 * month + 2) / 5 + 1, (month + 2) % 12 + 1);
    let y = year + era * 400 + i64::from(m <= 2);
    let (h, min) = (rest / 3_600, rest / 60 % 60);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}")
}

/// How long ago something was. **Inputs:** `secs`. **Output:** e.g. `5 min`.
fn ago(secs: i64) -> String {
    match secs {
        ..60 => "less than a minute".into(),
        60..3_600 => format!("{} min", secs / 60),
        3_600..86_400 => format!("{} h", secs / 3_600),
        86_400..172_800 => "1 day".into(),
        _ => format!("{} days", secs / 86_400),
    }
}

/// Seconds since 1970. **Inputs:** none. **Output:** the time.
fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() as i64)
}

impl Backups {
    /// Reads the list when it is time, and collects finished requests.
    ///
    /// **Inputs:** `ctx`, `api`; `target` – game server and realm that are chosen now.
    /// **Output:** none.
    pub fn poll(&mut self, ctx: &egui::Context, api: &Api, target: Option<(String, String)>) {
        if self.target != target {
            // Nothing that is still on its way may be taken for the new realm.
            *self = Backups {
                target,
                ..Backups::default()
            };
        }
        if let Some(read) = take(&mut self.t_list) {
            match read {
                Ok(list) => self.list = Some(list),
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(done) = take(&mut self.t_wish) {
            self.message = Some(match done {
                Ok(text) => (false, text),
                Err(e) => (true, e),
            });
            self.read_at = None;
        }
        let due = self.read_at.is_none_or(|t| t.elapsed() >= POLL);
        if let Some((game, realm)) = &self.target
            && due
            && self.t_list.is_none()
        {
            self.read_at = Some(Instant::now());
            let (a, game, realm) = (api.clone(), game.clone(), realm.clone());
            self.t_list = Some(Task::spawn(ctx, move || a.backups(&game, &realm)));
        }
    }

    /// Draws the card and does what was clicked in it.
    ///
    /// **Inputs:** `ui`, `api`; `name` – of the realm. **Output:** none.
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api, name: &str) {
        let wish = self.rows(ui, name, now());
        if let (Some(wish), Some((game, realm))) = (wish, &self.target) {
            let (a, game, realm) = (api.clone(), game.clone(), realm.clone());
            self.message = None;
            self.t_wish = Some(Task::spawn(ui.ctx(), move || match wish {
                Wish::Create => {
                    let made = a.create_backup(&game, &realm)?;
                    Ok(format!("Backup made: {} characters", made.count))
                }
                Wish::Delete(id) => a
                    .delete_backup(&game, &realm, &id)
                    .map(|()| "Backup deleted".to_string()),
                Wish::Restore(id) => a
                    .restore_backup(&game, &realm, &id)
                    .map(|()| "The players are being warned; then the realm closes".to_string()),
            }));
        }
    }

    /// Draws the card. **Inputs:** `ui`; `name` – of the realm; `now` – in seconds since 1970.
    /// **Output:** what to do, once it is certain.
    fn rows(&mut self, ui: &mut egui::Ui, name: &str, now: i64) -> Option<Wish> {
        let mut clicked = None;
        let busy = self.t_wish.is_some() || self.list.as_ref().is_some_and(|l| l.doing.is_some());
        ui.horizontal(|ui| {
            ui.label(theme::section(&format!("💾 Backups of {name}")));
            let create = ui.add_enabled(!busy, egui::Button::new(CREATE));
            if create
                .on_hover_text("It stays until somebody deletes it")
                .clicked()
            {
                clicked = Some(Wish::Create);
            }
            let doing = self.list.as_ref().and_then(|l| l.doing.as_deref());
            if busy {
                ui.spinner();
                ui.label(doing.unwrap_or("working"));
            }
            theme::message(ui, &self.message);
        });
        // Above the list: below it, a small window would hide the question.
        if self.sure.is_none() {
            let hint = "One a day by itself, the 3 newest of those are kept · encrypted";
            ui.label(RichText::new(hint).small());
        } else if let Some(wish) = self.confirmed(ui) {
            clicked = Some(wish);
        }
        let list = self.list.as_ref()?;
        if let Some(e) = &list.error {
            ui.colored_label(theme::RED, format!("The last attempt failed: {e}"));
        }
        if list.backups.is_empty() {
            ui.label("None yet.");
        }
        egui::Grid::new("backups")
            .striped(true)
            .num_columns(6)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                for b in &list.backups {
                    ui.label(RichText::new(utc(b.taken)).strong());
                    ui.label(format!("{} ago", ago(now - b.taken)));
                    ui.label(made_by(b));
                    ui.label(format!("{} characters", b.count));
                    ui.label(format!("{:.1} MB", b.size as f64 / 1e6));
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            if ui.button(RESTORE).clicked() {
                                let age = ago(now - b.taken);
                                let question = format!(
                                    "Restore {name} from {}? Everybody is sent out, and everything \
                                     since then ({age}) is lost for good.",
                                    utc(b.taken)
                                );
                                self.sure = Some((Wish::Restore(b.id.clone()), question));
                            }
                            if ui.button(DELETE).clicked() {
                                let question = format!("Delete the backup of {}?", utc(b.taken));
                                self.sure = Some((Wish::Delete(b.id.clone()), question));
                            }
                        });
                    });
                    ui.end_row();
                }
            });
        clicked
    }

    /// Asks before something that can't be undone. **Inputs:** `ui`.
    /// **Output:** the wish, once somebody has said yes.
    fn confirmed(&mut self, ui: &mut egui::Ui) -> Option<Wish> {
        let (_, question) = self.sure.as_ref()?;
        let mut answer = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(question).strong());
            if ui.button(RichText::new(YES).color(theme::RED)).clicked() {
                answer = Some(true);
            }
            if ui.button("No").clicked() {
                answer = Some(false);
            }
        });
        let (yes, (wish, _)) = (answer?, self.sure.take()?);
        yes.then_some(wish)
    }
}

/// Who made a backup. **Inputs:** `b`. **Output:** the text.
fn made_by(b: &BackupInfo) -> String {
    match (b.kind, &b.by) {
        (BackupKind::Daily, _) => "daily".into(),
        (BackupKind::Manual, Some(by)) => format!("by {by}"),
        (BackupKind::Manual, None) => "by hand".into(),
    }
}

/// The button that makes a backup.
const CREATE: &str = "Back up now";

/// The button that restores the realm from one.
const RESTORE: &str = "Restore";

/// The button that deletes one.
const DELETE: &str = "Delete";

/// The button that confirms.
const YES: &str = "Yes";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test::{Texts, click, frame, has};

    /// 27 December 2026, 21:45 UTC.
    const NOW: i64 = 1_798_407_900;

    /// The card with a daily backup and one made by hand. **Inputs:** none. **Output:** the card.
    fn card() -> Backups {
        let backup = |id: &str, kind, by: Option<&str>, age| BackupInfo {
            id: id.into(),
            database: "silverpine".into(),
            taken: NOW - age,
            kind,
            by: by.map(str::to_string),
            source: "silverpine-replica".into(),
            count: 2_037,
            size: 1_170_000,
        };
        Backups {
            list: Some(BackupList {
                backups: vec![
                    backup("2-b", BackupKind::Manual, Some("AdminRowan"), 300),
                    backup("1-a", BackupKind::Daily, None, 90_000),
                ],
                ..BackupList::default()
            }),
            ..Backups::default()
        }
    }

    /// Clicks through the card. **Inputs:** `card`; `path` – the texts to click in turn.
    /// **Output:** the texts on the screen afterwards, and what is to be done.
    fn clicks(mut card: Backups, path: &[&str]) -> (Texts, Vec<Wish>) {
        let ctx = egui::Context::default();
        let mut wishes = Vec::new();
        let mut draw = |ui: &mut egui::Ui| wishes.extend(card.rows(ui, "Silverpine", NOW));
        let mut texts = frame(&ctx, &mut draw, vec![]);
        for text in path {
            texts = click(&ctx, &mut draw, text);
        }
        (texts, wishes)
    }

    /// Times are shown as date and age, also around leap days and the end of a year.
    #[test]
    fn times_are_readable() {
        assert_eq!(utc(NOW), "2026-12-27 21:45");
        assert_eq!(utc(0), "1970-01-01 00:00");
        assert_eq!(utc(951_782_399), "2000-02-28 23:59");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00");
        assert_eq!(utc(1_709_251_200), "2024-03-01 00:00");
        assert_eq!(utc(1_798_761_599), "2026-12-31 23:59");
        let all = [3, 60, 7_300, 172_800].map(ago);
        assert_eq!(all, ["less than a minute", "1 min", "2 h", "2 days"]);
    }

    /// Every backup is listed with its time, who made it and what is in it.
    #[test]
    fn backups_are_listed() {
        let (texts, _) = clicks(card(), &[]);
        for text in [
            "2026-12-27 21:40",
            "5 min ago",
            "by AdminRowan",
            "2026-12-26 20:45",
            "1 day ago",
            "daily",
            "2037 characters",
            "1.2 MB",
        ] {
            assert!(has(&texts, text), "{text}: {texts:?}");
        }
    }

    /// Making a backup needs one click, deleting one or restoring the realm a second. While something is under way, nothing
    /// can be clicked.
    #[test]
    fn deleting_asks_first() {
        assert_eq!(clicks(card(), &[CREATE]).1, [Wish::Create]);
        // `click` takes the last button, which is the older one's.
        let (texts, wishes) = clicks(card(), &[DELETE]);
        assert!(has(&texts, "Delete the backup of 2026-12-26 20:45?") && wishes.is_empty());
        assert_eq!(clicks(card(), &[DELETE, "No"]).1, []);
        assert_eq!(
            clicks(card(), &[DELETE, YES]).1,
            [Wish::Delete("1-a".into())]
        );
        let (texts, wishes) = clicks(card(), &[RESTORE]);
        let warned = |t: &str| t.contains("2026-12-26 20:45") && t.contains("(1 day) is lost");
        assert!(
            texts.iter().any(|(t, _)| warned(t)) && wishes.is_empty(),
            "{texts:?}"
        );
        assert_eq!(
            clicks(card(), &[RESTORE, YES]).1,
            [Wish::Restore("1-a".into())]
        );
        let mut busy = card();
        busy.list.as_mut().unwrap().doing = Some("backing up".into());
        let (texts, wishes) = clicks(busy, &[CREATE, DELETE]);
        assert!(has(&texts, "backing up") && wishes.is_empty());
        assert!(!has(&texts, YES));
    }
}
