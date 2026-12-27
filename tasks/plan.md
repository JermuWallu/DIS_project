# Implementation Plan: WOAH Part 2 MVP (Rust + PostgreSQL + egui)

Source spec: SPEC.md

Spec sources: `Part-1/DIS_project_part1_FINAL.pdf` + Moodle "Instructions for Part 2" (both condensed in `SPEC.md`). Task checklist: `tasks/todo.md`.

## Context
Part 2 of CT80A0000 is a working prototype of the Part 1 design (`Part-1/DIS_project_part1_FINAL.pdf`).
- **Due Sun 27 Dec 2026, 23:55** (moved from 20 Dec). Submit a link to the code plus a video of up to 10 minutes.
- Grading puts more weight on the backend.
- Moodle requires:
  - separate databases with plenty of mock data
  - at least 2 Part 1 user scenarios that read *and* modify data
  - partitioning and replication that follow Part 1
  - documented functions (inputs and outputs)

**Your decisions:**
- **MVP scope** with **all 4 Part 1 screens**
- **Stack:** Rust + PostgreSQL, with an **egui desktop client** (matching Part 1's "desktop client")
- **Replication:** the **full Part 1 replication design**
- **Hosting (changed 2026-12-23, SPEC Decision 8):** the **R710 Proxmox host, LAN only**, on **3 Debian 13 VMs with Docker**, one per site: `woah-global`, `woah-eu`, `woah-na`. (Originally one LXC on the Ryzen host, which is now unavailable.)
- **Two game-server instances, one per region (EU, NA), on that one machine**, to demonstrate scalability. A **separate global account service** runs alongside them.
- **Realms:** EU has Silverpine and Ironhollow; NA has Stonebrook only (trimmed 2026-12-10; Redcliff dropped)
- **Bazzite VM stopped during the demo** to free RAM
- **rustup installed locally** for development

**Current state:**
- The Part 1 PDFs and mock-up PNGs are in `Part-1/`.
- `tasks/plan.md` and `tasks/todo.md` are uncommitted drafts of the *old* Python plan. They will be **rewritten in place** with this plan; it's the same work, re-planned.
- Docker 29.10 and Compose 5.8 are installed and the daemon is running, and you're in the `docker` group. This VS Code session predates the group change, so it gets "permission denied" on the socket. Restart VS Code (or log out and back in) to fix it.

**Original Proxmox host (192.168.1.111, now unavailable):** PVE 9.3, Ryzen 7 3700X (16 threads), 15 GiB RAM (~4 GiB free while Bazzite runs). The `local` storage has 51 GB free; `local-lvm` is 92% full.

## Architecture
```
            egui client (your PC, LAN)
             │ 1. login              │ 2. play / staff actions
             ▼                       ▼
     account-service        game-server-eu        game-server-na
     (global layer)         (Silverpine,          (Stonebrook)
             │               Ironhollow)                 │
             ▼                 │      │                  │
   global-primary ──sync──► global-standby
        │ logical pub "profile_pub" (account_profile, friendship, leaderboard_entry)
        ├──► global-replica-eu ◄─ read by game-server-eu
        └──► global-replica-na ◄─ read by game-server-na
   <realm>-primary ──sync──► <realm>-standby ; ──async──► <realm>-replica   (×3 realms)
```

**Postgres:** 13 PostgreSQL 17 containers, plus 3 Rust service containers, all in one Compose project.

- **Vertical split of Account (Part 1 Table 3):** `account_login` (email, password_hash) exists only on the global primary and its standby. Regional replicas get only the published profile tables, through **logical** replication.
- **Horizontal split by realm:** each realm DB has only its own `character`, `character_skill` (derived fragment), `guild`, `guild_member`, `world_entity`, `activity_log` and `chat_message`. A `CHECK` pins `realm_id` to that DB's realm.
- **Static data** (`region`, `realm`, `skill`, `entity_template`) is fully copied to every realm DB by the `patch_static` tool.
- **Replication (§3.4):**
  - every primary has a synchronous standby (`synchronous_standby_names`)
  - every realm has an asynchronous replica, which serves moderator reads
  - leaderboard push: each game server sums `total_xp` per account for its realms and upserts the result on the global primary, every `LEADERBOARD_INTERVAL` (default 60 s)
- **Failover:** a host script `docker stop`s a realm primary. The game server's health-check task then:
  1. calls `pg_promote()` on the standby
  2. clears `synchronous_standby_names` there, so commits don't hang
  3. swaps the pool

  Known limitation: the old async replica stays on the old timeline until `reset_realm.sh` rebuilds the cluster.
- **Concurrency (§4.3):** a gold trade runs `SELECT … FOR UPDATE` in `character_id` order with `lock_timeout` set. `demo_trades --ordered` gives no deadlocks; `--unordered` gives `40P01` deadlocks, which are caught and retried.
- **2PC (§4.3):** account deletion is coordinated by the account service. It runs `PREPARE TRANSACTION` on the global primary and on every realm primary holding the account's characters, then `COMMIT PREPARED`, or `ROLLBACK PREPARED` on all of them if any prepare fails. Every primary needs `max_prepared_transactions >= 10`.
- **Auth/RBAC (§4.2):**
  - **Login:** the account service checks the Argon2 password hash and issues an HS256 JWT containing `account_id`, `role` and `exp`.
  - **Token checks:** every service validates the JWT with a shared secret, using an axum extractor.
  - **Role gates:** player < moderator < admin, per Table 1.
  - **Audit log:** every staff action writes to `audit_log`.

## Repo layout (Cargo workspace at the repo root)
- `Cargo.toml` (workspace), `topology.toml` (regions → realms → DSNs, shared by every service)
- `crates/common`: topology loader, JWT sign/verify, `Role`, request/response DTOs (serde), error type
- `crates/account-service`: axum + sqlx. Endpoints:
  - `/register` (sign-up), `/login`, `/me`, `/regions` (topology for the client)
  - `/mod/accounts?nick=`, warn/mute/kick
  - `/admin/accounts/:id` (ban, role, DELETE with 2PC)
- `crates/game-server`: axum + sqlx, started with `--region eu|na`. Endpoints:
  - realm list and status; my characters; create character; train; trade; realm chat (post + poll)
  - friends and leaderboard (from the regional replica)
  - moderator character/activity reads (from the realm replica)
  - admin world-entity CRUD; `/admin/cluster` (`pg_stat_replication` and lag)

  Background tasks: leaderboard push, failover monitor.
- `crates/client`: eframe/egui with screens Login, RealmSelect, Moderator and Admin, styled after the mock-ups (dark theme, gold accents). HTTP runs through `reqwest` on a worker thread, with results sent to the UI over a channel. The client reads the account-service URL from a CLI flag or env var.
- `crates/tools`: binaries `patch_static`, `seed` (crates `fake` and `rand` with a fixed seed), `demo_trades`, `orphan_check`
- `docker/postgres/`: `primary.conf`, `init-global.sh`, `init-realm.sh`, `init-subscriber.sh`, `follower-entrypoint.sh` (`pg_basebackup -R` when the data dir is empty)
- `docker/rust.Dockerfile`: multi-stage build (`rust:1` → `debian:trixie-slim`), one image, with the service chosen by the command
- `sql/global.sql`, `sql/global_profile.sql`, `sql/realm.sql`
- `scripts/check_replication.sh`, `scripts/fail_realm.sh`, `scripts/reset_realm.sh`, `scripts/deploy.sh` (image built locally, copied with the compose files to the 3 VMs), `scripts/remote.sh`
- `docker-compose.yml`, `README.md`

**Library choices:**
- sqlx runtime queries (`query_as`, not the compile-time macros), so builds don't need a live database
- tokio, axum, `jsonwebtoken`, `argon2`, `tracing`
- **Mock accounts share one precomputed Argon2 hash** (the demo password is documented in the README), so seeding is fast

## Tasks (vertical slices; detail goes into `tasks/todo.md` when executing)
Every task's definition of done:
- every function has a doc comment with its inputs and outputs (`///`)
- `cargo clippy --workspace` is clean
- the stack comes up healthy
- integration tests pass with `cargo test --workspace -- --ignored`; those tests need the running stack

**Tasks:**
0. **You:**
   - restart VS Code (docker group)
   - `sudo pacman -S rustup && rustup default stable`
   - approve creating the LXC later (Task 11)
1. **One realm cluster** (Silverpine: primary + sync standby + async replica). Acceptance:
   - `check_replication.sh` shows the standby `sync` and the replica `async`
   - a commit blocks when the standby is stopped
   - writes to the followers fail
2. **Full topology:** global primary + sync standby + 2 logical regional replicas, and 3 realm clusters (YAML anchors). Acceptance:
   - all 13 DB containers are healthy
   - 2 active logical slots
   - no `account_login` on the regional replicas
3. **Schemas** for Part 1 Table 2. Acceptance:
   - unique email and nickname; `CHECK gold >= 0`; the `realm_id` pin; FKs inside each DB
   - each subscriber's schema exists before its subscription
4. **Workspace, `common` crate, `patch_static` and `seed`.** Acceptance:
   - counts: ≥ 2,000 accounts, ≥ 5,000 characters over 3 realms, ≥ 50,000 skill rows, ≥ 40 guilds, ≥ 400 entities, ≥ 20,000 activity rows, ≥ 2,000 chat messages, 3 moderators, 2 admins
   - Part 1 names are included: AriaStormvale (Aria, Bramblewick @ Silverpine), Kelvorn, Lunafae, Grimtusk, Nightquill, Ser Brannoc
   - the fragments are disjoint; static data is identical everywhere
   - the seed waits for `sync_state = sync` before writing

   **Checkpoint A, data layer:** review together.
5. **Sign-up + login slice (Fig 1):** account-service `/register` and `/login` + the client Login screen with a small sign-up form. Acceptance:
   - sign-up creates `account_login` + `account_profile` (role `player`) in one transaction; duplicate email or nickname → 409, invalid input → 400; the new account appears on both regional replicas and can log in
   - good login, bad password and banned account behave correctly
   - the login attempt is audited
   - a tampered JWT is rejected
6. **Realm select slice (Fig 2):** game-server-eu/na realm list, my characters, friends and leaderboard from the regional replica, and create character + 10 skills in one transaction. The service checks that the `account_id` exists in the global DB. The client screen labels which DB each panel came from. Acceptance:
   - a character created on Silverpine is not visible on Ironhollow
7. **Play slice:** train (XP, gold, `total_xp`), trade with ordered locks, leaderboard push job, `demo_trades` tool. Acceptance:
   - gold is conserved over 200 concurrent trades in both modes
   - `--unordered` shows at least 1 deadlock detected and retried
   - a trade that would make gold negative is rejected
   - the leaderboard updates on the replica

7b. **Realm chat slice** (SPEC Assumption 8): `chat_message` in each realm DB; `POST`/`GET /realms/:realm/chat`; chat panel on the realm screen polling every ~2 s. Acceptance:
   - a message posted on Silverpine reaches a second Silverpine client and never shows on Ironhollow
   - a body that is empty or over 200 characters → 400; posting as someone else's character → 403
   - chat works again after the Silverpine failover (checked in Task 10)

   **Checkpoint B, player end-to-end:** review together.
8. **Moderator slice (Fig 3):** nickname search, masked email, characters, activity and chat messages read from the realm **async replica**, and warn/mute/kick that writes the status and an audit row. Acceptance:
   - a muted account gets 403 when posting to realm chat
   - a player gets 403; a moderator acting on another moderator or an admin gets 403 (actor's role must be strictly higher)
   - kick rejects the target's tokens issued before `kicked_at`
   - the status change shows up on the regional replica
9. **Admin slice (Fig 4):** spawn/edit/delete world entities on a realm primary; ban and change role; warn/mute/kick moderators; account deletion with 2PC. Acceptance:
   - an admin can mute a moderator; nobody can act on an admin or on themselves
   - an injected prepare failure leaves every DB unchanged, with `pg_prepared_xacts` empty
10. **Cluster status and failover:** the admin panel shows each node's role, `sync_state` and lag; `fail_realm.sh silverpine` → automatic promotion → play continues within about 10 s. Acceptance:
    - the gold total is unchanged across the failover
    - realm chat works again after the failover
    - other realms and the other region are unaffected
    - it works twice in a row after `reset_realm.sh`

    **Checkpoint C, all four screens:** review together.
11. **Deploy to the R710** (approved 2026-12-23):
    - **Sites in code:** every node belongs to a site (global, eu, na); a process on one site reaches other sites by VM IP + published port; the account service tells the client each game server's host; one compose file per site, included by `docker-compose.yml` for development
    - **Create 3 VMs** (Debian 13 cloud image, cloud-init key + static IP): 201 `woah-global` 2c/2G/12G, 202 `woah-eu` 4c/3G/16G, 203 `woah-na` 2c/2G/12G on `local-lvm`; DB ports open only between the 3 VMs
    - **Deploy:** `deploy.sh` builds the image on the PC, copies it and the compose files, starts each site and seeds
    - **Run the client:** run the egui client on your PC against `woah-global`
    - **Scalability demo:** stop `game-server-na`, and shut down the whole `woah-na` VM, while EU keeps serving
12. **Docs and demo:**
    - `orphan_check` (§4.1)
    - README: setup, demo logins, architecture → containers, Part 1 traceability table, limitations (replica timeline after failover), library references and credit for any adapted code (Moodle: not plagiarised)
    - `docs/demo_script.md` for the video (you record it)

**Schedule:**

| Date | Work |
|---|---|
| Wed 9 Dec | Tasks 0–1 |
| Thu 10 Dec | Tasks 2–3 |
| Fri 11 Dec | Task 4 |
| Sat 12 Dec | Task 5 |
| Sun 13 Dec | Task 6 |
| Mon 14 Dec | Task 7 |
| Tue 15 Dec | Tasks 7b and 8 |
| Wed 16 Dec | Task 9 |
| Thu 17 Dec | Tasks 10–11 |
| Fri 18 Dec | Task 12 + rehearsal |
| Sat 19 Dec | You record the video (half-day buffer) |
| Sun 20 Dec | (old deadline) |
| Wed 23 – Sat 26 Dec | Task 11 on the R710 (3 VMs), Task 12, checkpoints, video |
| Sun 27 Dec | Submit |

**Cut order if late:** first egui polish, then the chat panel in the moderator console, then Ironhollow (down to 1 realm per region), then the async replicas outside Silverpine. Never cut Tasks 1, 2, 7 or 10.

## Risks
- **Slow Rust/egui development is the main schedule risk.** Mitigations:
  - keep the egui screens plain (tables and buttons)
  - use runtime sqlx queries
  - share the DTOs in `common`
- **Commits hang without a sync standby.** Mitigations:
  - the seed and the services wait for `sync`
  - promotion clears `synchronous_standby_names`
- **Cross-VM traffic:** replication and 2PC between VMs depend on the LAN; the dev stack still runs every site on one host, so the split is only exercised on the VMs.
- **The repo is private, but Moodle wants a link.** You decide before submitting: make it public, add the lecturer, or attach a zip. I won't change visibility.

## Verification
- **Local, each task:**
  - `docker compose up -d` → `scripts/check_replication.sh`
  - `cargo run -p tools --bin patch_static && cargo run -p tools --bin seed -- --reset`
  - `cargo test --workspace -- --ignored`
  - `cargo run -p client -- --account-url http://localhost:8080`, then click through the screen built in that task
- **End to end on Proxmox (Task 11):** the client on your PC is pointed at `woah-global` and runs:
  1. sign up a new account, then log in as AriaStormvale
  2. pick Silverpine, train and trade
  3. the leaderboard updates
  4. as a moderator, mute Kelvorn
  5. as an admin, spawn a boss
  6. `fail_realm.sh silverpine` → play continues
  7. stop `game-server-na` → the EU region still plays

  Every row of the Part 1 traceability table in the README is shown.

## Phase 5: The Town Is the Database (approved 2026-12-26)

Idea: `docs/ideas/town-is-the-database.md`. Progress is ticked in `tasks/todo.md`. Built before the recording and submission steps of Task 12.

### Context

The prototype works, but playing it means pressing buttons on a form. For the course submission you want a real game whose video *proves* that the distributed database works: a small 2D town in the style of the old Pokémon games, a crowd of players started by a script, and a layer only admins see, which shows every save reaching the databases.

**Key scene:** you ask a full town for money and 30 players trade with you at once. Then you kill the primary with everyone in town: sparks hang, the standby takes over, and the total gold is unchanged.

**Deadline:** Sun 27 Dec 23:55, including the video. The version on `main` and on the VMs is complete and stays untouched until the new one is proven.

**Unchanged:** the whole Part 1 design. Characters stay on their own realm, with the same partitioning, replication, failover, roles and 13 database servers.

**Out of scope:** region databases, moving characters between realms, world entities on the map, fighting, items, more maps, sound, key settings screen.

### How it works

**World rules**
- The world is a grid of tiles with x and y. Some tiles can't be entered; on some you can do an action, such as training a skill. Players don't block each other.
- WASD moves you. On an action tile a prompt appears; its default key is **E**. E starts training, and you gain XP every 2 seconds until you walk away or press E again.
- The server refuses a move onto a blocked tile, and checks that you stand on the right tile before allowing an action.

**Tick system**
```
client ──inputs──► queue ──► tick (every 200 ms, one loop per realm) ──update──► every client in the realm
                               │  1. take the queued inputs in order
                               │  2. move players, check tiles, start or stop training
                               │  3. hand database work to a background job
                               └◄─ 4. job results come back as input to a later tick
```
- **The server decides everything.** Clients send only inputs: walk, stop, interact, chat, trade. Never a position or an XP amount.
- **The tick never waits for a database.** XP, gold and chat show only after the realm primary has committed them. During a failover people keep walking, and training carries on when the standby takes over.
- The rules are a plain Rust struct without network or database, so they can be tested tick by tick.

**Connection:** one WebSocket per player at `/realms/{realm}/world`. The first message carries the token and character. A newer connection with the same character replaces the older. The account is re-checked every 5 s, so kicks and bans end open sessions. New: axum's `ws` feature and the crate `tungstenite` (you approved this).

**Positions** live in memory and are saved to `character.pos_x/pos_y` every 10 s and on leaving.

**Look:** the map is text in `crates/common`, shared by server and client, about 40×28 tiles with a town square and one training tile for each of the 10 skills. Sprites are drawn in code, so there are no image files and no Nintendo artwork.

**Admin layer** (admins only, as in Part 1 Table 1; a key shows or hides it)
- Three labelled crystals in the square: primary, standby, replica. Their state comes from the code behind `/admin/cluster` (`realm_group` in `failover.rs`).
- Each save sends a gold spark to the primary and standby when it is confirmed, and a blue one to the replica when `pg_stat_replication` shows it arrived. The animation is slowed down; the events are real.
- A save that can't finish hangs in the air. After a failover the sparks go to the new primary only, and the replica turns grey, because it really is out of date until `reset_realm.sh`.
- Your own actions also show text, such as `+150 XP · primary + standby · 14 ms`.
- The server sends this data only to admin connections.

### Tasks

Work happens on a branch `world-2d`. Each task is one commit, test first, with clippy, fmt, `check_docs.sh` and the full suite passing.

```
13 server world ─► 14 walk ─┬► 15 train ────┐
                            ├► 16 chat ─────┼► 18 crowd ─► [E] ─► 19 VMs + load test ─► 20 crystals ─► 21 sparks
                            └► 17 trade ────┘                          └───────────────► 22 docs ─► [F] ─► record
```

#### Task 13: Tick loop and map on the server (M)
- holding a direction moves one tile per tick, never faster; a blocked tile is refused; two players can share a tile
- over a real WebSocket, two players on Silverpine get each other's moves and a player on Ironhollow gets none
- a bad token or someone else's character is refused
- **Verify:** unit tests for the map (closed border, every training tile reachable) and tick rules; `game-server/tests/tick_world.rs`
- **Files:** `common/src/map.rs`, `common/src/world_msg.rs`, `game-server/src/tick.rs`, `game-server/src/socket.rs`, `sql/realm.sql`
- **Depends on:** none

#### Task 14: Walk around in the client (M)
- *Enter World* opens the town; walking is smooth, the camera follows, and you turn towards a blocked tile without moving
- other players have name tags and move smoothly
- a lost connection reconnects; your position survives leaving, and a server restart (at most 10 s old)
- **Verify:** two clients side by side; test for saved positions. **You try the walking here.**
- **Files:** client `world_view.rs`, `net.rs`, `screens/play.rs`, `app.rs`
- **Depends on:** 13

#### Task 15: Train on tiles (M)
- a training tile shows "E  Train Mining"; E starts it, XP comes every 2 s, walking or E stops it
- the server refuses to train on any other tile; the old HTTP train endpoint is removed so the check can't be bypassed
- XP, gold and level match the database; training resumes after a Silverpine failover
- **Verify:** tick-rule tests; existing training and failover tests moved to the world connection with the same checks
- **Files:** `tick.rs`, `game-server/src/play.rs` (reuses the training transaction), `world_view.rs`, tests
- **Depends on:** 14

#### Task 16: Chat in the world (S)
- messages go through the tick loop and show beside the map and as speech bubbles; WASD and E don't act while typing
- length, ownership and mute rules still hold
- **Verify:** existing chat tests, adapted to the world connection
- **Files:** `chat.rs`, `tick.rs`, client `play.rs`, `world_view.rs`
- **Depends on:** 14

#### Task 17: Click a player to inspect or trade (M)
- clicking a player offers *Inspect* (name, guild and total level only: Part 1 lets players see "limited info") and *Trade*
- Trade goes through the tick loop and uses the existing ordered-lock transaction with retry; both see their new gold right after the commit
- a side panel shows your own gold, level and skills
- **Verify:** test that inspect returns nothing else; existing trade tests; manual trade between two clients
- **Files:** `tick.rs`, `realms.rs`, `common/src/api.rs`, client `play.rs`
- **Depends on:** 14

#### Task 18: The crowd (M)
- `scripts/crowd.sh silverpine --count 30` logs in seeded players over the normal API and WebSocket, with no database access; they wander and train until it is stopped
- when a player writes "give me money", every one of them trades 10–100 gold to that player
- total gold is the same before and after, with 30 trades landing on one character at once
- **Verify:** integration test with 30 players and one request; tick time stays under 200 ms
- **Files:** `tools/src/bin/crowd.rs`, `scripts/crowd.sh`, test
- **Depends on:** 15, 16, 17

#### Checkpoint E: the game
- full suite passes, including failover
- you play it locally with the crowd and tell me what to change

#### Task 19: On the VMs, with a load test (S)
- I ask you before touching VMs 201–203: the databases there are rebuilt and re-seeded, because the table layout changes
- with the crowd running on `woah-global`, 30 players train and pay you smoothly; I report tick time, trade time and memory
- if it isn't smooth, find the number of players that is, before building anything else
- **Depends on:** E

#### Task 20: Crystals for admins (M)
- an admin sees three labelled crystals that follow the real state: healthy, down, promoted, out of date; a key toggles them
- a player's or moderator's connection never receives this data
- **Verify:** test on the messages each role gets; the failover test checks the states
- **Files:** `failover.rs`, `tick.rs`, `world_msg.rs`, client `world_view.rs`
- **Depends on:** 19

#### Task 21: Sparks and numbers (M)
- every save in the town shows as a spark; saves in progress hang; failed ones fade in red
- your own actions show the databases that confirmed them and the measured time
- stopping only the standby makes sparks hang, and they land when it is back
- **Verify:** test for the order of save events, including a failover; manual check with the crowd
- **Files:** `tick.rs`, `play.rs`, `world_msg.rs`, client `world_view.rs`
- **Depends on:** 20. **First thing to cut.**

#### Task 22: Docs and final deploy (M)
- SPEC (world rules, WebSockets, `tungstenite`), README and `docs/demo_script.md` match the new game; the demo stays under 10 minutes
- the final version runs on the VMs; NA-off, Silverpine failover and account deletion re-checked there
- I ask you before merging to `main` and before pushing
- **Depends on:** 19, and 20–21 if done in time

#### Checkpoint F: ready to record
- one timed rehearsal on the VMs, then Task 12 (video) and Checkpoint D (submit)

### Schedule

- **Today (Sat 26 Dec):** Tasks 13–18, Checkpoint E, and Task 19 if you are around to approve it.
- **Sunday until 12:00:** your fixes, Tasks 20 and 21. Nothing new is started after that.
- **Cut-off, Sunday 14:00:** Task 22 done and running well on the VMs. If the crowd works but the crystals don't, submit without crystals. If the town itself doesn't work, redeploy `main` and record the current version.

### Risks

| Risk | Impact | What I do |
|---|---|---|
| Not finished in time | High | Built so you can stop after 18, 20 or 21; `main` can always be redeployed |
| 30 players are too much for synchronous commits on the R710 | High | Load test in Task 19, before the crystals; fewer players or slower training if needed |
| Movement feels slow, since the server confirms each step | Medium | You try it at Task 14; if needed, the client starts the step at once and corrects it if refused |
| Viewers don't understand the crystals | Medium | Name labels, and one sentence in the demo notes |
| Existing train, trade and chat tests used HTTP | Medium | Same checks through the world connection; none are dropped or loosened |
| I can't judge how the game feels | Medium | I check pictures from a headless gamescope session if that works, never your desktop; you play at 14 and E |

### Verification

- Per task: the tests listed. At the checkpoints: the full suite in parallel parts, failover test last.
- End to end, locally and then on the VMs: start the crowd → walk → blocked tile → train → chat → inspect → "give me money" → show the admin layer as Rowan → kill the Silverpine primary → training continues, total gold unchanged → NA off while Europe plays → delete account → `orphan_check` reports 0.

## Phase 6: People and Monsters in the Town (approved 2026-12-27)

### Context

The world editor changes rows nobody can see: 450 mock entities in made-up zones. Part 1 promises more. Its Table 1 lets admins "spawn, edit and delete world entities", and the Figure 4 mock-up has coordinates and a map preview. This phase puts entities on the real town map: players walk around them and talk to NPCs, and admins place and edit them on a map.

**Deadline:** today, Sun 27 Dec, 23:55, including the video. Work happens on a new branch, `world-entities`, on top of `mod-console`. If this phase isn't finished in time, `mod-console` is complete and can be submitted without it.

**Out of scope:** editing tiles, combat, moving NPCs, looting chests or resources, custom texts per NPC.

### What it will do

| Kind | In the town | Interaction |
|---|---|---|
| **NPC** | person with a name tag | press **E** facing them: a speech bubble over the NPC, and the same line in *your* chat panel. Nobody else sees it and it isn't stored |
| **Monster** | sprite with name, level and health bar | none yet. The bar is always full, because nothing can hurt them |
| **Resource, object** | sprite | none |

All of them block the way. Players still walk through each other.

**NPC roles** decide what an NPC says:
- **Greeter** (default): "Hello, Aria! I'm Elder Maren. Welcome to Silverpine."
- **Towner:** random lines such as "Fish is dear again this week."
- **Soldier:** random lines such as "Move along. Nothing to see at the gate."

**Admin editor:** the whole town on one map. Click a free tile to place something, click an entity to select it, drag it to move it. Beside the map you change its name, an NPC's role or a monster's level, or delete it. Players in the town see it within a second.

### Choices I made, please check

1. **Zones go away.** Coordinates replace them; both are in the Figure 4 mock-up. The SPEC will say that each realm's town is one zone.
2. **The 450 old entities are deleted and replaced by about 25 per realm.** They have no coordinates, and 150 would fill the town. The success criterion "≥ 400 world entities" becomes "≥ 60, all on free tiles".
   - **Still within Moodle's requirement** ("a good amount of (mock-up) data, not just couple of entities"): all databases together go from about 119,600 rows to 119,300 (−0.3 %). The 400 was our own number.
   - About 40 per realm (120 in total) would also fit, in a busier town. Tell me if you prefer that.
3. **Talking uses E while facing the NPC**, as in Pokémon, not a mouse click. While you train, E still stops training first.
4. **An admin can block a path** with entities. The server only refuses tiles that are blocked, taken, a training tile or the spawn.

### How it works

- **Storage:** `world_entity` in each realm database gets `pos_x`, `pos_y`, `name` (empty = the template's name) and `npc_role`, and loses `zone`. The database itself enforces a known role and **one entity per tile**, so two admins can't use the same tile at once. Writes go to the realm primary with an audit row, as today, so they survive a failover.
- **Live updates:** one task per realm reads the entities after every edit and every 5 s, and hands the full list to the tick loop. This is the pattern of `watch_databases` in `game-server/src/socket.rs`. While no database answers, the town keeps the last list.
- **Blocking:** `Map` in `common/src/map.rs` learns about obstacles, so `Map::walkable` covers them everywhere at once: walking, entering, and the crowd's route finding.
- **Texts and roles** are static data in `common/src/static_data.rs`, next to the entity templates. The server picks the line.
- **Pictures** are drawn in code, as now. NPCs reuse the character sprites; the 5 monsters, 3 resources and 2 objects get new ones.

### Tasks

One commit each, test first, with clippy, fmt, `check_docs.sh` and the full suite passing.

```
26 place in the database ─► 27 in the town ─┬► 28 talk to NPCs ─┐
                                            └► 29 map editor ───┴► [G] ─► 30 docs, then VMs if you agree
```

#### Task 26: Entities have a place, a name and a role (M, many small edits)
- an admin creates, moves, renames and deletes an entity over the API, and changes an NPC's role or a level; each change is audited
- refused with a reason: a blocked, training or spawn tile, an occupied tile (409), an unknown role, a role on something that isn't an NPC; moderators and players get 403
- `patch_static` upgrades an existing database and can be repeated; the seed places about 25 entities per realm and every training tile stays reachable
- the current editor keeps working, with x and y instead of the zone, until Task 29 replaces it
- **Verify:** `game-server/tests/admin.rs`, `tools/tests/seed.rs`, a unit test for the seed's places, `scripts/test_schema.sh`
- **Files:** `sql/realm.sql`, `common/src/static_data.rs`, `common/src/api.rs`, `game-server/src/world.rs`, `tools/src/mockgen.rs`, `bin/seed.rs`, `bin/patch_static.rs`, client `screens/admin.rs`
- **Depends on:** none

#### Task 27: They stand in the town and block the way (M)
- everybody in the realm sees the entities; other realms don't; an edit shows within a second
- walking into one only turns you; you start at the spawn if your saved tile is taken now
- monsters show name, level and health bar; NPCs show their name
- the crowd walks around them, and an entity placed before a failover is still there after it
- **Verify:** tick-rule tests, `game-server/tests/tick_world.rs`, one check in `failover.rs`, crowd test; off-screen pictures of the client
- **Files:** `common/src/map.rs`, `common/src/world_msg.rs`, `game-server/src/tick.rs`, `socket.rs`, `tools/src/crowd.rs`, client `world_view.rs`, `sprites.rs`
- **Depends on:** 26

#### Task 28: Talk to NPCs (S)
- facing an NPC shows "E  Talk to Elder Maren"; E shows the bubble and the line in your own chat panel
- a second player next to you gets nothing, and `chat_message` has no new row
- greeters use your name; towners and soldiers say different lines from their own list
- **Verify:** tick-rule tests; one test with two connected players; client test for the chat panel
- **Files:** `tick.rs`, `socket.rs`, `world_msg.rs`, client `world_view.rs`, `screens/play.rs`
- **Depends on:** 27

#### Task 29: The map editor (M)
- the World editor shows the selected realm's town with its entities; the database status stays below it
- place, select, drag, edit and delete work, and a refused change puts things back and says why
- the form shows only what fits: role for NPCs, level for monsters
- **Verify:** headless UI tests (`client/src/ui_test.rs`): click a free tile, drag an entity, change a role; then try it in the off-screen client with a player in the same town
- **Files:** client `screens/admin.rs`, `world_view.rs` (its ground drawing becomes shared)
- **Depends on:** 27

#### Checkpoint G
- full suite passes, including failover
- you try it on this PC: place a soldier, talk to him as Aria, rename him, delete him

#### Task 30: Docs, then the VMs (S)
- SPEC (S4, Decision 10, new success criterion), README and `docs/demo_script.md` match; the demo stays under 10 minutes
- I ask you before merging to `main`, before pushing, and before updating the VMs
- on the VMs, only with your yes: `scripts/deploy.sh --seed`, which **resets all data there** and puts the new entities in
- **Depends on:** 28, 29

### Schedule

About an hour of my work, test runs included.

- **On approval:** I save this plan as Phase 6 in `tasks/plan.md` and `tasks/todo.md` (existing open items stay), then build Tasks 26–29 without stopping in between.
- **Cut-off 15:00:** what isn't done by then is left out. After Task 28 the town is complete and the old-style editor still works, so Task 29 is the first to cut.
- **After that:** your rehearsal, the recording and Moodle.

### Risks

| Risk | Impact | What I do |
|---|---|---|
| It eats the time for the video | High | separate branch, cut-off at 15:00, and a submittable version already exists |
| Entities block the crowd or a training tile | Medium | the crowd gets the same obstacles; a test checks that the seeded places leave every training tile reachable |
| New columns on the VMs go wrong | Medium | the upgrade is tried on this PC's databases first; `--seed` rebuilds the data anyway |
| Existing tests walk near the spawn | Low | the seed keeps the middle of the square free |
| Two entity edits at the same moment | Low | the database allows only one entity per tile, tested with two at once |

### Verification

- **Per task:** the tests above. **At Checkpoint G:** the full suite in parallel parts, failover last.
- **End to end on this PC:** start the crowd → place a Forest Wolf and a Soldier as Rowan → see both appear for Aria → walk into the wolf → talk to the soldier twice → move and rename him → kill Silverpine's primary → both still stand there → delete them.

## Phase 7: The Full Disk, Positions over UDP, then the Final Video (approved 2026-12-27)

### Context

The feedback on Part 1 says that the data between servers and clients "needs to be minimized through good networking design". The README and the demo describe the situation now, but the weak point is still there: 5 times a second, every player gets a list of all players of the realm, with names, as text over a reliable connection. Measured with 31 players: 13.0 kB/s to each and about 400 kB/s from the server. Only about a quarter of it was new.

This phase fixes that in the game, updates both chapters with new measurements, and ends with the final video on the three VMs. Before that comes the full disk of this PC: 96 % used, 3.4 GB free. Updating the VMs needs an image build, and one has already failed for lack of space.

**Your decisions**
- The disk first.
- The game runs on ticks, and the docs must say so clearly. **Positions go over UDP:** a packet may get lost, because the next one tells the new coordinates. **Everything that must arrive stays on TCP,** on the WebSocket that exists: key presses, trades, XP, names and chat.
- Send only changes, names once, and only what is near. The last one is a server setting, unlimited for admins by default, and has low priority: the world consists of zones, and the town is the only one so far.
- **UDP must be in,** and the video waits for it. The video shows the town with 30 % of the packets lost, a trade that is still exact, and the traffic before and after.
- I may go all the way without stopping, including updating and testing on the VMs. Your name goes on the title slide.

**Out of scope,** kept as future plans (see below): more zones, everything except the chat over UDP, and showing your own steps before the server confirms them.

### Why the disk fills up

I looked into it while planning, without changing anything:

| What | Size | Cause |
|---|---|---|
| Leftovers of this project's image builds | about 1 GB per build; 6 of those and 30 small ones are there now | Docker's current builder (`docker-buildx`) isn't installed, so Docker falls back to the old one. That keeps every build step as an unnamed image, and one step holds the whole compile folder. `deploy.sh` never cleans up |
| Snapshots of the system | can't be measured without root | two are made at every package update and up to 50 are kept. Docker's files are part of them, so an image that is deleted still takes space while an older snapshot has it |
| Package cache | 11 GB | nothing cleans it: up to 12 versions of the same package |
| The three VMs | 4 old images each, 0.4 GB | every deployment leaves the previous image. Not urgent: 24–29 % used |

Not a problem: `target/` with 40 GB is on the other disk, which has 214 GB free.

### What changes in the game

Every 200 ms is one **tick**: the server takes the inputs, moves everybody at most one tile, and sends each player one small packet.

| | Today | After this phase |
|---|---|---|
| **How** | everything over one WebSocket (TCP) | positions over UDP, the rest over the WebSocket |
| **What** | all players in every update | only those who moved, turned, or started or stopped training |
| **Names** | in every update | once: all on entering, then only who comes and who leaves |
| **Where** | the whole town | the largest view a window shows plus a margin, configurable for each role |
| **Format** | text, about 84 bytes per player | binary, about 7 bytes per player |

**Expected at 31 players:** from 13.0 to about 0.4 kB/s for each player, before "only near". This is calculated from today's measurements; the README gets measured numbers.

**Why binary:** the demo wouldn't be slower with text, but the packets would be too big. A UDP packet should stay under 1,200 bytes, and the full list on entering has 1,219 bytes as text with 31 players. In binary it has 222, and 170 players fit into one packet.

| Per player and second, with IP and UDP headers | 11 players | 31 players | 61 players |
|---|---|---|---|
| changes only, names once, as text | 0.74 kB | 1.70 kB | 2.66 kB |
| the same in binary | 0.23 kB | 0.41 kB | 0.58 kB |

Compressing the binary packets on top would make them bigger (60 bytes instead of 54), so the plan leaves that out.

#### What travels where

| UDP, may get lost | TCP (WebSocket), always arrives |
|---|---|
| positions, directions, who is training | entering, names, what stands in the town |
| "I have tick 1234" from the client | key presses, trades, XP and gold, lookups, chat, NPC lines, news for admins |

**Why:** after a lost packet, TCP holds back everything newer until the old one has been sent again, so the town would stand still and then jump. With UDP the next tick simply replaces it. A trade or "key released" must not get lost, and TCP already takes care of that. The docs will give these reasons.

#### How a lost packet heals

- A packet always holds **absolute coordinates**, never "one step left". So a newer packet replaces a lost one, and one that arrives late is ignored.
- One case needs care: somebody takes a last step and stands still, and exactly that packet is lost. No newer one would correct it. So the client reports the last tick it has, and the server sends **everything that has changed since that tick**, until it is confirmed.

#### Choices I made, please check

1. **If UDP doesn't get through,** for example because of a firewall, the same packets go over the WebSocket after 2 seconds, and back to UDP when it works again.
2. **The sight setting** is made for each role on the game server, like its other settings: `SIGHT_PLAYER=1`, `SIGHT_MODERATOR=1`, `SIGHT_ADMIN=all`. The number, at least 1, is how many tiles beyond the largest view are sent, so no value can make people vanish inside the window. `all` means the whole town. It is read when the server starts.
3. **A clicked player who walks out of sight:** the popup hides, and is back when they return. Today it follows them outside the window.
4. **Very tall windows zoom in a little,** so that a client never shows more than the server sends. Normal windows look the same.
5. **Losing packets on purpose is a setting of the client,** not of the server: `client --udp-loss 30`, and the same for `traffic`. It throws away 30 % of what it receives and sends. Everybody else is unaffected, nothing has to be restarted, and two clients can be compared side by side. While it is on, the side panel counts the received and the lost packets.
6. **Client and server must be updated together.** An old client would see an empty town.

### How it works

- **Packets** (new `common/src/packet.rs`): encoded by hand, no new library. From the server: tick, then per player id, x, y and one byte for direction and skill, then the ids of those who are gone. From the client: a random key and its last tick. A packet stays under 1,200 bytes, so it isn't split on the way; one that would be larger goes over the WebSocket.
- **Rules** (`game-server/src/tick.rs`): for each player the world remembers what they know and since which tick it is different. The confirmed tick arrives as an input. This stays free of I/O, so loss can be tested without a network.
- **UDP on the server** (new `game-server/src/udp.rs`): one socket on the same port number as the service (8081 and 8082). The welcome message contains the port and a random key; a packet with that key tells the server where the player is. Without a valid key nothing is answered.
- **UDP on the client** (`common/src/world_client.rs`): in the existing connection thread, whose interface stays, so the client, `crowd`, `traffic` and the tests all get it at once. A small packet every second keeps the way through routers open.
- **What is near:** one function in `common/src/map.rs` for the server, and one constant for the largest view, used by the client's zoom. The setting joins `Options` in `game-server/src/state.rs`, beside `LEADERBOARD_INTERVAL`; a value that makes no sense is reported in the log and the default is used.
- **Admins unlimited** also keeps their view of the databases complete: every save is a spark that starts at the player (SPEC Decision 10).
- **Client screens** (`world_view.rs`, `screens/play.rs`): keep names separately, add, move and remove players, start empty after a reconnect. A player whose name hasn't arrived yet has no name tag for that moment.
- **Containers:** `compose.eu.yml` and `compose.na.yml` publish the port for UDP too. The firewall on the VMs only covers the database ports and needs no change.
- **Measuring:** players get different amounts now, so the game server counts the bytes it sends, UDP and WebSocket apart, and writes them into its log line every minute.

### Tasks

One commit each, test first, on the branch `network-traffic`. clippy, fmt and `check_docs.sh` pass before each commit.

```
33 disk ─► 34 small packets ─► 35 UDP ─► 36 only near ─► 37 measure + docs ─► [H] ─► 38 merge, push, VMs ─► 39 final video ─► [D] you
```

#### Task 33: The full disk: clean up, and stop it from filling again (S)
- [ ] **Smaller builds:** in `docker/rust.Dockerfile`, compiling, copying the programs and deleting the compile folder become one step. A leftover is then about 50 MB instead of 1 GB, with the old and the new builder
- [ ] **Cleaning up after itself:** the image and its steps get a label, and `deploy.sh` deletes unnamed images with that label after each deployment, here and on the VMs. It also deletes the packed image it copied
- [ ] **Cleaned now:** the 36 leftovers here and the 12 on the VMs. I check each one's build history first, so only images of this project go. Nothing with a name and none of your other projects is touched
- [ ] **Steps for you,** because they need your password. I send them as a short list with what each one does:
  - install `docker-buildx`
  - delete old package versions (2.7 GB if the last two are kept) and let a timer do it from now on
  - show the snapshots, then delete the old ones and keep fewer
  - later, when nothing depends on Docker running: move Docker's files out of the snapshots
- **Verify:** two builds in a row with a changed source file; compare free space and leftovers before and after; the containers still start
- **Files:** `docker/rust.Dockerfile`, `scripts/deploy.sh`, the note in the README's build section
- **Depends on:** none. The other tasks don't wait for your steps as long as 5 GB are free after my part

#### Task 34: Small packets: only changes since the confirmed tick, names once (M)
Still over the WebSocket, so that the rules are proven before the transport changes.
- [ ] a newcomer gets all names and all players at once; after that only who changed, came or left. A second window and a reconnect get the full picture again
- [ ] standing still costs nothing once the last change is confirmed
- [ ] 1,000 random ticks with 30 % of all packets lost, late or doubled: afterwards every client's picture equals the server's
- [ ] damaged or foreign packets are refused without a crash
- **Verify:** unit tests for packets and tick rules; client tests for adding, moving and removing; `game-server/tests/tick_world.rs`, `chat.rs`, `play.rs`; `tools/tests/crowd.rs`
- **Files:** `common/src/packet.rs`, `world_msg.rs`, `world_client.rs`, `game-server/src/tick.rs`, `socket.rs`, client `world_view.rs`, `screens/play.rs`; small follow-ups in `crowd.rs`, `traffic.rs` and the test helpers
- **Depends on:** none (33 comes first because you asked for it)

#### Task 35: The positions travel over UDP (M)
- [ ] after entering, positions arrive over UDP, and the WebSocket carries only what must arrive
- [ ] a wrong key gets no answer and changes nothing; a packet can't move or impersonate anybody
- [ ] with UDP blocked, the town works over the WebSocket within about 2 seconds
- [ ] with 30 % loss on real sockets, everybody ends up where the server has them, and trades are exact
- [ ] `--udp-loss` for the client and `traffic`; the side panel shows what was lost, and shows nothing without the setting
- [ ] it works through Docker's published port, with 30 crowd players and a tick every 200 ms
- **Verify:** tests with real sockets: normal, wrong key, blocked, and a relay that drops 30 %; crowd test; the kernel's packet counters beside `traffic`
- **Files:** `game-server/src/udp.rs`, `socket.rs`, `lib.rs`, `common/src/world_client.rs`, `world_msg.rs`, client `main.rs`, `screens/play.rs`, `tools/src/bin/traffic.rs`, `compose.eu.yml`, `compose.na.yml`
- **Depends on:** 34

#### Task 36: Only what is near, configurable (M, low priority)
- [ ] players see each other when one walks into the other's area, and are removed when they walk out of it
- [ ] for every tile and many window sizes, everything the camera can show lies inside the area
- [ ] `SIGHT_PLAYER`, `SIGHT_MODERATOR` and `SIGHT_ADMIN` take a number of tiles or `all`; by default players and moderators get 1 and admins `all`
- [ ] trades, chat, names and the number of players work across the whole town with every setting
- **Verify:** tick-rule tests for each setting; a test for reading the settings, also wrong ones; a test that compares camera and area; one test with two connected players at opposite ends of the town
- **Files:** `common/src/map.rs`, `game-server/src/state.rs`, `tick.rs`, `socket.rs`, `compose.base.yml`, client `world_view.rs`
- **Depends on:** 34

#### Task 37: Measure again, and update the docs (S)
- [ ] the game server logs the bytes it sends; its total and `traffic` fit together
- [ ] README: the chapter starts with **the tick system**, then what travels over UDP and what over TCP and why, how a loss heals, before and after for 1, 11, 31 and 61 players, what still isn't solved (in a crowded place traffic still grows with the square of the players; the packets carry a key but aren't encrypted, like the rest of the prototype), and the next steps with the future plans
- [ ] the sight settings and the UDP ports in the README; SPEC Tech Stack, Decisions 10 and 12, success criteria, and the future plans under *Out of Scope (Deferred)*; `docs/demo_script.md` sections 4 and 5; `tasks/todo.md`
- **Verify:** the same measurement as today, 60 s for each size
- **Depends on:** 35, 36

#### Checkpoint H: ready for the VMs
- [ ] `scripts/test_all.sh` passes, including failover (it resets the data on this PC)
- [ ] checked with two real clients off-screen: walking in and out of each other's view, trade, chat, popup, sparks for the admin

#### Task 38: Merge, push, update the VMs and test there (S)
- [ ] merge `network-traffic` into `main` and push to GitHub
- [ ] `scripts/deploy.sh --seed`: **deletes all data on VMs 201–203** and creates it again
- [ ] tested there: replication, UDP over the network, `traffic` with 30 players, tick rhythm, crash and rebuild of Silverpine (never done there with this version), North America off and on, account deletion, no orphans
- **Depends on:** H

#### Task 39: The final video (M)
- [ ] slides: your name on the title; the network slides with the tick, UDP and TCP, before and after
- [ ] a new scene: Demo Hero's client loses 30 % of its packets, a normal client is shown beside it, people walk to the same places in both, and a trade arrives exactly once
- [ ] all sections recorded on the VMs with fresh data, including the Silverpine crash and VM 203 off and on
- [ ] every part checked in pictures; under 10 minutes
- [ ] you get the finished video
- [ ] afterwards: VM data reset once more, crowd stopped, all three VMs running and healthy, no leftovers on the disks
- **Depends on:** 38

#### Checkpoint D: yours
- [ ] give the lecturer access to the private repository, submit on Moodle

### Schedule

About 2 h 15 min of my time, test runs, deployment and recording included.

- **If something turns out harder than expected,** Task 36 is dropped first.
- **UDP is not dropped.** If it takes longer, I keep working on it and tell you, and the video waits.

### Future plans

**More zones.** As in Pokémon, you walk from one zone into the next: from the town to a forest, and from there to another town or a dungeon.

- Each zone has a map, entities and players of its own. You hear only about your own zone, and within it only about what is near. So a big world costs a player no more than one zone does.
- Today there is one zone, the town, and nothing in this phase stands in the way of more: entering another zone is like entering the town, with a full picture at the start.

**Everything in the town over UDP, except the chat.** Not part of this phase. It is written down so that it can be picked up later:

- **What moves:** key presses, trades, XP and gold, lookups, names, what stands in the town, NPC lines and the news for admins leave the WebSocket. Only the chat stays on TCP: it isn't part of the ticks, and a short delay doesn't matter there.
- **What it needs:** every message that must arrive gets a number and is sent again until the other side confirms it. A number seen before is ignored, so no trade happens twice. Long messages are cut into pieces under 1,200 bytes. This is one module without I/O, tested with a simulated line that loses 30 %.
- **Entering** becomes one HTTP request that returns the UDP port, a key and the character. The same key opens the chat connection.
- **What gets harder:** noticing a crashed client takes about 5 seconds, a broken chat connection has to catch up on missed lines, and without UDP nobody can enter.
- **What it brings:** a lost packet can no longer delay XP, trades or key presses either.
- **Size:** about one hour of my work on top of this phase. Task 34 and 35 stay as they are and are its base.

Task 37 puts both into the SPEC (*Out of Scope, deferred*) and as next steps into the README chapter.

### What your approval covers

Merging into `main`, one push to GitHub (plus one for fixes found on the VMs), opening UDP ports 8081 and 8082 of the game servers on the VMs, resetting all data there, crashing and rebuilding Silverpine there, shutting down and starting VM 203, and deleting the leftover build images of this project on this PC and on the VMs. Everything that needs your password on this PC stays with you. Nobody should use the VMs until I report back. Nothing else on the Proxmox host is touched, and the repository stays private.

I add this plan as Phase 7 to `tasks/plan.md` and `tasks/todo.md`. The open items there stay as they are.

### Risks

| Risk | Impact | What I do |
|---|---|---|
| A lost packet leaves a ghost in the town | High | the server repeats until the client confirms; tested with 30 % loss, first in the rules, then with real sockets |
| UDP behaves differently through Docker or on the VMs | Medium | tested through Docker on this PC first, then on the VMs before recording; the WebSocket takes over by itself |
| It takes longer than planned | Medium | Task 36 can be left out. Until the final video is done, the trial and the current branch exist |
| Tests relied on the constant updates | Medium | the shared connection code gives the tests the same events; the full suite runs before the VMs |
| The recorder uses a copy of the client | Medium | the copy is made again from the final version, and tried on this PC before the VMs |
| Cleaning frees less than expected, because snapshots still hold the files | Medium | the big leftovers are from 26 and 27 December, after the last package update, so no snapshot should have them; free space is checked before each build |

### Verification

- **Per task:** the tests above. **Checkpoint H:** the full suite.
- **End to end on this PC:** 30 players → two clients at opposite ends of the town → walk towards each other, trade, chat → `traffic` → block UDP and play on → restart the game server and see everybody come back → crash and rebuild Silverpine with the admin watching.
- **On the VMs:** the list in Task 38, then the recording itself, which uses every feature once more.

## Phase 8: Friends and Guilds (approved 2026-12-27)

### Context

Friends and guilds exist only as seeded data today: the realm selection lists friends without an online status, and the popup of a player shows a guild name. Nobody can add a friend or found, join or leave a guild. The SPEC lists both as deferred, and the README names them as a limitation.

After this phase, players make friends and guilds by meeting in the town. Friends belong to the **account** and live in the **global** database. Guilds belong to the **character** and live in the **realm** database, as in Part 1.

**What you asked for**
- You can only add somebody by clicking their character in the town. There is no search.
- The other player gets a popup and accepts or denies. After a denial, the same player can't ask again for 5 minutes.
- The friends tab shows who is online, and the realm and character if they are in a town.
- Guilds work the same way, for characters: a leader founds and names one and invites; those who accept become normal members.
- The leader can promote members to an extra rank, which may invite people and kick normal members.

**Your decisions from the interview**
- The features are a bonus for the demo: you show them if they are ready, and the recording doesn't depend on them.
- When all tests pass, I merge, push, update the VMs and test there without asking again.
- A leader can't just leave: they hand the guild over first, or disband it.
- An ignored popup disappears after 60 seconds, without the 5 minutes.
- The guild tab shows who is in the town now, and nothing about the person's other characters.

**Filled in by me, please check**
1. **The extra rank is called Warden:** they guard the gate and decide who comes in and who goes. It replaces the placeholder `officer` in the database.
2. **If a leader's account is deleted,** the longest-serving Warden takes over, or else the longest-serving member. A guild without members is deleted.
3. **Friends can be removed again,** by either of the two.
4. **The crowd's players say yes to both,** so you can show the features without a second client.
5. **Until the VMs are updated, you can record there as before.** I build in a second folder on a branch of its own, so `cargo run -p client` in this folder keeps matching the VMs. I tell you before I start with the VMs, and again when they are free.

### How it works

#### Asking and answering (friends and guilds alike)

```
A clicks B in the town ─► "Add friend" or "Invite to guild"
      │  game server: are both here? already friends? denied less than 5 minutes ago?
      ▼
request saved in the database ─► popup for B: Accept / Deny (disappears after 60 s)
      ├─ Accept ─► request deleted and friendship or membership saved, in one transaction
      └─ Deny ───► time of the denial saved; asking again is refused for 5 minutes
```

- Requests are rows in the database, not in the server's memory. So the 5 minutes also hold after a restart, and for friends on every realm and region.
- The messages use the WebSocket that exists, because they must arrive. The popup doesn't stop B from walking.
- An ignored popup counts as no answer: A may ask again after the 60 seconds. If B also asks A meanwhile, that counts as accepting.
- The popup shows A's character, and the guild's name for an invitation. Friends learn each other's nickname only after accepting.
- For guilds, the 5 minutes count for the whole guild, so a second Warden can't ask instead.

#### Who is online

- New table `presence` in the global database: account, region, realm, character, last sign of life. It is copied to both regions like the friends list.
- Each game server writes only the rows of its own region, like the leaderboard push does: at once when somebody enters or leaves a town, and every 20 seconds for all of them in one statement.
- **Online** means signed in. In the menus, the client asks for its friends every 10 seconds, and that is the sign of life. In a town, the connection is.
- After leaving, a player is offline within about 20 seconds. If a whole region goes down, its players turn offline after 60 seconds, because nobody renews their rows.
- Only friends get to see this.

#### What each rank may do

| | Leader | Warden | Member |
|---|---|---|---|
| invite | ✓ | ✓ | |
| kick normal members | ✓ | ✓ | |
| kick Wardens | ✓ | | |
| promote and demote | ✓ | | |
| hand over, disband | ✓ | | |
| leave | after handing over | ✓ | ✓ |

- The database guarantees at most one guild per character (already there) and at most one leader per guild (new).
- Every change locks the guild first. So a promotion and a kick at the same moment can't contradict each other.
- A guild name has 3 to 32 letters, digits, spaces, `'` or `-`, and is unique in its realm.

#### What you see

- The panel beside the town gets three tabs above the chat: **Skills**, **Friends**, **Guild**.
- **Friends:** nickname, online or offline, realm and character, and a button to remove a friend. The card on the realm selection shows the same.
- **Guild:** without one, a field to found one. With one, the members with rank and who is in the town now, and the buttons your rank allows.
- **Popup of a player:** "Add friend" and "Invite to guild" beside the trade. A button that isn't possible is grey and says why.

**Out of scope:** guild chat, renaming a guild, searching for guilds, blocking players, sparks for guild changes in the admin's database view.

### Technical notes

- **Database:** `friend_request` and `presence` in `sql/global.sql`; only `presence` joins the publication `profile_pub` and `sql/global_profile.sql`. `guild_invite`, the new rank and the leader index in `sql/realm.sql`.
- **Existing databases:** `SCHEMA_PATCHES` in `crates/tools/src/bin/patch_static.rs` only covers realms today. It also gets the global database and the two regional copies, including the refresh of their subscriptions. `deploy.sh` already runs this tool, so no data is lost on an update.
- **Town:** new inputs and effects in `tick.rs`, checked like `Trade` ("that player has left"). The database work runs as jobs like `run_trade`, in new modules `friends.rs` and `guild.rs`, because `socket.rs` already has 895 lines.
- **Who is in the town:** `WorldHandle` gets a list of the characters and accounts present. `presence` and the guild's member list both use it.
- **Managing** (list, found, promote, kick, leave, hand over, disband, remove a friend) goes over HTTP like creating a character. `Event::Done` tells the players concerned, so their tabs reload.
- **Deleted leaders:** `crates/account-service/src/delete.rs` chooses the new leader inside the two-phase commit, so it happens on all databases or on none.
- **Reused:** `push_leaderboard` as the pattern for `presence`, `trade_once` for locking, `nicknames()`, the name check from `create_character`, `PlayerCard`, `Task`, `theme`.

### Tasks

One commit each, test first, on the branch `friends-and-guilds`. clippy, fmt and `check_docs.sh` pass before each commit.

```
40 add a friend ─► 41 friends tab, online ─► [I] ─► 42 found, invite, join ─► 43 ranks, leaving ─► 44 docs ─► [J] ─► 45 merge, push, VMs
```

#### Task 40: Add a friend in the town (M)
- [ ] clicking a player and "Add friend" opens the popup there; accepting makes both friends, in both directions, in one transaction
- [ ] after a denial, asking again is refused for 5 minutes, also after a server restart and on another realm; the one who denied may ask at any time
- [ ] refused with a reason: yourself, your own other characters, somebody who is a friend already or has left, an answer to a request that doesn't exist or is too old
- [ ] if the global database is down, the player gets a message and the town goes on
- **Verify:** tick-rule tests; `game-server/tests/friends.rs` with two connected players, including two answers at the same moment; client tests for the button and the popup
- **Files:** `sql/global.sql`, `patch_static.rs`, `common/src/world_msg.rs`, `game-server/src/{tick,socket,friends}.rs`, client `screens/play.rs` and a new file for the popup; one line in `crowd.rs`
- **Depends on:** none

#### Task 41: The friends tab with online status (M)
- [ ] the tab and the realm selection show online or offline, and realm and character for friends in a town, also when the friend plays in the other region
- [ ] entering and leaving a town shows within 15 seconds; closing the client within 30
- [ ] when a region goes down, its players are offline after about a minute
- [ ] removing a friend removes them for both
- [ ] existing databases get the new table without losing data, and running the update twice changes nothing
- **Verify:** `game-server/tests/presence.rs` across both regions; an update test that starts from the old tables; `test_schema.sh` and `test_topology.sh` with the new tables
- **Files:** `sql/global.sql`, `sql/global_profile.sql`, `docker/postgres/init-global.sh`, `patch_static.rs`, `common/src/api.rs`, `game-server/src/{presence,social}.rs`, client friends panel, `realm_select.rs`, `seed.rs`
- **Depends on:** 40

#### Checkpoint I: friends work
- [ ] two real clients off-screen on this PC: ask, deny, wait, ask again, accept, see each other's status in both regions

#### Task 42: Found a guild, invite, join (M)
- [ ] a character without a guild founds one and is its leader; a name that is taken or not allowed is refused
- [ ] leader and Wardens invite from the popup of a player; accepting makes the character a normal member, and both sides see it at once
- [ ] denial, 5 minutes and expiry as for friends, for the whole guild
- [ ] two guilds accepted at the same moment: exactly one counts
- [ ] seeded and existing officers are Wardens
- **Verify:** `game-server/tests/guild.rs`; client tests for the tab; `test_schema.sh` for the new rules in the database
- **Files:** `sql/realm.sql`, `patch_static.rs`, `mockgen.rs`, `common/src/{api,world_msg}.rs`, `game-server/src/{guild,tick,socket,lib}.rs`, client guild tab; one line in `crowd.rs`
- **Depends on:** 40

#### Task 43: Wardens, kicking, leaving, and leaders who are gone (M)
- [ ] every cell of the table above is tested, the empty ones as refusals
- [ ] whoever is kicked, promoted or demoted is told at once if they are in the town
- [ ] promoting, kicking and handing over at the same moment never leave a guild with no leader or with two
- [ ] deleting a leader's account passes the guild on; if the deletion is aborted, nothing has changed
- **Verify:** `game-server/tests/guild.rs`; `account-service/tests/admin.rs` for the deletion, including the abort
- **Files:** `game-server/src/guild.rs`, `lib.rs`, `account-service/src/delete.rs`, client guild tab
- **Depends on:** 42

#### Task 44: Docs (S)
- [ ] SPEC: tables, assumption 3, success criteria, a new decision, and the deferred entry removed
- [ ] README: what a click on a player offers, the two tabs, the traceability to Part 1, and the limitation removed
- [ ] `docs/demo_script.md`: an optional section of about 40 seconds that can be skipped, and what to shorten for it, so that the total stays under 10 minutes
- **Depends on:** 41, 43

#### Checkpoint J: ready
- [ ] `scripts/test_all.sh` passes, including failover (it resets the data on this PC)
- [ ] a guild founded before a crash of Silverpine is still there after the failover and after the rebuild
- [ ] checked with real clients off-screen, with pictures of the tabs and popups
- [ ] the traffic per player in the town hasn't grown

#### Task 45: Merge, push, update the VMs and test there (S)
- [ ] merge into `main` and push, together with the commit from Phase 7 that is still only on this PC
- [ ] a message to you, then `scripts/deploy.sh` without a reset: the data there must survive the update
- [ ] tested there: friends across Europe and North America, status with North America switched off, a guild, and deleting a leader's account
- [ ] afterwards: `scripts/deploy.sh --seed` for fresh data, all three VMs healthy, and a message that they are free. This folder is on the new version then, so client and servers match
- **Depends on:** J

**Time:** about one hour of my time up to Checkpoint J, and about 15 minutes for the VMs. Phase 7 was of a similar size and took 1 h 10 min including the VMs.

### What your approval covers

- **On this PC:** a second folder with the branch, local commits, and changing and resetting the local databases.
- **After Checkpoint J:** merging into `main`, one push to GitHub (plus one for fixes found on the VMs), updating the three VMs, **deleting all data there and creating it again**, and shutting down and starting VM 203.
- Nothing else on the Proxmox host is touched.

If a test fails and I can't fix it, I stop before the merge and tell you. The VMs then keep the version they have.

I add this plan as Phase 8 to `tasks/plan.md` and `tasks/todo.md`. The open items there stay as they are.

### Risks

| Risk | Impact | What I do |
|---|---|---|
| The new table doesn't reach the regional copies of databases that exist | High | tested on databases with the old tables first; `check_replication.sh` afterwards |
| The status costs too many writes in the global database | Medium | one statement per region every 20 s, not one per player; measured with the crowd |
| A guild ends up without a leader | Medium | the guild is locked for every change, the database allows one leader only, tests with simultaneous changes |
| The panel gets too full in small windows | Low | tabs share the space of the skills; the chat keeps its minimum height; checked in pictures |
| It takes longer than planned | Low | the version on the VMs stays usable until Task 45; friends (40, 41) are complete without guilds |
| Something works here but not on the VMs | Medium | I deploy the previous version again; it ignores the new tables |

### Verification

- **Per task:** the tests above, each seen failing first.
- **End to end on this PC:** two clients and the crowd: add a friend, deny and try again, accept → one goes to Stonebrook, the other sees it → found a guild, invite, promote to Warden, let the Warden invite and kick → delete the leader's account and see the Warden take over → `orphan_check` finds nothing.
- **Full suite:** `scripts/test_all.sh` at Checkpoint J.

## Phase 9: Backups, Global Failover and Encryption (approved 2026-12-27)

Source spec: `SPEC.md`

### Context

Three things from Part 1 are designed but not built. The README lists them as limitations, and the demo notes mention them in the closing section.

| Part 1 | Today | After this phase |
|---|---|---|
| §4.1: every database is backed up daily and can be restored | nothing | daily encrypted backups; admins manage and restore those of the realms |
| §3.4: if the global primary fails, its standby takes over | somebody has to promote the standby by hand, and nobody can log in until then | happens by itself within seconds, like for a realm |
| §4.1: all connections between clients, game servers and databases use TLS | everything is readable on the network, also passwords and login tokens | HTTPS, secure WebSockets, and TLS to and between all databases |

**Your decisions**
- **Order:** backups first, then the global failover, then encryption. After each part, I update the VMs and tell you when they are free, so you can record what is ready.
- **Backups:** daily, set on the server. The 3 newest daily ones are kept. Those an admin makes by hand don't count and stay until somebody deletes them.
- **Restoring a realm:** players are warned first. After a delay everybody is sent back to the realm selection, and only when all are out does the restore begin. The realm is marked as *restoring* there, and they enter again when it is open. Admins can't undo a restore; the console warns them before it.
- **Global database:** it is backed up daily too, but restored only with a script.
- **Global failover:** the same design as for the realms.
- **Encryption:** HTTPS and secure WebSockets, plus the database connections and the backup files.
- **UDP stays unencrypted:** it carries only positions, which anybody with a free account can see. Part 1 says "all connections", so the README names this as a deviation with that reason.
- **Go-ahead:** when the tests of a part pass, I merge, push, update the VMs and test there without asking again.

**Filled in by me, please check**
1. **Two things don't go back in time.** The realm's audit log stays complete and records the restore. Characters whose account was deleted since the backup don't come back; if a guild loses its leader this way, it gets a new one, as with an account deletion.
2. **The certificates are our own.** Without a domain, no public authority signs them. A script creates a small authority once, and the client trusts only that one. Setting up the project takes one more command.
3. **The client refuses unencrypted servers,** except on the same computer. So nobody sends a password in the clear by mistake.

**Out of scope,** stays in the README as limitations: restoring to any moment in time (it would need a continuous archive of all changes), encrypted disks under the databases, backups stored at another site, and a quorum for failover decisions.

### How it works

#### Backups

- **Taking one:** the region's game server runs `pg_dump` on the realm's async replica, as Part 1 plans it ("the extra replica serves backups"). It first waits until the replica has everything that was saved before the click. If the replica is out of date, it uses the primary.
- **The file** is encrypted (AES-256) before it is written, and carries the realm, the time and who made it. A damaged file, or one of another realm, is refused.
- **Restoring** happens in one transaction, so a realm is either restored completely or unchanged. The standby and the replica follow by normal replication, so nothing has to be rebuilt.

| Step | What players see |
|---|---|
| 1. **Warning,** 10 seconds (a setting of the server) | a countdown over the town and a line in the chat: "Silverpine will be restored from a backup in 10 s. What you do now won't be kept." Nobody new can enter |
| 2. **Everybody out.** The realm closes, and saves that are still under way are finished or refused | they are back at the realm selection, with the reason |
| 3. **Restore,** only once nobody is left in the town. The data is replaced, and characters without an account are removed | the realm is marked as *restoring* |
| 4. **Open again** | the mark disappears by itself; they enter again, and stand where they stood at the time of the backup |

- If something fails, the realm opens again with its old data, and the console says why.
- **When everything is lost:** the scripts `reset_realm.sh` and `reset_global.sh` can also build a new cluster from a backup file.
- **In the console:** a card *Backups* under the world editor's map, for the chosen realm: time, daily or by hand, size, number of characters, and the buttons *Back up now*, *Restore* and *Delete*. Before a restore it says how old the backup is and asks again.

#### Global failover

```
global-primary fails ─► account service notices after 2 checks ─► promotes global-standby ─► logins work again
                                                                        │
     game servers see that the standby accepts writes ◄─────────────────┘
        └─► friends, online status and leaderboard go there, and the regional copies follow it
```

- **One decides:** the account service promotes, as a game server does for its realms. The game servers never promote; they only follow.
- **During the seconds without a global database,** people play on, because the game servers check accounts in their region's copy.
- **The regional copies need more than the realms do.** Their position in the stream of changes is stored on the global primary and would be lost with it. PostgreSQL 17 can keep it on the standby as well (*failover slots*), so the copies go on without a gap.
- **An old primary that comes back is ignored,** as for the realms: whoever was promoted has the newest data.
- `scripts/fail_global.sh` simulates the crash. `scripts/reset_global.sh` rebuilds the cluster and keeps the data. The game servers then switch back by themselves and fill the regional copies again; friends and leaderboard are empty for a second or two.

#### Encryption

- `scripts/make_certs.sh` creates the authority and one certificate for each site, with the names and addresses of its services. The files are in `certs/`, which git ignores. A VM gets only its own certificate, and the authority's key never leaves this PC.
- The services speak HTTPS and secure WebSockets on the ports they have now. The client, `crowd` and `traffic` check the certificate and the server's address.
- All 13 databases accept only encrypted connections over the network. This covers the services, the standbys and replicas, and the regional copies between the VMs. Each side that connects checks the certificate.
- The key for UDP packets travels over the secure WebSocket.

### Technical notes

- **New libraries:** `ring` for encrypting the backups; for part 3 `rustls`, which uses it too, `axum-server`, and the TLS features of `reqwest`, `tungstenite` and `sqlx`. The image gets `postgresql-client-17`.
- **Closing a realm** has three states: *warning*, *closed* and *open*. During the warning, playing goes on, but nobody new gets in. Once closed, `AppState::realm()` refuses all requests; the world loop sends everybody away, forgets old positions and reports when the town is empty and no save is under way. The restore waits for that report. The message that ends the session tells the client to go to the realm selection, which reads its list again until the realm is open.
- **Restoring safely:** the tables are locked first, then the list of existing accounts is read from the global database, and only then the data is replaced. So an account deletion at the same moment either finishes before or is refused.
- **One failover for all:** the failover code moves from `game-server/src/failover.rs` and `state.rs` into a new `common/src/cluster.rs`. `RealmHandle` and the global database both use it, with a switch for "may promote".
- **Global pool:** `st.global` in both services becomes such a cluster. The account deletion (`delete.rs`) finds the writable global node with `open_writable`, as it does for realms today. The account service must also be able to start while the promoted standby is in charge; today it would wait for a synchronous standby forever.
- **Failover slots:** `failover = true` on the subscriptions, `sync_replication_slots` on the standby, `synchronized_standby_slots` on the primary. The last one must be cleared at the promotion, like `synchronous_standby_names`, or the regional copies would wait forever.
- **Existing databases:** connection rules and settings are brought up to date at every start of a database container, and the subscriptions by `patch_static`. No data is lost on an update.
- **Database keys:** PostgreSQL refuses a key that others can read, so the containers copy it and set its owner before they start.
- **Reused:** `reset_realm.sh` with its protection against losing the only copy, `delete_characters` for guilds without a leader, `open_writable`, `ClusterGroup` for the status, `Task`, `theme`, and the confirmation from the account deletion.

### Tasks

One commit each, test first, on a branch for each part, in a second folder, so this one always matches the version on the VMs. clippy, fmt and `check_docs.sh` pass before each commit.

```
Part 1  46 daily backups ─► 47 console ─► 48 restore ─► 49 global backups, total loss ─► [K] ─► 50 VMs
Part 2  51 shared failover ─► 52 global failover ─► 53 rebuild ─► [L] ─► 54 VMs
Part 3  55 HTTPS ─► 56 TLS databases ─► [M] ─► 57 VMs
```

### Part 1: Backups

#### Task 46: Daily encrypted backups (M)
- [ ] each realm is backed up once a day, also when the server was off at that time; the interval is a setting
- [ ] the 3 newest daily ones are kept, and those made by hand are never deleted by themselves; a failed backup deletes nothing and leaves no half file
- [ ] a backup holds everything that was saved before it started, also while 30 players train and trade
- [ ] the file can't be read without the key; a damaged one, or one of another realm, is refused
- **Verify:** unit tests for the file and for which backups are kept; `game-server/tests/backup.rs` compares a backup with the database
- **Files:** `common/src/backup.rs`, `game-server/src/backup.rs`, `docker/rust.Dockerfile`, `compose.*.yml`
- **Depends on:** none

#### Task 47: Admins manage the backups (S)
- [ ] the console lists the backups of a realm; admins make one now and delete one; both are in the audit log
- [ ] others get 403
- **Verify:** endpoint tests; client tests for the card
- **Files:** `game-server/src/backup.rs`, `lib.rs`, client `screens/admin.rs` and a new `backups.rs`
- **Depends on:** 46

#### Task 48: Restore a realm (M)
- [ ] the four steps of the table above, in that order: the warning reaches everybody in the town, and the restore never starts while somebody is still in it or a save is under way
- [ ] the other realms play on
- [ ] afterwards characters, gold, skills, guilds, chat and entities are exactly those of the backup
- [ ] nothing saved before the restore appears after it, also with 30 players who trade until they are sent out
- [ ] deleted accounts don't come back, and every guild has a leader
- [ ] it also works while the realm runs on its promoted standby; a failure leaves the old data and opens the realm
- **Verify:** `game-server/tests/backup.rs` with a crowd in the town; client tests for the countdown and the way back to the realm selection
- **Files:** `game-server/src/{backup,state,socket,tick,realms}.rs`, `common/src/world_msg.rs`, client `app.rs`, `play.rs`, `realm_select.rs`, `backups.rs`
- **Depends on:** 47

#### Task 49: Global backups, and a realm from nothing (S)
- [ ] the account service backs up the global database daily, with the same rules
- [ ] `scripts/reset_realm.sh <realm> <backup>` builds a realm from a backup, also when all three of its databases are gone
- **Verify:** delete Ironhollow's databases on this PC and get them back; `test_reset_realm.sh`
- **Files:** `account-service/src/main.rs`, `tools/src/bin/backup.rs`, `scripts/reset_realm.sh`
- **Depends on:** 46

#### Checkpoint K: backups
- [ ] `scripts/test_all.sh` passes (it resets the data on this PC)
- [ ] real clients off-screen: back up, change gold and a guild, restore; players see the warning, land at the realm selection and enter again
- [ ] docs: SPEC, README (backups, traceability, limitations), and an optional part in the demo notes

#### Task 50: Merge, push, VMs: backups (S)
- [ ] as described under *Each update of the VMs*
- [ ] tested there: back up and restore Silverpine while North America plays on
- **Depends on:** K

### Part 2: Global failover

#### Task 51: One failover for realms and the global database (S)
- [ ] the code is shared, and nothing changes for the realms
- **Verify:** the existing failover and standby tests, unchanged
- **Files:** `common/src/cluster.rs`, `game-server/src/failover.rs`, `state.rs`
- **Depends on:** none

#### Task 52: The global standby takes over (M)
- [ ] after a crash of the global primary, logging in, signing up, friend requests and staff actions work again within about 10 seconds, and people in the towns notice nothing
- [ ] whatever was committed right before the crash is there, also in both regional copies; changes after it reach them too
- [ ] accounts can be deleted while the standby is in charge, and an unfinished deletion is still resolved
- [ ] the account service can restart in that state, and an old primary that comes back is ignored
- [ ] the cluster status in the console shows it
- **Verify:** `account-service/tests/failover.rs` against the running stack, with both regions
- **Files:** `account-service/src/{lib,main,delete}.rs`, `game-server/src/{state,failover,friends,presence,leaderboard}.rs`, `docker/postgres/*.sh`, `patch_static.rs`, `scripts/fail_global.sh`
- **Depends on:** 51

#### Task 53: Rebuild the global cluster (M)
- [ ] `reset_global.sh` brings primary and standby back with all data; sign-ups are refused meanwhile, so none is lost
- [ ] the services and both regional copies switch back by themselves, and the copies are complete
- [ ] the whole cycle works a second time; if a step fails, the data is still in the kept file
- [ ] `reset_global.sh <backup>` builds it from a backup. Characters whose account is missing after that are removed with `orphan_check --delete`; without that option it only shows them, as today
- **Verify:** the failover test runs two cycles; `test_reset_realm.sh` also covers the global cluster
- **Files:** `scripts/reset_global.sh`, the part shared with `reset_realm.sh`, `game-server/src/failover.rs`, `tools/src/orphans.rs`
- **Depends on:** 49, 52

#### Checkpoint L: the global database survives a crash
- [ ] `scripts/test_all.sh` passes
- [ ] real clients off-screen: kill the global primary while somebody plays and somebody else logs in; rebuild it; kill it again
- [ ] docs: SPEC, README, and an optional part in the demo notes

#### Task 54: Merge, push, VMs: global failover (S)
- [ ] as described under *Each update of the VMs*
- [ ] tested there: the crash and the rebuild, with friends across both regions, and North America off and on
- **Depends on:** L

### Part 3: Encryption

#### Task 55: HTTPS and secure WebSockets (M)
- [ ] login, play, chat, trade, consoles, `crowd` and `traffic` work over TLS; the plain ports are gone
- [ ] a client refuses a certificate of another authority, one for another address, and a server without TLS that isn't on the same computer
- [ ] with 30 players a tick stays at 200 ms, and a key press shows as quickly as before
- [ ] without certificates, `docker compose up` stops with a message that names the script
- **Verify:** tests with a real certificate, a foreign one and a wrong address; the crowd test; recorded traffic contains neither password nor token
- **Files:** `scripts/make_certs.sh`, `common/src/tls.rs`, `world_client.rs`, both `main.rs`, client `api.rs` and `main.rs`, `tools`, `compose.*.yml`, `scripts/install_launcher.sh`
- **Depends on:** none

#### Task 56: TLS for all databases (M)
- [ ] every database refuses an unencrypted connection over the network, also from the other VMs
- [ ] services, tools, tests, standbys, replicas and regional copies connect encrypted and check the certificate, also after a failover and a rebuild
- [ ] databases that exist keep their data; standbys and replicas are not cloned again
- **Verify:** new `scripts/test_tls.sh` (what PostgreSQL itself reports for each connection, and a refused plain one); `test_infra.sh`; both failover tests
- **Files:** `docker/postgres/*.sh`, `compose.*.yml`, `common/src/topology.rs`, `Cargo.toml`, `patch_static.rs`
- **Depends on:** 53, 55

#### Checkpoint M: encrypted
- [ ] `scripts/test_all.sh` passes; the traffic per player is measured again
- [ ] real clients off-screen: sign up, log in, play, chat, trade, moderate, restore
- [ ] docs: SPEC, README (one more command to start, what is encrypted and what isn't), the new addresses in the demo notes, and a closing section that no longer says these three things are missing

#### Task 57: Merge, push, VMs: encryption (S)
- [ ] as described under *Each update of the VMs*
- [ ] tested there: encrypted connections between all three VMs, one crash of a realm and one of the global database
- **Depends on:** M

### Each update of the VMs

1. Merge into `main` and push. The first push also carries the commit from Phase 8 that is still only on this PC.
2. **Before I touch the VMs,** I check that no client is open and nobody plays there, and I tell you. If somebody does, I wait.
3. A dump of the four primaries, then `scripts/deploy.sh` without a reset: the data there must survive the update.
4. The tests of that part, on the VMs.
5. Fresh data, with one new daily backup of each realm so the list in the console isn't empty. All three VMs healthy, and a message that they are free.

**Time:** per part about 30 to 35 minutes of my time, and about 15 for the VMs. Phase 8 with 6 tasks took 45 minutes and 12 for the VMs.

### What your approval covers

- **On this PC:** a second folder with the branches, local commits, the new libraries, and changing, resetting and deleting the local databases.
- **After each checkpoint:** merging into `main`, one push to GitHub (plus one for fixes found on the VMs), updating the three VMs, crashing and rebuilding their databases, **deleting all data there and creating it again**, and shutting down and starting VM 203.
- Nothing else on the Proxmox host is touched. No key or certificate goes to GitHub.

If a test fails and I can't fix it, I stop before that merge and tell you. The VMs then keep the version of the last finished part.

I add this plan as Phase 9 to `tasks/plan.md` and `tasks/todo.md`. The open items there stay as they are.

### Risks

| Risk | Impact | What I do |
|---|---|---|
| Something is saved into a realm while it is being restored | High | players are warned, then everybody is sent out, and the restore waits until the town is empty and the last save is done. The tables are locked as well, against anything else that writes. Tested with 30 players who trade to the last moment |
| The regional copies lose changes when the global primary fails | High | tested with changes right before the crash, in both regions; without the failover slots I'd fill the copies again completely, which costs a few seconds |
| A wrong certificate locks everybody out, also me on the VMs | High | tested with the addresses of the VMs on this PC first; the previous version can be deployed again |
| Backups made by hand fill the disk | Low | about 3 MB each; the card shows the size, and a backup that doesn't fit fails with a message |
| TLS makes the town slower | Medium | measured in Task 55, before the databases follow |
| It takes longer than planned | Medium | every part is complete by itself, and the VMs always have the last finished one |

### Verification

- **Per task:** the tests above, each seen failing first. **Full suite** at every checkpoint.
- **End to end on this PC, after part 3:** make certificates → start everything → play with 30 players → back up Silverpine, spend gold, found a guild, delete an account, restore, and find exactly the old state without that account → kill the global primary, log in, make a friend across regions, rebuild → delete Ironhollow's databases and get them back from a backup → `orphan_check` finds nothing.
