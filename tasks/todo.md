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

## Phase 5: The Town Is the Database (approved 2026-12-26)
Branch `world-2d`. Details, schedule and cut-offs: `tasks/plan.md`, Phase 5. **Cut-off for the new version: Sun 27 Dec 14:00.**
- [x] **Task 13: Tick loop and map on the server (M)** **Verify:** unit tests for the map (closed border, every training tile reachable) and tick rules; `game-server/tests/tick_world.rs` **Depends on:** none
  - [x] holding a direction moves one tile per tick, never faster; a blocked tile is refused; two players can share a tile
  - [x] over a real WebSocket, two players on Silverpine get each other's moves and a player on Ironhollow gets none
  - [x] a bad token or someone else's character is refused
- [x] **Task 14: Walk around in the client (M)** **Verify:** two clients side by side; test for saved positions. **You try the walking here.** **Depends on:** 13
  - [x] *Enter World* opens the town; walking is smooth, the camera follows, and you turn towards a blocked tile without moving
  - [x] other players have name tags and move smoothly
  - [x] a lost connection reconnects; your position survives leaving, and a server restart (at most 10 s old)
- [x] **Task 15: Train on tiles (M)** **Verify:** tick-rule tests; existing training and failover tests moved to the world connection with the same checks **Depends on:** 14
  - [x] a training tile shows "E  Train Mining"; E starts it, XP comes every 2 s, walking or E stops it
  - [x] the server refuses to train on any other tile; the old HTTP train endpoint is removed so the check can't be bypassed
  - [x] XP, gold and level match the database; training resumes after a Silverpine failover
- [x] **Task 16: Chat in the world (S)** **Verify:** existing chat tests, adapted to the world connection **Depends on:** 14
  - [x] messages go through the tick loop and show beside the map and as speech bubbles; WASD and E don't act while typing
  - [x] length, ownership and mute rules still hold
- [x] **Task 17: Click a player to inspect or trade (M)** **Verify:** test that inspect returns nothing else; existing trade tests; manual trade between two clients **Depends on:** 14
  - [x] clicking a player offers *Inspect* (name, guild and total level only: Part 1 lets players see "limited info") and *Trade*
  - [x] Trade goes through the tick loop and uses the existing ordered-lock transaction with retry; both see their new gold right after the commit
  - [x] a side panel shows your own gold, level and skills
- [x] **Task 18: The crowd (M)** **Verify:** integration test with 30 players and one request; tick time stays under 200 ms **Depends on:** 15, 16, 17
  - [x] `scripts/crowd.sh silverpine --count 30` logs in seeded players over the normal API and WebSocket, with no database access; they wander and train until it is stopped
  - [x] when a player writes "give me money", every one of them trades 10–100 gold to that player
  - [x] total gold is the same before and after, with 30 trades landing on one character at once
- [ ] **Checkpoint E: the game**
  - [x] full suite passes, including failover
  - [ ] you play it locally with the crowd and tell me what to change
- [x] **Task 19: On the VMs, with a load test (S)** **Depends on:** E
  - [x] I ask you before touching VMs 201–203. The data there was kept: `patch_static` adds the two new columns, so nothing had to be rebuilt or re-seeded
  - [x] with the crowd running on `woah-global`, 30 players train and pay you smoothly (26 Dec, measured from a PC on the LAN): ticks arrive every 200 ms (slowest 206 ms, also during the gold rush), the slowest tick took 11 ms of work, a key press shows after 114 ms (median), 104 training sessions per 10 s, 30 payments within 1.1 s without a retry, game server 8 MB of memory and VM CPU ~20 %
  - [x] smooth with 30 players, so no smaller number was needed
- [x] **Task 20: Crystals for admins (M)** **Verify:** test on the messages each role gets; the failover test checks the states **Depends on:** 19
  - [x] an admin sees three labelled crystals that follow the real state: healthy, down, promoted, out of date; a key toggles them
  - [x] a player's or moderator's connection never receives this data
- [x] **Task 21: Sparks and numbers (M)** **Verify:** test for the order of save events, including a failover; manual check with the crowd **Depends on:** 20. **First thing to cut.**
  - [x] every training session, trade and chat message shows as a spark (positions, saved every 10 s, don't); saves in progress hang; failed ones fade in red
  - [x] your own actions show the databases that confirmed them and the measured time
  - [x] stopping only the standby makes sparks hang, and they land when it is back
- [x] **Task 22: Docs and final deploy (M)** **Depends on:** 19, and 20–21 if done in time
  - [x] SPEC (world rules, WebSockets, `tungstenite`), README and `docs/demo_script.md` match the new game; the demo stays under 10 minutes
  - [x] the final version runs on the VMs; NA-off, Silverpine failover and account deletion re-checked there
    - 30 players and an admin in the town: a tick every 200 ms (at most 206), 531 of 531 saves reached all three databases
    - primary killed during "give me money": 3 payments stored, 27 refused, no gold lost or created; standby in charge after ~5 s; rebuild ~20 s, 614 of 614 confirmed sessions still there
    - NA off: Europe played on, deletion refused after 6 s with nothing changed; NA back 25 s after power-on, deletion done, 0 orphans
    - found and fixed there: `reset_realm.sh` lost what was saved while it copied the data; a new replication slot could be invalidated; too few connections for 31 players
  - [x] I ask you before merging to `main` and before pushing
- [x] **Task 23: Emails to choose from on the login page (S)** (asked for on 26 Dec)
  - [x] a list beside the email field: emails that logged in on this computer, newest first, then the four demo logins
  - [x] picking one fills it in and moves on to the password; passwords are never stored, refused logins aren't remembered
- [x] **Task 24: The logo (S)** (chosen on 26 Dec: the pixel banner)
  - [x] on the login page, in the top bar, in the README and as the window's icon
  - [x] `scripts/install_launcher.sh` adds the client to the application menu; Wayland takes the window's icon from there
- [x] **Task 25: Find players by character, and moderate from the town (M)** (asked for on 27 Dec) Tests: `moderation.rs` of both services, `play.rs`, client `screens/moderator.rs` and `screens/play.rs`
  - [x] the console's search field takes a nickname or a character name; character names are searched on the realms of the selected region, and a realm that can't be read is named
  - [x] clicking a player opens a popup over them that follows them, and holds still under the mouse
  - [x] moderators and admins see the account's nickname there and a shortcut to its moderator page; players never receive the account
  - [x] on the VMs since 27 Dec, 12:37

## Phase 6: People and Monsters in the Town (approved 2026-12-27)

Details: `tasks/plan.md`, Phase 6. Nothing new after 15:00.

- [x] **Task 26: Entities have a place, a name and a role (M, many small edits)** **Verify:** `game-server/tests/admin.rs`, `tools/tests/seed.rs`, a unit test for the seed's places, `scripts/test_schema.sh` **Depends on:** none
  - [x] an admin creates, moves, renames and deletes an entity over the API, and changes an NPC's role or a level; each change is audited
  - [x] refused with a reason: a blocked, training or spawn tile, an occupied tile (409), an unknown role, a role on something that isn't an NPC; moderators and players get 403
  - [x] `patch_static` upgrades an existing database and can be repeated; the seed places about 25 entities per realm and every training tile stays reachable
  - [x] the current editor keeps working, with x and y instead of the zone, until Task 29 replaces it
- [x] **Task 27: They stand in the town and block the way (M)** **Verify:** tick-rule tests, `game-server/tests/tick_world.rs`, one check in `failover.rs`, crowd test; off-screen pictures of the client **Depends on:** 26
  - [x] everybody in the realm sees the entities; other realms don't; an edit shows within a second
  - [x] walking into one only turns you; you start at the spawn if your saved tile is taken now
  - [x] monsters show name, level and health bar; NPCs show their name
  - [x] the crowd walks around them, and an entity placed before a failover is still there after it
- [x] **Task 28: Talk to NPCs (S)** **Verify:** tick-rule tests; one test with two connected players; client test for the chat panel **Depends on:** 27
  - [x] facing an NPC shows "E  Talk to Elder Maren"; E shows the bubble and the line in your own chat panel
  - [x] a second player next to you gets nothing, and `chat_message` has no new row
  - [x] greeters use your name; towners and soldiers say different lines from their own list
- [x] **Task 29: The map editor (M)** **Verify:** headless UI tests (`client/src/ui_test.rs`): click a free tile, drag an entity, change a role; then try it in the off-screen client with a player in the same town **Depends on:** 27
  - [x] the World editor shows the selected realm's town with its entities; the database status stays below it
  - [x] place, select, drag, edit and delete work, and a refused change puts things back and says why
  - [x] the form shows only what fits: role for NPCs, level for monsters
- [ ] **Checkpoint G**
  - [x] full suite passes, including failover
  - [ ] you try it on this PC: place a soldier, talk to him as Aria, rename him, delete him
- [x] **Task 30: Docs, then the VMs (S)** **Depends on:** 28, 29
  - [x] SPEC (S4, Decision 11, new success criteria), README and `docs/demo_script.md` match; the demo stays under 10 minutes
  - [x] merged into `main` (you asked for it on 27 Dec, once the tests passed)
  - [x] pushed, and the VMs updated, each with your yes
  - [x] `scripts/deploy.sh --seed` on 27 Dec, 12:37: all data on the VMs reset. Checked there with the real client: moderator search, 30 crowd players walking around the entities, talking to a soldier, the map editor; 0 orphans. The crash test with the new version ran on the PC only

- [x] **Task 31: Code review of the whole repository, and all its findings fixed (M)** (asked for on 27 Dec) Each fix has a test that failed before it
  - [x] `reset_realm.sh` can no longer lose a realm: the dump stays until it is restored
  - [x] account deletion: refused at once without a standby; recovery never decides a running deletion; the delete tick doesn't carry over to the next account
  - [x] world editor: no lost edits, no entities of another region, refused drags go back
  - [x] logging in works without the global standby and doesn't tell which emails exist; trades refuse negative amounts; a failover that is only half done is tried again
  - [x] tests for the five behaviours whose breaking no test noticed; `cargo audit`: no known vulnerabilities in 596 packages (5 no longer maintained, 1 withdrawn version)
  - [x] on the VMs since 27 Dec, 19:12
- [x] **Task 32: Network traffic, documented and measured (S)** (asked for on 27 Dec, after the feedback on Part 1) **Verify:** unit tests of `tools/src/traffic.rs`, `tools/tests/crowd.rs`
  - [x] `traffic` shows what the game server sends to one player; its numbers agree with the kernel's byte counter
  - [x] a chapter in the README and a section in `docs/demo_script.md`: what happens now, what it costs, what isn't solved
  - [x] found and fixed: the crowd stopped for good when all of its players happened to stand still in the same tick
## Phase 7: The Full Disk, Positions over UDP, then the Final Video (approved 2026-12-27)

Details: `tasks/plan.md`, Phase 7.

- [x] **Task 33: The full disk: clean up, and stop it from filling again (S)** **Verify:** two builds in a row with a changed source file; compare free space and leftovers before and after; the containers still start **Depends on:** none. The other tasks don't wait for your steps as long as 5 GB are free after my part
  - [x] **Smaller builds:** in `docker/rust.Dockerfile`, compiling, copying the programs and deleting the compile folder become one step. A leftover is then about 50 MB instead of 1 GB, with the old and the new builder
  - [x] **Cleaning up after itself:** the image and its steps get a label, and `deploy.sh` deletes unnamed images with that label after each deployment, here and on the VMs. It also deletes the packed image it copied
  - [x] **Cleaned now:** the 36 leftovers here and the 12 on the VMs. I check each one's build history first, so only images of this project go. Nothing with a name and none of your other projects is touched
  - [ ] **Steps for you,** because they need your password. I send them as a short list with what each one does:
    - install `docker-buildx`
    - delete old package versions (2.7 GB if the last two are kept) and let a timer do it from now on
    - show the snapshots, then delete the old ones and keep fewer
    - later, when nothing depends on Docker running: move Docker's files out of the snapshots
  - Result on 27 Dec: 3.4 GB free before, 27 GB after. The leftovers took far more room than Docker showed. A second build with changed code now costs 45 MB, and the cleanup returns it
- [x] **Task 34: Small packets: only changes since the confirmed tick, names once (M)** **Verify:** unit tests for packets and tick rules; client tests for adding, moving and removing; `game-server/tests/tick_world.rs`, `chat.rs`, `play.rs`; `tools/tests/crowd.rs` **Depends on:** none (33 comes first because you asked for it)
  - [x] a newcomer gets all names and all players at once; after that only who changed, came or left. A second window and a reconnect get the full picture again
  - [x] standing still costs nothing once the last change is confirmed
  - [x] 1,000 random ticks with 30 % of all packets lost, late or doubled: afterwards every client's picture equals the server's
  - [x] damaged or foreign packets are refused without a crash
- [x] **Task 35: The positions travel over UDP (M)** **Verify:** tests with real sockets: normal, wrong key, blocked, and a relay that drops 30 %; crowd test; the kernel's packet counters beside `traffic` **Depends on:** 34
  - [x] after entering, positions arrive over UDP, and the WebSocket carries only what must arrive
  - [x] a wrong key gets no answer and changes nothing; a packet can't move or impersonate anybody
  - [x] with UDP blocked, the town works over the WebSocket within about 2 seconds
  - [x] with 30 % loss on real sockets, everybody ends up where the server has them, and trades are exact
  - [x] `--udp-loss` for the client and `traffic`; the side panel shows what was lost, and shows nothing without the setting
  - [x] it works through Docker's published port, with 30 crowd players and a tick every 200 ms
- [x] **Task 36: Only what is near, configurable (M, low priority)** **Verify:** tick-rule tests for each setting; a test for reading the settings, also wrong ones; a test that compares camera and area; one test with two connected players at opposite ends of the town **Depends on:** 34
  - [x] players see each other when one walks into the other's area, and are removed when they walk out of it
  - [x] for every tile and many window sizes, everything the camera can show lies inside the area
  - [x] `SIGHT_PLAYER`, `SIGHT_MODERATOR` and `SIGHT_ADMIN` take a number of tiles or `all`; by default players and moderators get 1 and admins `all`
  - [x] trades, chat, names and the number of players work across the whole town with every setting
- [x] **Task 37: Measure again, and update the docs (S)** **Verify:** the same measurement as today, 60 s for each size **Depends on:** 35, 36
  - [x] the game server logs the bytes it sends; its total and `traffic` fit together
  - [x] README: the chapter starts with **the tick system**, then what travels over UDP and what over TCP and why, how a loss heals, before and after for 1, 11, 31 and 61 players, what still isn't solved (in a crowded place traffic still grows with the square of the players; the packets carry a key but aren't encrypted, like the rest of the prototype), and the next steps with the future plans
  - [x] the sight settings and the UDP ports in the README; SPEC Tech Stack, Decisions 10 and 12, success criteria, and the future plans under *Out of Scope (Deferred)*; `docs/demo_script.md` sections 4 and 5; `tasks/todo.md`
  - Result with 31 players: 143 bytes a second to each instead of 12,966, and 5 kB/s from the server instead of 402. The byte count also showed that training results repeated the whole character; now they hold only what has changed
- [x] **Checkpoint H: ready for the VMs**
  - [x] `scripts/test_all.sh` passes, including failover (it resets the data on this PC)
  - [x] checked with two real clients off-screen: walking in and out of each other's view, trade, chat, popup, sparks for the admin
- [x] **Task 38: Merge, push, update the VMs and test there (S)** **Depends on:** H
  - [x] merge `network-traffic` into `main` and push to GitHub
  - [x] `scripts/deploy.sh --seed`: **deletes all data on VMs 201–203** and creates it again
  - [x] tested there: replication, UDP over the network, `traffic` with 30 players, tick rhythm, crash and rebuild of Silverpine (never done there with this version), North America off and on, account deletion, no orphans
  - Result on 27 Dec: 147 bytes a second to one of 31 players, 5 kB/s from the server, slowest tick 6 ms. After the crash the standby was in charge within 9 s, the rebuild took 29 s. With North America off the deletion was refused after 6 s, with it back on (30 s) it went through; 0 orphans
- [x] **Task 39: Slides instead of the final video (S)** (changed on 27 Dec: you record the demo yourself)
  - [x] the three architecture slides and the two network slides, as one PDF and as single pictures (outside the repository)
  - [x] VM data reset once more after the tests, crowd stopped, all three VMs running and healthy, no leftovers on the disks

## Phase 8: Friends and Guilds (approved 2026-12-27)

Details: `tasks/plan.md`, Phase 8.

- [x] **Task 40: Add a friend in the town (M)** **Verify:** tick-rule tests; `game-server/tests/friends.rs` with two connected players, including two answers at the same moment; client tests for the button and the popup **Depends on:** none
  - [x] clicking a player and "Add friend" opens the popup there; accepting makes both friends, in both directions, in one transaction
  - [x] after a denial, asking again is refused for 5 minutes, also after a server restart and on another realm; the one who denied may ask at any time
  - [x] refused with a reason: yourself, your own other characters, somebody who is a friend already or has left, an answer to a request that doesn't exist or is too old
  - [x] if the global database is down, the player gets a message and the town goes on
- [x] **Task 41: The friends tab with online status (M)** **Verify:** `game-server/tests/presence.rs` across both regions; an update test that starts from the old tables; `test_schema.sh` and `test_topology.sh` with the new tables **Depends on:** 40
  - [x] the tab and the realm selection show online or offline, and realm and character for friends in a town, also when the friend plays in the other region
  - [x] entering and leaving a town shows within 15 seconds; closing the client within 30
  - [x] when a region goes down, its players are offline after about a minute
  - [x] removing a friend removes them for both
  - [x] existing databases get the new table without losing data, and running the update twice changes nothing
- [x] **Checkpoint I: friends work**
  - [x] two real clients off-screen on this PC: ask, deny, wait, ask again, accept, see each other's status in both regions
- [x] **Task 42: Found a guild, invite, join (M)** **Verify:** `game-server/tests/guild.rs`; client tests for the tab; `test_schema.sh` for the new rules in the database **Depends on:** 40
  - [x] a character without a guild founds one and is its leader; a name that is taken or not allowed is refused
  - [x] leader and Wardens invite from the popup of a player; accepting makes the character a normal member, and both sides see it at once
  - [x] denial, 5 minutes and expiry as for friends, for the whole guild
  - [x] two guilds accepted at the same moment: exactly one counts
  - [x] seeded and existing officers are Wardens
- [x] **Task 43: Wardens, kicking, leaving, and leaders who are gone (M)** **Verify:** `game-server/tests/guild.rs`; `account-service/tests/admin.rs` for the deletion, including the abort **Depends on:** 42
  - [x] every cell of the table above is tested, the empty ones as refusals
  - [x] whoever is kicked, promoted or demoted is told at once if they are in the town
  - [x] promoting, kicking and handing over at the same moment never leave a guild with no leader or with two
  - [x] deleting a leader's account passes the guild on; if the deletion is aborted, nothing has changed
- [x] **Task 44: Docs (S)** **Depends on:** 41, 43
  - [x] SPEC: tables, assumption 3, success criteria, a new decision, and the deferred entry removed
  - [x] README: what a click on a player offers, the two tabs, the traceability to Part 1, and the limitation removed
  - [x] `docs/demo_script.md`: an optional section of about 40 seconds that can be skipped, and what to shorten for it, so that the total stays under 10 minutes
- [x] **Checkpoint J: ready**
  - [x] `scripts/test_all.sh` passes, including failover (it resets the data on this PC)
  - [x] a guild founded before a crash of Silverpine is still there after the failover and after the rebuild
  - [x] checked with real clients off-screen, with pictures of the tabs and popups
  - [x] the traffic per player in the town hasn't grown
  - Result on 27 Dec: 140 bytes a second to one of 31 players (143 before) and 5 kB/s from the server. The online status of 30 players costs the global database three statements a minute. A guild founded before the crash was there 4 s after it on the standby, and again after the rebuild
- [x] **Task 45: Merge, push, update the VMs and test there (S)** **Depends on:** J
  - [x] merge into `main` and push, together with the commit from Phase 7 that is still only on this PC
  - [x] a message to you, then `scripts/deploy.sh` without a reset: the data there must survive the update
  - [x] tested there: friends across Europe and North America, status with North America switched off, a guild, and deleting a leader's account
  - [x] afterwards: `scripts/deploy.sh --seed` for fresh data, all three VMs healthy, and a message that they are free. This folder is on the new version then, so client and servers match
  - Result on 27 Dec: the update kept all rows on the VMs, and the 32 officers of each realm became Wardens. A friend in North America turned offline 60 s after the region was switched off. Deleting a leader's account passed the guild to the Warden; 0 orphans

## Phase 9: Backups, Global Failover and Encryption (approved 2026-12-27)

Details: `tasks/plan.md`, Phase 9.

**Part 1: Backups**

- [x] **Task 46: Daily encrypted backups (M)** **Verify:** unit tests for the file and for which backups are kept; `game-server/tests/backup.rs` compares a backup with the database **Depends on:** none
  - [x] each realm is backed up once a day, also when the server was off at that time; the interval is a setting
  - [x] the 3 newest daily ones are kept, and those made by hand are never deleted by themselves; a failed backup deletes nothing and leaves no half file
  - [x] a backup holds everything that was saved before it started, also while 30 players train and trade
  - [x] the file can't be read without the key; a damaged one, or one of another realm, is refused
- [x] **Task 47: Admins manage the backups (S)** **Verify:** endpoint tests; client tests for the card **Depends on:** 46
  - [x] the console lists the backups of a realm; admins make one now and delete one; both are in the audit log
  - [x] others get 403
- [x] **Task 48: Restore a realm (M)** **Verify:** `game-server/tests/backup.rs` with a crowd in the town; client tests for the countdown and the way back to the realm selection **Depends on:** 47
  - [x] the four steps of the table above, in that order: the warning reaches everybody in the town, and the restore never starts while somebody is still in it or a save is under way
  - [x] the other realms play on
  - [x] afterwards characters, gold, skills, guilds, chat and entities are exactly those of the backup
  - [x] nothing saved before the restore appears after it, also with 30 players who trade until they are sent out
  - [x] deleted accounts don't come back, and every guild has a leader
  - [x] it also works while the realm runs on its promoted standby; a failure leaves the old data and opens the realm
- [x] **Task 49: Global backups, and a realm from nothing (S)** **Verify:** delete Ironhollow's databases on this PC and get them back; `test_reset_realm.sh` **Depends on:** 46
  - [x] the account service backs up the global database daily, with the same rules
  - [x] `scripts/reset_realm.sh <realm> <backup>` builds a realm from a backup, also when all three of its databases are gone
- [x] **Checkpoint K: backups**
  - [x] `scripts/test_all.sh` passes (it resets the data on this PC)
  - [x] real clients off-screen: back up, change gold and a guild, restore; players see the warning, land at the realm selection and enter again
  - [x] docs: SPEC, README (backups, traceability, limitations), and an optional part in the demo notes
- [x] **Task 50: Merge, push, VMs: backups (S)** **Depends on:** K
  - [x] as described under *Each update of the VMs*
  - [x] tested there: back up and restore Silverpine while North America plays on
  - Result on 27 Dec: the update kept all rows. With 30 players in Silverpine a restore took under a second after the warning, and they came back by themselves. Ironhollow was rebuilt from a backup after all three of its databases had been deleted; every row was the same

**Part 2: Global failover**

- [x] **Task 51: One failover for realms and the global database (S)** **Verify:** the existing failover and standby tests, unchanged **Depends on:** none
  - [x] the code is shared, and nothing changes for the realms
- [x] **Task 52: The global standby takes over (M)** **Verify:** `account-service/tests/failover.rs` against the running stack, with both regions **Depends on:** 51
  - [x] after a crash of the global primary, logging in, signing up, friend requests and staff actions work again within about 10 seconds, and people in the towns notice nothing
  - [x] whatever was committed right before the crash is there, also in both regional copies; changes after it reach them too
  - [x] accounts can be deleted while the standby is in charge, and an unfinished deletion is still resolved
  - [x] the account service can restart in that state, and an old primary that comes back is ignored
  - [x] the cluster status in the console shows it
- [x] **Task 53: Rebuild the global cluster (M)** **Verify:** the failover test runs two cycles; `test_reset_realm.sh` also covers the global cluster **Depends on:** 49, 52
  - [x] `reset_global.sh` brings primary and standby back with all data; sign-ups are refused meanwhile, so none is lost
  - [x] the services and both regional copies switch back by themselves, and the copies are complete
  - [x] the whole cycle works a second time; if a step fails, the data is still in the kept file
  - [x] `reset_global.sh <backup>` builds it from a backup. Characters whose account is missing after that are removed with `orphan_check --delete`; without that option it only shows them, as today
- [x] **Checkpoint L: the global database survives a crash**
  - [x] `scripts/test_all.sh` passes
  - [x] real clients off-screen: kill the global primary while somebody plays and somebody else logs in; rebuild it; kill it again
  - [x] docs: SPEC, README, and an optional part in the demo notes
- [x] **Task 54: Merge, push, VMs: global failover (S)** **Depends on:** L
  - [x] as described under *Each update of the VMs*
  - [x] tested there: the crash and the rebuild, twice, with both regions following
  - Result on 27 Dec: the promoted standby was in charge about 5 s after the crash, and both regions followed at once and without a new copy. A login was refused during the crash and worked right after it, while Rowan went on training. An account was deleted while the standby was in charge; 0 orphans. The rebuild took 21 s. Switching North America off was not repeated here; it was tested in Phase 8

**Part 3: Encryption**

- [ ] **Task 55: HTTPS and secure WebSockets (M)** **Verify:** tests with a real certificate, a foreign one and a wrong address; the crowd test; recorded traffic contains neither password nor token **Depends on:** none
  - [ ] login, play, chat, trade, consoles, `crowd` and `traffic` work over TLS; the plain ports are gone
  - [ ] a client refuses a certificate of another authority, one for another address, and a server without TLS that isn't on the same computer
  - [ ] with 30 players a tick stays at 200 ms, and a key press shows as quickly as before
  - [ ] without certificates, `docker compose up` stops with a message that names the script
- [ ] **Task 56: TLS for all databases (M)** **Verify:** new `scripts/test_tls.sh` (what PostgreSQL itself reports for each connection, and a refused plain one); `test_infra.sh`; both failover tests **Depends on:** 53, 55
  - [ ] every database refuses an unencrypted connection over the network, also from the other VMs
  - [ ] services, tools, tests, standbys, replicas and regional copies connect encrypted and check the certificate, also after a failover and a rebuild
  - [ ] databases that exist keep their data; standbys and replicas are not cloned again
- [ ] **Checkpoint M: encrypted**
  - [ ] `scripts/test_all.sh` passes; the traffic per player is measured again
  - [ ] real clients off-screen: sign up, log in, play, chat, trade, moderate, restore
  - [ ] docs: SPEC, README (one more command to start, what is encrypted and what isn't), the new addresses in the demo notes, and a closing section that no longer says these three things are missing
- [ ] **Task 57: Merge, push, VMs: encryption (S)** **Depends on:** M
  - [ ] as described under *Each update of the VMs*
  - [ ] tested there: encrypted connections between all three VMs, one crash of a realm and one of the global database

## Before recording
- [ ] **Checkpoint F: ready to record**
  - [ ] one timed rehearsal on the VMs, then Task 12 (video) and Checkpoint D (submit)

## Record and submit
- [ ] **Task 12: Docs + demo**
  - [x] `orphan_check` (test: `cargo test -p tools --test orphan_check -- --ignored`); README (setup, logins, architecture, traceability, limitations, library references + credit for adapted code)
  - [x] `docs/demo_script.md` (planned 9 min 45 s with the world editor and the network traffic; every terminal command except `traffic` tried on the VMs on 26 Dec)
  - [ ] you rehearse and record the video (≤ 10 min)
- [ ] **Checkpoint D:** repo access for the lecturer decided; submitted on Moodle
