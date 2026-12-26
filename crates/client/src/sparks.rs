//! Sparks: every save in the town on its way through the realm's databases, for admins.
//!
//! A gold spark flies from the player to the primary. Once the save is committed it goes on to the
//! synchronous standby, and a blue one follows to the replica when that has it too. A save that
//! can't finish keeps circling the primary; one that failed turns red and falls.
//!
//! What happens is real and comes from the server ([`common::world_msg::SaveState`]); only the
//! speed is not: a commit takes a few milliseconds, which nobody could see.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use common::world_msg::{SaveKind, SaveState};
use eframe::egui::{self, Color32, Pos2, Rect, Vec2, vec2};

use crate::theme;

/// Flight from the player to the primary.
const FLIGHT: Duration = Duration::from_millis(700);

/// Flight from the primary to a follower.
const HOP: Duration = Duration::from_millis(500);

/// Time a failed save takes to fall and fade.
const FALL: Duration = Duration::from_millis(1100);

/// How long a crystal lights up when a spark reaches it.
const FLASH: Duration = Duration::from_millis(300);

/// A save that takes longer than this counts as waiting.
const SLOW: Duration = Duration::from_millis(1500);

/// A save is forgotten after this, in case its end was never told.
const FORGET: Duration = Duration::from_secs(120);

/// Colour of a save on its way to the primary and the standby.
const GOLD: Color32 = Color32::from_rgb(0xFF, 0xC4, 0x2E);

/// Colour of a save on its way to the replica.
const BLUE: Color32 = Color32::from_rgb(0x4C, 0xA2, 0xFF);

/// Colour of a failed save.
const FAILED: Color32 = theme::RED;

/// How a save ended.
#[derive(Debug, Clone, PartialEq)]
enum End {
    /// Committed; the followers that confirmed it, as crystal numbers.
    Committed(Vec<usize>),
    Failed(Instant),
}

/// A save that hasn't landed on the primary yet.
#[derive(Debug)]
struct Spark {
    id: u64,
    /// Where the player stood, in tiles.
    from: Pos2,
    /// The primary's crystal.
    to: usize,
    born: Instant,
    end: Option<End>,
    /// The replica that has it already.
    replica: Option<usize>,
}

/// Where a spark is.
#[derive(Debug, PartialEq)]
enum Stage {
    /// On its way, 0 to 1.
    Flying(f32),
    /// Circling the primary: not committed yet.
    Waiting,
    /// Falling, 0 to 1.
    Falling(f32),
    /// It has reached the primary and is committed.
    Landed,
    Gone,
}

impl Spark {
    /// Where the spark is. **Inputs:** `now`. **Output:** the stage.
    fn stage(&self, now: Instant) -> Stage {
        let flown = now.duration_since(self.born).as_secs_f32() / FLIGHT.as_secs_f32();
        if let Some(End::Failed(at)) = self.end {
            // Even a save that is refused at once is seen to reach the primary first.
            let from = at.max(self.born + FLIGHT);
            if now >= from {
                let t = now.duration_since(from).as_secs_f32() / FALL.as_secs_f32();
                return if t < 1.0 {
                    Stage::Falling(t)
                } else {
                    Stage::Gone
                };
            }
        }
        if flown < 1.0 {
            Stage::Flying(flown)
        } else if self.end.is_some() {
            Stage::Landed
        } else if now.duration_since(self.born) > FORGET {
            Stage::Gone
        } else {
            Stage::Waiting
        }
    }
}

/// A committed save on its way from the primary to a follower.
#[derive(Debug, PartialEq)]
struct Hop {
    from: usize,
    to: usize,
    born: Instant,
    colour: Color32,
}

/// All sparks in the town.
#[derive(Default)]
pub struct Sparks {
    flying: Vec<Spark>,
    hops: Vec<Hop>,
    /// When a spark last reached each crystal.
    hits: HashMap<usize, Instant>,
    /// The player's own last save of each kind: how many nodes confirmed it, and the time.
    own: HashMap<SaveKind, (usize, u64)>,
}

impl Sparks {
    /// Takes over news about a save.
    ///
    /// **Inputs:** `id` – of the save; `from` – where the player stands, in tiles (`None` if they
    /// have left); `state`; `primary` – the current primary's crystal; `crystal` – finds a node's
    /// crystal by name; `now`. **Output:** none.
    pub fn save(
        &mut self,
        id: u64,
        from: Option<Pos2>,
        state: &SaveState,
        primary: usize,
        crystal: impl Fn(&str) -> Option<usize>,
        now: Instant,
    ) {
        let known = self.flying.iter_mut().find(|s| s.id == id);
        match (state, known) {
            (SaveState::Started, None) => self.flying.extend(from.map(|from| Spark {
                id,
                from,
                to: primary,
                born: now,
                end: None,
                replica: None,
            })),
            (SaveState::Committed { nodes, .. }, Some(s)) => {
                let confirmed = nodes.iter().skip(1).filter_map(|n| crystal(n));
                s.end = Some(End::Committed(confirmed.collect()));
            }
            (SaveState::Failed, Some(s)) => s.end = Some(End::Failed(now)),
            (SaveState::Replicated { node }, Some(s)) => s.replica = crystal(node),
            // The gold spark has landed already.
            (SaveState::Replicated { node }, None) => {
                self.hops.extend(crystal(node).map(|to| Hop {
                    from: primary,
                    to,
                    born: now,
                    colour: BLUE,
                }));
            }
            _ => {}
        }
    }

    /// Remembers how the player's own save went, for the text above them.
    ///
    /// **Inputs:** `kind`, `state`. **Output:** none.
    pub fn remember_own(&mut self, kind: SaveKind, state: &SaveState) {
        if let SaveState::Committed { nodes, ms } = state {
            self.own.insert(kind, (nodes.len(), *ms));
        }
    }

    /// Where the player's own last save went and how long it took; told once.
    ///
    /// **Inputs:** `kind`. **Output:** e.g. ` · primary + standby · 14 ms`.
    pub fn take_own(&mut self, kind: SaveKind) -> Option<String> {
        let (nodes, ms) = self.own.remove(&kind)?;
        let by = if nodes > 1 {
            "primary + standby"
        } else {
            "primary only"
        };
        Some(format!(" · {by} · {ms} ms"))
    }

    /// Moves things on: sparks that have landed go on to the followers.
    ///
    /// **Inputs:** `now`. **Output:** none.
    pub fn advance(&mut self, now: Instant) {
        let (hops, hits) = (&mut self.hops, &mut self.hits);
        self.flying.retain(|s| match s.stage(now) {
            Stage::Gone => false,
            Stage::Landed => {
                hits.insert(s.to, now);
                let mut hop = |to, colour| {
                    hops.push(Hop {
                        from: s.to,
                        to,
                        born: now,
                        colour,
                    })
                };
                if let Some(End::Committed(followers)) = &s.end {
                    followers.iter().for_each(|f| hop(*f, GOLD));
                }
                s.replica.into_iter().for_each(|r| hop(r, BLUE));
                false
            }
            _ => true,
        });
        hops.retain(|h| {
            let there = now.duration_since(h.born) >= HOP;
            if there {
                hits.insert(h.to, now);
            }
            !there
        });
    }

    /// How many saves have been waiting at the primary for a while.
    ///
    /// **Inputs:** `now`. **Output:** the count.
    pub fn waiting(&self, now: Instant) -> usize {
        let slow = |s: &&Spark| s.end.is_none() && now.duration_since(s.born) > SLOW;
        self.flying.iter().filter(slow).count()
    }

    /// How brightly a crystal is lit by a spark that has just arrived.
    ///
    /// **Inputs:** `crystal`, `now`. **Output:** 1 at once, then fading to 0.
    pub fn flash(&self, crystal: usize, now: Instant) -> f32 {
        self.hits.get(&crystal).map_or(0.0, |at| {
            1.0 - (now.duration_since(*at).as_secs_f32() / FLASH.as_secs_f32()).min(1.0)
        })
    }

    /// Draws all sparks.
    ///
    /// **Inputs:** `painter`; `centre` – middle of each crystal, in tiles; `screen` – turns tiles
    /// into a place on screen; `tile` – its size there; `now`. **Output:** none.
    pub fn draw(
        &self,
        painter: &egui::Painter,
        centre: &[Pos2],
        screen: impl Fn(Pos2) -> Pos2,
        tile: f32,
        now: Instant,
    ) {
        let dot = |at: Pos2, colour: Color32, strength: f32, pixels: f32| {
            let size = Vec2::splat(pixels * tile / 16.0);
            let square = Rect::from_center_size(screen(at), size);
            painter.rect_filled(square, 0.0, colour.gamma_multiply(strength));
        };
        let spark = |at: Pos2, colour: Color32, strength: f32| {
            let glow = colour.gamma_multiply(0.3 * strength);
            painter.circle_filled(screen(at), tile * 0.34, glow);
            // A dark rim, so that it stands out on sand as well as on grass.
            dot(at, Color32::from_rgb(0x3A, 0x26, 0x12), strength * 0.8, 6.0);
            dot(at, colour, strength, 5.0);
            dot(at, Color32::WHITE, strength, 2.0);
        };
        // A flight with a short tail.
        let fly = |from: Pos2, to: Pos2, t: f32, colour: Color32| {
            for (back, strength) in [(0.12, 0.25), (0.08, 0.4), (0.04, 0.6)] {
                if t > back {
                    dot(arc(from, to, t - back), colour, strength, 3.0);
                }
            }
            spark(arc(from, to, t), colour, 1.0);
        };
        for s in &self.flying {
            let Some(&to) = centre.get(s.to) else {
                continue;
            };
            match s.stage(now) {
                Stage::Flying(t) => fly(s.from, to, t, GOLD),
                Stage::Waiting => {
                    let since = now.duration_since(s.born + FLIGHT).as_secs_f32();
                    spark(circling(to, s.id, since), GOLD, 1.0);
                }
                Stage::Falling(t) => {
                    let at = circling(to, s.id, 0.0) + vec2(0.0, 1.6 * t * t);
                    spark(at, FAILED, 1.0 - t);
                }
                Stage::Landed | Stage::Gone => {}
            }
        }
        for h in &self.hops {
            let (Some(&from), Some(&to)) = (centre.get(h.from), centre.get(h.to)) else {
                continue;
            };
            let t = now.duration_since(h.born).as_secs_f32() / HOP.as_secs_f32();
            fly(from, to, t.min(1.0), h.colour);
        }
    }
}

/// A point on a curved flight. **Inputs:** `from`, `to`; `t` – 0 to 1. **Output:** the point.
fn arc(from: Pos2, to: Pos2, t: f32) -> Pos2 {
    let height = 0.18 * from.distance(to);
    from.lerp(to, t) - vec2(0.0, height * 4.0 * t * (1.0 - t))
}

/// A point on the circle in which waiting saves move around a crystal; each has its own place.
///
/// **Inputs:** `centre` – of the crystal; `id` – of the save; `t` – seconds so far.
/// **Output:** the point.
fn circling(centre: Pos2, id: u64, t: f32) -> Pos2 {
    // The golden angle spreads any number of them evenly.
    let angle = (id % 1000) as f32 * 2.399 + t * 1.6;
    let reach = 0.95 + (id % 4) as f32 * 0.14;
    centre + vec2(angle.cos() * reach, angle.sin() * reach * 0.8)
}

#[cfg(test)]
mod tests {
    use common::world_msg::SaveState::*;
    use eframe::egui::pos2;

    use super::*;

    /// A town with the usual crystals.
    struct Town {
        sparks: Sparks,
        start: Instant,
    }

    impl Town {
        /// An empty town. **Inputs:** none. **Output:** the town.
        fn new() -> Town {
            Town {
                sparks: Sparks::default(),
                start: Instant::now(),
            }
        }

        /// News about save 1 after some milliseconds. **Inputs:** `ms`, `state`. **Output:** none.
        fn news(&mut self, ms: u64, state: SaveState) {
            let crystal = |n: &str| ["p", "s", "r"].iter().position(|x| *x == n);
            let now = self.start + Duration::from_millis(ms);
            let from = Some(pos2(1.0, 1.0));
            self.sparks.save(1, from, &state, 0, crystal, now);
        }

        /// What there is to see. **Inputs:** `ms`. **Output:** the stage of save 1 before it has
        /// landed, and the hops as `(to, colour)`.
        fn at(&mut self, ms: u64) -> (Option<Stage>, Vec<(usize, Color32)>) {
            let now = self.start + Duration::from_millis(ms);
            self.sparks.advance(now);
            (
                self.sparks.flying.first().map(|s| s.stage(now)),
                self.sparks.hops.iter().map(|h| (h.to, h.colour)).collect(),
            )
        }
    }

    /// The nodes of a commit. **Inputs:** `nodes`. **Output:** the state.
    fn committed(nodes: &[&str]) -> SaveState {
        Committed {
            nodes: nodes.iter().map(|n| n.to_string()).collect(),
            ms: 14,
        }
    }

    /// A quick save flies to the primary first, then to the standby and to the replica.
    #[test]
    fn a_save_visits_primary_standby_and_replica() {
        let mut t = Town::new();
        t.news(0, Started);
        t.news(10, committed(&["p", "s"]));
        t.news(20, Replicated { node: "r".into() });
        assert!(matches!(t.at(350), (Some(Stage::Flying(_)), hops) if hops.is_empty()));
        assert_eq!(t.at(700), (None, vec![(1, GOLD), (2, BLUE)]));
        assert!(t.sparks.flash(0, t.start + Duration::from_millis(710)) > 0.9);
        assert_eq!(t.sparks.flash(1, t.start + Duration::from_millis(710)), 0.0);
        assert_eq!(t.at(1200), (None, vec![]));
        assert!(t.sparks.flash(1, t.start + Duration::from_millis(1210)) > 0.9);
    }

    /// Without the standby's confirmation a save waits at the primary, however long that takes.
    #[test]
    fn an_unconfirmed_save_waits() {
        let mut t = Town::new();
        t.news(0, Started);
        assert_eq!(t.at(1000).0, Some(Stage::Waiting));
        let at = |ms| t.start + Duration::from_millis(ms);
        assert_eq!(t.sparks.waiting(at(1000)), 0, "not long enough to mention");
        assert_eq!(t.sparks.waiting(at(9000)), 1);
        t.news(9000, committed(&["p", "s"]));
        assert_eq!(t.at(9000), (None, vec![(1, GOLD)]));
        t.news(9300, Replicated { node: "r".into() });
        assert_eq!(t.at(9300).1.last(), Some(&(2, BLUE)));
    }

    /// After a failover only the new primary has a save: nothing flies on. Failed saves fall.
    #[test]
    fn single_node_and_failed_saves_go_nowhere() {
        let mut t = Town::new();
        t.news(0, Started);
        t.news(5, committed(&["s"]));
        assert_eq!(t.at(700), (None, vec![]));

        let mut t = Town::new();
        t.news(0, Started);
        t.news(5, Failed);
        assert!(matches!(t.at(300).0, Some(Stage::Flying(_))));
        assert!(matches!(t.at(1000), (Some(Stage::Falling(_)), hops) if hops.is_empty()));
        assert_eq!(t.at(2000), (None, vec![]));
    }

    /// The text for the player's own save names who confirmed it, once.
    #[test]
    fn own_saves_are_described() {
        let mut s = Sparks::default();
        s.remember_own(SaveKind::Training, &Started);
        assert_eq!(s.take_own(SaveKind::Training), None);
        s.remember_own(SaveKind::Training, &committed(&["p", "s"]));
        assert_eq!(s.take_own(SaveKind::Trade), None);
        let text = s.take_own(SaveKind::Training).unwrap();
        assert_eq!(text, " · primary + standby · 14 ms");
        assert_eq!(s.take_own(SaveKind::Training), None);
        s.remember_own(SaveKind::Trade, &committed(&["s"]));
        let text = s.take_own(SaveKind::Trade).unwrap();
        assert_eq!(text, " · primary only · 14 ms");
    }
}
