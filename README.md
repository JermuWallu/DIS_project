# World of Amazing Heroes (WOAH): Part 2 prototype

<img src="crates/client/assets/logo.png" width="160" alt="WOAH logo: a shield with a W and two crossed swords">

## Demo video
Here is the [link](https://youtu.be/5fNdV1T5mjY)

Apologies for it being over 10 minutes long. I had troubles with my laptop while also trying to finish the project, which is why i had mistakes and forgot to mention stuff. 

## Declaration of AI usage

I used Claude a lot during the development of this project, including for writing and refining plans and for generating code. I approved all of the ideas and have reviewed every line of code in this repository, and I am responsible for everything in it. The full statement is in [`AI_USAGE.md`](AI_USAGE.md).

## Overview

A working prototype of the distributed database designed in Part 1 for LUT course CT80A0000 Data-Intensive Systems: the database of a fantasy MMORPG with two regions and three realms.

- **Databases:** 13 PostgreSQL 17 servers. One global cluster holds the accounts, every realm has its own cluster, and each region has its own copy of the account profiles.
- **Back end:** a global account service and one game server per region, in Rust.
- **Front end:** a desktop client (egui) with the four screens from Part 1 and a small 2D town for every realm, where players walk, train, trade, chat, make friends and run guilds. Most panels show which database they were read from.
- **For admins, the town shows the databases at work:** each database node is a crystal, and every save flies through them as a spark.

The Part 1 design is in [`Part-1/`](Part-1/), the requirements in [`SPEC.md`](SPEC.md) and the demo notes in [`docs/demo_notes.md`](docs/demo_notes.md).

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
| click a player | see level and guild, give gold, ask to be friends, invite to your guild; staff also see the account and can open its moderator page |
| C | admins: show or hide the databases |

Fill the town with players that walk, train and trade by themselves, then write "give me money" in the chat:

```bash
scripts/crowd.sh silverpine --count 30
scripts/crowd.sh stop
```

**Friends and guilds** have their own tabs beside the town. You can only ask somebody you meet there; they get a popup and accept or deny, and after a denial you can't ask again for 5 minutes. (The crowd says yes to everything.)

- **Friends** are shared by all your characters. The list shows who is online, and in which realm with which character, also in the other region.
- **A guild** belongs to one realm. Whoever founds it leads it: invites characters, makes them *Wardens*, who may invite too and send normal members away, and can hand it over or disband it. If the leader's account is deleted, the longest-serving Warden takes over.

**World editor** (admins, in the top bar): a map of the realm's town. Click a free tile to place a monster, NPC, resource or object, click one to change or delete it, drag it to move it. Players in the town see it at once.

**Backups** (admins, below the map of the world editor): every realm is backed up once a day; the 3 newest of those are kept. You can also make one yourself, delete one, or restore the realm from one. Restoring warns the players for 10 seconds, sends everybody back to the realm selection, and opens the realm again a second later, exactly as it was. Everything since the backup is lost.

**What an admin sees:** the crystals are the realm's primary, standby and replica. A gold spark is a save on its way to the primary and, once committed, to the standby. A blue one is the same save reaching the replica. A save that can't finish circles the primary, and a failed one turns red. The events are real; only the animation is slowed down.

## Run it on three machines

In the demo every site runs on its own virtual machine, so a whole region can be switched off.

```bash
cp deploy.env.example deploy.env     # Proxmox host, ssh key and IP addresses
scripts/create_vms.sh                # three Debian 13 VMs on a Proxmox host
scripts/deploy.sh --seed             # build here, copy, start and seed (deletes existing data)
scripts/remote.sh eu check_replication.sh
```

Run `scripts/deploy.sh` without `--seed` to redeploy and keep the data. The database ports only accept connections from the three VMs. The clients need TCP 8080–8082 and UDP 8081–8082; without UDP the game still works. Update the servers and the clients together, because they have to speak the same version.

### Settings

Set these in the environment of `docker compose`, or in a file `.env` beside the compose files.

| Variable | Default | Meaning |
|---|---|---|
| `BACKUP_KEY` | a key for development | encrypts the backups. Keep it somewhere else too: without it they can't be read |
| `BACKUP_INTERVAL`, `BACKUP_KEEP` | 86400 (a day), 3 | seconds between the daily backups, and how many are kept |
| `RESTORE_WARNING` | 10 | seconds players are warned before a realm closes |
| `SIGHT_PLAYER`, `SIGHT_MODERATOR`, `SIGHT_ADMIN` | 1, 1, `all` | how far each role sees others, see [below](#how-the-traffic-is-kept-small) |
| `LEADERBOARD_INTERVAL` | 60 | seconds between two updates of the leaderboard |

## Architecture

| Site | Compose file | Databases | Service |
|---|---|---|---|
| `global` | `compose.global.yml` | `global-primary`, `global-standby` | `account-service` :8080 |
| `eu` | `compose.eu.yml` | `global-replica-eu`; primary, standby and replica of Silverpine and of Ironhollow | `game-server-eu` :8081 |
| `na` | `compose.na.yml` | `global-replica-na`; primary, standby and replica of Stonebrook | `game-server-na` :8082 |

```
                    client (egui)
          login, staff │        │ realms (HTTP), 2D town (UDP + WebSocket)
                       ▼        ▼
             account-service   game-server-eu / -na
                  │                 │            │
                  ▼                 ▼            ▼
   global-primary ──logical──▶ global-replica-<region>    <realm>-primary
      │ sync                                              │ sync      │ async
      ▼                                                   ▼           ▼
   global-standby                                  <realm>-standby  <realm>-replica
```

- **Global primary:** all account data. The login part (`account_login`: email and password hash) exists only here and on its standby. If it fails, the account service promotes the standby within seconds; the game servers and the regional replicas follow. People who are playing notice nothing.
- **Regional profile replicas:** nicknames, roles, friends, who is online, and the leaderboard, copied with logical replication.
- **Realm primaries:** all writes of a realm. A commit waits for the synchronous standby. Moderators read from the asynchronous replica.
- **The town** of each realm is one loop in the game server that runs in ticks, 5 times a second. Clients send only inputs (a key, a chat message, a trade). The server applies the rules, hands saves to background jobs and tells each player what is new: positions over UDP, everything that must arrive over a WebSocket ([details](#network-traffic-during-play)). The loop never waits for a database, so people can still walk during a failover. XP, gold and chat are shown only after the realm primary has committed them.
- **Backups:** the game servers back up their realms from the async replicas, the account service the global database. The files are encrypted and stay on the machine of their site, in a Docker volume.
- **`topology.toml`** lists which node holds what. Every service and tool reads it.

### Code layout

| Path | Contents |
|---|---|
| `sql/` | table definitions of the global, profile replica and realm databases |
| `docker/`, `compose*.yml` | replication setup and containers |
| `crates/common` | topology, roles and tokens, password hashing, errors, API types, town map, world connection |
| `crates/account-service` | sign-up, login, staff actions, account deletion with two-phase commit |
| `crates/game-server` | characters, the 2D world (`tick.rs` rules, `socket.rs` connections, `udp.rs` positions, `saves.rs` reports to admins), training, trading, chat, friends, guilds, online status, leaderboard push, world editor, backups, failover |
| `crates/client` | the desktop client |
| `crates/tools` | `patch_static`, `seed`, `demo_trades`, `orphan_check`, `crowd`, `traffic`, `backup` |
| `scripts/` | tests, failover demo and deployment |

Every function has a comment that describes its inputs and outputs; `scripts/check_docs.sh` checks that none is missing.

## Network traffic during play

The feedback on Part 1 pointed out that the design document doesn't say how data is updated and queried during play, or how the constant traffic between clients and servers is kept small. This chapter describes how the prototype does it, what it costs, and what isn't solved.

### The tick

The game runs on **ticks** of 200 ms. In each one, the server takes the inputs that have arrived, moves everybody by at most one tile, and sends each player what is new for them. The town is kept in memory. A client never talks to a database, and the tick never waits for one.

| Action | Client sends | Database work | Who is told |
|---|---|---|---|
| Walk | one message when a key goes down, one when it is released | none at that moment; every 10 s one statement saves the positions of all who moved | everybody who sees it |
| Train | one message to start, one to stop | one transaction every 2 s | XP and gold: only the player |
| Trade | one message | one transaction that locks both characters | both players |
| Chat | one message | a check for a mute, one insert | everybody in the realm |
| Click a player | one message | one lookup | only who clicked |
| Talk to an NPC | one message | none | only the player |
| Ask to be friends, or invite to a guild | one message, and one for the answer | one short transaction for each, on the global or the realm's primary | both players; the guild if somebody joins |
| Stand still | nothing | none | nobody |

In the background, the game server checks every player's account every 5 s on the profile replica in its own region, reads the entities of each realm every 5 s, and sends the leaderboard totals to the global database every minute. It also writes there who is online, when somebody comes or goes and every 20 s for all of them in one statement.

### UDP for positions, TCP for the rest

| UDP, may get lost | TCP (one WebSocket per player), always arrives |
|---|---|
| positions, directions, who is training | names, what stands in the town |
| the client's confirmation: "I have tick 1234" | key presses, trades, XP and gold, lookups, chat, NPC lines, the databases' state for admins |

After a lost packet, TCP holds back everything newer until the old one has been sent again. The town would stand still and then jump. With UDP, the next tick simply replaces what was lost. A trade must not get lost, and TCP takes care of that.

**How a lost packet heals.** A packet holds absolute positions, never steps, so a newer one replaces it, and one that comes late is ignored. One case needs care: somebody takes a last step and then stands still, and exactly that packet is lost. So the client confirms the newest tick it has, and the server sends everything that has changed since that tick, again in every tick until it is confirmed.

**If UDP is blocked,** in either direction, the same packets also go over the WebSocket after 2 seconds, until UDP works again. The game servers use the same port number for both (8081 and 8082).

**Try it:** `cargo run -p client -- --udp-loss 30` throws away 30 % of the UDP packets in both directions. The side panel counts them, and everybody still ends up in the right place.

### How the traffic is kept small

- **Inputs, not positions.** A client sends about 30 bytes when a walking key changes and nothing while it is held. More than 100 messages a second, or one over 4 kB, ends the connection.
- **Only what is new.** An update names only the players who have moved, turned, or started or stopped training. If nothing has changed, nothing is sent. The client draws the steps in between by itself.
- **Names once.** All names are sent on entering, then only who comes and who leaves.
- **Only what is near.** Players hear about the part of the town that fits into the largest window (24 × 17 tiles) and one tile around it. `SIGHT_PLAYER`, `SIGHT_MODERATOR` and `SIGHT_ADMIN` of the game server set how many tiles around it, or `all`. Admins see everything by default, because every save is shown to them as a spark that starts at its player.
- **Small packets.** Positions are packed as numbers, about 5 bytes per player, and not as text. A packet stays under 1,200 bytes, so it isn't split on the way.
- **Fixed data is in the client.** The map, the pictures and the skills are never sent. What stands in the town is sent once on entering, and again only when an admin changes it.
- **Only while it is shown.** The friends list is read every 10 s while its tab is open. The guild is read when its tab opens or something has changed; who of its members is in the town costs nothing, because the client knows everybody there.
- **Only to those who need it.** Results of training, trades and lookups go to the players concerned. The state of the databases goes only to admins, and isn't even read while none is in the town.
- **Memory first, database second.** In one minute with 31 players, about 2,000 steps and turns cause 6 database writes. XP and gold must not be lost, so they are committed one by one, about 10 transactions a second.

### Measurements

`traffic` joins a town as an ordinary player, stands still and counts what arrives. The game server writes its own total into its log every minute.

```bash
scripts/crowd.sh silverpine --count 30
cargo run -p tools --bin traffic -- silverpine
```

The first version sent the full list of players, with names and as text, in every update over the WebSocket:

| Players in the town | To each player, first version | To each player now | From the server, first version | From the server now |
|---|---|---|---|---|
| 1, standing still | 0 | 0 | 0 | 0 |
| 11 | 4,313 B/s | 59 B/s | 47 kB/s | 1.0 kB/s |
| 31 | 12,966 B/s | 143 B/s | 402 kB/s | 5.0 kB/s |
| 61 | 25,421 B/s | 262 B/s | 1,551 kB/s | 14.8 kB/s |

Measured on one computer over at least a minute, without the headers of UDP, TCP and IP (28 bytes for each UDP packet, at most 5 packets a second). The totals now include everything the server sends to the players; those of the first version are the lists alone. Entering costs another 3 to 5 kB, once.

What each step brings, for one of 31 players:

| | B/s |
|---|---|
| The full list as text | 12,966 |
| Only changes, still as text with names (calculated from the first version's messages) | 2,900 |
| Names once and packed as numbers | 152 |
| Only what is near | 143 |

The last step saves little for this player, who stands in the middle of a small town and sees most of it. For all 31 together it saves 28 % of the positions.

### What isn't solved

- **In a crowded place the traffic still grows with the square of the players,** because everybody there sees everybody else move. It is a much smaller square now: the server sends 14.8 kB/s for 61 players. With 1,000 players in the same town it would send about 3 MB/s (calculated from this, not measured), where the first version would have needed 420 MB/s.
- **Players wait for the server to see their own steps.** On the local network a key press shows after about 114 ms (median). From another continent the round trip comes on top.
- **The packets aren't encrypted,** like everything else in the prototype. A random key names the player in each packet, so a stranger can't take part, but somebody who can read the traffic could.

Next steps:

1. **Show the player's own steps at once** and correct them if the server disagrees.
2. **More zones.** Today the town is the only one. A forest, a dungeon or a second town would each have a map and players of its own, and a player would hear only about the zone they are in. A big world would then cost each player no more than one zone does.
3. **Everything in the town over UDP, except the chat.** A lost packet could then no longer delay a trade or a key press. Those messages would need numbers and would be repeated until they are confirmed.

## From Part 1 to the code

| Part 1 | Implementation | Checked by |
|---|---|---|
| §2.1, Table 1, §4.2: roles and rights | `common/src/auth.rs`, `common/src/extract.rs` | `account-service/tests/moderation.rs`, `admin.rs` |
| Fig 1: login | `account-service/src/lib.rs`, `client/src/screens/login.rs` | `account-service/tests/api.rs` |
| Fig 2: region and realm selection | `game-server/src/realms.rs`, `social.rs`, `client/src/screens/realm_select.rs` | `game-server/tests/realms.rs` |
| §2.1: players see limited info about others | `game-server/src/realms.rs` (`public_character`), `client/src/screens/player_card.rs` | `game-server/tests/play.rs` |
| §2.1, Table 2: players add friends (global) and join guilds (realm) | `game-server/src/friends.rs`, `presence.rs`, `guild.rs`, `client/src/friends.rs`, `guild.rs`, `requests.rs` | `game-server/tests/friends.rs`, `presence.rs`, `guild.rs` |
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
| §3.4: automatic failover of a realm | `common/src/cluster.rs`, `game-server/src/failover.rs`, `scripts/fail_realm.sh`, `reset_realm.sh` | `game-server/tests/failover.rs` |
| §3.4: the global standby takes over | `common/src/cluster.rs`, `account-service/src/main.rs`, `game-server/src/subscription.rs`, `scripts/fail_global.sh`, `reset_global.sh` | `tools/tests/global_failover.rs` |
| §4.1: integrity constraints | `sql/*.sql` | `scripts/test_schema.sh` |
| §4.1: daily encrypted backups, restoring | `common/src/backup.rs`, `game-server/src/backup.rs`, `account-service/src/backup.rs`, `client/src/screens/backups.rs`, `scripts/reset_realm.sh` | `game-server/tests/backup.rs`, `account-service/tests/backup.rs`, `scripts/test_total_loss.sh` |
| §4.1: characters without an account | `tools/src/orphans.rs`, `orphan_check` | `tools/tests/orphan_check.rs` |
| §4.1: password hashes, masked emails, audit log | `common/src/password.rs`, `auth.rs`, both `moderation.rs` | `account-service/tests/moderation.rs` |
| §4.3: locking order, deadlock detection and retry, timeouts | `game-server/src/play.rs`, `tools/src/bin/demo_trades.rs` | `game-server/tests/play.rs` |
| §4.3: two-phase commit, also for a guild that loses its leader | `account-service/src/delete.rs` | `account-service/tests/admin.rs` |
| Feedback on Part 1: traffic during play | `common/src/packet.rs`, `udp.rs`, `world_msg.rs`, `game-server/src/tick.rs`, `udp.rs`, `socket.rs` | `game-server/tests/udp.rs`, `tick.rs` (lost packets), `tools/src/traffic.rs` |

### See it happen

```bash
cargo run -p tools --bin demo_trades -- --ordered      # fixed lock order: no deadlocks
cargo run -p tools --bin demo_trades -- --unordered    # deadlocks, detected and retried
cargo run -p tools --bin orphan_check                  # characters without an account
cargo run -p tools --bin traffic -- silverpine         # what the game server sends to one player
scripts/fail_realm.sh silverpine                       # crash a primary; the standby takes over
scripts/reset_realm.sh silverpine                      # rebuild the cluster, keeping its data; no saves until it is done
scripts/fail_global.sh                                 # crash the global primary; play goes on, logging in works again after seconds
scripts/reset_global.sh                                # rebuild the global cluster
docker compose exec game-server-eu backup list silverpine    # the backups of a realm
scripts/reset_realm.sh silverpine <backup id>          # rebuild it from a backup, even if all its databases are gone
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
- **Encryption (§4.1):** no TLS, and the databases themselves aren't encrypted on the disk. The backups are.
- **Restoring any moment (§4.1):** a realm can be restored to one of its backups, but not to a moment in between; that would need a continuous archive of the transaction log.
- **A second global site:** the global standby is on the same VM as its primary. While that VM is down, nobody can log in; people who are playing play on. While only the standby is away, logging in works, but sign-ups and staff actions wait for it.
- **Gameplay:** no 3D world or combat. Playing means walking around a 2D town, training skills, trading gold, chatting, and making friends and guilds. Monsters can't be fought, NPCs don't move, and the ground of the town can't be edited. Guilds have no chat of their own.
- **Chapter 5:** no GDPR data export, age rating or DDoS protection. Account deletion is an admin action.

**Simplified**
- **Backups stay at their site:** if the whole machine of a region is lost, its backups are lost too. A real deployment would copy them somewhere else.
- **One physical host:** the sites are separate VMs but share a server, so latency between continents and the loss of a data centre are not measured.
- **NA has one realm,** and there are only two regions.
- **Failover is decided by one service alone:** the realm's game server, or the account service. If only the network between them breaks, it could promote the standby while the old primary still runs. A real deployment would use a quorum.
- **After a failover** the realm runs without a synchronous standby, and its asynchronous replica stops updating, until `reset_realm.sh` has rebuilt the cluster. Until then a second crash could lose data, and moderators see old data for that realm.
- **Deleting an account needs every realm database and its synchronous standby.** If one is down, the deletion is refused and nothing changes.
- **One zone:** each realm's world is a single town. In a very crowded town the traffic would still grow with the square of the players, see [Network traffic during play](#network-traffic-during-play).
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
| [ring](https://github.com/briansmith/ring) | encrypting the backups | Apache-2.0 and ISC |
| [tungstenite](https://github.com/snapview/tungstenite-rs) | WebSocket client | MIT or Apache-2.0 |
| [jsonwebtoken](https://github.com/Keats/jsonwebtoken) | login tokens | MIT |
| [argon2](https://github.com/RustCrypto/password-hashes) | password hashing, the backups' keys | MIT or Apache-2.0 |
| [serde](https://github.com/serde-rs/serde), [serde_json](https://github.com/serde-rs/json), [toml](https://github.com/toml-rs/toml) | JSON and configuration files | MIT or Apache-2.0 |
| [clap](https://github.com/clap-rs/clap) | command-line options | MIT or Apache-2.0 |
| [rand](https://github.com/rust-random/rand) | mock data | MIT or Apache-2.0 |
| [anyhow](https://github.com/dtolnay/anyhow), [thiserror](https://github.com/dtolnay/thiserror) | error handling | MIT or Apache-2.0 |
| [tracing, tracing-subscriber](https://github.com/tokio-rs/tracing) | logging | MIT |

The replication, failover and two-phase commit setup follows the PostgreSQL 17 manual: [streaming replication and failover](https://www.postgresql.org/docs/17/warm-standby.html), [logical replication](https://www.postgresql.org/docs/17/logical-replication.html), [`PREPARE TRANSACTION`](https://www.postgresql.org/docs/17/sql-prepare-transaction.html) and [explicit locking](https://www.postgresql.org/docs/17/explicit-locking.html).
