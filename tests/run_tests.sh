#!/bin/sh
#
# Acceptance tests, run with miltertest (part of OpenDKIM).
#
# The milter is started on a test socket, then each Lua test file drives one SMTP
# session against it and checks the milter's reply. tests/utils.lua is a helper
# library, not a test, and is skipped.

set -u

SOCKET="${SOCKET:-unix:/tmp/dmarc-report-milter-test.sock}"
MILTER="${MILTER:-target/debug/dmarc-report-milter}"

cd "$(dirname "$0")/.." || exit 1

# Clean up the socket left behind by a previous run:
case "$SOCKET" in
	unix:*|local:*) [ -S "${SOCKET#*:}" ] && rm -f "${SOCKET#*:}" ;;
esac

"$MILTER" --socket "$SOCKET" &
milter_pid=$!
sleep 1

status=0
for test in tests/*.lua; do
	[ "$test" = "tests/utils.lua" ] && continue

	if miltertest -s "$test"; then
		echo "PASS  $test"
	else
		echo "FAIL  $test"
		status=1
	fi
done

kill "$milter_pid" 2>/dev/null
wait "$milter_pid" 2>/dev/null

exit "$status"
