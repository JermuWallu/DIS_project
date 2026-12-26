# Demo notes (video of at most 10 minutes)

Features in recording order. **Do** is what to click or run, **Point** is what to mention.

## Before recording

- Start the VMs if they are off: `ssh r710`, then `qm start 201`, `202`, `203`
- Reset the data (deletes everything in the VM databases): `scripts/deploy.sh --seed`
- Open two clients: `cargo run -p client -- --account-url http://192.168.1.61:8080`
- Open a terminal in the repository, large font, `deploy.env` not visible
- Every password is `woah-demo`

| Login | Role |
|---|---|
| `hero@example.test` | new player, made during the demo |
| `aria@woah.test` | player on Silverpine |
| `eira@woah.test` | moderator |
| `rowan@woah.test` | admin |

## 1. Architecture (~50 s)

- **Do:** show the architecture part of `README.md`
- **Do:** `scripts/remote.sh global check_replication.sh`
- **Point:** 13 PostgreSQL servers on three VMs: global, EU, NA
- **Point:** synchronous standby, asynchronous regional copies

## 2. Sign-up and split account data (~45 s)

- **Do:** create the account `hero@example.test` / `DemoHero`, sign in
- **Do:** `scripts/remote.sh eu compose exec -T global-replica-eu psql -U postgres -d global -c '\dt'`
- **Point:** email and password hash stay in the global database
- **Point:** regions only get the public profile (vertical fragment)

## 3. Realms and characters (~45 s)

- **Do:** create `Demo Hero` on Silverpine (Europe)
- **Do:** switch to Stonebrook (North America): no character there, create one
- **Point:** characters are split by realm (horizontal fragments)
- **Point:** the panel labels show which database answered

## 4. Training, chat and trade (~45 s)

- **Do:** Aria and Demo Hero both enter Silverpine in separate clients
- **Do:** Aria trains a skill, sends 100 gold to `Demo Hero`, writes in the chat
- **Point:** the chat message shows up in the other client
- **Point:** a trade is one transaction: both sides change or neither does

## 5. Deadlock handling (~35 s)

- **Do:** `scripts/remote.sh eu compose run --rm --no-deps -T game-server-eu demo_trades --unordered --trades 50`
- **Point:** normal trades lock characters in a fixed order; this run turns that off
- **Point:** PostgreSQL detects the deadlocks, the service retries, total gold is unchanged

## 6. Moderator tools (~70 s)

- **Do:** sign in as Eira, *Moderator console*, search for `DemoHero`
- **Do:** write a reason and mute; then try to chat as Demo Hero
- **Point:** the email is masked
- **Point:** characters, activity and chat are read from the async replica, so the game isn't slowed down

## 7. Admin tools (~30 s)

- **Do:** sign in as Rowan, *World editor*, Silverpine: spawn an entity, edit its level, delete it
- **Point:** the lower part shows the live state of each cluster

## 8. Database failover (~100 s)

- **Do:** `scripts/remote.sh eu fail_realm.sh silverpine`, watch the cluster status
- **Do:** train a skill as Demo Hero: it works again in under 10 s
- **Do:** `scripts/remote.sh eu reset_realm.sh silverpine` (~20 s), status returns to *healthy*
- **Point:** the synchronous standby had every committed change, so no gold is lost

## 9. NA region off, and account deletion (~105 s)

- **Do:** `ssh r710 qm shutdown 203` (~20 s), then train on Silverpine: Europe still works
- **Do:** *Moderator console*, delete `DemoHero`: refused after a few seconds
- **Do:** `ssh r710 qm start 203` (~25 s), delete again: succeeds
- **Do:** `scripts/remote.sh global compose run --rm --no-deps -T account-service orphan_check`
- **Point:** deletion uses two-phase commit, so every database deletes or none does
- **Point:** no character is left without an account

## 10. Closing (~30 s)

- **Do:** show the limitations in `README.md`
- **Point:** designed but not built: encryption, backups, automatic failover of the global database

## If something goes wrong

- Running late: skip the `\dt` command (2) and the entity edit (7)
- Silverpine doesn't recover: `scripts/remote.sh eu reset_realm.sh silverpine`
- NA isn't back after a minute: `scripts/remote.sh na compose up -d --wait`
- Data is in a mess: `scripts/deploy.sh --seed`
