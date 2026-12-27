# Demo notes (video of at most 10 minutes)

Features in recording order. **Do** is what to click or run, **Point** is what to mention. The times are for the finished video (9 min 45 s): cut or speed up the waiting in 5, 10 and 11.

## Suggested setup

None of this is required; it is one way to get a lively town for the demo.

- If the VMs are off, you can start them with:

  ```bash
  ssh r710 qm start 201
  ssh r710 qm start 202
  ssh r710 qm start 203
  ```

- For a clean start, you could reset the data (this deletes everything in the VM databases):

  ```bash
  scripts/deploy.sh --seed
  ```

- To fill Silverpine with players, you could run:

  ```bash
  scripts/remote.sh global crowd.sh silverpine --count 30
  ```

- Two open clients are handy, for example:

  ```bash
  cargo run -p client -- --account-url http://192.168.1.61:8080
  ```

- A good window size shows all three pedestals while you stand at the campfire on the square
- A terminal in the repository with a large font is easier to read; `deploy.env` is better kept out of view
- The measuring tool starts at once if you build it first: `cargo build -p tools`. It logs in as Aria, so somebody else is the better choice for playing meanwhile
- Every password is `woah-demo`, and the arrow beside the email field lists the emails. Suggested logins:

| Login | Role |
|---|---|
| `hero@example.test` | new player, made during the demo |
| `aria@woah.test` | player on Silverpine (used by the measuring tool) |
| `kelvorn@woah.test` | player on Silverpine |
| `eira@woah.test` | moderator |
| `rowan@woah.test` | admin |

## 1. Architecture (~60 s)

- **Do:** show the three architecture slides: [1](slides/1-arch1.png), [2](slides/2-arch2.png), [3](slides/3-arch3.png), or pages 1 to 3 of [all slides as a PDF](slides/woah-slides.pdf)
- **Do:** check the replication:

  ```bash
  scripts/remote.sh global check_replication.sh
  ```

- **Point:** 13 PostgreSQL servers on three VMs: global, EU, NA
- **Point:** synchronous standby, asynchronous regional copies

## 2. Sign-up and split account data (~35 s)

- **Do:** create the account `hero@example.test` / `DemoHero`, sign in
- **Do:** list the tables in the EU copy of the global database:

  ```bash
  scripts/remote.sh eu compose exec -T global-replica-eu psql -U postgres -d global -c '\dt'
  ```

- **Point:** email and password hash stay in the global database
- **Point:** regions only get the public profile (vertical fragment)

## 3. Realms and characters (~30 s)

- **Do:** create `Demo Hero` on Silverpine (Europe)
- **Do:** switch to Stonebrook (North America): no character there, create one
- **Point:** characters are split by realm (horizontal fragments)
- **Point:** the panel labels show which database answered

## 4. The town (~70 s)

- **Do:** Demo Hero enters Silverpine: walk with WASD, walk into a tree, press E at the campfire
- **Do:** walk up to a soldier north of the square, press E: he answers, only you hear it
- **Do:** Enter, write `give me money`: 30 players pay at once
- **Do:** click somebody: a popup shows who it is; give 100 gold
- **Point:** clients send only key presses; the server decides everything, in ticks, 5 times a second
- **Point:** XP and gold show only after the realm's primary has committed them
- **Point:** 30 transactions change the same row at once, and each one counts exactly once
- **Point:** the popup shows only name, guild and level: Part 1 allows limited info

## 5. Network traffic (~85 s)

- **Do:** show the slide [*Network traffic: one tick every 200 ms*](slides/4-net1.png), page 4 of the PDF
- **Do:** `cargo run -q -p tools --bin traffic -- silverpine --seconds 8 --account-url http://192.168.1.61:8080`
- **Do:** open `cargo run -p client -- --account-url http://192.168.1.61:8080 --udp-loss 30` as Demo Hero and a normal client as Kelvorn, both at the same place: people walk to the same tiles in both, and the panel of the first one counts the lost packets. Then give Kelvorn 100 gold
- **Do:** show the slide [*What it costs*](slides/5-net2.png), page 5 of the PDF
- **Point:** this answers the feedback on Part 1: how data is updated and queried during play, and how the traffic is kept small
- **Point:** the game runs on ticks of 200 ms; walking never waits for a database; positions are saved every 10 s, XP and gold at once
- **Point:** positions go over UDP: a packet may get lost, because the next one has the new positions. What must arrive goes over TCP: keys, trades, XP, chat
- **Point:** a packet names only players who have moved and are near, about 5 bytes each
- **Point:** not solved: a crowd in one place still costs the square of its players
- **Point:** next steps: show your own steps at once, more zones, everything but the chat over UDP

## Optional: friends and a guild (~40 s)

Shows best here, while Demo Hero and Kelvorn stand in the same town in two clients. If you show it, leave out the `\dt` command (2) and stopping the standby (9), so the video stays under 10 minutes.

- **Do:** as Demo Hero, click Kelvorn, *Add friend*; as Kelvorn, click *Accept* in the popup
- **Do:** open the *Friends* tab: Kelvorn is online, with realm and character
- **Do:** in the *Guild* tab, found a guild; click Kelvorn, *Invite to guild*; Kelvorn accepts; make Kelvorn a Warden with the gear beside the name
- **Point:** you can only ask somebody you meet; after a denial you have to wait 5 minutes
- **Point:** friends belong to the account and are in the global database; a guild belongs to characters and is in the realm's database
- **Point:** the status also crosses regions: each region writes its own players, and logical replication carries them over
- **Point, in section 11:** deleting DemoHero also passes the guild on to Kelvorn, in the same two-phase commit

## 6. Deadlock handling (~40 s)

- **Do:** run 50 trades without the lock order:

  ```bash
  scripts/remote.sh eu compose run --rm --no-deps -T game-server-eu demo_trades --unordered --trades 50
  ```

- **Point:** normal trades lock characters in a fixed order; this run turns that off
- **Point:** PostgreSQL detects the deadlocks, the service retries, total gold is unchanged

## 7. Moderator tools (~35 s)

- **Do:** sign in as Eira, *Moderator console*, search for `Demo Hero` (the character; the nickname `DemoHero` works too)
- **Do:** write a reason and mute; then try to chat as Demo Hero: refused at once
- **Point:** the email is masked
- **Point:** nicknames are in the global database, characters in their realm's: the search asks both
- **Instead of searching:** enter Silverpine as Eira, click the player, *Moderator page*; only staff see the account there
- **Point:** characters, activity and chat are read from the async replica, so the game isn't slowed down

## 8. World editor (~30 s)

- **Do:** sign in as Rowan, *World editor*: click a free tile near Demo Hero, place a *Forest Wolf*, drag it somewhere else
- **Do:** show the other client: the wolf stands there, and nobody can walk through it
- **Point:** Part 1 Fig 4: an admin changes the realm's database, and every player of the realm sees it
- **Point:** the database allows one entity per tile; every change is in the audit log

## Optional: back up and restore a realm (~40 s)

Shows best here, with Demo Hero still in Silverpine in the other client. If you show it, leave out something of about the same length (see *Running late* below), so the video stays under 10 minutes.

- **Do:** as Rowan, in the *World editor*, scroll to *Backups of Silverpine*, press *Back up now*
- **Do:** place another *Forest Wolf*, or give away some gold as Demo Hero
- **Do:** press *Restore* beside the newest backup, then *Yes*
- **Do:** show the other client: the countdown, then the realm selection with *restoring*, then *Silverpine is open again*. Enter: the wolf is gone, the gold is back
- **Point:** Part 1 wants every database backed up daily; the 3 newest are kept, and those made by hand stay
- **Point:** the backup is read from the async replica, so the players' database isn't slowed down, and it is encrypted
- **Point:** nobody is in the realm while its rows are replaced, in one transaction; standby and replica follow by themselves
- **Point:** accounts deleted since the backup don't come back

## 9. The databases in the town (~50 s)

- **Do:** as Rowan, enter Silverpine, train at the campfire; press C twice
- **Do:** stop the standby; saves circle the primary:

  ```bash
  scripts/remote.sh eu compose stop silverpine-standby
  ```

- **Do:** start it again; they all finish:

  ```bash
  scripts/remote.sh eu compose start silverpine-standby
  ```

- **Point:** only admins get this view (Part 1 Table 1); each crystal is a real PostgreSQL server
- **Point:** gold = saved on primary and standby, blue = has reached the async replica; the times shown are real, only the flight is slowed down
- **Point:** synchronous replication: without the standby nothing counts as saved

## 10. Database failover (~60 s)

- **Do:** stay in the town as Rowan and keep training:

  ```bash
  scripts/remote.sh eu fail_realm.sh silverpine
  ```

- **Do:** wait for the standby's crystal to turn into the primary (~5 s); training goes on by itself, now "primary only"
- **Do:** rebuild the realm (~20 s): three crystals again. Saves turn red meanwhile: the realm refuses them while its data is copied, so none is lost

  ```bash
  scripts/remote.sh eu reset_realm.sh silverpine
  ```

- **Point:** people can still walk while no database answers
- **Point:** the synchronous standby had every committed change, so no XP or gold is lost, and the wolf from the world editor is still there
- **Point:** the replica is out of date until the realm is rebuilt

## Optional: the global database fails (~35 s)

Shows best here, right after the realm's failover. If you show it, leave out something of about the same length.

- **Do:** keep Rowan training in the town, and crash the global primary:

  ```bash
  scripts/remote.sh global fail_global.sh
  ```

- **Do:** log in with the other client: refused for a few seconds, then it works
- **Do:** as Rowan, *World editor*, *Database cluster status*: the global group is in *failover*, and both regional copies follow the standby
- **Do:** rebuild it:

  ```bash
  scripts/remote.sh global reset_global.sh
  ```

- **Point:** people play on, because each region checks accounts in its own copy
- **Point:** the account service decides, with the same code as the game servers for their realms
- **Point:** the regional copies go on from the promoted standby without a gap (PostgreSQL 17 *failover slots*)

## 11. NA region off, and account deletion (~65 s)

- **Do:** shut the NA VM down (~20 s), then look at the town: Europe still plays

  ```bash
  ssh r710 qm shutdown 203
  ```

- **Do:** *Moderator console*, delete `DemoHero`: refused after a few seconds
- **Do:** start the NA VM (~25 s), delete again: succeeds

  ```bash
  ssh r710 qm start 203
  ```

- **Do:** check for orphaned characters:

  ```bash
  scripts/remote.sh global compose run --rm --no-deps -T account-service orphan_check
  ```

- **Point:** deletion uses two-phase commit, so every database deletes or none does
- **Point:** no character is left without an account

## 12. Closing (~25 s)

- **Do:** show the limitations in `README.md`
- **Point:** designed but not built: encrypted connections, restoring to any moment

## If something goes wrong

- Running late: skip the `\dt` command (2) and stopping the standby (9)
- Time left: friends and a guild (after 5), or in the *World editor*, give a soldier a name and the role *Towner*, then talk to him again
- The crowd is gone or stuck:

  ```bash
  scripts/remote.sh global crowd.sh silverpine --count 30
  ```

- The global database doesn't recover:

  ```bash
  scripts/remote.sh global reset_global.sh
  ```

- Silverpine doesn't recover:

  ```bash
  scripts/remote.sh eu reset_realm.sh silverpine
  ```

- The town stays empty: the client is older than the servers, build it again (`cargo run` does it)
- NA isn't back after a minute:

  ```bash
  scripts/remote.sh na compose up -d --wait
  ```

- Data is in a mess:

  ```bash
  scripts/deploy.sh --seed
  ```
