# Task list: WOAH Part 2 MVP

See `tasks/plan.md` for the architecture, decisions and schedule. **Deadline: Sun 20 Dec 2026, 23:55.**

**Definition of done (every task):**
- every function has a `///` doc comment stating its inputs and outputs
- `cargo clippy --workspace` is clean
- `docker compose up -d` comes up healthy
- `cargo test --workspace -- --ignored` passes (these tests need the running stack)

## Phase 0: Prerequisites (you)
- [x] Install rustup and the stable toolchain (cargo 1.100.1)
- [x] Install Docker and enable the daemon; add yourself to the `docker` group
- [ ] **Restart VS Code** (or log out and back in) so this session gets the `docker` group. It still gets "permission denied" until then.

## Phase 1: Data layer
- [ ] **Task 1: Silverpine cluster** (primary + sync standby + async replica)
  - [ ] `scripts/check_replication.sh` shows the standby as `sync` and the replica as `async`
  - [ ] a commit on the primary blocks while the standby is stopped, and completes when it's back
  - [ ] writes on the followers are rejected
- [ ] **Task 2: Full topology**
  - [ ] global primary + sync standby + `global-replica-eu`/`-na` (logical, `profile_pub`)
  - [ ] realm clusters for Ironhollow (EU), Stonebrook and Redcliff (NA)
  - [ ] all 16 DB containers healthy; 2 active logical slots; no `account_login` on the regional replicas
- [ ] **Task 3: Schemas** (`sql/global.sql`, `sql/global_profile.sql`, `sql/realm.sql`)
  - [ ] every Part 1 Table 2 entity is in the DB that Table 3 assigns it to, and only there
  - [ ] unique email and nickname; `CHECK gold >= 0`; `realm_id` pinned per realm DB; FKs inside each DB
  - [ ] each subscriber's schema is applied before its subscription
- [ ] **Task 4: Workspace + `common` + `patch_static` + `seed`**
  - [ ] counts: ≥ 2,000 accounts, ≥ 5,000 characters, ≥ 50,000 skill rows, ≥ 40 guilds, ≥ 400 entities, ≥ 20,000 activity rows, 3 moderators, 2 admins
  - [ ] Part 1 names: AriaStormvale (Aria, Bramblewick @ Silverpine), Kelvorn, Lunafae, Grimtusk, Nightquill, Ser Brannoc
  - [ ] fragments are disjoint; static data is identical in every realm DB; `total_xp` = sum of skill XP
  - [ ] the seed waits for `sync_state = sync`; `--reset` makes it re-runnable
- [ ] **Checkpoint A:** review the data layer together

## Phase 2: Player slices
- [ ] **Task 5: Login (Fig 1).** account-service `/login` + client Login screen
  - [ ] good login / bad password / banned account; login attempt audited; tampered JWT rejected
- [ ] **Task 6: Region/realm select (Fig 2).** game servers for EU and NA
  - [ ] realms + my characters (realm primary); friends + leaderboard (regional replica); DB labels in the UI
  - [ ] create character + 10 skills in one transaction; `account_id` checked against the global DB
  - [ ] a character on Silverpine is not visible on Ironhollow
- [ ] **Task 7: Play.** train, trade, leaderboard push, `demo_trades`
  - [ ] gold conserved over 200 concurrent trades; `--unordered` shows ≥ 1 deadlock retried, `--ordered` shows 0
  - [ ] a trade that would make gold negative is rejected; the leaderboard updates on the replica
- [ ] **Checkpoint B:** player flow end-to-end, reviewed together

## Phase 3: Staff slices
- [ ] **Task 8: Moderator console (Fig 3)**
  - [ ] search; masked email; characters and activity read from the realm async replica
  - [ ] warn/mute/kick → status + audit row; a player gets 403
- [ ] **Task 9: Admin console (Fig 4)**
  - [ ] world-entity spawn/edit/delete; ban; change role
  - [ ] account deletion with 2PC; an injected failure leaves every DB unchanged and `pg_prepared_xacts` empty
- [ ] **Task 10: Cluster status + failover**
  - [ ] the panel shows role, `sync_state` and lag; `fail_realm.sh silverpine` → promotion → play continues within ~10 s
  - [ ] gold total unchanged; other realms and regions unaffected; repeatable after `reset_realm.sh`
- [ ] **Checkpoint C:** all four screens, reviewed together

## Phase 4: Delivery
- [ ] **Task 11: Deploy to a Proxmox LXC** (confirm the `pct create` command with you first)
  - [ ] Debian 13 LXC (`nesting=1,keyctl=1`), 4 cores, 3 GiB RAM, 16 GB on `local`; Docker installed
  - [ ] `scripts/deploy.sh` brings the stack up; the egui client on your PC works against the LXC IP
  - [ ] scalability demo: stop and start `game-server-na` while EU keeps serving
- [ ] **Task 12: Docs + demo**
  - [ ] `orphan_check`; README (setup, logins, architecture, traceability, limitations, references)
  - [ ] `docs/demo_script.md`; you record the video (≤ 10 min)
- [ ] **Checkpoint D:** repo access for the lecturer decided; submitted on Moodle
