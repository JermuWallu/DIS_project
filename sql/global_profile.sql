-- Schema of a regional replica of the global database (global-replica-eu / -na).
--
-- Applied by docker/postgres/init-subscriber.sh *before* the subscription is created, because
-- logical replication copies rows, not DDL. It holds only the tables of publication profile_pub;
-- there is deliberately no account_login here (vertical fragmentation, Part 1 §3.3).
--
-- Column names and types must match sql/global.sql. Foreign keys are omitted: the publisher
-- already enforces them, and the apply worker would not fire them anyway.

CREATE TABLE account_profile (
    account_id    bigint PRIMARY KEY,
    nickname      text        NOT NULL UNIQUE,
    role          text        NOT NULL,
    status        text        NOT NULL,
    warning_count integer     NOT NULL,
    kicked_at     timestamptz,
    created_at    timestamptz NOT NULL
);

CREATE TABLE friendship (
    account_id bigint      NOT NULL,
    friend_id  bigint      NOT NULL,
    since      timestamptz NOT NULL,
    PRIMARY KEY (account_id, friend_id)
);

CREATE TABLE leaderboard_entry (
    account_id bigint      NOT NULL,
    region_id  text        NOT NULL,
    total_xp   bigint      NOT NULL,
    updated_at timestamptz NOT NULL,
    PRIMARY KEY (account_id, region_id)
);
CREATE INDEX leaderboard_entry_xp ON leaderboard_entry (total_xp DESC);

CREATE TABLE presence (
    account_id     bigint      NOT NULL,
    region_id      text        NOT NULL,
    realm_id       text,
    character_name text,
    seen_at        timestamptz NOT NULL,
    PRIMARY KEY (account_id, region_id)
);
