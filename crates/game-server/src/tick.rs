//! Rules of the 2D world, one [`World`] per realm (SPEC Decision 10).
//!
//! [`World::tick`] takes the inputs that arrived since the last tick, applies them in order, moves
//! everybody at most one tile and returns what has to be sent or saved. It does no I/O: the loop
//! in [`crate::socket`] calls it every [`common::world_msg::TICK_MS`] and carries out the effects,
//! so a slow database never holds up the game and the rules can be tested tick by tick.
//!
//! **Who is told what:** for every player the world remembers what they were last told about each
//! of the others, and since which tick that is so. They are sent everything newer than the tick
//! they have confirmed, again in every tick until they confirm it, and then nothing. So any packet
//! may get lost. Somebody who is out of sight ([`Map::sees`]) is gone for them; only the names are
//! told to the whole realm.

use std::collections::{BTreeMap, HashMap};

use common::api::ChatMessage;
use common::map::{Dir, Map, Sight};
use common::packet::Update;
use common::static_data::npc_role;
use common::world_msg::{Bond, EntityView, Person, PlayerView, TICK_MS};

/// Positions are saved every 10 s (and when a player leaves).
const SAVE_EVERY: u64 = 10_000 / TICK_MS;

/// A training session takes 2 s.
const TRAIN_EVERY: u64 = 2_000 / TICK_MS;

/// A character that enters the world.
#[derive(Debug, Clone)]
pub struct NewPlayer {
    pub character_id: i64,
    pub name: String,
    /// Position saved in the realm database, if any.
    pub saved: Option<(i32, i32)>,
    /// How far they see others.
    pub sight: Sight,
}

/// Something that stands in the town, as stored in the realm database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entity {
    /// What everybody sees.
    pub view: EntityView,
    /// What it says when talked to; only NPCs have a role.
    pub npc_role: Option<String>,
}

/// Something that happened since the last tick.
#[derive(Debug, Clone)]
pub enum Input {
    Enter(NewPlayer),
    Leave(i64),
    /// The walking key a player now holds down (`None`: released).
    Walk(i64, Option<Dir>),
    /// The action key.
    Interact(i64),
    /// The database's answer to [`Effect::Train`]: committed, or why not.
    Trained(i64, Result<(), String>),
    /// A chat message from a player.
    Chat(i64, String),
    /// Send gold to another player.
    Trade {
        from: i64,
        to: i64,
        amount: i64,
    },
    /// Look at another player.
    Inspect {
        by: i64,
        id: i64,
    },
    /// Ask another player for something.
    Ask {
        from: i64,
        to: i64,
        bond: Bond,
    },
    /// The answer of `by` to a request of `to`.
    Answer {
        by: i64,
        to: i64,
        bond: Bond,
        accept: bool,
    },
    /// The database's answer to [`Effect::StoreChat`].
    ChatStored(i64, Result<ChatMessage, String>),
    /// Everything that stands in the town now, read from the database.
    Entities(Vec<Entity>),
    /// The newest update a player has received.
    Confirmed(i64, u64),
}

/// Something the loop has to do after a tick.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Tell somebody where people are. It may get lost.
    Update { to: i64, update: Update },
    /// Tell somebody who has come and who has left; everybody if `to` is `None`.
    People {
        to: Option<i64>,
        here: Vec<Person>,
        left: Vec<i64>,
    },
    /// Tell somebody what stands in the town; everybody if `to` is `None`.
    Entities {
        to: Option<i64>,
        entities: Vec<EntityView>,
    },
    /// Save positions, as `(character_id, x, y)`.
    Save(Vec<(i64, i32, i32)>),
    /// Commit one training session, then answer with [`Input::Trained`].
    Train { character_id: i64, skill_id: i16 },
    /// Store a chat message, then answer with [`Input::ChatStored`].
    StoreChat(i64, String),
    /// Move gold between two players in one transaction and tell both.
    Trade { from: i64, to: i64, amount: i64 },
    /// Read what `by` may know about a player and send it.
    Inspect { by: i64, id: i64 },
    /// Store a request of one player to another and show it there.
    Ask { from: i64, to: i64, bond: Bond },
    /// Store the answer of `by` to a request of `to` and tell both. The database knows whether there
    /// is such a request.
    Answer {
        by: i64,
        to: i64,
        bond: Bond,
        accept: bool,
    },
    /// Let an NPC say something to one player.
    Say {
        to: i64,
        entity_id: i64,
        name: String,
        text: String,
    },
    /// Send everybody a stored chat message.
    Chat(ChatMessage),
    /// Tell a player that something was refused, and why.
    Refuse(i64, String),
}

/// What a player was last told about another one (or about themselves).
#[derive(Debug)]
struct Told {
    /// `None`: that they are gone.
    view: Option<PlayerView>,
    /// The tick since which this is so.
    since: u64,
}

/// A player in the world.
#[derive(Debug)]
struct Player {
    view: PlayerView,
    name: String,
    sight: Sight,
    /// What this player was told, by character.
    told: BTreeMap<i64, Told>,
    /// The newest update they have confirmed.
    confirmed: u64,
    /// Walking key held down.
    held: Option<Dir>,
    /// Key pressed since the last tick, so that a short tap still walks one tile.
    tapped: Option<Dir>,
    /// Moved since the last save.
    unsaved: bool,
    /// Tick at which the current training session is complete.
    trained_at: u64,
    /// A session is with the database; the next one waits for the answer.
    saving: bool,
    /// The last thing an NPC said to the player: which NPC, and the index of the line.
    heard: Option<(i64, usize)>,
}

/// The state of one realm's world.
pub struct World {
    /// The town, with the entities as obstacles.
    map: Map,
    /// The realm's name, for NPCs.
    realm: String,
    entities: Vec<Entity>,
    ticks: u64,
    players: BTreeMap<i64, Player>,
    /// Where players stood when they left: newer than the database while the save is under way.
    left_at: HashMap<i64, (i32, i32)>,
}

impl World {
    /// Creates an empty world. **Inputs:** `map`; `realm` – its name. **Output:** the world.
    pub fn new(map: &Map, realm: &str) -> World {
        World {
            map: map.clone(),
            realm: realm.to_string(),
            entities: Vec::new(),
            ticks: 0,
            players: BTreeMap::new(),
            left_at: HashMap::new(),
        }
    }

    /// Ticks so far. **Inputs:** `self`. **Output:** the count.
    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Advances the world by one tick.
    ///
    /// **Inputs:** `inputs` – everything since the last tick, in order of arrival.
    /// **Output:** what to send and save.
    pub fn tick(&mut self, inputs: Vec<Input>) -> Vec<Effect> {
        self.ticks += 1;
        let mut effects = Vec::new();
        let mut changed = false;
        for input in inputs {
            changed |= self.apply(input, &mut effects);
        }
        for p in self.players.values_mut() {
            changed |= step(&self.map, p);
            effects.extend(train(self.ticks, p));
        }
        self.tell(changed, &mut effects);
        if self.ticks.is_multiple_of(SAVE_EVERY) {
            let moved: Vec<_> = self.players.values_mut().filter_map(to_save).collect();
            if !moved.is_empty() {
                effects.push(Effect::Save(moved));
            }
        }
        effects
    }

    /// Tells every player what is new since the tick they have confirmed.
    ///
    /// **Inputs:** `changed` – something has changed in this tick; `effects` – extended with one
    /// update for each player who doesn't know everything yet. **Output:** none.
    fn tell(&mut self, changed: bool, effects: &mut Vec<Effect>) {
        let now = self.ticks;
        let views: BTreeMap<i64, PlayerView> = if changed {
            let players = self.players.iter();
            players.map(|(id, p)| (*id, p.view.clone())).collect()
        } else {
            BTreeMap::new()
        };
        for (id, p) in &mut self.players {
            if changed {
                p.look_around(&self.map, &views, now);
            }
            if let Some(update) = p.news(now) {
                effects.push(Effect::Update { to: *id, update });
            }
        }
    }

    /// Applies one input.
    ///
    /// **Inputs:** `input`; `effects` – extended with what it causes.
    /// **Output:** `true` if the others must be told.
    fn apply(&mut self, input: Input, effects: &mut Vec<Effect>) -> bool {
        match input {
            Input::Enter(new) => {
                let id = new.character_id;
                effects.push(self.announce(Some(id)));
                // Without the newcomer, whose name comes with the announcement to everybody.
                effects.push(self.introduce(id));
                let person = Person {
                    character_id: id,
                    name: new.name.clone(),
                };
                if self.enter(new) {
                    effects.push(Effect::People {
                        to: None,
                        here: vec![person],
                        left: Vec::new(),
                    });
                }
                true
            }
            Input::Confirmed(id, tick) => {
                if let Some(p) = self.players.get_mut(&id) {
                    p.confirmed = p.confirmed.max(tick.min(self.ticks));
                }
                false
            }
            Input::Entities(all) => {
                if all != self.entities {
                    self.map
                        .set_obstacles(all.iter().map(|e| (e.view.x, e.view.y)));
                    self.entities = all;
                    effects.push(self.announce(None));
                }
                false
            }
            Input::Leave(id) => match self.players.remove(&id) {
                Some(mut p) => {
                    self.left_at.insert(id, (p.view.x, p.view.y));
                    effects.extend(to_save(&mut p).map(|at| Effect::Save(vec![at])));
                    effects.push(Effect::People {
                        to: None,
                        here: Vec::new(),
                        left: vec![id],
                    });
                    true
                }
                None => false,
            },
            Input::Walk(id, dir) => {
                if let Some(p) = self.players.get_mut(&id) {
                    p.held = dir;
                    p.tapped = dir.or(p.tapped);
                }
                false
            }
            Input::Interact(id) => {
                let Some(p) = self.players.get_mut(&id) else {
                    return false;
                };
                if p.view.training.take().is_some() {
                    return true;
                }
                if let Some(answer) = answer(&self.entities, &self.realm, self.ticks, p) {
                    effects.push(answer);
                    return false;
                }
                // The check that matters: the server's own position, not what the client claims.
                p.view.training = self.map.skill_at(p.view.x, p.view.y);
                p.trained_at = self.ticks + TRAIN_EVERY;
                if p.view.training.is_none() {
                    effects.push(Effect::Refuse(id, "there is nothing to do here".into()));
                }
                p.view.training.is_some()
            }
            Input::Trained(id, result) => {
                if let Some(p) = self.players.get_mut(&id) {
                    p.saving = false;
                    if let Err(why) = result {
                        p.trained_at = self.ticks + TRAIN_EVERY;
                        effects.push(Effect::Refuse(id, why));
                    }
                }
                false
            }
            Input::Chat(id, body) => {
                if self.players.contains_key(&id) {
                    effects.push(Effect::StoreChat(id, body));
                }
                false
            }
            Input::Trade { from, to, amount } => {
                effects.push(if amount <= 0 {
                    Effect::Refuse(from, "the amount must be more than 0".into())
                } else if from == to {
                    Effect::Refuse(from, "you can't trade with yourself".into())
                } else if !self.players.contains_key(&to) {
                    Effect::Refuse(from, "that player has left".into())
                } else {
                    Effect::Trade { from, to, amount }
                });
                false
            }
            Input::Inspect { by, id } => {
                effects.push(if self.players.contains_key(&id) {
                    Effect::Inspect { by, id }
                } else {
                    Effect::Refuse(by, "that player has left".into())
                });
                false
            }
            Input::Ask { from, to, bond } => {
                effects.push(if from == to {
                    Effect::Refuse(from, "that is your own character".into())
                } else if !self.players.contains_key(&to) {
                    Effect::Refuse(from, "that player has left".into())
                } else {
                    Effect::Ask { from, to, bond }
                });
                false
            }
            // Also when `to` has left meanwhile: they asked, and get the answer.
            Input::Answer {
                by,
                to,
                bond,
                accept,
            } => {
                effects.push(Effect::Answer {
                    by,
                    to,
                    bond,
                    accept,
                });
                false
            }
            Input::ChatStored(id, stored) => {
                effects.push(match stored {
                    Ok(msg) => Effect::Chat(msg),
                    Err(why) => Effect::Refuse(id, why),
                });
                false
            }
        }
    }

    /// The message about what stands in the town.
    ///
    /// **Inputs:** `to` – a player, or `None` for everybody. **Output:** the effect.
    fn announce(&self, to: Option<i64>) -> Effect {
        Effect::Entities {
            to,
            entities: self.entities.iter().map(|e| e.view.clone()).collect(),
        }
    }

    /// The names of everybody, for somebody who has just entered.
    ///
    /// **Inputs:** `to`. **Output:** the effect.
    fn introduce(&self, to: i64) -> Effect {
        let here = self.players.iter().map(|(id, p)| Person {
            character_id: *id,
            name: p.name.clone(),
        });
        Effect::People {
            to: Some(to),
            here: here.collect(),
            left: Vec::new(),
        }
    }

    /// Adds a player at the last known position, or at the spawn if there is none (or the tile is
    /// taken now, or the map has changed). A player who is already here stays where they are, but
    /// the new window knows nothing yet.
    ///
    /// **Inputs:** `new`. **Output:** `true` if the player wasn't here.
    fn enter(&mut self, new: NewPlayer) -> bool {
        if let Some(p) = self.players.get_mut(&new.character_id) {
            (p.held, p.tapped) = (None, None);
            (p.told, p.confirmed, p.sight) = (BTreeMap::new(), 0, new.sight);
            return false;
        }
        let (x, y) = self
            .left_at
            .remove(&new.character_id)
            .or(new.saved)
            .filter(|(x, y)| self.map.walkable(*x, *y))
            .unwrap_or(self.map.spawn);
        let player = Player {
            view: PlayerView {
                character_id: new.character_id,
                x,
                y,
                dir: Dir::Down,
                training: None,
            },
            name: new.name,
            sight: new.sight,
            told: BTreeMap::new(),
            confirmed: 0,
            held: None,
            tapped: None,
            unsaved: false,
            trained_at: 0,
            saving: false,
            heard: None,
        };
        self.players.insert(new.character_id, player);
        true
    }
}

impl Player {
    /// Notes what is different from what this player was last told.
    ///
    /// **Inputs:** `map`; `views` – everybody in the town, themselves included; `now` – this tick.
    /// **Output:** none.
    fn look_around(&mut self, map: &Map, views: &BTreeMap<i64, PlayerView>, now: u64) {
        let (eye, sight) = ((self.view.x, self.view.y), self.sight);
        let sees = |v: &PlayerView| map.sees(eye, (v.x, v.y), sight);
        for v in views.values().filter(|v| sees(v)) {
            let known = self.told.get(&v.character_id);
            if known.is_none_or(|t| t.view.as_ref() != Some(v)) {
                let told = Told {
                    view: Some(v.clone()),
                    since: now,
                };
                self.told.insert(v.character_id, told);
            }
        }
        for (id, told) in &mut self.told {
            if told.view.is_some() && !views.get(id).is_some_and(sees) {
                (told.view, told.since) = (None, now);
            }
        }
    }

    /// Everything the player hasn't confirmed yet.
    ///
    /// **Inputs:** `now` – this tick. **Output:** the update, `None` if they know everything.
    fn news(&mut self, now: u64) -> Option<Update> {
        let confirmed = self.confirmed;
        // Those who are gone are forgotten once the player knows it.
        self.told
            .retain(|_, t| t.view.is_some() || t.since > confirmed);
        let mut update = Update {
            tick: now,
            ..Update::default()
        };
        for (id, t) in self.told.iter().filter(|(_, t)| t.since > confirmed) {
            match &t.view {
                Some(view) => update.players.push(view.clone()),
                None => update.gone.push(*id),
            }
        }
        (!update.players.is_empty() || !update.gone.is_empty()).then_some(update)
    }
}

/// Moves a player one tile in the direction of the key held or tapped. On a blocked tile the
/// player only turns. Other players are never in the way.
///
/// **Inputs:** `map`, `p`. **Output:** `true` if the player moved or turned.
fn step(map: &Map, p: &mut Player) -> bool {
    let Some(dir) = p.held.or(p.tapped) else {
        return false;
    };
    p.tapped = None;
    let turned = p.view.dir != dir;
    p.view.dir = dir;
    let (dx, dy) = dir.delta();
    let (x, y) = (p.view.x + dx, p.view.y + dy);
    if !map.walkable(x, y) {
        return turned;
    }
    (p.view.x, p.view.y, p.unsaved) = (x, y, true);
    p.view.training = None;
    true
}

/// Lets the NPC in front of a player answer them.
///
/// **Inputs:** `entities`; `realm` – its name; `now` – this tick, which chooses the line; `p` – the
/// player, who remembers it. **Output:** what it says, or `None` if no NPC is there.
fn answer(entities: &[Entity], realm: &str, now: u64, p: &mut Player) -> Option<Effect> {
    let (dx, dy) = p.view.dir.delta();
    let front = (p.view.x + dx, p.view.y + dy);
    let npc = entities.iter().find(|e| (e.view.x, e.view.y) == front)?;
    let role = npc_role(npc.npc_role.as_deref()?)?;
    let id = npc.view.entity_id;
    let last = p.heard.filter(|(who, _)| *who == id).map(|(_, line)| line);
    // A multiplicative hash: ticks that follow each other choose lines that don't.
    let pick = now.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 33;
    let line = role.choose(pick, last);
    p.heard = Some((id, line));
    let text = role.lines[line]
        .replace("{player}", &p.name)
        .replace("{npc}", &npc.view.name)
        .replace("{realm}", realm);
    Some(Effect::Say {
        to: p.view.character_id,
        entity_id: id,
        name: npc.view.name.clone(),
        text,
    })
}

/// Finishes a player's training session when its time is up and the previous one has been saved.
///
/// **Inputs:** `now` – this tick; `p`. **Output:** the session to commit, if any.
fn train(now: u64, p: &mut Player) -> Option<Effect> {
    let skill_id = p.view.training?;
    if p.saving || now < p.trained_at {
        return None;
    }
    (p.saving, p.trained_at) = (true, now + TRAIN_EVERY);
    Some(Effect::Train {
        character_id: p.view.character_id,
        skill_id,
    })
}

/// Takes a player's position for saving, if it changed since the last save.
///
/// **Inputs:** `p` – marked as saved. **Output:** `(character_id, x, y)`.
fn to_save(p: &mut Player) -> Option<(i64, i32, i32)> {
    std::mem::take(&mut p.unsaved).then_some((p.view.character_id, p.view.x, p.view.y))
}

#[cfg(test)]
mod tests {
    use common::map::town;
    use common::packet::Picture;

    use super::*;

    /// A world with one player at a position, who has confirmed everything.
    ///
    /// **Inputs:** `id`, `at`. **Output:** the world.
    fn world_with(id: i64, at: (i32, i32)) -> World {
        let mut w = World::new(town(), "Silverpine");
        w.tick(vec![enter(id, Some(at))]);
        confirm(&mut w);
        w
    }

    /// Lets every player confirm the current tick. **Inputs:** `w`. **Output:** none.
    fn confirm(w: &mut World) {
        for p in w.players.values_mut() {
            p.confirmed = w.ticks;
        }
    }

    /// A tick whose updates all arrive.
    ///
    /// **Inputs:** `w`, `inputs`. **Output:** the effects without the updates.
    fn tick(w: &mut World, inputs: Vec<Input>) -> Vec<Effect> {
        let effects = w.tick(inputs);
        confirm(w);
        let rest = effects.into_iter();
        rest.filter(|e| !matches!(e, Effect::Update { .. }))
            .collect()
    }

    /// The update for a player. **Inputs:** `effects`, `id`. **Output:** the update, if any.
    fn update_for(effects: &[Effect], id: i64) -> Option<&Update> {
        effects.iter().find_map(|e| match e {
            Effect::Update { to, update } if *to == id => Some(update),
            _ => None,
        })
    }

    /// An `Enter` input. **Inputs:** `id`, `saved`. **Output:** the input.
    fn enter(id: i64, saved: Option<(i32, i32)>) -> Input {
        Input::Enter(NewPlayer {
            character_id: id,
            name: format!("P{id}"),
            saved,
            sight: Sight::All,
        })
    }

    /// Where a player is. **Inputs:** `w`, `id`. **Output:** the position.
    fn at(w: &World, id: i64) -> (i32, i32) {
        let v = &w.players[&id].view;
        (v.x, v.y)
    }

    /// Holding a key walks one tile per tick until it is released.
    #[test]
    fn holding_walks_one_tile_per_tick() {
        let (x, y) = town().spawn;
        let mut w = world_with(1, (x, y));
        w.tick(vec![Input::Walk(1, Some(Dir::Left))]);
        assert_eq!(at(&w, 1), (x - 1, y));
        w.tick(vec![]);
        w.tick(vec![]);
        assert_eq!(at(&w, 1), (x - 3, y));
        w.tick(vec![Input::Walk(1, None)]);
        assert_eq!(at(&w, 1), (x - 3, y), "released");
    }

    /// However many inputs arrive within a tick, a player moves at most one tile.
    #[test]
    fn many_inputs_do_not_walk_faster() {
        let (x, y) = town().spawn;
        let mut w = world_with(1, (x, y));
        let flood = (0..100)
            .flat_map(|_| [Input::Walk(1, None), Input::Walk(1, Some(Dir::Left))])
            .collect();
        w.tick(flood);
        assert_eq!(at(&w, 1), (x - 1, y));
    }

    /// Pressing and releasing a key between two ticks still walks exactly one tile.
    #[test]
    fn a_tap_walks_one_tile() {
        let (x, y) = town().spawn;
        let mut w = world_with(1, (x, y));
        w.tick(vec![Input::Walk(1, Some(Dir::Up)), Input::Walk(1, None)]);
        w.tick(vec![]);
        assert_eq!(at(&w, 1), (x, y - 1));
    }

    /// Walking into a blocked tile turns the player and changes nothing else.
    #[test]
    fn blocked_tiles_are_refused() {
        // (1, 3) is grass with a tree to the left.
        let mut w = world_with(1, (1, 3));
        let effects = w.tick(vec![Input::Walk(1, Some(Dir::Left))]);
        assert_eq!(at(&w, 1), (1, 3));
        let update = update_for(&effects, 1).unwrap();
        assert_eq!(update.players[0].dir, Dir::Left, "turned towards the tree");
        confirm(&mut w);
        assert!(w.tick(vec![]).is_empty(), "nothing new to tell anyone");
    }

    /// A newcomer hears about everybody, the others only about the newcomer. Afterwards only those
    /// who change are sent, until it is confirmed; then nothing.
    #[test]
    fn players_are_told_only_what_is_new() {
        let (x, y) = town().spawn;
        let mut w = world_with(1, (x, y));
        w.tick(vec![enter(2, Some((x + 2, y)))]);
        confirm(&mut w);
        let effects = w.tick(vec![enter(3, None)]);
        let ids = |effects: &[Effect], to| -> Vec<i64> {
            let update = update_for(effects, to).map(|u| u.players.clone());
            let players = update.unwrap_or_default();
            players.iter().map(|p| p.character_id).collect()
        };
        assert_eq!(ids(&effects, 3), [1, 2, 3], "everybody");
        assert_eq!(ids(&effects, 1), [3], "only the newcomer");
        confirm(&mut w);
        assert!(w.tick(vec![]).is_empty(), "standing still costs nothing");

        let step = vec![Input::Walk(2, Some(Dir::Up)), Input::Walk(2, None)];
        assert_eq!(ids(&w.tick(step), 1), [2]);
        let again = w.tick(vec![Input::Confirmed(1, w.ticks())]);
        assert_eq!(ids(&again, 1), [] as [i64; 0], "confirmed");
        assert_eq!(ids(&again, 3), [2], "not confirmed: sent again");

        let mut effects = w.tick(vec![Input::Leave(2)]);
        assert_eq!(update_for(&effects, 1).unwrap().gone, [2]);
        effects.retain(|e| matches!(e, Effect::People { .. }));
        let left = Effect::People {
            to: None,
            here: vec![],
            left: vec![2],
        };
        assert_eq!(effects, [left]);
        confirm(&mut w);
        assert!(w.tick(vec![]).is_empty());
        assert!(!w.players[&1].told.contains_key(&2), "forgotten");
    }

    /// Who walks into sight is told to the player, and who walks out of it is gone. The names stay:
    /// the realm is the same. Somebody who sees everything hears of both all the time.
    #[test]
    fn out_of_sight_is_gone() {
        // Two rows of path cross the whole town.
        let y = (0..town().height)
            .find(|y| (3..37).all(|x| town().walkable(x, *y)))
            .unwrap();
        let mut w = World::new(town(), "Silverpine");
        let near = |id, x| {
            let Input::Enter(new) = enter(id, Some((x, y))) else {
                unreachable!()
            };
            Input::Enter(NewPlayer {
                sight: Sight::Beyond(1),
                ..new
            })
        };
        let effects = w.tick(vec![near(1, 3), near(2, 36), enter(3, Some((36, y)))]);
        let seen = |effects: &[Effect], by| -> Vec<i64> {
            let update = update_for(effects, by).unwrap();
            update.players.iter().map(|p| p.character_id).collect()
        };
        assert_eq!(seen(&effects, 1), [1], "too far away");
        assert_eq!(seen(&effects, 2), [2, 3]);
        assert_eq!(seen(&effects, 3), [1, 2, 3], "sees everything");
        confirm(&mut w);

        // Player 1 walks to the right. The edge of the map holds the window of player 2.
        let mut met = Vec::new();
        let mut inputs = vec![Input::Walk(1, Some(Dir::Right))];
        while at(&w, 1).0 < 30 {
            let effects = w.tick(std::mem::take(&mut inputs));
            confirm(&mut w);
            for by in [1, 2] {
                let other = 3 - by;
                let update = update_for(&effects, by);
                if update.is_some_and(|u| u.players.iter().any(|p| p.character_id == other))
                    && !met.iter().any(|(b, _)| *b == by)
                {
                    met.push((by, at(&w, 1).0));
                }
            }
        }
        assert_eq!(met, [(2, 15), (1, 23)], "who saw the other where");

        w.tick(vec![Input::Walk(1, Some(Dir::Left))]);
        let mut lost = None;
        while lost.is_none() {
            let effects = w.tick(vec![]);
            confirm(&mut w);
            assert!(!effects.iter().any(|e| matches!(e, Effect::People { .. })));
            let gone = |by, who| update_for(&effects, by).is_some_and(|u| u.gone == [who]);
            assert!(!gone(3, 1), "never for those who see everything");
            lost = gone(2, 1).then(|| at(&w, 1).0);
        }
        assert_eq!(lost, Some(14));
    }

    /// Changes that cancel each other out within a tick aren't sent.
    #[test]
    fn nothing_new_is_nothing_sent() {
        let mut w = world_with(1, town().training_tile(5).unwrap());
        let twice = vec![Input::Interact(1), Input::Interact(1)];
        assert!(w.tick(twice).is_empty());
    }

    /// Names are sent once: all of them to a newcomer, and the newcomer's to the others. A second
    /// window of the same player gets the full picture again, and the others hear nothing.
    #[test]
    fn names_are_told_once() {
        let person = |id: i64| Person {
            character_id: id,
            name: format!("P{id}"),
        };
        let mut w = world_with(1, town().spawn);
        let people = |effects: Vec<Effect>| -> Vec<Effect> {
            let effects = effects.into_iter();
            effects
                .filter(|e| matches!(e, Effect::People { .. }))
                .collect()
        };
        let all = |here| Effect::People {
            to: Some(2),
            here,
            left: vec![],
        };
        let new = Effect::People {
            to: None,
            here: vec![person(2)],
            left: vec![],
        };
        assert_eq!(
            people(w.tick(vec![enter(2, None)])),
            [all(vec![person(1)]), new]
        );
        confirm(&mut w);
        let again = w.tick(vec![enter(2, None)]);
        assert_eq!(update_for(&again, 2).unwrap().players.len(), 2);
        assert_eq!(update_for(&again, 1), None);
        assert_eq!(people(again), [all(vec![person(1), person(2)])]);
    }

    /// A client can't confirm the future and then miss what happens until then.
    #[test]
    fn confirming_the_future_does_nothing() {
        let mut w = world_with(1, town().spawn);
        w.tick(vec![Input::Confirmed(1, u64::MAX)]);
        let effects = w.tick(vec![Input::Walk(1, Some(Dir::Left))]);
        assert!(update_for(&effects, 1).is_some());
    }

    /// A line that loses, delays and doubles packets, with a client at its end.
    struct Line {
        /// Packets under way to the client, with the tick in which they arrive.
        down: Vec<(u64, Vec<u8>)>,
        /// Confirmations under way to the server.
        up: Vec<(u64, u64)>,
        client: Picture,
    }

    /// 1,000 ticks in which eight players come, go, walk and train at random, over lines that lose
    /// 30 % of all packets in both directions and deliver others late or twice. Once the lines work
    /// again, every client sees exactly what the server has, and then there is silence.
    #[test]
    fn lost_packets_leave_no_trace() {
        for seed in 0..20 {
            let mut noise = seed + 1;
            let mut roll = |sides: u64| {
                noise = u64::wrapping_mul(noise, 0x5851_F42D_4C95_7F2D).wrapping_add(11);
                (noise >> 33) % sides
            };
            let mut w = World::new(town(), "Silverpine");
            let mut lines: BTreeMap<i64, Line> = BTreeMap::new();
            let mut lost = 0;
            for t in 1..=1_020 {
                let good = t > 1_000;
                let mut inputs = Vec::new();
                if !good {
                    let id = roll(8) as i64 + 1;
                    match roll(30) {
                        0 => {
                            inputs.push(Input::Leave(id));
                            lines.remove(&id);
                        }
                        1..=4 => {
                            // Also from another window: the new client starts from nothing.
                            let Input::Enter(new) = enter(id, None) else {
                                unreachable!()
                            };
                            // Every other one sees only what is near.
                            let sight = [Sight::Beyond(1), Sight::All][id as usize % 2];
                            inputs.push(Input::Enter(NewPlayer { sight, ..new }));
                            let line = Line {
                                down: vec![],
                                up: vec![],
                                client: Picture::default(),
                            };
                            lines.insert(id, line);
                        }
                        5 => inputs.push(Input::Interact(id)),
                        6..=12 => inputs.push(Input::Walk(id, None)),
                        n => inputs.push(Input::Walk(id, Some(Dir::ALL[n as usize % 4]))),
                    }
                } else if t == 1_001 {
                    inputs.extend((1..=8).map(|id| Input::Walk(id, None)));
                }
                for (id, line) in &mut lines {
                    let here = line.up.extract_if(.., |(at, _)| *at <= t);
                    inputs.extend(here.map(|(_, tick)| Input::Confirmed(*id, tick)));
                }
                for effect in w.tick(inputs) {
                    let Effect::Update { to, update } = effect else {
                        continue;
                    };
                    assert!(t < 1_010, "still talking: {update:?}");
                    let line = lines.get_mut(&to).unwrap();
                    for _ in 0..1 + usize::from(roll(5) == 0) {
                        if !good && roll(10) < 3 {
                            lost += 1;
                        } else {
                            let late = if good { 0 } else { roll(4) };
                            line.down.push((t + late, update.encode()));
                        }
                    }
                }
                for line in lines.values_mut() {
                    let here: Vec<_> = line.down.extract_if(.., |(at, _)| *at <= t).collect();
                    for (_, packet) in here {
                        line.client.apply(&Update::decode(&packet).unwrap());
                        if good || roll(10) >= 3 {
                            line.up.push((t + 1, line.client.tick));
                        }
                    }
                }
            }
            assert!(lost > 500, "only {lost} lost");
            assert!(lines.len() > 3, "{} players", lines.len());
            for (id, line) in &lines {
                let me = &w.players[id];
                let eye = (me.view.x, me.view.y);
                let server: BTreeMap<i64, PlayerView> = w
                    .players
                    .iter()
                    .filter(|(_, p)| w.map.sees(eye, (p.view.x, p.view.y), me.sight))
                    .map(|(id, p)| (*id, p.view.clone()))
                    .collect();
                assert_eq!(line.client.players, server, "seed {seed}, player {id}");
            }
        }
    }

    /// A wolf. **Inputs:** `id`, `at`. **Output:** the entity.
    fn wolf(id: i64, (x, y): (i32, i32)) -> Entity {
        Entity {
            view: EntityView {
                entity_id: id,
                template_id: 1,
                name: "Forest Wolf".into(),
                x,
                y,
                level: 5,
            },
            npc_role: None,
        }
    }

    /// Entities can't be walked through; walking into one only turns the player. When it is gone,
    /// the way is free.
    #[test]
    fn entities_block_the_way() {
        let (x, y) = town().spawn;
        let mut w = world_with(1, (x, y));
        w.tick(vec![Input::Entities(vec![wolf(9, (x - 1, y))])]);
        w.tick(vec![Input::Walk(1, Some(Dir::Left))]);
        w.tick(vec![]);
        assert_eq!(at(&w, 1), (x, y));
        assert_eq!(w.players[&1].view.dir, Dir::Left);
        w.tick(vec![Input::Entities(vec![])]);
        assert_eq!(at(&w, 1), (x - 1, y));
    }

    /// Whoever comes back to a tile that is taken now starts at the spawn. Somebody an entity was
    /// put on is not caught: they can walk away.
    #[test]
    fn a_taken_tile_is_nobodys_home() {
        let (x, y) = town().spawn;
        let mut w = world_with(1, (x + 2, y));
        w.tick(vec![Input::Entities(vec![wolf(9, (x + 2, y))])]);
        w.tick(vec![enter(2, Some((x + 2, y)))]);
        assert_eq!(at(&w, 2), (x, y));
        w.tick(vec![Input::Walk(1, Some(Dir::Up)), Input::Walk(1, None)]);
        assert_eq!(at(&w, 1), (x + 2, y - 1));
    }

    /// Everybody is told about entities when something has changed, and newcomers when they enter.
    #[test]
    fn entities_are_announced() {
        let mut w = world_with(1, town().spawn);
        let wolves = vec![wolf(9, (30, 16))];
        let views: Vec<_> = wolves.iter().map(|e| e.view.clone()).collect();
        let told = |to, effects: Vec<Effect>| {
            effects.contains(&Effect::Entities {
                to,
                entities: views.clone(),
            })
        };
        let list = || Input::Entities(wolves.clone());
        assert!(told(None, w.tick(vec![list()])));
        assert!(w.tick(vec![list()]).is_empty(), "nothing new");
        assert!(told(Some(2), w.tick(vec![enter(2, None)])));
        assert!(
            told(Some(2), w.tick(vec![enter(2, None)])),
            "also when they come back from another window"
        );
    }

    /// An NPC to the left of the spawn, with a player facing it.
    ///
    /// **Inputs:** `role`; `at` – where the player stands. **Output:** the world; the player is 1.
    fn facing_an_npc(role: &str, at: (i32, i32)) -> World {
        let mut npc = wolf(9, (at.0 - 1, at.1));
        (npc.view.template_id, npc.view.name) = (6, "Elder Maren".into());
        npc.npc_role = Some(role.into());
        let mut w = world_with(1, at);
        w.tick(vec![Input::Entities(vec![npc])]);
        w.tick(vec![Input::Walk(1, Some(Dir::Left)), Input::Walk(1, None)]);
        w
    }

    /// Presses the action key. **Inputs:** `w`. **Output:** what the NPC says to player 1, if
    /// anything.
    fn talk(w: &mut World) -> Option<String> {
        w.tick(vec![Input::Interact(1)])
            .into_iter()
            .find_map(|e| match e {
                Effect::Say {
                    to: 1,
                    entity_id: 9,
                    name,
                    text,
                } => {
                    assert_eq!(name, "Elder Maren");
                    Some(text)
                }
                _ => None,
            })
    }

    /// A greeter knows the player's name, its own and the realm's. It answers only those who face
    /// it.
    #[test]
    fn npcs_greet_whoever_faces_them() {
        let mut w = facing_an_npc("greeter", town().spawn);
        let hello = "Hello, P1! I'm Elder Maren. Welcome to Silverpine.";
        assert_eq!(talk(&mut w).as_deref(), Some(hello));
        w.tick(vec![Input::Walk(1, Some(Dir::Right)), Input::Walk(1, None)]);
        assert_eq!(talk(&mut w), None, "turned away");
    }

    /// Towners and soldiers have several lines: all of them turn up, never the same twice in a row.
    #[test]
    fn npcs_vary_what_they_say() {
        for role in ["towner", "soldier"] {
            let mut w = facing_an_npc(role, town().spawn);
            let said: Vec<String> = (0..200).map(|_| talk(&mut w).unwrap()).collect();
            assert!(said.windows(2).all(|p| p[0] != p[1]), "{role}");
            let lines = npc_role(role).unwrap().lines;
            let heard: std::collections::HashSet<_> = said.iter().map(String::as_str).collect();
            assert_eq!(heard.len(), lines.len(), "{role}");
        }
    }

    /// On a training tile the key first stops the training, then talks to the NPC in front.
    #[test]
    fn training_stops_before_talking() {
        let plate = town().training_tile(7).unwrap(); // the campfire
        let mut w = world_with(1, plate);
        w.tick(vec![Input::Interact(1)]);
        let mut npc = wolf(9, (plate.0, plate.1 + 1));
        (npc.view.name, npc.npc_role) = ("Elder Maren".into(), Some("towner".into()));
        w.tick(vec![Input::Entities(vec![npc])]);
        w.players.get_mut(&1).unwrap().view.dir = Dir::Down;
        assert_eq!(talk(&mut w), None);
        assert_eq!(w.players[&1].view.training, None, "stopped");
        assert!(talk(&mut w).is_some());
    }

    /// Two players can stand on the same tile.
    #[test]
    fn players_do_not_block_each_other() {
        let (x, y) = town().spawn;
        let mut w = world_with(1, (x, y));
        w.tick(vec![enter(2, Some((x + 1, y)))]);
        w.tick(vec![Input::Walk(1, Some(Dir::Right)), Input::Walk(1, None)]);
        assert_eq!(at(&w, 1), at(&w, 2));
    }

    /// Without a usable saved position a player starts at the spawn.
    #[test]
    fn unusable_positions_become_the_spawn() {
        for saved in [None, Some((0, 0)), Some((-5, 900))] {
            let mut w = World::new(town(), "Silverpine");
            w.tick(vec![enter(1, saved)]);
            assert_eq!(at(&w, 1), town().spawn, "{saved:?}");
        }
    }

    /// Positions are saved on leaving, and every 10 s for players who moved.
    #[test]
    fn positions_are_saved() {
        let (x, y) = town().spawn;
        let mut w = world_with(1, (x, y));
        w.tick(vec![Input::Walk(1, Some(Dir::Left)), Input::Walk(1, None)]);
        let mut saves = Vec::new();
        for _ in 0..2 * SAVE_EVERY {
            saves.extend(tick(&mut w, vec![]));
        }
        let saved = Effect::Save(vec![(1, x - 1, y)]);
        assert_eq!(saves, [saved], "once, not again while standing still");

        w.tick(vec![Input::Walk(1, Some(Dir::Left))]);
        let effects = w.tick(vec![Input::Leave(1)]);
        assert!(effects.contains(&Effect::Save(vec![(1, x - 2, y)])));
        // Coming back before the save has reached the database.
        w.tick(vec![enter(1, Some((x, y)))]);
        assert_eq!(at(&w, 1), (x - 2, y));
    }

    /// The training effects of a tick. **Inputs:** `effects`. **Output:** `(character, skill)`.
    fn trainings(effects: &[Effect]) -> Vec<(i64, i16)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Train {
                    character_id,
                    skill_id,
                } => Some((*character_id, *skill_id)),
                _ => None,
            })
            .collect()
    }

    /// E on a training tile starts training: one session every 2 s, until E is pressed again.
    #[test]
    fn interacting_trains_every_two_seconds() {
        let mut w = world_with(1, town().training_tile(5).unwrap());
        let mut at_tick = Vec::new();
        let mut inputs = vec![Input::Interact(1)];
        for t in 0..=3 * TRAIN_EVERY {
            for job in trainings(&w.tick(std::mem::take(&mut inputs))) {
                assert_eq!(job, (1, 5));
                at_tick.push(t);
                inputs.push(Input::Trained(1, Ok(())));
            }
        }
        assert_eq!(at_tick, [TRAIN_EVERY, 2 * TRAIN_EVERY, 3 * TRAIN_EVERY]);
        assert_eq!(w.players[&1].view.training, Some(5));
        w.tick(vec![Input::Interact(1)]);
        assert_eq!(w.players[&1].view.training, None);
        for _ in 0..2 * TRAIN_EVERY {
            assert!(trainings(&w.tick(vec![])).is_empty());
        }
    }

    /// The server refuses to train anywhere but on a training tile.
    #[test]
    fn training_needs_a_training_tile() {
        let mut w = world_with(1, town().spawn);
        let effects = w.tick(vec![Input::Interact(1)]);
        assert!(
            matches!(&effects[..], [Effect::Refuse(1, _)]),
            "{effects:?}"
        );
        for _ in 0..2 * TRAIN_EVERY {
            assert!(trainings(&w.tick(vec![])).is_empty());
        }
    }

    /// Walking away stops the training; walking against a wall doesn't.
    #[test]
    fn walking_away_stops_training() {
        // The mining tile has rocks above it and a path below.
        let mut w = world_with(1, town().training_tile(5).unwrap());
        w.tick(vec![Input::Interact(1)]);
        w.tick(vec![Input::Walk(1, Some(Dir::Up)), Input::Walk(1, None)]);
        assert_eq!(w.players[&1].view.training, Some(5));
        w.tick(vec![Input::Walk(1, Some(Dir::Down)), Input::Walk(1, None)]);
        assert_eq!(w.players[&1].view.training, None);
    }

    /// A slow database gets one session at a time, and training goes on after a failure.
    #[test]
    fn training_waits_for_the_database() {
        let mut w = world_with(1, town().training_tile(5).unwrap());
        w.tick(vec![Input::Interact(1)]);
        let mut jobs = 0;
        for _ in 0..5 * TRAIN_EVERY {
            jobs += trainings(&w.tick(vec![])).len();
        }
        assert_eq!(jobs, 1, "no second session while the first is unanswered");
        let mut effects = w.tick(vec![Input::Trained(1, Err("database unavailable".into()))]);
        assert!(effects.contains(&Effect::Refuse(1, "database unavailable".into())));
        for _ in 0..TRAIN_EVERY {
            effects.extend(w.tick(vec![]));
        }
        assert_eq!(trainings(&effects), [(1, 5)], "tries again");
    }

    /// A message goes to the database first, and everybody gets it once it is stored.
    #[test]
    fn chat_is_stored_before_it_is_shown() {
        let mut w = world_with(1, town().spawn);
        let effects = w.tick(vec![Input::Chat(1, "hello".into())]);
        assert_eq!(effects, [Effect::StoreChat(1, "hello".into())]);
        let msg = ChatMessage {
            message_id: 9,
            character_id: 1,
            character_name: "P1".into(),
            body: "hello".into(),
            time: "12:00:00".into(),
        };
        let effects = w.tick(vec![Input::ChatStored(1, Ok(msg.clone()))]);
        assert_eq!(effects, [Effect::Chat(msg)]);
        let effects = w.tick(vec![Input::ChatStored(1, Err("too long".into()))]);
        assert_eq!(effects, [Effect::Refuse(1, "too long".into())]);
        assert!(w.tick(vec![Input::Chat(2, "not here".into())]).is_empty());
    }

    /// Trades and inspections work between players who are in the world; amounts are checked.
    #[test]
    fn trades_need_two_players_and_a_sensible_amount() {
        let mut w = world_with(1, town().spawn);
        tick(&mut w, vec![enter(2, None)]);
        let trade = |to, amount| Input::Trade {
            from: 1,
            to,
            amount,
        };
        assert_eq!(
            tick(&mut w, vec![trade(2, 50)]),
            [Effect::Trade {
                from: 1,
                to: 2,
                amount: 50
            }]
        );
        for bad in [trade(1, 5), trade(3, 5), trade(2, 0), trade(2, -5)] {
            let effects = tick(&mut w, vec![bad.clone()]);
            assert!(matches!(&effects[..], [Effect::Refuse(1, _)]), "{bad:?}");
        }
        let inspect = |id| Input::Inspect { by: 1, id };
        assert_eq!(
            tick(&mut w, vec![inspect(2)]),
            [Effect::Inspect { by: 1, id: 2 }]
        );
        let effects = tick(&mut w, vec![inspect(3)]);
        assert!(matches!(&effects[..], [Effect::Refuse(1, _)]));
    }

    /// Only somebody else who is in the town can be asked for something. The answer counts even if
    /// the one who asked has left.
    #[test]
    fn only_people_in_the_town_can_be_asked() {
        let mut w = world_with(1, town().spawn);
        tick(&mut w, vec![enter(2, None)]);
        let bond = Bond::Friend;
        let ask = |to| Input::Ask { from: 1, to, bond };
        let (from, to) = (1, 2);
        assert_eq!(tick(&mut w, vec![ask(2)]), [Effect::Ask { from, to, bond }]);
        for (nobody, why) in [(1, "own character"), (3, "has left")] {
            match &tick(&mut w, vec![ask(nobody)])[..] {
                [Effect::Refuse(1, text)] => assert!(text.contains(why), "{text}"),
                other => panic!("{other:?}"),
            }
        }
        tick(&mut w, vec![Input::Leave(1)]);
        let answer = Input::Answer {
            by: 2,
            to: 1,
            bond,
            accept: true,
        };
        let effect = Effect::Answer {
            by: 2,
            to: 1,
            bond,
            accept: true,
        };
        assert_eq!(tick(&mut w, vec![answer]), [effect]);
    }
}
