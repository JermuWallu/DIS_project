# Demo script (video of at most 10 minutes)

The story: a player signs up and plays in two regions, a moderator and an admin act on the account, and databases fail along the way. Planned length: **9 min 15 s**.

## Before recording

1. Start the VMs if they are off (`ssh r710`, then `qm start 201`, `202`, `203`) and wait for `game-server-na` on port 8082.
2. Reset the data: `scripts/deploy.sh --seed`. This deletes everything in the VM databases.
3. Open two clients: `cargo run -p client -- --account-url http://192.168.1.61:8080`.
4. Open a terminal in the repository, with a large font. Hide `deploy.env` and other windows.
5. Rehearse once with a clock, then repeat step 2.

All passwords are `woah-demo`. Below, **A** and **B** are the two clients and **T** is the terminal.

## 1. What it is (0:00–0:50)

- **Show:** the architecture table and picture in `README.md`.
- **Say:** "WOAH is an online game with one global account and separate realms. Each realm has its own database. Part 2 runs 13 PostgreSQL servers on three virtual machines: global, Europe and North America."
- **T:** `scripts/remote.sh global check_replication.sh`
- **Say:** "The standby is synchronous. The two regional profile copies are asynchronous and run on the other machines."

*Part 1: §3.1, §3.4*

## 2. Sign up and choose a realm (0:50–2:20)

- **A:** *New to the realm? Create a free account* → `hero@example.test`, nickname `DemoHero` → *Create Account*, then sign in.
- **Say:** "The email and password hash stay in the global database. Only the public profile is copied to the regions."
- **T:** `scripts/remote.sh eu compose exec -T global-replica-eu psql -U postgres -d global -c '\dt'`
- **Say:** "There is no login table here. That is the vertical fragment."
- **A:** select Europe and Silverpine, create the character `Demo Hero`. Switch to North America and Stonebrook: the character isn't there. Create `Demo Hero` on Stonebrook too.
- **Say:** "Characters are split by realm. The label on each panel shows which database answered. Friends and the leaderboard come from the regional copy."

*Part 1: Fig 1, Fig 2, §3.3*

## 3. Play (2:20–3:40)

- **B:** sign in as `aria@woah.test`, Europe, Silverpine, choose Aria, *Enter World*. Press *Train* on a skill.
- **A:** go to Silverpine, choose Demo Hero, *Enter World*.
- **B:** send 100 gold to `Demo Hero`, then write in the chat. The message appears in **A** within a few seconds.
- **Say:** "A trade locks both characters in the same order, so two trades can't block each other forever."
- **T:** `scripts/remote.sh eu compose run --rm --no-deps -T game-server-eu demo_trades --unordered --trades 50`
- **Say:** "Here the fixed order is switched off on purpose. PostgreSQL detects the deadlocks, the service retries, and the total gold stays the same."

*Part 1: §4.3*

## 4. Moderator (3:40–4:50)

- **B:** log out, sign in as `eira@woah.test`, open *Moderator console*, search for `DemoHero`.
- **Say:** "The email is masked. The characters, activity and chat are read from the asynchronous replica, so moderators don't slow down the game."
- **B:** write a reason and mute the account.
- **A:** try to send a chat message. It is refused.

*Part 1: Fig 3, §4.1, §4.2*

## 5. Admin and a failing database (4:50–7:00)

- **B:** log out, sign in as `rowan@woah.test`, open *World editor*, Europe, Silverpine. Spawn an entity, edit its level, delete it.
- **Say:** "The lower part shows the live state of each database cluster."
- **T:** `scripts/remote.sh eu fail_realm.sh silverpine`
- **B:** watch Silverpine change to *failover*. It takes less than ten seconds.
- **A:** train a skill. It works again.
- **Say:** "The standby had every committed change, so no gold is lost."
- **T:** `scripts/remote.sh eu reset_realm.sh silverpine` (about 20 s). Keep talking: "This rebuilds the cluster from the promoted standby. The game server switches back by itself."
- **B:** Silverpine is *healthy* again.

*Part 1: Fig 4, §3.4 failover*

## 6. A whole region goes down (7:00–8:45)

- **T:** `ssh r710 qm shutdown 203` (about 20 s)
- **A:** train on Silverpine while NA is off.
- **Say:** "The whole North American machine is off, and Europe doesn't notice."
- **B:** *Moderator console*, search for `DemoHero`, tick the confirmation, *Delete account (2PC)*. It is refused after a few seconds.
- **Say:** "Deleting an account changes every realm, so it uses two-phase commit. One database can't answer, so none of them changes."
- **T:** `ssh r710 qm start 203`. NA is back in about 25 s.
- **B:** delete again. This time it succeeds, on four databases.
- **T:** `scripts/remote.sh global compose run --rm --no-deps -T account-service orphan_check`
- **Say:** "No character is left without an account."

*Part 1: fault tolerance in Chapter 1, §4.1, §4.3*

## 7. Closing (8:45–9:15)

- **Show:** the limitations in `README.md`.
- **Say:** "Encryption, backups and automatic failover of the global database are designed but not built. The README links every part of the design to its code and test."

## If something goes wrong

| Problem | Do this |
|---|---|
| Running late | Skip the entity edit in 5 and the `\dt` command in 2 |
| Silverpine doesn't recover | `scripts/remote.sh eu reset_realm.sh silverpine`, then record that part again |
| NA isn't back after a minute | `scripts/remote.sh na compose up -d --wait` |
| The data is in a mess | `scripts/deploy.sh --seed` |
