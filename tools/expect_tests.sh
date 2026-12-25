#!/usr/bin/env bash
# Runs tests that must not be skipped without notice.
#
# Usage: expect_tests.sh COUNT TEXT COMMAND [ARGUMENT...]
#
# `cargo test` succeeds when a name filter matches nothing, and the tests that
# change a real Windows pass without doing anything unless their environment
# variable is set. A renamed test or variable would therefore turn such a CI
# step into one that checks nothing. This script runs COMMAND, prints its
# output, and fails unless
#   - COMMAND succeeds,
#   - at least COUNT tests passed,
#   - the output contains TEXT, which the tests print only when they did their
#     work (use '' if there is none), and
#   - no test printed "nothing done".
set -euo pipefail

if (( $# < 3 )) || [[ ! "$1" =~ ^[1-9][0-9]*$ ]]; then
  echo "usage: expect_tests.sh COUNT TEXT COMMAND [ARGUMENT...]" >&2
  exit 2
fi
count=$1 text=$2
shift 2

log=$(mktemp)
trap 'rm -f -- "$log"' EXIT
"$@" 2>&1 | tee -- "$log"

fail() {
  echo "::error::$1"
  exit 1
}
passed=0
while read -r n; do
  passed=$((passed + n))
done < <(sed -n 's/^test result: ok\. \([0-9][0-9]*\) passed.*/\1/p' "$log")
(( passed >= count )) || fail "$passed tests passed, expected at least $count: was a test renamed or removed?"
if [[ -n "$text" ]]; then
  grep -qF -- "$text" "$log" || fail "the tests did not print \"$text\": did they do anything?"
fi
if grep -qF -- "nothing done" "$log"; then
  fail "a test did nothing: is its environment variable set?"
fi
