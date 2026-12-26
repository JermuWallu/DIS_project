# Spec: World of Amazing Heroes (WOAH), Part 2 prototype (V1)

Status: proposed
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
| S2 | Pick a region and realm, see characters, friends and leaderboard, create a character, train, trade gold, chat on the realm (Fig 2 + play) | realm primary, regional profile replica | `character`, `character_skill`, `activity_log`, `chat_message`; `leaderboard_entry` through the push |
| S3 | Moderator looks up a player, reads their characters, activity and chat, and warns, mutes or kicks them (Fig 3) | regional profile replica, realm async replica | `account_profile.status`, `audit_log` |
| S4 | Admin spawns, edits or deletes world entities, bans an account, changes a role, deletes an account with 2PC, and watches cluster status (Fig 4) | realm primary, `pg_stat_replication` | `world_entity`, `account_*`, every realm holding the account's characters |

## Assumptions (correct any of these before approving)

1. **Scope:** an MVP. The 3D game world and payments are not built. "Play" means four actions:
   - *train*: add XP to a skill, which can raise its level and grants some gold
   - *trade*: a one-way gold transfer from one of your characters to another character on the same realm (no two-sided trade window)
   - *create character*
   - *realm chat*: post a message as one of your characters to everyone on that realm (see 8 below)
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
   - Friendships and guild memberships are also seeded. Players can read them but not change them in V1 (see Deferred).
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
   | 8081 | game-server-eu |
   | 8082 | game-server-na |

8. **Realm chat** (an addition to Part 1: Table 2 has no chat entity, but §2.1 mute and Chapter 5 chat moderation need something to act on):
   - **Storage:** `chat_message(message_id, realm_id, character_id, account_id, body, sent_at)` in each realm DB. It is fragmented horizontally by `realm_id` like the other realm data (`CHECK realm_id = '<realm>'`, FK to `character`), and replicated the same way (sync standby + async replica). One chat per realm; there is no cross-realm chat, so the global DB stays small and rarely written (§3.1).
   - **Post:** `POST /realms/:realm/chat {character_id, body}` writes to the realm primary.
     - The character must belong to the caller.
     - `body` is 1–200 characters after trimming, else 400.
     - Muted or banned accounts get 403.
   - **Read:** `GET /realms/:realm/chat?after=<message_id>` returns up to 50 newer messages (with character names), read from the realm primary so a player sees their own message at once.
   - **Client:** the realm screen polls every ~2 s, so no websockets are needed. Two clients on the same realm see each other's messages within a few seconds; clients on another realm see none of them.
   - **Moderation:** the moderator console shows a player's recent chat messages from the realm **async replica**, next to the activity log.
   - **Mock data:** the seed adds ≥ 2,000 chat messages over the 3 realms.

## Tech Stack

- **Database:** PostgreSQL 17 (`postgres:17` image), 13 containers:
  - global: primary, sync standby, 2 logical subscribers
  - 3 realms × (primary, sync standby, async replica)
- **Language:** Rust stable (cargo 1.100+), as one Cargo workspace.
- **Services:** `tokio`, `axum`, `sqlx` (Postgres, **runtime** queries only, with no compile-time `query!` macros), `serde`, `jsonwebtoken` (HS256), `argon2`, `tracing`.
- **Client:** `eframe`/`egui`. `reqwest` (blocking) runs on a worker thread and sends results to the UI over `std::sync::mpsc`.
- **World connection:** WebSockets, with axum's `ws` feature on the server and `tungstenite` in the client and the crowd tool (Decision 10).
- **Tools:** `clap`, plus `fake` and `rand` with a fixed seed.
- **Errors:** `thiserror` in libraries and services, `anyhow` in binaries and tools.
- **Containers:** Docker Compose. One multi-stage Rust image (`rust:1` → `debian:trixie-slim`), with the binary chosen by `command`.

## Commands

```sh
# Data layer
docker compose up -d --wait                              # whole stack, waits for healthchecks
scripts/check_replication.sh [<service>-primary ...]     # pg_stat_replication per primary
scripts/test_replication.sh [realm]                      # Task 1 acceptance (sync/async, read-only, commit blocks)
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
crates/common/             topology loader, JWT sign/verify, Role, DTOs, error type, email masking
crates/account-service/    global layer: /register /login /me /regions /mod/* /admin/accounts/* (2PC delete)
crates/game-server/        regional layer, --region eu|na: realms, characters, train, trade, realm chat,
                           friends/leaderboard, /mod/characters, /admin/entities, /admin/cluster;
                           background tasks: leaderboard push, failover monitor
crates/client/             eframe/egui: Login (with sign-up form), RealmSelect, Moderator, Admin screens
crates/tools/              bins: patch_static, seed, demo_trades, orphan_check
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
| global primary (+ sync standby) | `account_login(account_id, email UNIQUE, password_hash)`, `account_profile(account_id, nickname UNIQUE, role, status, warning_count, kicked_at, created_at)`, `friendship`, `leaderboard_entry`, `audit_log` | writes from account-service; leaderboard upserts from the game servers |
| global-replica-eu / -na | `account_profile`, `friendship`, `leaderboard_entry` only (**no** `account_login`) | logical replication, publication `profile_pub` |
| `<realm>` primary (+ sync standby + async replica) | `character` (`CHECK gold >= 0`, `CHECK realm_id = '<realm>'`), `character_skill`, `guild`, `guild_member`, `world_entity`, `activity_log`, `chat_message`, `audit_log` | writes from its region's game server only |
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
| Unit | pure logic: JWT round trip and tamper, role ordering and gates, sign-up validation, email masking, lock ordering, topology parsing, XP → level | `#[cfg(test)]` in each crate | `cargo test --workspace` |
| Integration | real behaviour against the running stack: sign-up and login cases, cross-realm isolation, gold conservation over 200 concurrent trades, deadlock retry, 403s, 2PC rollback, failover | `crates/*/tests/*.rs`, `#[ignore]` | `cargo test --workspace -- --ignored` |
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
   - After `seed`, there are ≥ 2,000 accounts, ≥ 5,000 characters over 3 realms, ≥ 50,000 skill rows, ≥ 40 guilds, ≥ 400 world entities, ≥ 20,000 activity rows, ≥ 2,000 chat messages, 3 moderators and 2 admins.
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
7. **Access control:**
   - **Sign-up:** a new account can log in straight away and appears on both regional replicas within a few seconds. A duplicate email or nickname gets 409, invalid input gets 400, and `account_login` never leaves the global primary.
   - The login cases work: a good login, a bad password and a banned account. Each attempt is audited.
   - A tampered or expired JWT gets 401.
   - A player on a moderator endpoint gets 403, and a moderator on an admin endpoint gets 403.
   - Muted and banned accounts get 403 when posting to realm chat.
   - The role rule holds: a moderator acting on another moderator or an admin gets 403; an admin can mute a moderator; nobody can act on an admin or on themselves.
   - A kicked player's old token is rejected.
   - Every staff action writes an audit row.
   - Moderators only see masked emails.
8. **M2:** scenarios S1–S4 work end to end in the egui client, against the stack on the VMs. The video shows sign-up and login briefly.
9. **M4/M5:** every function in `crates/` and every script has an inputs/outputs comment, and clippy is clean. The README lists every library used and references any complete function adapted from elsewhere.
10. **Realm chat:** a message posted on Silverpine shows up in a second client on Silverpine within ~5 s and never on Ironhollow; chat works again after a Silverpine failover; a moderator sees the message from the async replica.
11. **Scalability:** stopping `game-server-na`, or shutting down the whole `woah-na` VM, doesn't affect EU play or login; NA comes back when it's started again, and its profile replica catches up.
12. **Docs:** the README has setup, demo logins, an architecture → containers map, a Part 1 traceability table (section → file/test), limitations and library references. `docs/demo_script.md` exists and fits in 10 minutes.

## Out of Scope (Deferred to V2)

- **Adding friends and joining or leaving guilds in the UI.** These are seeded and shown read-only; S2 already covers read + modify.
- **TLS, encryption at rest, daily backups and WAL archiving/PITR (§4.1).** Infrastructure only, adding no DB-design value to the demo. Listed under README limitations.
- **Automatic failover of the global primary (§3.4).** Only realm failover is automated; the global standby exists and can be promoted by hand.
- **Re-pointing the old async replica after a realm failover.** It stays on the old timeline until `reset_realm.sh` rebuilds it (a documented limitation).
- **A third region (Asia-Pacific in Fig 2), a second NA realm, more realms per region.** One VM per site stands in for a data centre; all three VMs share one physical host.
- **GDPR data export, PEGI and DDoS protection (Chapter 5).** Mentioned in the README only.
- **A 3D world, combat, inventory and premium features.** These were out of scope in Part 1 too. (A small 2D town is in scope since Decision 10.)
- **Cross-realm or region-wide chat, private messages.** Chat is per realm.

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
    - **Inspect** shows another player's name, guild and total level only (Part 1 §2.1: "limited info").
    - **Admin layer:** the database view inside the town is sent only to admins (Part 1 Table 1: "view database status").
    - **Unchanged:** a character belongs to one realm, as in Part 1 §3.3. Storing characters per region was considered and rejected because it conflicts with that section.
