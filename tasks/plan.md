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
