# DIS project – conversation export (for continuing in a new Claude session)

Paste this file into a new session, or put it in the repo (for example as `docs/part1/CONVERSATION.md`), and say "continue from this".

## Who and what
- Student: Jeremias (Jere) Wahlsten, LUT University, course CT80A0000 Data-Intensive Systems. Working solo.
- Project: design a service that uses distributed databases. It has two parts, A/1 and B. Only Part 1's instructions have been shared so far.
- Repo: JermuWallu/DIS_project (GitHub).

## Part 1 assignment (verbatim requirements, condensed)
Deliverables: (1) a PDF design document with team member names (non-PDF = penalty), and (2) a presentation video of max 7 min, done as an enthusiastic "sales pitch" to customers or investors and focused on marketable aspects. Slides don't need to be submitted.
The document must include:
- service description, and requirements/reasons for using distributed DBs
- users and their user interfaces as mock-up images: group size + 1, so 4 for a solo student, each showing a different functionality
- the distributed DB architecture with justification (specific technologies only required for teams of 4–5)
- a high-level data model (conceptual schema)
- fragmentation and replication: how and why data is distributed; what is replicated and with which protocol
- data and access control
- concurrency control and deadlocks
- (teams of 4–5 only) other aspects such as laws, standards and third-party APIs
Template: LUT "DIS project p1 template.docx" (cover, AI-use declaration, TOC, chapters 1–5, References).

## What was done, in order
1. Made a checklist of the document's contents.
2. Chose a concept: a fictional MMORPG inspired by RuneScape/WoW. Confirmed a video game fits well (regions/realms map naturally to distribution).
3. The user answered the design questions:
   - Name: World of Amazing Heroes (abbreviated WOAH in the final doc). Fantasy MMORPG with skills to level, combat and guilds. Free to play; premium is out of scope. Desktop client, not a functioning game.
   - Each region has servers (realms), and each realm has its own database.
   - One global account DB that every realm reads from. Accounts hold email, hashed password, nickname and admin/moderator rights.
   - Friends list and leaderboards are cross-realm/global. Characters are per realm and never overlap. Several characters per realm.
   - Character data: skill levels, XP (total/global XP is a sum, and a stored column is "nice to have") and gold. No inventory (too complex).
   - Priorities: low latency, high availability, scalability, fault tolerance.
   - Roles: player (plays); moderator (player + sees players, logs etc.); admin (moderator + spawn/create/delete things).
   - UIs: login, region selection, moderator screen, admin screen.
4. Generated 4 UI mock-ups (HTML rendered to PNG), an architecture diagram and a Mermaid ER diagram.
5. Built a 14-slide Claude Slides deck: "World of Amazing Heroes — Distributed Database Design" (private artifact in the user's claude.ai account, with speaker notes).
6. Drafted the full document in the LUT template, with Claude's assumptions highlighted yellow and the user's inputs highlighted cyan.
7. The user edited the draft in LibreOffice. Claude then restored the template styles (headings, TOC, numbering), rebuilt the TOC, moved the AI declaration back after the cover, added back a generic 4.3 Concurrency and deadlocks, removed dangling references (Özsu citation, "Section 4.3" link), and fixed typos.
8. Packed repo-ready files: DIS_project_repo_files.zip, with the folder layout `docs/part1/...` and a NOTES.md inside.

## Final design (as in the submitted-ready document)
- Architecture: homogeneous distributed DB with two layers.
  - Global layer: global account service + global accounts DB (login data, nickname, role, friends, leaderboard, account audit log). Primary + synchronous standby (second availability zone) + asynchronous read replica in each region.
  - Regional layer: a game-server cluster per region and one DB per realm (characters, skills, gold, guilds, world entities). Each realm DB has a sync standby + an async replica. Static game data is copied to every realm DB.
- Data model entities: Account, Friendship, Leaderboard entry, Audit log, Region, Realm, Character (gold with CHECK ≥ 0, optional total_xp), Skill, Character skill, Guild, Guild member, World entity.
- Fragmentation: horizontal by realm_id (Character, Guild, GuildMember, WorldEntity), with derived horizontal fragmentation for CharacterSkill. Account is split vertically: the login part (email, password_hash) stays at the global primary only, and the profile part (nickname, role, status) is replicated. Static data is fully replicated. The fragmentation is complete, reconstructable and disjoint.
- Replication: primary-copy (single-master) everywhere. Synchronous standbys protect gold and progress, and asynchronous replicas serve fast reads. The leaderboard is pushed by realms every minute (eventual consistency). Failover promotes the standby.
- Data control: integrity constraints (the cross-DB account_id is checked by the service plus a background job), salted password hashes, masked emails for moderators, TLS + encryption at rest, daily backups + continuous log archiving (point-in-time recovery), audit log.
- Access control: login via the global account service, which issues a token checked by game servers and staff tools. RBAC (Table 1: player / moderator / admin rights).
- Concurrency (kept generic on purpose): locking, versioned reads (MVCC-style), and two-phase commit for rare cross-DB operations such as account deletion. Deadlocks: example A locks char 1 and waits for 2 while B locks 2 and waits for 1. Solutions: prevention (fixed lock order), detection (cancel and retry), timeouts.
- Other aspects (optional, kept short): GDPR, PEGI age rating and moderation, DDoS protection and a future payment provider.

## Removed by the user on purpose (do not re-add unless asked)
- Data-centre cities (Helsinki, Frankfurt, Virginia, Singapore), realm counts, player-count targets
- The PostgreSQL/Patroni technology paragraph and the rejected-alternatives paragraph
- The References chapter and all citations
- Detailed concurrency mechanics

## Files (from this session's outputs)
- `DIS_project_part1.docx`: FINAL document. Open it in Word, click Yes to update fields, then export the PDF to submit.
- `DIS_project_part1_preview.pdf`: preview render
- `DIS_project_repo_files.zip`: `docs/part1/` with the docx, preview PDF, design.md (text copy), NOTES.md, figures/*.png and figures/src/ (mock-up HTML/CSS, arch.html, er.mmd, render scripts)
- Older drafts (superseded): `World_of_Amazing_Heroes_Part1_DRAFT.docx/.pdf`

## Open items / next steps
1. Update the slide deck to match the final document: remove the city names, simplify concurrency to match 4.3, and make the cover say "Jeremias Wahlsten".
2. Record the ≤7 min sales-pitch video: enthusiastic, aimed at customers/investors, focused on marketability (always online, low lag, one account everywhere, scales with players, safe data).
3. Export the final PDF from Word and submit it with the video.
4. Part B: instructions not shared yet.
