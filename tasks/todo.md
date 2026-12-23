# Task list: WOAH Part 2 MVP

Spec: `SPEC.md`. See `tasks/plan.md` for the architecture, decisions and schedule. **Deadline: Sun 27 Dec 2026, 23:55** (moved from 20 Dec).

**Definition of done (every task):**
- every function has a `///` doc comment stating its inputs and outputs
- `cargo clippy --workspace` is clean
- `docker compose up -d` comes up healthy
- `cargo test --workspace -- --ignored` passes (these tests need the running stack)

## Phase 0: Prerequisites (you)
- [x] Install rustup and the stable toolchain (cargo 1.100.1)
- [x] Install Docker and enable the daemon; add yourself to the `docker` group
- [x] **Restart VS Code** (or log out and back in) so this session gets the `docker` group

## Phase 1: Data layer
- [x] **Task 1: Silverpine cluster** (primary + sync standby + async replica). Test: `scripts/test_replication.sh`
  - [x] `scripts/check_replication.sh` shows the standby as `sync` and the replica as `async`
  - [x] a commit on the primary blocks while the standby is stopped, and completes when it's back
  - [x] writes on the followers are rejected
- [x] **Task 2: Full topology**. Test: `scripts/test_topology.sh`
  - [x] global primary + sync standby + `global-replica-eu`/`-na` (logical, `profile_pub`)
  - [x] realm clusters for Ironhollow (EU) and Stonebrook (NA)
  - [x] all 13 DB containers healthy; 2 active logical slots; no `account_login` on the regional replicas
- [x] **Task 3: Schemas** (`sql/global.sql`, `sql/global_profile.sql`, `sql/realm.sql`). Test: `scripts/test_schema.sh`; all infra: `scripts/test_infra.sh`
  - [x] every Part 1 Table 2 entity is in the DB that Table 3 assigns it to, and only there; plus `chat_message` in each realm DB (SPEC Assumption 8)
  - [x] unique email and nickname; `CHECK gold >= 0`; `realm_id` pinned per realm DB; FKs inside each DB
  - [x] each subscriber's schema is applied before its subscription
- [x] **Task 4: Workspace + `common` + `patch_static` + `seed`**. Tests: `cargo test --workspace`, `cargo test -p tools --test seed -- --ignored`; docs: `scripts/check_docs.sh`
  - [x] counts: ≥ 2,000 accounts, ≥ 5,000 characters, ≥ 50,000 skill rows, ≥ 40 guilds, ≥ 400 entities, ≥ 20,000 activity rows, ≥ 2,000 chat messages, 3 moderators, 2 admins
  - [x] Part 1 names: AriaStormvale (Aria, Bramblewick @ Silverpine), Kelvorn, Lunafae, Grimtusk, Nightquill, Ser Brannoc
  - [x] fragments are disjoint; static data is identical in every realm DB; `total_xp` = sum of skill XP
  - [x] the seed waits for `sync_state = sync`; `--reset` makes it re-runnable
- [ ] **Checkpoint A:** review the data layer together (skipped in `/build auto`; summarised at the end)

## Phase 2: Player slices
- [x] **Task 5: Sign-up + login (Fig 1).** account-service `/register` + `/login`; client Login screen with a sign-up form. Tests: `cargo test -p account-service -p client -- --ignored`
  - [x] sign-up: one transaction, role `player`, audited; duplicate → 409, invalid → 400; new account on both regional replicas and able to log in
  - [x] good login / bad password / banned account; login attempt audited; tampered JWT rejected
- [x] **Task 6: Region/realm select (Fig 2).** game servers for EU and NA. Tests: `cargo test -p game-server --test realms -- --ignored`; services run in Compose (`docker/rust.Dockerfile`)
  - [x] realms + my characters (realm primary); friends + leaderboard (regional replica); DB labels in the UI
  - [x] create character + 10 skills in one transaction; `account_id` checked against the global DB
  - [x] a character on Silverpine is not visible on Ironhollow
- [x] **Task 7: Play.** train, trade, leaderboard push, `demo_trades`
  - [x] gold conserved over 200 concurrent trades; `--unordered` shows ≥ 1 deadlock retried, `--ordered` shows 0
  - [x] a trade that would make gold negative is rejected; the leaderboard updates on the replica
- [x] **Task 7b: Realm chat.** `chat_message` per realm DB; post + poll endpoints; chat panel on the in-world screen (needs a character to speak as); muted → 403
  - [x] a Silverpine message reaches a second Silverpine client within ~5 s and never shows on Ironhollow
  - [x] empty or over-200-character body → 400; someone else's character → 403
- [ ] **Checkpoint B:** player flow end-to-end, reviewed together (skipped in `/build auto`; summarised at the end)

## Phase 3: Staff slices
- [x] **Task 8: Moderator console (Fig 3)** Tests: `cargo test -p account-service --test moderation -- --ignored`, `cargo test -p game-server --test moderation -- --ignored`
  - [x] search; masked email; characters, activity and chat read from the realm async replica
  - [x] a muted account gets 403 when posting to chat
  - [x] warn/mute/kick → status + audit row; a player gets 403; moderator → moderator/admin gets 403; kicked tokens rejected
- [x] **Task 9: Admin console (Fig 4)** Tests: `cargo test -p account-service --test admin -- --ignored`, `cargo test -p game-server --test admin -- --ignored`. Role change grants only player/moderator (assumption)
  - [x] world-entity spawn/edit/delete; ban; change role; admin can mute a moderator; nobody can act on an admin or on themselves
  - [x] account deletion with 2PC; an injected failure leaves every DB unchanged and `pg_prepared_xacts` empty
- [x] **Task 10: Cluster status + failover** Test: `cargo test -p game-server --test failover -- --ignored` (disruptive; last step of `test_all.sh`). Measured: trading resumes ~3.3 s after the kill
  - [x] the panel shows role, `sync_state` and lag; `fail_realm.sh silverpine` → promotion → play continues within ~10 s
  - [x] gold total unchanged; realm chat works again; other realms and regions unaffected; repeatable after `reset_realm.sh`
- [ ] **Checkpoint C:** all four screens, reviewed together (skipped in `/build auto`; summarised at the end)

## Phase 4: Delivery
- [x] **Task 11: Deploy to 3 VMs on the R710** (approved 2026-12-23; SPEC Decision 8)
  - [x] sites in code: nodes on another site are reached by VM IP + published port; regions tell the client their game-server host; one compose file per site; dev stack and `test_all.sh` unchanged
  - [x] VMs 201 `woah-global`, 202 `woah-eu`, 203 `woah-na` (Debian 13 cloud image, Docker); DB ports open only between the 3 VMs
  - [x] `scripts/deploy.sh` brings all three sites up and seeds; the egui client on your PC works against `woah-global`
  - [x] scalability demo: stop and start `game-server-na` while EU keeps serving
  - [x] measured on the VMs: `woah-na` powered off → EU play, login and sign-up unaffected, account deletion refused with nothing changed, NA playable 24 s after power-on; Silverpine failover → trading again after 7.3 s, `reset_realm.sh` 20 s, gold and chat kept
- [ ] **Task 12: Docs + demo**
  - [x] `orphan_check` (test: `cargo test -p tools --test orphan_check -- --ignored`); README (setup, logins, architecture, traceability, limitations, library references + credit for adapted code)
  - [x] `docs/demo_script.md` (planned 9 min 15 s; terminal commands tried on the VMs)
  - [ ] you rehearse and record the video (≤ 10 min)
- [ ] **Checkpoint D:** repo access for the lecturer decided; submitted on Moodle
