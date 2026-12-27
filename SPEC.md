# Spec: World of Amazing Heroes (WOAH), Part 2 prototype (V1)

Status: implemented
Sources: `Part-1/DIS_project_part1_FINAL.pdf` (the Part 1 design; chapter and table numbers below refer to it) and the Moodle "Instructions for Part 2" (condensed into M1–M7 below).
Plan and tasks: `tasks/plan.md`, `tasks/todo.md`.

## Objective

Build a working prototype of the distributed database design from Part 1 for CT80A0000 Data-Intensive Systems, Part 2. It is graded mostly on the backend.

**Who uses it**
- **The grader/The professor** reads the code and watches a video of up to 10 minutes.
- **Jeremias** gives the demo: logging in as a player, a moderator and an admin on an egui desktop client.

**Success** means the prototype visibly does these things from Part 1:
- **Partitioning:** realm data is split horizontally by realm, the Account relation is split vertically, and static data is fully replicated (§3.3, Table 3).
- **Replication:** primary-copy replication with a synchronous standby and an asynchronous replica for every primary, regional profile replicas of the global DB, and the leaderboard push (§3.4, Table 4).
- **Failover:** when a realm primary is stopped, its standby is promoted automatically and play continues.
- **Concurrency:** ordered locking, deadlock detection with retry, lock timeouts, and two-phase commit (2PC) for account deletion (§4.3).
- **Access control:** RBAC for player < moderator < admin, by Table 1 (§4.2), with the audit log, masked emails and Argon2 password hashes (§4.1).
- **The four mock-up screens (Figures 1–4)** as working egui screens. Each screen shows which database every panel was read from.

**Moodle requirements this must meet** (from the "Instructions for Part 2")
- **M1:** separate databases (they may share one host) with tables and a good amount of mock data, not just a couple of entities.
- **M2:** a front end, simple or MVP, graphical or not, that implements at least 2 Part 1 user scenarios. Between them they must read *and* modify data.
- **M3:** follows Part 1 as closely as possible in its use case, stored data, partitioning, replication and front-end functions.
- **M4:** good commenting and documentation practice, with a short description of each function's inputs and outputs.
- **M5:** not plagiarised. Open-source libraries are allowed, but any complete function or functionality taken from elsewhere is referenced.
- **M6:** submitted as a link to the prototype files plus a video of up to 10 minutes showing how it works, by **Sun 27 Dec 2026, 23:55** (moved from 20 Dec).
- **M7:** grading covers both back end and front end, with more weight on the back end. Effort goes into the database work first; the egui client stays plain.

**User scenarios built (Part 1 §2.2)**

| # | Scenario | Reads | Modifies |
|---|---|---|---|
| S1 | Sign up, then log in (Fig 1) | `account_login` on the global primary | `account_login` + `account_profile` (new account, one transaction), `audit_log` (sign-up and each login attempt) |
| S2 | Pick a region and realm, see characters, friends and leaderboard, create a character, then walk around the realm's 2D town: train, trade gold, chat, inspect other players, talk to NPCs, make friends, found and run a guild (Fig 2 + play) | realm primary, regional profile replica | `character` (also its position), `character_skill`, `activity_log`, `chat_message`, `guild`, `guild_member`, `guild_invite`; on the global primary `friend_request`, `friendship`, and `leaderboard_entry` and `presence` through the pushes |
| S3 | Moderator looks up a player by nickname or character name, or clicks them in the town, reads their characters, activity and chat, and warns, mutes or kicks them (Fig 3) | regional profile replica, realm async replica | `account_profile.status`, `audit_log` |
| S4 | Admin places, changes, moves or deletes world entities on a map of the realm's town, bans an account, changes a role, deletes an account with 2PC, backs up and restores a realm, and watches cluster status, in the console (Fig 4) and as crystals in the town | realm primary, `pg_stat_replication`, the realm's backups | `world_entity`, `account_*`, every realm holding the account's characters, or all of a restored one |

## Assumptions (correct any of these before approving)

1. **Scope:** an MVP. The 3D game world and payments are not built. Each realm has a small 2D town instead (Decision 10). "Play" means these actions:
   - *create character*
   - *walk*: one tile per tick, on tiles that can be entered
   - *train*: on a skill's training tile, a session every 2 s adds XP, which can raise the level, and grants some gold
   - *trade*: a one-way gold transfer to another player in the town (no two-sided trade window)
   - *inspect*: another player's name, guild and total level (staff also see the account)
   - *talk*: an NPC in the town answers, by its role (Decision 11)
   - *realm chat*: a message to everyone on that realm (see 8 below)
2. **Topology:** 2 regions; for the demo each region runs on its own VM (Decision 8):
   - EU: **Silverpine** and **Ironhollow**
   - NA: **Stonebrook** only. It is kept small, but it still shows a second regional replica of the global DB, region switching (Fig 2) and region isolation (stop NA, EU keeps playing).
 
   One global account service, plus one game-server process per region (`--region eu|na`).

   Each node belongs to a **site**: the global primary and standby to `global`, a region's
   profile replica and realm clusters to that region. In development all sites share one Docker
   host; in the demo each site is a VM, and connections between sites use the VM's IP and the
   node's published port (`WOAH_SITE`, `WOAH_SITES`).
3. **Accounts:**
   - **Sign-up** is a small form on the Login screen (email, nickname, password), backed by `POST /register` on the account service.
     - Validation: the email must look like an email; the nickname is 3–16 characters of letters, digits and `_`; the password is at least 8 characters.
     - The new account always gets `role = 'player'`.
     - Both rows are written in one transaction on the global primary, and an audit row records it.
     - A duplicate email or nickname returns 409.
   - The seed creates the bulk mock accounts, including all staff accounts.
   - Friendships and guild memberships are also seeded. Players change them in the town (Decision 13).
4. **Staff actions on accounts:**
   - Warn, mute, kick and ban are allowed only when the actor's role is **strictly higher** than the target's role. So a moderator can act on players; an admin can act on players and moderators; nobody can act on an admin or on themselves. Any other attempt returns 403.
   - *warn*: writes an audit row and increments `warning_count`.
   - *mute*: sets `status = 'muted'`. A muted account can't post to realm chat (403) but can still play.
   - *kick*: sets `kicked_at = now()`. Every service then rejects JWTs for that account whose `iat` is before `kicked_at`, so the player has to log in again.
   - *ban* (admin only, same role rule): sets `status = 'banned'`. Banned accounts can't log in, and their existing tokens are rejected.
5. **Hosting:**
   - Development runs on Jere's PC with Docker Compose.
   - The demo runs on 3 Debian 13 VMs on the Proxmox host `r710` (192.168.1.222), LAN only: `woah-global` (global primary + standby, account service), `woah-eu` (EU profile replica, Silverpine and Ironhollow, game-server-eu) and `woah-na` (NA profile replica, Stonebrook, game-server-na). Only the three VMs can reach each other's database ports.
   - The client runs on Jere's PC.
6. **Security:**
   - Dev credentials are plain defaults in `docker-compose.yml`, which env vars can override. This is acceptable for a LAN-only school demo.
   - TLS and encryption at rest are described but not built (see Deferred).
7. **Host ports:**

   | Range | Used by |
   |---|---|
   | 5401–5404 | global primary, global standby, global-replica-eu, global-replica-na |
   | 5511–5513 | Silverpine primary, standby, replica |
   | 5521–5523 | Ironhollow primary, standby, replica |
   | 5531–5533 | Stonebrook primary, standby, replica |
   | 8080 | account-service |
   | 8081, TCP and UDP | game-server-eu |
   | 8082, TCP and UDP | game-server-na |

8. **Realm chat** (an addition to Part 1: Table 2 has no chat entity, but §2.1 mute and Chapter 5 chat moderation need something to act on):
   - **Storage:** `chat_message(message_id, realm_id, character_id, account_id, body, sent_at)` in each realm DB. It is fragmented horizontally by `realm_id` like the other realm data (`CHECK realm_id = '<realm>'`, FK to `character`), and replicated the same way (sync standby + async replica). One chat per realm; there is no cross-realm chat, so the global DB stays small and rarely written (§3.1).
   - **Post:** a `chat` message on the world connection (Decision 10); it is written to the realm primary first and then sent to everybody in the realm.
     - The connection has already proved that the character belongs to the caller.
     - `body` is 1–200 characters after trimming, else it is refused.
     - Muted accounts are refused; banned accounts lose the connection.
   - **Read:** `GET /realms/:realm/chat?after=<message_id>` returns up to 50 newer messages (with character names), read from the realm primary so a player sees their own message at once.
   - **Client:** new messages arrive over the world connection and show in the side panel and as speech bubbles. The `GET` fills in older ones after entering or reconnecting. Clients on another realm see none of them.
   - **Moderation:** the moderator console shows a player's recent chat messages from the realm **async replica**, next to the activity log.
   - **Mock data:** the seed adds ≥ 2,000 chat messages over the 3 realms.

## Tech Stack

- **Database:** PostgreSQL 17 (`postgres:17` image), 13 containers:
  - global: primary, sync standby, 2 logical subscribers
  - 3 realms × (primary, sync standby, async replica)
- **Language:** Rust stable (cargo 1.100+), as one Cargo workspace.
- **Services:** `tokio`, `axum`, `sqlx` (Postgres, **runtime** queries only, with no compile-time `query!` macros), `serde`, `jsonwebtoken` (HS256), `argon2`, `tracing`.
- **Backups:** `pg_dump` 17 in the services' image, `ring` for the encryption.
- **Client:** `eframe`/`egui`. `reqwest` (blocking) runs on a worker thread and sends results to the UI over `std::sync::mpsc`.
- **World connection:** UDP for positions, with a packet format of our own (`common/src/packet.rs`), and WebSockets for everything that must arrive, with axum's `ws` feature on the server and `tungstenite` in the client and the tools `crowd` and `traffic` (Decisions 10 and 12).
- **Tools:** `clap`, plus `fake` and `rand` with a fixed seed.
- **Errors:** `thiserror` in libraries and services, `anyhow` in binaries and tools.
- **Containers:** Docker Compose. One multi-stage Rust image (`rust:1` → `debian:trixie-slim`), with the binary chosen by `command`.

## Commands

```sh
# Data layer
docker compose up -d --wait                              # whole stack, waits for healthchecks
scripts/check_replication.sh [<service>-primary ...]     # pg_stat_replication per primary
scripts/test_replication.sh [realm]                      # Task 1 acceptance (sync/async, read-only, commit blocks)
scripts/fail_global.sh, scripts/reset_global.sh          # crash the global primary; rebuild the global cluster
scripts/test_total_loss.sh [realm]                       # a realm from nothing but a backup (DESTROYS its databases first)
scripts/test_topology.sh                                 # Task 2–3 acceptance (13 healthy, logical slots, fragments)
docker compose down        # stop, keep data
docker compose down -v     # stop and wipe all volumes

# Rust
cargo build --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo test --workspace                      # unit tests, no stack needed
cargo test --workspace -- --ignored         # integration tests, need `docker compose up` + seed

# Data
cargo run -p tools --bin patch_static       # copies static data to every realm DB
cargo run -p tools --bin seed -- --reset    # deterministic mock data
cargo run -p tools --bin demo_trades -- --ordered|--unordered --trades 200
cargo run -p tools --bin orphan_check       # §4.1 cross-DB account_id check
scripts/crowd.sh silverpine --count 30      # 30 players that walk, train and trade; `stop` ends it
cargo run -p tools --bin traffic -- silverpine   # what the game server sends to one player (Decision 12)

# Demo
cargo run -p client -- --account-url http://localhost:8080
scripts/fail_realm.sh silverpine            # stop a realm primary → automatic failover
scripts/reset_realm.sh silverpine           # rebuild the realm cluster after a failover
scripts/deploy.sh                           # build the image here, copy it + the compose files to the 3 VMs, start, seed
scripts/remote.sh eu fail_realm.sh silverpine   # run a script on one of the VMs
```

## Project Structure

```
Cargo.toml                 workspace
topology.toml              regions → realms → node DSNs; read by every service and tool
crates/common/             topology loader, JWT sign/verify, Role, DTOs, error type, email masking,
                           town map, world messages and world connection (client side)
crates/account-service/    global layer: /register /login /me /regions /mod/* /admin/accounts/* (2PC delete)
crates/game-server/        regional layer, --region eu|na: realms, characters, friends, guilds, leaderboard,
                           /mod/characters, /admin/entities, /admin/cluster; the 2D world
                           (/realms/:realm/world: walk, train, trade, chat, inspect,
                           talk to NPCs, ask for a friendship, invite to a guild);
                           background tasks: world loop per realm, leaderboard push, online status,
                           failover monitor
crates/client/             eframe/egui: Login (with sign-up form and a list of used emails), RealmSelect, town, Moderator, Admin screens
crates/tools/              bins: patch_static, seed, demo_trades, orphan_check, crowd, traffic
crates/*/tests/            integration tests (#[ignore], need the running stack)
sql/global.sql             global primary schema (account_login + profile tables + audit_log)
sql/global_profile.sql     subscriber schema: published profile tables only
sql/realm.sql              realm schema (realm_id pinned by CHECK per DB)
docker/postgres/           init + follower entrypoint scripts
docker/rust.Dockerfile     image for all Rust services
scripts/                   check/test/failover/reset/deploy shell scripts
tasks/                     plan.md, todo.md
docs/demo_script.md        notes for the video
README.md                  setup, logins, architecture → containers, Part 1 traceability, limitations
```

Part 1 artefacts (the PDFs and mock-up PNGs) live in `Part-1/` and are not changed.

## Data Design (from Part 1 Tables 2–4)

| DB | Tables | How it gets the data |
|---|---|---|
| global primary (+ sync standby) | `account_login(account_id, email UNIQUE, password_hash)`, `account_profile(account_id, nickname UNIQUE, role, status, warning_count, kicked_at, created_at)`, `friendship`, `friend_request`, `leaderboard_entry`, `presence` (who is online), `audit_log` | writes from account-service; friend requests, leaderboard and online status from the game servers |
| global-replica-eu / -na | `account_profile`, `friendship`, `leaderboard_entry`, `presence` only (**no** `account_login`) | logical replication, publication `profile_pub` |
| `<realm>` primary (+ sync standby + async replica) | `character` (`CHECK gold >= 0`, `CHECK realm_id = '<realm>'`), `character_skill`, `guild`, `guild_member` (one guild per character, one leader per guild), `guild_invite`, `world_entity` (one per tile of the town), `activity_log`, `chat_message`, `audit_log` | writes from its region's game server only |
| every realm DB | `region`, `realm`, `skill`, `entity_template` (identical copies) | `patch_static` |

Every primary sets `synchronous_standby_names = 'FIRST 1 (<name>_standby)'` and `max_prepared_transactions = 20`.

## Code Style

- `rustfmt` defaults and clippy with `-D warnings`.
- **Every function**, public or private and including tests' helpers, has a `///` doc comment. It states what the function does, then its **Inputs** and **Output**, plus **Errors** when it can fail (this meets M4). The same applies to shell scripts: a header comment gives inputs and outputs.
- Names: `snake_case` functions, `PascalCase` types, SQL tables in singular `snake_case`.
- SQL is written as plain strings with `$1` binds; it is never built by string concatenation from user input.
- Handlers stay thin. DB logic goes in a `db` module per service, so it can be tested on its own.

```rust
/// Moves `amount` gold from one character to another on the same realm.
///
/// Locks both rows with `SELECT … FOR UPDATE` in ascending `character_id` order
/// (deadlock prevention, Part 1 §4.3) and sets `lock_timeout` first.
///
/// **Inputs:** `pool` – realm primary pool; `from`, `to` – character ids; `amount` – gold, > 0.
/// **Output:** `TradeResult` with both characters' new gold balances.
/// **Errors:** `AppError::InsufficientGold` if `from` would go negative,
/// `AppError::Deadlock` (SQLSTATE 40P01) for the caller to retry, `AppError::Db` otherwise.
pub async fn trade_gold(pool: &PgPool, from: i64, to: i64, amount: i64) -> Result<TradeResult, AppError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    let (first, second) = if from < to { (from, to) } else { (to, from) };
    // … lock first, then second; update; commit
}
```

## Testing Strategy

| Level | What it covers | Where | How it's run |
|---|---|---|---|
| Unit | pure logic: the town's map and tick rules, how sparks and crystals behave, JWT round trip and tamper, role ordering and gates, sign-up validation, email masking, lock ordering, topology parsing, XP → level | `#[cfg(test)]` in each crate | `cargo test --workspace` |
| Integration | real behaviour against the running stack: sign-up and login cases, cross-realm isolation, gold conservation over 200 concurrent trades, deadlock retry, 403s, 2PC rollback, the world connection, 30 players at once, failover | `crates/*/tests/*.rs`, `#[ignore]` | `cargo test --workspace -- --ignored` |
| Infrastructure acceptance | replication states, read-only followers, blocking sync commit, container health, logical slots, fragment placement | `scripts/test_*.sh` | run directly; exit 0 = pass |
| Manual | egui screens against the mock-ups, the whole demo flow | `docs/demo_script.md` | click through before each checkpoint |

- Write a failing test first, then the code (TDD).
- No coverage percentage is targeted. Instead, every acceptance bullet in `tasks/todo.md` has an automated test or script, except the egui visuals, which are checked by hand.
- A test that fails is never deleted or skipped to get to green.

## Boundaries

**Always**
- Run the task's tests, `cargo clippy` and `cargo fmt --check` before committing.
- Make one commit per task, stage files by name, and never `git add -A`.
- Keep the Part 1 design. Where the prototype differs, write it down in the README's limitations section.
- Doc-comment every function with its inputs and outputs.
- Keep `tasks/todo.md` up to date.

**Ask first**
- Add any crate that isn't listed under Tech Stack.
- Change a design decision from Part 1 or from this spec, such as the topology, the replication mode or the fragmentation.
- Do anything on a Proxmox host beyond the three WOAH VMs (201–203 on `r710`). Creating them and deploying to them was approved on 2026-12-23.
- `git push`, or anything else that leaves this machine.
- Delete data outside the local dev stack.

**Never**
- Change repo visibility or invite collaborators. That's Jere's call.
- Modify the Part 1 PDFs or mock-ups in `Part-1/`.
- Commit real secrets. Only documented dev defaults are allowed.
- Force-push, or rewrite pushed history.
- Weaken a test or a constraint (for example `CHECK gold >= 0`) to make something pass.

## Success Criteria

The detailed per-task acceptance criteria are in `tasks/todo.md`. V1 is done when all of the following hold:

1. **M1:**
   - 13 DB containers come up healthy with `docker compose up -d --wait`.
   - After `seed`, there are ≥ 2,000 accounts, ≥ 5,000 characters over 3 realms, ≥ 50,000 skill rows, ≥ 40 guilds, ≥ 60 world entities, each on a free tile of its realm's town, ≥ 20,000 activity rows, ≥ 2,000 chat messages, 3 moderators and 2 admins.
   - The Part 1 names are present.
2. **M3 partitioning:**
   - Realm fragments are disjoint and complete, and `orphan_check` reports 0 orphans after the seed.
   - `account_login` exists only on the global primary and its standby.
   - Static data is identical in every realm DB.
3. **M3 replication:**
   - Every realm and global primary shows its standby as `sync`. Every realm shows its replica as `async`.
   - Both logical subscriptions are active.
   - A commit blocks while the sync standby is down.
   - A leaderboard change made on a realm reaches both regional replicas within 2 × `LEADERBOARD_INTERVAL`.
4. **Failover:**
   - `fail_realm.sh silverpine` leads to an automatic promotion, and a trade on Silverpine succeeds within ~10 s.
   - The total gold is unchanged.
   - The other realms and the other region are unaffected.
   - This repeats after `reset_realm.sh`.
5. **Concurrency:**
   - Gold is conserved over 200 concurrent trades in `--ordered` and `--unordered` mode.
   - `--ordered` gives 0 deadlocks; `--unordered` gives ≥ 1 deadlock, which is detected and retried.
   - A trade that would make gold negative is rejected.
6. **2PC:**
   - A successful account deletion removes the account's rows from the global DB and from every realm.
   - An injected prepare failure leaves every DB unchanged, and `pg_prepared_xacts` is empty on all primaries.
   - Without a participant's synchronous standby the deletion is refused within seconds, before anything is prepared, because preparing would wait for it.
   - Recovery never decides for a realm while the global part is still prepared.
7. **Access control:**
   - **Sign-up:** a new account can log in straight away and appears on both regional replicas within a few seconds. A duplicate email or nickname gets 409, invalid input gets 400, and `account_login` never leaves the global primary.
   - The login cases work: a good login, a bad password and a banned account. Each attempt is audited.
   - A tampered or expired JWT gets 401.
   - A player on a moderator endpoint gets 403, and a moderator on an admin endpoint gets 403.
   - Muted accounts can't post to realm chat, and a ban ends an open session within ~5 s.
   - The role rule holds: a moderator acting on another moderator or an admin gets 403; an admin can mute a moderator; nobody can act on an admin or on themselves.
   - A kicked player's old token is rejected.
   - Every staff action writes an audit row.
   - Moderators only see masked emails.
   - Moderators and admins see which account a character in the town belongs to; players never receive it.
8. **M2:** scenarios S1–S4 work end to end in the egui client, against the stack on the VMs. The video shows sign-up and login briefly.
9. **M4/M5:** every function in `crates/` and every script has an inputs/outputs comment, and clippy is clean. The README lists every library used and references any complete function adapted from elsewhere.
10. **Realm chat:** a message posted on Silverpine shows up in a second client on Silverpine within ~1 s and never on Ironhollow; chat works again after a Silverpine failover; a moderator sees the message from the async replica.
11. **Scalability:** stopping `game-server-na`, or shutting down the whole `woah-na` VM, doesn't affect EU play or login; NA comes back when it's started again, and its profile replica catches up.
12. **Docs:** the README has setup, demo logins, an architecture → containers map, a Part 1 traceability table (section → file/test), a chapter on the network traffic during play with measurements, limitations and library references. `docs/demo_script.md` exists and fits in 10 minutes.
13. **2D town:**
    - Two players in one realm see each other walk; other realms don't. A blocked tile, training on the wrong tile and somebody else's character are refused.
    - With 30 players and all of them trading with one player at once, every trade is applied exactly once, the total gold is unchanged, and ticks stay at 200 ms.
    - Walking goes on during a realm failover, and training resumes by itself on the promoted standby.
    - Only admins receive the state of the databases and the progress of saves.
    - While only the synchronous standby is down, saves wait and nothing is promoted; they finish when it is back.
    - An entity an admin places appears for everybody in that realm within a second and in no other realm, nobody can walk through it, and it survives a failover. Two admins can't put something on the same tile.
    - What an NPC says reaches only the player who talks to it and isn't stored.
14. **Network (Decision 12):**
    - With 30 % of the UDP packets lost, late or doubled, every client ends up with exactly what the server has, and trades are exact.
    - Standing still costs nothing. An update names only players who have changed and are in sight.
    - With UDP blocked in one or both directions, the town works over the WebSocket within about 2 seconds.
    - A packet without a valid key gets no answer and changes nothing.
    - Whatever the window size and position, everybody the window can show is told to the client.
    - The README compares the traffic for 1, 11, 31 and 61 players before and after.
15. **Friends and guilds (Decision 13):**
    - Accepting a request makes both friends in both directions, or makes the character a normal member. After a denial the same request is refused for 5 minutes, also after a restart of the game server; for friends also on every other realm.
    - Friends see each other's status across regions within about 15 seconds. When a region goes down, its players turn offline after about a minute.
    - Every rank can do exactly what the table in Decision 13 says. Whatever happens at the same moment, a guild has exactly one leader and a character at most one guild.
    - Deleting a leader's account passes the guild on, or changes nothing at all if the deletion is aborted.
    - `patch_static` brings existing databases up to date without losing data, and can be run again.
16. **Backups (Decision 14):**
    - A backup holds everything that was saved before it was started, and shows one moment even while players trade. It can't be read without the key.
    - With 30 players trading until they are sent out, a restored realm holds exactly the rows of the backup. The other realms play on.
    - A restore that fails changes nothing. It also works on a promoted standby.
    - `scripts/test_total_loss.sh` deletes all databases of a realm and gets them back from a backup.
17. **Global failover (Decision 15):**
    - After a crash of the global primary, logging in and signing up work again within about 10 seconds, and somebody in a town notices nothing.
    - What was committed right before the crash is there, also in both regional copies, and what comes after it reaches them too, without a new copy being made.
    - Accounts can be deleted while the standby is in charge. An old primary that comes back is ignored.
    - After `reset_global.sh` everybody is back on the primary with all data, and the whole cycle works a second time.

## Out of Scope (Deferred to V2)

- **Guild chat, renaming a guild, searching for guilds, blocking players.** Friends and guilds are made by meeting in the town (Decision 13).
- **TLS, encrypted disks and WAL archiving/PITR (§4.1).** Listed under README limitations. (Daily encrypted backups are in scope since Decision 14.)
- **Re-pointing the old async replica after a realm failover.** It stays on the old timeline until `reset_realm.sh` rebuilds it (a documented limitation).
- **A third region (Asia-Pacific in Fig 2), a second NA realm, more realms per region.** One VM per site stands in for a data centre; all three VMs share one physical host.
- **GDPR data export, PEGI and DDoS protection (Chapter 5).** Mentioned in the README only.
- **A 3D world, combat, inventory and premium features.** These were out of scope in Part 1 too. (A small 2D town is in scope since Decision 10.)
- **Editing the ground of the town, moving NPCs, NPC texts written by admins.** The map is part of the program; admins place what stands on it.
- **Cross-realm or region-wide chat, private messages.** Chat is per realm.
- **More zones.** As in Pokémon, players would walk from the town into a forest, and from there to another town or a dungeon. Each zone would have a map, entities and players of its own, and a player would be told only about their own zone. Entering one would work like entering the town: a full picture at the start.
- **Everything in the town over UDP, except the chat.** Key presses, trades, XP, names, entities and the news for admins would leave the WebSocket, so that a lost packet can't delay them either. They must arrive exactly once: every message gets a number and is repeated until it is confirmed, a number seen before is ignored, and long messages are cut into pieces under 1,200 bytes. Entering would become one HTTP request that returns the port, a key and the character. The chat stays on TCP, because it isn't part of the ticks and a short delay doesn't matter.
- **Showing a player's own steps before the server confirms them.**

## Decisions (answered 2026-12-10)

1. **Moodle text:** the requirements are condensed into M1–M7 above.
2. **Kick:** tokens issued before `kicked_at` are rejected, so the player must log in again. Accepted.
3. **Staff on staff:** the "strictly higher role" rule. Moderators act only on players; admins act on players and moderators; nobody acts on an admin (including other admins) or on themselves.
4. **Sign-up:** in V1, as a small form on the Login screen plus `POST /register`. It appears briefly in the demo video.
5. **Realm chat:** added in V1, one chat per realm, stored in the realm DB (Assumption 8). Mute blocks posting.
6. **Trade:** kept as a one-way gold transfer; it is the Part 1 §4.3 locking and deadlock example.
7. **Topology:** NA has one realm (Stonebrook); Redcliff is dropped.

## Decisions (2026-12-23)

8. **Hosting:** the Ryzen host is unavailable, so the demo runs on the R710. Instead of one LXC there are 3 VMs, one per site (global, EU, NA), so that a whole region can be switched off in the demo. Development still runs every site in one Compose stack.
9. **Deadline:** moved to Sun 27 Dec 2026.

## Open Questions

None.

## Decisions (2026-12-26)

10. **2D world ("The Town Is the Database", `docs/ideas/town-is-the-database.md`, `tasks/plan.md` Phase 5):** *Enter World* opens a small 2D tile town.
    - **Ticks:** each realm has one loop that takes the players' inputs, applies the rules and sends updates, 5 times a second. The server decides everything; clients send only inputs, never positions or amounts.
    - **Rules:** some tiles can't be entered; training is only possible on that skill's tile; players don't block each other.
    - **Databases:** the tick never waits for one. XP, gold and chat are shown only after the realm primary has committed them. Positions live in memory and are saved every 10 s.
    - **Inspect:** clicking a player opens a popup over them with their name, guild and total level only (Part 1 §2.1: "limited info"). Moderators and admins also get the account's nickname and a shortcut to its page in the moderator console (Part 1 Fig 3); the server sends the account to nobody else.
    - **Connection:** one WebSocket per player, `GET /realms/:realm/world`, for everything but the positions (Decision 12). The first message carries the token and the character. The account is checked again every 5 s, and a mute at every chat message.
    - **Admin layer:** the database view inside the town is sent only to admins (Part 1 Table 1: "view database status"). Three crystals show the state of the realm's primary, standby and replica. Every training session, trade and chat message is a spark: gold to the primary and the standby once committed, blue to the replica when `pg_stat_replication` shows it arrived, circling while it waits, red if it failed. The events are real; only the animation is slowed down. C hides it all.
    - **Crowd:** `crowd` logs in seeded players over the normal API; "give me money" in the chat makes all of them trade with the speaker.
    - **Unchanged:** a character belongs to one realm, as in Part 1 §3.3. Storing characters per region was considered and rejected because it conflicts with that section.

## Decisions (2026-12-27)

11. **World entities stand in the town (`tasks/plan.md` Phase 6):** Part 1 lets admins spawn, edit and delete monsters, NPCs, resources and objects (Table 1, Fig 4). They now stand on the 2D map, where players see them.
    - **Place:** a tile instead of a zone. Fig 4 has both; each realm's town is one zone, so only the coordinates are kept. The database allows one entity per tile. The server refuses blocked tiles, training tiles and the spawn.
    - **For players:** nobody can walk through an entity. Monsters show name, level and a health bar, which is always full because there is no combat. NPCs show their name.
    - **NPC roles:** *greeter* (the default) greets the player by name; *towner* and *soldier* say a random line from their own list. E talks to the NPC in front. The answer is a speech bubble and a line in the player's own chat panel; it is neither sent to others nor stored.
    - **For admins:** the world editor is a map of the realm's town: click to place, change or delete, drag to move. An NPC's name and role and a monster's name and level can be changed. Every change is written to the realm primary with an audit row; the game server then reads the entities again and sends them to everybody in the realm.
    - **Mock data:** 26 entities per realm instead of 150, because each needs a tile.
12. **Positions travel over UDP, in small packets (`tasks/plan.md` Phase 7).** The feedback on Part 1 asked how data is updated and queried during play and how the traffic between clients and servers is kept small. The first version sent every player the full list of players, with names and as text, in every tick.
    - **What travels where:** positions, directions and who is training go over UDP and may get lost, because the next tick has the new ones. Everything that must arrive goes over the WebSocket (TCP): key presses, trades, XP, names, entities, lookups, chat.
    - **After a loss:** packets hold absolute positions. The client confirms the newest tick it has, and the server sends everything that has changed since then until that is confirmed. So even the last step of somebody who then stands still can't stay lost.
    - **Only what is new:** changed players only, names once, training results without the rest of the character, about 5 bytes per player in a packet.
    - **Only what is near:** the largest view a client shows (24 × 17 tiles) and a margin, per role: `SIGHT_PLAYER` and `SIGHT_MODERATOR` (default 1 tile), `SIGHT_ADMIN` (default `all`, because every save is shown to admins as a spark that starts at its player). The client zooms in rather than show more. Names, chat and trades work for the whole realm.
    - **Identity:** the welcome message holds the UDP port and a random key. A packet says only which player it is from and which tick has arrived.
    - **Fallback:** if UDP isn't confirmed for 2 seconds, the packets also go over the WebSocket, until UDP works again.
    - **`traffic`** makes the measurements repeatable, and `--udp-loss` (client and `traffic`) throws packets away on purpose to show that it does no harm.
    - **Known limit:** where many people stand together, the traffic still grows with the square of their number.
13. **Friends and guilds are made in the town (`tasks/plan.md` Phase 8).** Part 1 lets players add friends and join guilds; the first version only showed seeded ones.
    - **Asking:** the only way is to click a character who is in the same town. There is no search. The other player gets a popup and accepts or denies. A denial counts for 5 minutes. An unanswered popup disappears after 60 seconds, and the request can then be made again. If two players ask each other to be friends, that is a yes.
    - **Friends** belong to the account: requests and friendships are written to the global primary, and the list is read from the region's replica. Players never learn whose character somebody plays before they are friends.
    - **Online status:** each game server writes who is online in its region to `presence` in the global database, at once when somebody comes or goes and every 20 seconds for everybody, in one statement. Logical replication carries it to all regions. A row counts for 60 seconds, so nobody has to notice that a region is down. In the menus the client's request for the friends list, every 10 seconds, is the sign of life; in a town it is the connection.
    - **Guilds** belong to the character and stay in the realm's database. The founder is the leader. Requests are kept in the database for both, so a denial survives a restart.

      | | Leader | Warden | Member |
      |---|---|---|---|
      | invite, send normal members away | yes | yes | no |
      | send Wardens away, change ranks, hand over, disband | yes | no | no |
      | leave | after handing over | yes | yes |

    - **Changes at the same moment:** friend requests lock both accounts, the lower id first; every change of a guild locks the guild first. The database itself allows one guild per character and one leader per guild.
    - **A deleted account** can be a leader. The two-phase commit then also passes the guild on: to the longest-serving Warden, or else the longest-serving member. A guild without members is deleted.
14. **Backups (`tasks/plan.md` Phase 9, part 1).** Part 1 §4.1 wants every database backed up daily, encrypted at rest, and restorable.
    - **Making one:** each game server backs up its realms once a day, the account service the global database. `pg_dump` reads a realm's async replica (Part 1 Table 4), after waiting until it has everything that was saved before; if it lags or no longer follows, the current primary is read. The 3 newest daily backups are kept. Those an admin makes by hand don't count and stay until somebody deletes them.
    - **The file** is encrypted with AES-256-GCM. Its key comes from `BACKUP_KEY` with Argon2 and a salt for each file. The description at its beginning can be read without the key, but not changed: a damaged file, or one of another realm, is refused.
    - **Restoring a realm** is an admin's action in the console. Players in the town are warned for 10 seconds (`RESTORE_WARNING`) and nobody new gets in. Then everybody is sent back to the realm selection, where the realm is marked as *restoring*. Only when the town is empty and no save is under way are the rows replaced, in one transaction on the primary; standby and replica follow by normal replication. If anything fails, the realm opens with the data it had. There is no undo.
    - **Not restored:** the realm's audit log, which also records the restore, and the static game data. Characters whose account is gone by then are left out; their guilds get a new leader, as with an account deletion. Numbers of characters, guilds and so on are never used twice.
    - **When all databases of a realm are gone:** `scripts/reset_realm.sh <realm> <backup id>` builds the cluster again from a backup.
    - **Differences from Part 1:** no continuous archive of the transaction log, so not every moment can be restored, only a backup. The files are on the machine of their site.
15. **The global database fails over like a realm (`tasks/plan.md` Phase 9, part 2).** Part 1 §3.4: "If the global primary fails, its standby takes over."
    - **One decides:** the account service checks the global primary every 2 seconds and promotes the standby after 2 failed checks, with the same code the game servers use for their realms (`common/src/cluster.rs`). The game servers only follow. A service that has just started waits 30 seconds before it promotes a standby whose primary it has never seen, because after a power cut a primary can take longer to start than its standby.
    - **People play on** meanwhile: the game servers check accounts in their region's copy.
    - **The regional copies** keep their place in the stream of changes as a replication slot on the publisher. PostgreSQL 17 synchronises these *failover slots* to the standby, and `synchronized_standby_slots` keeps the copies from getting ahead of it. After a failover each game server points its region's subscription to the promoted standby, and it goes on without a gap.
    - **Rebuilding:** `scripts/reset_global.sh`, in the same steps as `reset_realm.sh`, also from a backup. The history of changes begins anew then, so the regions copy everything again; friends and leaderboard are empty for a second or two. After a rebuild from a backup, `orphan_check --delete` removes the characters of accounts that are newer than it.
