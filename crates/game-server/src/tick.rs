//! Rules of the 2D world, one [`World`] per realm (SPEC Decision 10).
//!
//! [`World::tick`] takes the inputs that arrived since the last tick, applies them in order, moves
//! everybody at most one tile and returns what has to be sent or saved. It does no I/O: the loop
//! in [`crate::socket`] calls it every [`common::world_msg::TICK_MS`] and carries out the effects,
//! so a slow database never holds up the game and the rules can be tested tick by tick.

use std::collections::{BTreeMap, HashMap};

use common::api::ChatMessage;
use common::map::{Dir, Map};
use common::static_data::npc_role;
use common::world_msg::{EntityView, PlayerView, TICK_MS};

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
    /// The database's answer to [`Effect::StoreChat`].
    ChatStored(i64, Result<ChatMessage, String>),
    /// Everything that stands in the town now, read from the database.
    Entities(Vec<Entity>),
}

/// Something the loop has to do after a tick.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Send everybody the state of the realm.
    Players(Vec<PlayerView>),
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

/// A player in the world.
#[derive(Debug)]
struct Player {
    view: PlayerView,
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
        if changed {
            let views = self.players.values().map(|p| p.view.clone()).collect();
            effects.push(Effect::Players(views));
        }
        if self.ticks.is_multiple_of(SAVE_EVERY) {
            let moved: Vec<_> = self.players.values_mut().filter_map(to_save).collect();
            if !moved.is_empty() {
                effects.push(Effect::Save(moved));
            }
        }
        effects
    }

    /// Applies one input.
    ///
    /// **Inputs:** `input`; `effects` – extended with what it causes.
    /// **Output:** `true` if the others must be told.
    fn apply(&mut self, input: Input, effects: &mut Vec<Effect>) -> bool {
        match input {
            Input::Enter(new) => {
                effects.push(self.announce(Some(new.character_id)));
                self.enter(new);
                true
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

    /// Adds a player at the last known position, or at the spawn if there is none (or the tile is
    /// taken now, or the map has changed). A player who is already here stays where they are.
    ///
    /// **Inputs:** `new`. **Output:** none.
    fn enter(&mut self, new: NewPlayer) {
        if let Some(p) = self.players.get_mut(&new.character_id) {
            (p.held, p.tapped) = (None, None);
            return;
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
                name: new.name,
                x,
                y,
                dir: Dir::Down,
                training: None,
            },
            held: None,
            tapped: None,
            unsaved: false,
            trained_at: 0,
            saving: false,
            heard: None,
        };
        self.players.insert(new.character_id, player);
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
        .replace("{player}", &p.view.name)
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

    use super::*;

    /// A world with one player at a position. **Inputs:** `id`, `at`. **Output:** the world.
    fn world_with(id: i64, at: (i32, i32)) -> World {
        let mut w = World::new(town(), "Silverpine");
        w.tick(vec![enter(id, Some(at))]);
        w
    }

    /// An `Enter` input. **Inputs:** `id`, `saved`. **Output:** the input.
    fn enter(id: i64, saved: Option<(i32, i32)>) -> Input {
        Input::Enter(NewPlayer {
            character_id: id,
            name: format!("P{id}"),
            saved,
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
        let Effect::Players(views) = &effects[0] else {
            panic!("{effects:?}")
        };
        assert_eq!(views[0].dir, Dir::Left, "turned towards the tree");
        assert!(w.tick(vec![]).is_empty(), "nothing new to tell anyone");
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
            saves.extend(w.tick(vec![]));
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
        w.tick(vec![enter(2, None)]);
        let trade = |to, amount| Input::Trade {
            from: 1,
            to,
            amount,
        };
        assert_eq!(
            w.tick(vec![trade(2, 50)]),
            [Effect::Trade {
                from: 1,
                to: 2,
                amount: 50
            }]
        );
        for bad in [trade(1, 5), trade(3, 5), trade(2, 0), trade(2, -5)] {
            let effects = w.tick(vec![bad.clone()]);
            assert!(matches!(&effects[..], [Effect::Refuse(1, _)]), "{bad:?}");
        }
        let inspect = |id| Input::Inspect { by: 1, id };
        assert_eq!(w.tick(vec![inspect(2)]), [Effect::Inspect { by: 1, id: 2 }]);
        let effects = w.tick(vec![inspect(3)]);
        assert!(matches!(&effects[..], [Effect::Refuse(1, _)]));
    }
}
