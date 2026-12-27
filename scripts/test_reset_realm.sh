#!/bin/bash
# Tests that scripts/reset_realm.sh and reset_global.sh never lose data when a step fails. It runs copies
# of the scripts against a fake `docker`, so no database is touched and no stack is needed.
#
# Input:  none.
# Output: PASS/FAIL lines on stdout; exit code 0 only if every check passes.
set -uo pipefail
cd "$(dirname "$0")/.."

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/bin" "$work/repo/scripts"
cp scripts/reset_realm.sh scripts/reset_global.sh scripts/rebuild_lib.sh "$work/repo/scripts/"
printf '#!/bin/bash\n' >"$work/repo/scripts/check_replication.sh"
chmod +x "$work/repo/scripts/check_replication.sh"
failures=0

# The fake: answers like a healthy realm, writes every call to $LOG and what is restored to
# $RESTORED. FAIL chooses what goes wrong: dump, cut (an incomplete dump), restore or pending.
cat >"$work/bin/docker" <<'FAKE'
#!/bin/bash
echo "$*" >>"$LOG"
case "$*" in
*pg_is_in_recovery*) echo t ;;
*pg_prepared_xacts*) [ "$FAIL" = pending ] && echo 1 || echo 0 ;;
*"SHOW default_transaction_read_only"*) echo on ;;
*pg_dump*)
	echo "the realm's only copy"
	[ "$FAIL" = dump ] && exit 1
	[ "$FAIL" = cut ] || echo "-- PostgreSQL database dump complete"
	;;
*"ps -a -q"*) echo container ;;
inspect*) echo volume ;;
*PGOPTIONS*) cat >"$RESTORED"; [ "$FAIL" != restore ] ;;
"compose config --services") printf 'silverpine-primary\ngame-server-eu\ngame-server-na\n' ;;
*"game-server-na backup show silverpine 17-ab"*)
	echo "from the backup"
	[ "$FAIL" = cut ] || echo "-- PostgreSQL database dump complete"
	;;
*"backup show"*) echo "no such backup" >&2; exit 1 ;;
esac
FAKE
chmod +x "$work/bin/docker"
export LOG="$work/log" RESTORED="$work/restored" FAIL=""

# run FAIL ARGS... -> runs the copy; its output is in $work/out, its exit code is returned.
run() {
	FAIL="$1"
	shift
	: >"$LOG"
	rm -f "$RESTORED"
	PATH="$work/bin:$PATH" bash "$work/repo/scripts/reset_realm.sh" silverpine "$@" >"$work/out" 2>&1
}
# kept -> prints the dump files that are left.
kept() { find "$work/repo" -name '*.sql'; }
# check NAME EXIT-CODE -> prints PASS/FAIL and counts failures.
check() {
	if [ "$2" -eq 0 ]; then echo "PASS  $1"; else echo "FAIL  $1"; failures=$((failures + 1)); fi
}

run ""; check "a rebuild succeeds" $?
grep -q "only copy" "$RESTORED"; check "the dump is restored" $?
[ -z "$(kept)" ]; check "afterwards the dump is gone" $?

for fail in dump cut pending; do
	run "$fail"; [ $? -ne 0 ]; check "$fail: the script stops" $?
	! grep -Eq "volume rm|compose rm" "$LOG"; check "$fail: no database was removed" $?
	[ -z "$(kept)" ]; check "$fail: nothing is left behind" $?
done
run dump; grep -q "RESET default_transaction_read_only" "$LOG"; check "dump: the realm accepts saves again" $?

run restore; [ $? -ne 0 ]; check "restore: the script stops" $?
file="$(kept)"
[ -n "$file" ] && grep -q "only copy" "$file"; check "restore: the dump is kept" $?
again="$(grep -o 'scripts/reset_realm.sh silverpine .*' "$work/out" | tail -1)"
[ -n "$again" ]; check "restore: the script says how to go on" $?
read -ra args <<<"${again#scripts/reset_realm.sh silverpine }"
run "" "${args[@]}"; check "going on with the kept dump succeeds" $?
! grep -q pg_dump "$LOG" && grep -q "only copy" "$RESTORED"; check "it restores that dump and not the empty database" $?

run "" 17-ab; check "a rebuild from a backup succeeds" $?
! grep -q pg_dump "$LOG" && grep -q "from the backup" "$RESTORED"; check "it restores the backup and reads no database" $?
[ -z "$(find "$work/repo" -name '*.sql' -newer "$LOG")" ]; check "the decrypted backup is gone" $?
for bad in "" cut; do
	id=$([ "$bad" = cut ] && echo 17-ab || echo 99-ff)
	run "$bad" "$id"; [ $? -ne 0 ]; check "backup ${id} ${bad}: the script stops" $?
	! grep -Eq "volume rm|compose rm|default_transaction_read_only" "$LOG"; check "backup ${id} ${bad}: nothing was changed" $?
done

# The global database: the same steps, but only two databases, and another service has the backups.
global() {
	FAIL="$1"
	shift
	: >"$LOG"
	rm -f "$RESTORED"
	PATH="$work/bin:$PATH" bash "$work/repo/scripts/reset_global.sh" "$@" >"$work/out" 2>&1
}
global ""; check "global: a rebuild succeeds" $?
grep -q "only copy" "$RESTORED"; check "global: the dump is restored" $?
grep -q "compose rm --stop --force global-primary global-standby$" "$LOG"; check "global: exactly its two databases are replaced" $?
global restore; [ $? -ne 0 ]; check "global: a failed restore stops the script" $?
grep -q "go on with: scripts/reset_global.sh .deploy/global" "$work/out"; check "global: it says how to go on" $?

echo
[ "$failures" -eq 0 ] && echo "ALL CHECKS PASSED" || echo "${failures} CHECK(S) FAILED"
exit $((failures > 0))
