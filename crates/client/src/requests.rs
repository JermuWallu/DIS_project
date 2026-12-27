//! The popup in which a player answers what somebody else asks them (SPEC Decision 13).
//!
//! It hangs at the upper edge of the town and doesn't get in the way: walking goes on. One request
//! is shown at a time, and disappears when nobody answers.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use common::game::ANSWER_WITHIN;
use common::world_msg::{Bond, ClientMsg};
use eframe::egui::{self, Align2, Color32, Rect, RichText, vec2};

use crate::theme;

/// Space between the popup and the upper edge of the town.
const EDGE: f32 = 14.0;

/// A request that waits for an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Request {
    /// The character who asks.
    from: i64,
    name: String,
    bond: Bond,
    /// The guild to join.
    guild: Option<String>,
    until: Instant,
}

impl Request {
    /// The question. **Inputs:** `self`. **Output:** the text.
    fn question(&self) -> String {
        match self.bond {
            Bond::Friend => format!("{} wants to be your friend", self.name),
            Bond::Guild => {
                let guild = self.guild.as_deref().unwrap_or("their guild");
                format!("{} invites you to {guild}", self.name)
            }
        }
    }
}

/// The requests that wait for an answer, oldest first.
#[derive(Debug, Default)]
pub struct Requests {
    open: VecDeque<Request>,
}

impl Requests {
    /// Adds a request; an older one of the same kind by the same player is replaced.
    ///
    /// **Inputs:** `from`, `name`, `bond`, `guild` – as in `ServerMsg::Asked`; `now`.
    /// **Output:** none.
    pub fn add(
        &mut self,
        from: i64,
        name: String,
        bond: Bond,
        guild: Option<String>,
        now: Instant,
    ) {
        self.open.retain(|r| (r.from, r.bond) != (from, bond));
        self.open.push_back(Request {
            from,
            name,
            bond,
            guild,
            until: now + ANSWER_WITHIN,
        });
    }

    /// Draws the oldest request over the town, if there is one.
    ///
    /// **Inputs:** `ctx`; `town` – space there is; `now`. **Output:** the answer to send, if one of
    /// the buttons was clicked.
    pub fn show(&mut self, ctx: &egui::Context, town: Rect, now: Instant) -> Option<ClientMsg> {
        self.open.retain(|r| r.until > now);
        let first = self.open.front()?;
        let mut accept = None;
        egui::Area::new(egui::Id::unique("request"))
            .pivot(Align2::CENTER_TOP)
            .fixed_pos(town.center_top() + vec2(0.0, EDGE))
            .show(ctx, |ui| {
                theme::card(ui, |ui| {
                    ui.label(theme::section(&first.question()));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, "Accept").clicked() {
                            accept = Some(true);
                        }
                        let deny = egui::Button::new("Deny").min_size(vec2(90.0, 28.0));
                        let deny = ui
                            .add(deny)
                            .on_hover_text("They can't ask again for 5 minutes");
                        if deny.clicked() {
                            accept = Some(false);
                        }
                        let left = (first.until - now).as_secs();
                        ui.label(RichText::new(format!("{left} s")).color(Color32::GRAY));
                    });
                });
            });
        // The seconds count down also when nothing else happens in the town.
        ctx.request_repaint_after(Duration::from_secs(1));
        let accept = accept?;
        let answered = self.open.pop_front()?;
        Some(ClientMsg::Answer {
            to: answered.from,
            bond: answered.bond,
            accept,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test::{click, frame, has};
    use eframe::egui::{Ui, pos2};

    /// The town in these tests.
    const TOWN: Rect = Rect::from_min_max(pos2(0.0, 30.0), pos2(900.0, 760.0));

    /// One request after the other is shown, with what it is about. A click sends the answer to the
    /// one who asked, and the next request appears.
    #[test]
    fn requests_are_answered_one_by_one() {
        let ctx = egui::Context::default();
        let now = Instant::now();
        let mut requests = Requests::default();
        requests.add(7, "Aria".into(), Bond::Friend, None, now);
        let guild = Some("Dawnguard".to_string());
        requests.add(7, "Aria".into(), Bond::Guild, guild, now);
        let mut answers = Vec::new();
        for (button, question) in [
            ("Accept", "Aria wants to be your friend"),
            ("Deny", "Aria invites you to Dawnguard"),
        ] {
            let mut draw = |ui: &mut Ui| answers.extend(requests.show(ui.ctx(), TOWN, now));
            frame(&ctx, &mut draw, vec![]);
            let texts = frame(&ctx, &mut draw, vec![]);
            assert!(has(&texts, question), "{texts:?}");
            click(&ctx, &mut draw, button);
        }
        let answer = |bond, accept| ClientMsg::Answer {
            to: 7,
            bond,
            accept,
        };
        let both = [answer(Bond::Friend, true), answer(Bond::Guild, false)];
        assert_eq!(answers, both);
        let mut draw = |ui: &mut Ui| answers.extend(requests.show(ui.ctx(), TOWN, now));
        assert!(frame(&ctx, &mut draw, vec![]).is_empty(), "nothing left");
    }

    /// A request disappears when its time is over; asked again, it is there again, and only once.
    #[test]
    fn a_request_expires() {
        let ctx = egui::Context::default();
        let start = Instant::now();
        let mut requests = Requests::default();
        requests.add(7, "Aria".into(), Bond::Friend, None, start);
        for (after, there) in [(0, true), (59, true), (60, false)] {
            let now = start + Duration::from_secs(after);
            let mut draw = |ui: &mut Ui| assert_eq!(requests.show(ui.ctx(), TOWN, now), None);
            frame(&ctx, &mut draw, vec![]);
            let texts = frame(&ctx, &mut draw, vec![]);
            assert_eq!(!texts.is_empty(), there, "after {after} s: {texts:?}");
        }
        for _ in 0..2 {
            requests.add(7, "Aria".into(), Bond::Friend, None, start);
        }
        assert_eq!(requests.open.len(), 1);
    }
}
