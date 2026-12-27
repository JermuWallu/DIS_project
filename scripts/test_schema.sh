#!/bin/bash
# Acceptance test for Task 3: schemas and integrity constraints (Part 1 Table 2–3, §4.1).
#
# Input:  none. Expects the compose stack up (empty or seeded).
# Output: PASS/FAIL lines on stdout; exit code 0 only if every check passes.
#
# Checks:
#   1. placement: each entity exists only in the DB that Table 3 assigns it to
#   2. global constraints: unique email and nickname, role values, no self-friendship
#   3. realm constraints: gold >= 0, realm_id pinned to the DB's own realm, FKs inside the DB,
#      chat body length, skill level range
#   4. the regional subscribers finished their initial copy (every table in state 'r')
# Every write runs inside BEGIN … ROLLBACK, so the test leaves no data behind.
set -uo pipefail
cd "$(dirname "$0")/.."

REALMS=(silverpine ironhollow stonebrook)
failures=0

# psql_on SERVICE DB SQL -> runs SQL, prints unaligned tuples; stderr is passed through.
psql_on() {
	docker compose exec -T "$1" psql -U postgres -d "$2" -X -A -t -v ON_ERROR_STOP=1 -c "$3"
}

# check NAME EXIT-CODE -> prints PASS/FAIL and counts failures.
check() {
	if [ "$2" -eq 0 ]; then echo "PASS  $1"; else echo "FAIL  $1"; failures=$((failures + 1)); fi
}

# expect_error NAME SERVICE DB SQL PATTERN -> PASS if SQL fails with an error matching PATTERN.
expect_error() {
	local err
	err=$(psql_on "$2" "$3" "BEGIN; $4; ROLLBACK;" 2>&1 >/dev/null)
	grep -Eq "$5" <<<"$err"; check "$1" $?
	[ $? -eq 0 ] || echo "      got: ${err:-<no error>}"
}

# expect_ok NAME SERVICE DB SQL -> PASS if SQL succeeds (rolled back afterwards).
expect_ok() {
	local err
	err=$(psql_on "$2" "$3" "BEGIN; $4; ROLLBACK;" 2>&1 >/dev/null)
	[ -z "$err" ]; check "$1" $?
	[ -z "$err" ] || echo "      got: $err"
}

# tables SERVICE DB -> prints the public table names, comma-separated and sorted.
tables() {
	psql_on "$1" "$2" "SELECT string_agg(tablename, ',' ORDER BY tablename) FROM pg_tables WHERE schemaname = 'public';"
}

# --- 1. placement ------------------------------------------------------------------
GLOBAL_TABLES="account_login,account_profile,audit_log,friend_request,friendship,leaderboard_entry,presence"
PROFILE_TABLES="account_profile,friendship,leaderboard_entry,presence"
REALM_TABLES="activity_log,audit_log,character,character_skill,chat_message,entity_template,guild,guild_invite,guild_member,realm,region,skill,world_entity"

[ "$(tables global-primary global)" = "$GLOBAL_TABLES" ]; check "global primary holds exactly the global tables" $?
for rep in global-replica-eu global-replica-na; do
	[ "$(tables "$rep" global)" = "$PROFILE_TABLES" ]; check "$rep holds exactly the profile tables" $?
done
for r in "${REALMS[@]}"; do
	[ "$(tables "$r-primary" "$r")" = "$REALM_TABLES" ]; check "$r holds exactly the realm + static tables" $?
done

# --- 2. global constraints -------------------------------------------------------------
NEW_ACC="INSERT INTO account_profile (nickname) VALUES ('probe_a'), ('probe_b')"
expect_error "nickname is unique" global-primary global \
	"$NEW_ACC; INSERT INTO account_profile (nickname) VALUES ('probe_a')" "account_profile_nickname_key"
expect_error "email is unique" global-primary global \
	"$NEW_ACC; INSERT INTO account_login SELECT account_id, 'x@woah.test', 'h' FROM account_profile WHERE nickname LIKE 'probe_%'" \
	"account_login_email_key"
expect_error "role must be player/moderator/admin" global-primary global \
	"INSERT INTO account_profile (nickname, role) VALUES ('probe_c', 'king')" "account_profile_role_check"
expect_error "no friendship with yourself" global-primary global \
	"$NEW_ACC; INSERT INTO friendship (account_id, friend_id) SELECT account_id, account_id FROM account_profile WHERE nickname = 'probe_a'" \
	"friendship_check"
expect_error "account_login needs an account_profile" global-primary global \
	"INSERT INTO account_login VALUES (999999999, 'y@woah.test', 'h')" "account_login_account_id_fkey"

# --- 3. realm constraints -------------------------------------------------------------
for r in "${REALMS[@]}"; do
	other=$([ "$r" = silverpine ] && echo ironhollow || echo silverpine)
	# Works on an empty or a seeded DB: static rows may already exist, and the probe
	# character uses an id and name the seed never generates.
	STATIC="INSERT INTO region VALUES ('eu', 'Europe'), ('na', 'North America') ON CONFLICT DO NOTHING;
	        INSERT INTO realm (realm_id, region_id, name, kind) VALUES ('$r', 'eu', 'R', 'normal'), ('$other', 'eu', 'O', 'normal') ON CONFLICT DO NOTHING;
	        INSERT INTO skill VALUES (1, 'Swordsmanship') ON CONFLICT DO NOTHING"
	P=900000001
	CHAR="$STATIC; INSERT INTO character (character_id, account_id, name, gold) VALUES ($P, 1, 'Probe_x', 10)"
	expect_ok "$r: a valid character + skill + chat message is accepted" "$r-primary" "$r" \
		"$CHAR; INSERT INTO character_skill VALUES ($P, 1, 5, 400); INSERT INTO chat_message (character_id, account_id, body) VALUES ($P, 1, 'hi')"
	expect_error "$r: gold can't go negative" "$r-primary" "$r" \
		"$CHAR; UPDATE character SET gold = -1 WHERE character_id = $P" "character_gold_check"
	expect_error "$r: realm_id is pinned to $r" "$r-primary" "$r" \
		"$STATIC; INSERT INTO character (account_id, realm_id, name, gold) VALUES (1, '$other', 'Probe_y', 0)" "character_realm_id_check"
	expect_error "$r: character_skill needs a character (FK)" "$r-primary" "$r" \
		"$STATIC; INSERT INTO character_skill VALUES (424242, 1, 1, 0)" "character_skill_character_id_fkey"
	expect_error "$r: skill level is 1..99" "$r-primary" "$r" \
		"$CHAR; INSERT INTO character_skill VALUES ($P, 1, 120, 0)" "character_skill_level_check"
	expect_error "$r: chat body is 1..200 characters" "$r-primary" "$r" \
		"$CHAR; INSERT INTO chat_message (character_id, account_id, body) VALUES ($P, 1, '   ')" "chat_message_body_check"
	WOLF="$STATIC; INSERT INTO entity_template VALUES (1, 'Forest Wolf', 'monster', 5) ON CONFLICT DO NOTHING;
	      INSERT INTO world_entity (template_id, pos_x, pos_y, level) VALUES (1, -7, -7, 5)"
	expect_ok "$r: an entity on a tile of its own is accepted" "$r-primary" "$r" "$WOLF"
	expect_error "$r: a tile holds one entity" "$r-primary" "$r" \
		"$WOLF; INSERT INTO world_entity (template_id, pos_x, pos_y, level) VALUES (1, -7, -7, 9)" "world_entity_place"
	expect_error "$r: an entity has a place" "$r-primary" "$r" \
		"$WOLF; UPDATE world_entity SET pos_x = NULL WHERE pos_x = -7" "null value in column"
	expect_error "$r: an NPC's role is a known one" "$r-primary" "$r" \
		"$WOLF; UPDATE world_entity SET npc_role = 'king' WHERE pos_x = -7" "world_entity_npc_role_check"
	GUILD="$CHAR; INSERT INTO character (character_id, account_id, name) VALUES ($P + 1, 2, 'Probe_z');
	       INSERT INTO guild (guild_id, name) VALUES ($P, 'Probe guild'); INSERT INTO guild_member VALUES ($P, $P, 'leader')"
	expect_ok "$r: a guild with a leader and a warden is accepted" "$r-primary" "$r" \
		"$GUILD; INSERT INTO guild_member VALUES ($P, $P + 1, 'warden')"
	expect_error "$r: a guild has one leader" "$r-primary" "$r" \
		"$GUILD; INSERT INTO guild_member VALUES ($P, $P + 1, 'leader')" "guild_one_leader"
	expect_error "$r: a guild rank is a known one" "$r-primary" "$r" \
		"$GUILD; INSERT INTO guild_member VALUES ($P, $P + 1, 'officer')" "guild_member_rank_check"
	expect_error "$r: a character is in one guild" "$r-primary" "$r" \
		"$GUILD; INSERT INTO guild (guild_id, name) VALUES ($P + 1, 'Probe guild 2'); INSERT INTO guild_member VALUES ($P + 1, $P)" "guild_member_character_id_key"
	expect_error "$r: a guild name has 3..32 characters" "$r-primary" "$r" \
		"$GUILD; UPDATE guild SET name = 'ab' WHERE guild_id = $P" "guild_name_check"
	expect_error "$r: character name is unique per realm" "$r-primary" "$r" \
		"$CHAR; INSERT INTO character (character_id, account_id, name, gold) VALUES ($P + 1, 2, 'Probe_x', 0)" "character_realm_id_name_key"
done

# --- 4. subscriptions finished their initial copy ---------------------------------------
for rep in global-replica-eu global-replica-na; do
	[ "$(psql_on "$rep" global "SELECT count(*) FILTER (WHERE srsubstate = 'r') || '/' || count(*) FROM pg_subscription_rel;")" = "4/4" ]
	check "$rep: all 4 subscribed tables are ready" $?
done

echo
[ "$failures" -eq 0 ] && echo "ALL CHECKS PASSED" || echo "${failures} CHECK(S) FAILED"
exit $((failures > 0))
