#!/bin/sh
# Runs the commands of odd that change nothing, on the host of the CI.
# No unit test reaches the real host, so this is the check that odd starts,
# reads the host and ends with exit code 0 there.
#
# Usage: sh scripts/smoke.sh <path of odd>

set -eu
odd=$1

run() {
    echo "== odd $*"
    "$odd" "$@" || { echo "FAIL: odd $* exited $?" >&2; exit 1; }
}

run --version
run list
run list --json
run path list
run path add "$(pwd)/smoke-dir" --dry-run --yes
run ssh --out --dry-run --yes
run break --list
# This reads each place of the real host, and saves nothing.
run changed start --dry-run --yes
# GitHub refuses a host that asks too often, and the hosts of the CI share an
# address. So an error of curl is no fault of odd, but a missing page is one.
echo "== odd update --dry-run"
if ! out=$("$odd" update --dry-run 2>&1); then
    case "$out" in
        *"error: 404"*) echo "FAIL: odd update --dry-run: $out" >&2; exit 1 ;;
        *"curl: ("*) echo "SKIP: the network gave no answer: $out" ;;
        *) echo "FAIL: odd update --dry-run: $out" >&2; exit 1 ;;
    esac
fi
echo PASS
