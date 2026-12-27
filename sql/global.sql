-- Global accounts database (Part 1 §3.1 "global layer", Table 2 "Global" entities).
--
-- Applied once on the global primary by docker/postgres/init-global.sh; the synchronous
-- standby gets it through physical replication.
--
-- Account is split vertically (Part 1 §3.3, Table 3):
--   account_login   email + password hash; stays on the global primary (and its standby) only
--   account_profile nickname, role, status; published to the regional replicas (profile_pub)
-- Both fragments share account_id, so Account = account_login ⋈ account_profile.

CREATE TABLE account_profile (
    account_id    bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    nickname      text        NOT NULL UNIQUE CHECK (char_length(nickname) BETWEEN 3 AND 16),
    role          text        NOT NULL DEFAULT 'player' CHECK (role IN ('player', 'moderator', 'admin')),
    status        text        NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'muted', 'banned')),
    warning_count integer     NOT NULL DEFAULT 0 CHECK (warning_count >= 0),
    kicked_at     timestamptz,
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE account_login (
    account_id    bigint PRIMARY KEY REFERENCES account_profile (account_id) ON DELETE CASCADE,
    email         text NOT NULL UNIQUE CHECK (email LIKE '%_@_%'),
    password_hash text NOT NULL
);

CREATE TABLE friendship (
    account_id bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
    friend_id  bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
    since      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, friend_id),
    CHECK (account_id <> friend_id)
);

-- Friend requests that wait for an answer, or were denied a moment ago (then denied_at is set).
-- Accepting one deletes it and adds the friendship in both directions. Not published: the game
-- servers write and read it here, so a denial counts on every realm of every region.
CREATE TABLE friend_request (
    from_id   bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
    to_id     bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
    asked_at  timestamptz NOT NULL DEFAULT now(),
    denied_at timestamptz,
    PRIMARY KEY (from_id, to_id),
    CHECK (from_id <> to_id)
);

-- One row per account and region: each regional game server pushes the summed total_xp of the
-- account's characters on its own realms (Part 1 Table 4, eventual consistency). An account's
-- global total is the sum over regions; the rank is computed when the leaderboard is read.
CREATE TABLE leaderboard_entry (
    account_id bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
    region_id  text        NOT NULL,
    total_xp   bigint      NOT NULL DEFAULT 0 CHECK (total_xp >= 0),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, region_id)
);
CREATE INDEX leaderboard_entry_xp ON leaderboard_entry (total_xp DESC);

-- Who is online, for their friends. Each regional game server writes the rows of its own region, like
-- in leaderboard_entry, and renews seen_at; a row counts for a minute. realm_id and character_name
-- say in which town the account is, and are NULL in the menus.
CREATE TABLE presence (
    account_id     bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
    region_id      text        NOT NULL,
    realm_id       text,
    character_name text,
    seen_at        timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, region_id),
    CHECK ((realm_id IS NULL) = (character_name IS NULL))
);

-- Staff and security actions (Part 1 §4.1). Not published: it stays in the global layer.
-- actor_id/target_id are plain columns (no FK) so the trail survives account deletion.
CREATE TABLE audit_log (
    audit_id   bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    actor_id   bigint,
    action     text        NOT NULL,
    target_id  bigint,
    detail     text        NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX audit_log_target ON audit_log (target_id, created_at DESC);

-- Logical replication of the public profile fragment to every region (Part 1 Table 4:
-- asynchronous read replica in each region). account_login and audit_log are left out.
CREATE PUBLICATION profile_pub
    FOR TABLE account_profile, friendship, leaderboard_entry, presence;
