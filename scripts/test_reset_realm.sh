#!/bin/bash
# Tests that scripts/reset_realm.sh never loses a realm's data when a step fails. It runs a copy of
# the script against a fake `docker`, so no database is touched and no stack is needed.
#
# Input:  none.
# Output: PASS/FAIL lines on stdout; exit code 0 only if every check passes.
set -uo pipefail
cd "$(dirname "$0")/.."

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/bin" "$work/repo/scripts"
cp scripts/reset_realm.sh "$work/repo/scripts/"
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

echo
[ "$failures" -eq 0 ] && echo "ALL CHECKS PASSED" || echo "${failures} CHECK(S) FAILED"
exit $((failures > 0))
