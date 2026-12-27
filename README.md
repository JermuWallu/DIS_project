# World of Amazing Heroes (WOAH): Part 2 prototype

<img src="crates/client/assets/logo.png" width="160" alt="WOAH logo: a shield with a W and two crossed swords">

## Declaration of AI usage

I used Claude a lot during the development of this project, including for writing and refining plans and for generating code. I approved all of the ideas and have reviewed every line of code in this repository, and I am responsible for everything in it. The full statement is in [`AI_USAGE.md`](AI_USAGE.md).

## Overview

A working prototype of the distributed database designed in Part 1 for LUT course CT80A0000 Data-Intensive Systems: the database of a fantasy MMORPG with two regions and three realms.

- **Databases:** 13 PostgreSQL 17 servers. One global cluster holds the accounts, every realm has its own cluster, and each region has its own copy of the account profiles.
- **Back end:** a global account service and one game server per region, in Rust.
- **Front end:** a desktop client (egui) with the four screens from Part 1 and a small 2D town for every realm, where players walk, train, trade and chat. Most panels show which database they were read from.
- **For admins, the town shows the databases at work:** each database node is a crystal, and every save flies through them as a spark.

The Part 1 design is in [`Part-1/`](Part-1/), the requirements in [`SPEC.md`](SPEC.md) and the demo notes in [`docs/demo_script.md`](docs/demo_script.md).

## Run it on one machine

You need Docker with Compose 2.20 or newer, and a stable Rust toolchain. About 4 GB of free RAM is enough.

```bash
docker compose build                                  # the Rust services
docker compose up -d --wait                           # 13 databases + 3 services
cargo run -p tools --bin patch_static                 # static game data to every realm
cargo run -p tools --bin seed -- --reset              # mock data (deletes existing data)
cargo run -p client -- --account-url http://localhost:8080
```

A rebuild leaves the previous image behind without a name. `docker image prune --filter label=project=woah` deletes these and nothing else; `scripts/deploy.sh` does it by itself.

`scripts/install_launcher.sh [account service URL]` adds the client to the desktop's application menu, with its icon (Linux).

`docker compose down` stops everything and keeps the data; `docker compose down -v` also deletes it.

### Demo logins

The password of every seeded account is `woah-demo`. The arrow beside the email field on the login page lists the emails that have logged in on your computer (kept in `~/.local/share/woah/emails.txt`, never with a password) and the logins used in the demo.

| Email | Nickname | Role |
|---|---|---|
| `aria@woah.test` | AriaStormvale | player with the characters Aria and Bramblewick on Silverpine |
| `kelvorn@woah.test` | Kelvorn | player |
| `eira@woah.test` | ModEira | moderator |
| `rowan@woah.test` | AdminRowan | admin |
| `mudfang@woah.test` | Mudfang | banned player; login is refused |

These passwords, and the defaults for `POSTGRES_PASSWORD`, `REPLICATION_PASSWORD` and `WOAH_JWT_SECRET`, are for development only. Set the variables to override them.

The seed creates about 2,100 accounts, 6,300 characters, 63,000 skill rows, 78 world entities (26 in each town), 25,000 activity rows and 2,400 chat messages.

### Play

Sign in, pick a realm and choose *Enter World*.

| Key | Action |
|---|---|
| W A S D | walk |
| E | train, on a plate with golden corners; again to stop. Facing an NPC: talk |
| Enter | chat |
| click a player | see level and guild, or give gold; staff also see the account and can open its moderator page |
| C | admins: show or hide the databases |

Fill the town with players that walk, train and trade by themselves, then write "give me money" in the chat:

```bash
scripts/crowd.sh silverpine --count 30
scripts/crowd.sh stop
```

**World editor** (admins, in the top bar): a map of the realm's town. Click a free tile to place a monster, NPC, resource or object, click one to change or delete it, drag it to move it. Players in the town see it at once.

**What an admin sees:** the crystals are the realm's primary, standby and replica. A gold spark is a save on its way to the primary and, once committed, to the standby. A blue one is the same save reaching the replica. A save that can't finish circles the primary, and a failed one turns red. The events are real; only the animation is slowed down.

## Run it on three machines

In the demo every site runs on its own virtual machine, so a whole region can be switched off.

```bash
cp deploy.env.example deploy.env     # Proxmox host, ssh key and IP addresses
scripts/create_vms.sh                # three Debian 13 VMs on a Proxmox host
scripts/deploy.sh --seed             # build here, copy, start and seed (deletes existing data)
scripts/remote.sh eu check_replication.sh
```

Run `scripts/deploy.sh` without `--seed` to redeploy and keep the data. The database ports only accept connections from the three VMs.

## Architecture

| Site | Compose file | Databases | Service |
|---|---|---|---|
| `global` | `compose.global.yml` | `global-primary`, `global-standby` | `account-service` :8080 |
| `eu` | `compose.eu.yml` | `global-replica-eu`; primary, standby and replica of Silverpine and of Ironhollow | `game-server-eu` :8081 |
| `na` | `compose.na.yml` | `global-replica-na`; primary, standby and replica of Stonebrook | `game-server-na` :8082 |

```
                    client (egui)
          login, staff │        │ realms (HTTP), 2D town (WebSocket)
                       ▼        ▼
             account-service   game-server-eu / -na
                  │                 │            │
                  ▼                 ▼            ▼
   global-primary ──logical──▶ global-replica-<region>    <realm>-primary
      │ sync                                              │ sync      │ async
      ▼                                                   ▼           ▼
   global-standby                                  <realm>-standby  <realm>-replica
```

- **Global primary:** all account data. The login part (`account_login`: email and password hash) exists only here and on its standby.
- **Regional profile replicas:** nicknames, roles, friends and the leaderboard, copied with logical replication.
- **Realm primaries:** all writes of a realm. A commit waits for the synchronous standby. Moderators read from the asynchronous replica.
- **The town** of each realm is one loop in the game server that runs 5 times a second. Clients send only inputs (a key, a chat message, a trade). The server applies the rules, hands saves to background jobs and sends everybody the result. The loop never waits for a database, so people can still walk during a failover. XP, gold and chat are shown only after the realm primary has committed them.
- **`topology.toml`** lists which node holds what. Every service and tool reads it.

### Code layout

| Path | Contents |
|---|---|
| `sql/` | table definitions of the global, profile replica and realm databases |
| `docker/`, `compose*.yml` | replication setup and containers |
| `crates/common` | topology, roles and tokens, password hashing, errors, API types, town map, world connection |
| `crates/account-service` | sign-up, login, staff actions, account deletion with two-phase commit |
| `crates/game-server` | characters, the 2D world (`tick.rs` rules, `socket.rs` connections, `saves.rs` reports to admins), training, trading, chat, leaderboard push, world editor, failover |
| `crates/client` | the desktop client |
| `crates/tools` | `patch_static`, `seed`, `demo_trades`, `orphan_check`, `crowd`, `traffic` |
| `scripts/` | tests, failover demo and deployment |

Every function has a comment that describes its inputs and outputs; `scripts/check_docs.sh` checks that none is missing.

## Network traffic during play

The feedback on Part 1 pointed out that the design document doesn't say how data is updated and queried during play, or how the constant traffic between clients and servers is kept small. This chapter describes how the prototype does it, what it costs, and what isn't solved.

### What each action does

A client never talks to a database. It sends inputs to the game server, which keeps the town in memory and uses the databases only for what must last.

| Action | Client sends | Database work | Who is told |
|---|---|---|---|
| Walk | one message when a key goes down, one when it is released | none at that moment; every 10 s one statement saves the positions of all who moved | everybody in the realm |
| Train | one message to start, one to stop | one transaction every 2 s | XP and gold: only the player |
| Trade | one message | one transaction that locks both characters | both players |
| Chat | one message | a check for a mute, one insert | everybody in the realm |
| Click a player | one message | one lookup | only who clicked |
| Talk to an NPC | one message | none | only the player |
| Stand still | nothing | none | nobody |

In the background, the game server checks every player's account every 5 s on the profile replica in its own region, reads the entities of each realm every 5 s, and sends the leaderboard totals to the global database every minute.

### How the traffic is kept small

- **Inputs, not positions.** A client sends about 30 bytes when a walking key changes and nothing while it is held. More than 100 messages a second, or one over 4 kB, ends the connection.
- **One update for everything.** All changes of a 200 ms tick go out in one message, at most 5 a second. If nothing has changed, nothing is sent. The client draws the steps in between by itself.
- **Fixed data is in the client.** The map, the pictures and the skills are never sent. What stands in the town is sent once on entering, and again only when an admin changes it.
- **Only to those who need it.** Results of training, trades and lookups go to the players concerned. The state of the databases goes only to admins, and isn't even read while none is in the town.
- **One open connection.** A WebSocket per player replaces repeated requests. A client that reads too slowly is disconnected, so it can't hold up the others.
- **Memory first, database second.** The town never waits for a database. In one minute with 31 players, about 2,000 steps and turns caused 6 database writes. XP and gold must not be lost, so they are committed one by one, about 10 transactions a second.

### Measurements

`traffic` joins a town as an ordinary player, stands still and counts what arrives:

```bash
scripts/crowd.sh silverpine --count 30
cargo run -p tools --bin traffic -- silverpine
```

| Players in the town | Updates per second | To each player | From the server in total | To each player, if only changed players were sent |
|---|---|---|---|---|
| 1, standing still | 0 | 0 | 0 | 0 |
| 11 | 4.6 | 4.3 kB/s | 47 kB/s | 1.0 kB/s |
| 31 | 5.0 | 13.0 kB/s | 402 kB/s | 2.9 kB/s |
| 61 | 5.0 | 25.4 kB/s | 1,551 kB/s | 5.5 kB/s |

Measured for 60 s each on one computer, without the headers of WebSocket, TCP and IP. Entering costs another 3 to 8 kB, once.

### What isn't solved

- **Every update lists every player of the realm,** also those who stand still or are out of sight. So the server's traffic grows with the square of the number of players: 61 instead of 31 cost almost four times as much. That is fine for this town. A realm with 1,000 players in one place would need about 420 kB/s per player and 420 MB/s from the server (calculated from the 84 bytes per player and update above, not measured).
- **The messages are uncompressed JSON.** Each player takes about 84 bytes per update, including the name every time. The position, direction and an id would fit in about 10.
- **Players wait for the server to see their own steps.** On the local network a key press shows after about 114 ms (median). From another continent the round trip comes on top.

The next steps, those with the most effect first:

1. **Send only what has changed,** and the full list on entering. In the measurement with 31 players only 21 % of the entries had changed since the update before, which would save 78 % of the traffic. When everybody walks around and nobody trains, half of them change and it saves 47 %.
2. **Send only what is near.** The window shows about 19 of the town's 40 columns. The traffic would then depend on how crowded a place is and no longer on the size of the realm.
3. **A binary format** with short ids, and names only once.
4. **Show the player's own steps at once** and correct them if the server disagrees.

## From Part 1 to the code

| Part 1 | Implementation | Checked by |
|---|---|---|
| §2.1, Table 1, §4.2: roles and rights | `common/src/auth.rs`, `common/src/extract.rs` | `account-service/tests/moderation.rs`, `admin.rs` |
| Fig 1: login | `account-service/src/lib.rs`, `client/src/screens/login.rs` | `account-service/tests/api.rs` |
| Fig 2: region and realm selection | `game-server/src/realms.rs`, `social.rs`, `client/src/screens/realm_select.rs` | `game-server/tests/realms.rs` |
| §2.1: players see limited info about others | `game-server/src/realms.rs` (`public_character`), `client/src/screens/play.rs` | `game-server/tests/play.rs` |
| Fig 3: moderator console | `account-service/src/moderation.rs`, `game-server/src/moderation.rs`, `client/src/screens/moderator.rs` | `moderation.rs` tests of both services |
| Fig 4, Table 1: world editor, entities in the realm's world | `game-server/src/world.rs`, `tick.rs`, `client/src/screens/admin.rs`, `town_map.rs`, `entities.rs` | `game-server/tests/admin.rs`, `tick_world.rs`, `tools/src/townsfolk.rs` |
| Fig 4: database status | `game-server/src/failover.rs`, `client/src/screens/admin.rs` | `game-server/tests/failover.rs` |
| Table 1: only admins see the database status | `game-server/src/socket.rs`, `saves.rs`, `client/src/crystals.rs`, `sparks.rs` | `game-server/tests/tick_world.rs` |
| §3.2, Table 2: data model | `sql/*.sql` | `scripts/test_schema.sh` |
| §3.3, Table 3: horizontal and vertical fragments | `sql/realm.sql` (`CHECK realm_id = …`), `sql/global.sql` | `scripts/test_schema.sh`, `tools/tests/seed.rs` |
| §3.4, Table 4: synchronous standby, asynchronous replica | `docker/postgres/init-primary.sh`, `follower-entrypoint.sh` | `scripts/test_replication.sh` |
| §3.4: regional read replicas of the global data | `docker/postgres/init-global.sh`, `init-subscriber.sh` | `scripts/test_topology.sh` |
| §3.4: static data on every realm | `tools/src/bin/patch_static.rs` | `tools/tests/seed.rs` |
| §3.4: leaderboard sent every minute | `game-server/src/leaderboard.rs` | `game-server/tests/play.rs` |
| §3.4: automatic realm failover | `game-server/src/failover.rs`, `scripts/fail_realm.sh`, `reset_realm.sh` | `game-server/tests/failover.rs` |
| §4.1: integrity constraints | `sql/*.sql` | `scripts/test_schema.sh` |
| §4.1: characters without an account | `tools/src/orphans.rs`, `orphan_check` | `tools/tests/orphan_check.rs` |
| §4.1: password hashes, masked emails, audit log | `common/src/password.rs`, `auth.rs`, both `moderation.rs` | `account-service/tests/moderation.rs` |
| §4.3: locking order, deadlock detection and retry, timeouts | `game-server/src/play.rs`, `tools/src/bin/demo_trades.rs` | `game-server/tests/play.rs` |
| §4.3: two-phase commit | `account-service/src/delete.rs` | `account-service/tests/admin.rs` |
| Feedback on Part 1: traffic during play | `common/src/world_msg.rs`, `game-server/src/tick.rs`, `socket.rs` | `tools/src/traffic.rs`, `tools/tests/crowd.rs` |

### See it happen

```bash
cargo run -p tools --bin demo_trades -- --ordered      # fixed lock order: no deadlocks
cargo run -p tools --bin demo_trades -- --unordered    # deadlocks, detected and retried
cargo run -p tools --bin orphan_check                  # characters without an account
cargo run -p tools --bin traffic -- silverpine         # what the game server sends to one player
scripts/fail_realm.sh silverpine                       # crash a primary; the standby takes over
scripts/reset_realm.sh silverpine                      # rebuild the cluster, keeping its data; no saves until it is done
docker compose stop silverpine-standby                 # commits wait for the synchronous standby…
docker compose start silverpine-standby                # …and finish when it is back
scripts/check_replication.sh                           # who follows whom, and how
```

Enter Silverpine as the admin first to watch the last four happen in the town.

## Tests

```bash
cargo test --workspace       # unit tests, no databases needed
scripts/test_all.sh          # everything; needs the running stack
```

`test_all.sh` **resets the mock data** of the local stack, and stops and rebuilds some of its databases.

`reset_realm.sh` keeps its dump until the data is restored. If it stops halfway, it prints where the dump is and how to go on with it; `scripts/test_reset_realm.sh` checks this without a database.

**Load test** on the three VMs, with 30 crowd players and one person on the local network: about 10 training sessions a second, each committed on two nodes. The town kept its 200 ms rhythm (slowest update 206 ms), and when all 30 players paid the same person at once, every trade went through on the first attempt within 1.1 s.

## Limitations and differences from Part 1

**Not built**
- **Encryption and backups (§4.1):** no TLS, encryption at rest, daily backups or point-in-time recovery.
- **Failover of the global database (§3.4):** its standby exists but must be promoted by hand. While the global site is down, nobody can log in. While only its standby is away, logging in works, but sign-ups and staff actions wait for it.
- **Gameplay:** no 3D world or combat. Playing means walking around a 2D town, training skills, trading gold and chatting. Monsters can't be fought, NPCs don't move, and the ground of the town can't be edited. Friends and guilds come from the seed and can't be changed.
- **Chapter 5:** no GDPR data export, age rating or DDoS protection. Account deletion is an admin action.

**Simplified**
- **One physical host:** the sites are separate VMs but share a server, so latency between continents and the loss of a data centre are not measured.
- **NA has one realm,** and there are only two regions.
- **Failover is decided by the realm's game server alone.** If only the network between them breaks, it could promote the standby while the old primary still runs. A real deployment would use a quorum.
- **After a failover** the realm runs without a synchronous standby, and its asynchronous replica stops updating, until `reset_realm.sh` has rebuilt the cluster. Until then a second crash could lose data, and moderators see old data for that realm.
- **Deleting an account needs every realm database and its synchronous standby.** If one is down, the deletion is refused and nothing changes.
- **Every player gets the whole list of players** in each update, which is fine for dozens of players but not for a full realm. See [Network traffic during play](#network-traffic-during-play).
- **Positions are saved every 10 s** and when a player leaves, so a crash of the game server can move players back a few steps. XP, gold and chat are saved one by one.
- **A save that is interrupted by a crash** is reported as failed even if the standby had already received it. It is never applied twice.
- **`orphan_check` is started by hand** or from cron; Part 1 describes a regular background job.
- **The services connect as the PostgreSQL superuser.** Roles are enforced in the services, and the audit log is protected by offering no way to edit it there, not by database privileges.
- **Database addresses are in `topology.toml`,** not in the Realm table.

**Added**
- Sign-up form, a chat for each realm, and an activity log table.
- The 2D town, with the database view for admins. Its map and pictures are drawn in code; the logo is the only image file.
- Staff can only act on accounts with a strictly lower role, and admins can grant only the player and moderator roles.

## Libraries and references

No complete function or module was copied from another project. The prototype uses these open-source components:

| Component | Used for | Licence |
|---|---|---|
| [PostgreSQL 17](https://www.postgresql.org/) | databases, replication, prepared transactions | PostgreSQL |
| [axum](https://github.com/tokio-rs/axum) | HTTP services | MIT |
| [tokio](https://github.com/tokio-rs/tokio) | async runtime | MIT |
| [sqlx](https://github.com/launchbadge/sqlx) | database access | MIT or Apache-2.0 |
| [eframe / egui](https://github.com/emilk/egui) | desktop client | MIT or Apache-2.0 |
| [reqwest](https://github.com/seanmonstar/reqwest) | HTTP client | MIT or Apache-2.0 |
| [tungstenite](https://github.com/snapview/tungstenite-rs) | WebSocket client | MIT or Apache-2.0 |
| [jsonwebtoken](https://github.com/Keats/jsonwebtoken) | login tokens | MIT |
| [argon2](https://github.com/RustCrypto/password-hashes) | password hashing | MIT or Apache-2.0 |
| [serde](https://github.com/serde-rs/serde), [serde_json](https://github.com/serde-rs/json), [toml](https://github.com/toml-rs/toml) | JSON and configuration files | MIT or Apache-2.0 |
| [clap](https://github.com/clap-rs/clap) | command-line options | MIT or Apache-2.0 |
| [rand](https://github.com/rust-random/rand) | mock data | MIT or Apache-2.0 |
| [anyhow](https://github.com/dtolnay/anyhow), [thiserror](https://github.com/dtolnay/thiserror) | error handling | MIT or Apache-2.0 |
| [tracing, tracing-subscriber](https://github.com/tokio-rs/tracing) | logging | MIT |

The replication, failover and two-phase commit setup follows the PostgreSQL 17 manual: [streaming replication and failover](https://www.postgresql.org/docs/17/warm-standby.html), [logical replication](https://www.postgresql.org/docs/17/logical-replication.html), [`PREPARE TRANSACTION`](https://www.postgresql.org/docs/17/sql-prepare-transaction.html) and [explicit locking](https://www.postgresql.org/docs/17/explicit-locking.html).
