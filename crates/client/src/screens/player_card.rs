//! The popup over a player who was clicked in the town: who it is, trading, becoming friends, and an
//! invitation to the guild. Staff also see the account behind the character, with a shortcut to its moderator page.

use common::api::{CharacterOwner, GuildRank, PublicCharacter};
use common::world_msg::Bond;
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Stroke, Vec2, pos2};

use crate::theme;

/// Space between a player and the popup, and between the popup and the edge of the town.
const POPUP_GAP: f32 = 6.0;

/// The popup over the player who was clicked.
pub struct PlayerCard {
    pub id: i64,
    /// Gold to give, as typed.
    amount: String,
    /// Filled in when the server has answered.
    pub details: Option<PublicCharacter>,
    /// Whose character it is; the server tells only staff.
    pub owner: Option<CharacterOwner>,
    /// They are friends already.
    pub friend: bool,
    /// Where the popup is; `None` until its size is known.
    rect: Option<Rect>,
}

/// What the popup has to know about the player who looks at it.
#[derive(Debug, Clone, Copy)]
pub struct Me {
    pub gold: i64,
    /// Rank in the guild, if in one.
    pub rank: Option<GuildRank>,
}

/// What was clicked in the popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAction {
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
    pub fn new(id: i64) -> PlayerCard {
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
    /// `me` – as in [`PlayerCard::show`]. **Output:** what was clicked, if anything.
    pub fn popup(
        &mut self,
        ctx: &egui::Context,
        player: Rect,
        town: Rect,
        name: &str,
        me: Me,
    ) -> Option<CardAction> {
        let corner = self.place(player, town, ctx.pointer_hover_pos());
        let expected = self.rect.map_or(Vec2::ZERO, |r| r.size());
        let mut action = None;
        let area = egui::Area::new(egui::Id::unique("player card"))
            .fixed_pos(corner)
            // The first frame is invisible and only finds out how large the popup is.
            .sizing_pass(self.rect.is_none())
            .show(ctx, |ui| {
                theme::card(ui, |ui| action = self.show(ui, name, me));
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
    /// **Inputs:** `ui`; `name` – of the player; `me` – who looks at it.
    /// **Output:** what was clicked, if anything.
    fn show(&mut self, ui: &mut egui::Ui, name: &str, me: Me) -> Option<CardAction> {
        let gold = me.gold;
        let mut action = None;
        // Room for the longest character name and nickname side by side.
        ui.set_width(if self.owner.is_some() { 330.0 } else { 260.0 });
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
            let guild = self.details.as_ref().map(|d| d.guild.is_some());
            let refusal = match (me.rank, guild) {
                (None, _) => "You are not in a guild",
                (Some(rank), _) if !rank.may_invite() => "Only the leader and Wardens can invite",
                (_, Some(true)) => "They are in a guild already",
                _ => "",
            };
            let ready = refusal.is_empty() && guild.is_some();
            let invite = ui
                .add_enabled(ready, egui::Button::new(INVITE))
                .on_hover_text("They have to accept")
                .on_disabled_hover_text(refusal);
            if invite.clicked() {
                action = Some(CardAction::Ask(Bond::Guild));
            }
        });
        action
    }
}

/// The button in the popup for becoming friends.
const ADD_FRIEND: &str = "👥 Add friend";

/// The button in the popup for an invitation to the own guild.
const INVITE: &str = "🏰 Invite to guild";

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test::{click, frame, has};
    use eframe::egui::{Event, Key, Modifiers, vec2};

    /// A player with 100 gold and no guild.
    const ME: Me = Me {
        gold: 100,
        rank: None,
    };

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
                card.show(ui, "Aria", ME);
            },
            vec![],
        );
        assert!(has(&texts, "Aria") && has(&texts, "Level 42 · Dawnguard"));
        assert!(!has(&texts, MODERATE));

        card.owner = Some(CharacterOwner {
            account_id: 3,
            nickname: "AriaStormvale".into(),
        });
        let mut draw = |ui: &mut egui::Ui| clicked = card.show(ui, "Aria", ME).or(clicked);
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
            let mut draw = |ui: &mut egui::Ui| clicked = card.show(ui, "Aria", ME).or(clicked);
            click(&ctx, &mut draw, ADD_FRIEND);
            assert_eq!(clicked, asks);
        }
    }

    /// Whoever may invite can invite somebody without a guild, and nobody else.
    #[test]
    fn guild_mates_are_invited_in_the_popup() {
        let ctx = egui::Context::default();
        let free = || PlayerCard {
            details: card().details.map(|d| PublicCharacter { guild: None, ..d }),
            ..card()
        };
        let invite = Some(CardAction::Ask(Bond::Guild));
        for (rank, mut card, expected) in [
            (None, free(), None),
            (Some(GuildRank::Member), free(), None),
            (Some(GuildRank::Warden), free(), invite),
            (Some(GuildRank::Leader), free(), invite),
            (Some(GuildRank::Leader), card(), None),
            (Some(GuildRank::Leader), PlayerCard::new(7), None),
        ] {
            let me = Me { rank, ..ME };
            let mut clicked = None;
            let mut draw = |ui: &mut egui::Ui| clicked = card.show(ui, "Aria", me).or(clicked);
            click(&ctx, &mut draw, INVITE);
            assert_eq!(clicked, expected, "{rank:?}");
        }
    }

    /// The amount is typed into a field that takes only digits, and only gold you have can be given.
    #[test]
    fn the_amount_is_typed_in() {
        let ctx = egui::Context::default();
        let mut card = card();
        let mut clicked = None;
        let mut draw = |ui: &mut egui::Ui| clicked = card.show(ui, "Aria", ME).or(clicked);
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
            let mut draw = |ui: &mut egui::Ui| clicked = card.show(ui, "Aria", ME).or(clicked);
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
                        card.popup(ui.ctx(), player, town, "Aria", ME);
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
