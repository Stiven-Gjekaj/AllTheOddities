#!/bin/sh
# Tests install.sh against a fake release on a local web server.
# It does not touch the real home directory.
#
# Usage: sh tests/install.sh

set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
server=""
cleanup() { [ -n "$server" ] && kill "$server" 2>/dev/null; rm -rf "$work"; }
trap cleanup EXIT INT TERM

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
sum() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

# A fake odd for each target of macOS and Linux. It prints its arguments.
release="$work/release"
mkdir -p "$release"
for t in x86_64-apple-darwin aarch64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
    printf '#!/bin/sh\necho "fake odd: $*"\n' > "$release/odd-$t"
    echo "$(sum "$release/odd-$t")  odd-$t" >> "$release/SHA256SUMS"
done

port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$port" --bind 127.0.0.1 --directory "$release" >/dev/null 2>&1 &
server=$!
i=0
until curl -fsS "http://127.0.0.1:$port/SHA256SUMS" >/dev/null 2>&1; do
    i=$((i + 1)); [ $i -lt 50 ] || fail "the web server did not start"; sleep 0.1
done
export ODD_BASE_URL="http://127.0.0.1:$port"

# installs_and_adds_to_path
home="$work/home1"; mkdir -p "$home"
out=$(HOME="$home" sh "$root/install.sh" 2>&1) || fail "install exited non-zero: $out"
[ -x "$home/.local/bin/odd" ] || fail "no odd at ~/.local/bin/odd"
echo "$out" | grep -q "fake odd: path add $home/.local/bin --yes" || fail "no odd path add: $out"

# arguments_run_once_and_leave_nothing (stdin is a pipe, as with curl | sh)
home="$work/home2"; mkdir -p "$home"
out=$(cat "$root/install.sh" | HOME="$home" sh -s -- ssh --out 2>&1) || fail "run once exited non-zero: $out"
echo "$out" | grep -q "fake odd: ssh --out" || fail "odd did not run with the arguments: $out"
[ ! -e "$home/.local/bin/odd" ] || fail "run once installed odd"

# run_once_says_how_to_run_again_as_an_administrator
mkdir "$release/admin"
for t in x86_64-apple-darwin aarch64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
    printf '#!/bin/sh\nexit 3\n' > "$release/admin/odd-$t"
    echo "$(sum "$release/admin/odd-$t")  odd-$t" >> "$release/admin/SHA256SUMS"
done
home="$work/home6"; mkdir -p "$home"
status=0
out=$(HOME="$home" ODD_VERSION=v1 ODD_BASE_URL="$ODD_BASE_URL/admin" sh "$root/install.sh" hosts add "it's a b" '' 2>&1) || status=$?
[ "$status" = 3 ] || fail "run once exited $status, not 3: $out"
echo "$out" | grep -qF "/install.sh | sudo env ODD_VERSION=v1 sh -s -- hosts add 'it'\\''s a b' ''" || fail "no line to run again: $out"
# The shell must read the line back as the same arguments.
line=$(echo "$out" | sed -n 's/.* sh -s -- //p')
eval "set -- $line"
[ $# = 4 ] && [ "$3" = "it's a b" ] && [ -z "$4" ] || fail "the line has other arguments: $line"

# a_script_that_is_cut_does_nothing
home="$work/home7"; mkdir -p "$home"
size=$(wc -c < "$root/install.sh")
start=$(grep -n '^{$' "$root/install.sh" | cut -d: -f1)
[ -n "$start" ] || fail "the script has no group"
for lines in "$start" 60 90 120; do
    if head -n "$lines" "$root/install.sh" | HOME="$home" sh >/dev/null 2>&1; then fail "a script of $lines lines exited 0"; fi
done
if head -c $((size - 2)) "$root/install.sh" | HOME="$home" sh >/dev/null 2>&1; then fail "a script with no end exited 0"; fi
[ -z "$(ls -A "$home")" ] || fail "a script that is cut installed something"

# a_new_odd_that_does_not_run_keeps_the_old_one
# Another folder holds this release, because the checksum must be correct.
mkdir "$release/broken"
for t in x86_64-apple-darwin aarch64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
    printf '#!/bin/sh\necho "no such library" >&2\nexit 7\n' > "$release/broken/odd-$t"
    echo "$(sum "$release/broken/odd-$t")  odd-$t" >> "$release/broken/SHA256SUMS"
done
home="$work/home4"; mkdir -p "$home/.local/bin"
echo old > "$home/.local/bin/odd"
if out=$(HOME="$home" ODD_BASE_URL="$ODD_BASE_URL/broken" sh "$root/install.sh" 2>&1); then fail "a broken odd exited 0"; fi
echo "$out" | grep -q "does not run on this computer" || fail "no message for a broken odd: $out"
[ "$(cat "$home/.local/bin/odd")" = old ] || fail "a broken odd replaced the old one"
[ "$(ls -A "$home/.local/bin")" = odd ] || fail "a broken odd stays: $(ls -A "$home/.local/bin")"

# a_folder_with_the_name_odd_stops_the_install
home="$work/home5"; mkdir -p "$home/.local/bin/odd"
if out=$(HOME="$home" sh "$root/install.sh" 2>&1); then fail "a folder named odd exited 0"; fi
echo "$out" | grep -q "is a folder" || fail "no message for a folder named odd: $out"
[ -z "$(ls -A "$home/.local/bin/odd")" ] || fail "odd went into the folder"

# a_file_with_no_checksum_is_not_installed
mkdir "$release/nosum"
cp "$release"/odd-* "$release/nosum/"
echo "0000  another-file" > "$release/nosum/SHA256SUMS"
home="$work/home8"; mkdir -p "$home"
if out=$(HOME="$home" ODD_BASE_URL="$ODD_BASE_URL/nosum" sh "$root/install.sh" 2>&1); then fail "a file with no checksum exited 0"; fi
[ ! -e "$home/.local/bin/odd" ] || fail "a file with no checksum was installed"

# a_bad_checksum_installs_nothing
# Change the first digit to another digit. A fixed 0 fails one time in 16,
# when the real checksum starts with 0.
awk '{ c = substr($0, 1, 1); print (c == "0" ? "1" : "0") substr($0, 2) }' "$release/SHA256SUMS" > "$work/bad" && mv "$work/bad" "$release/SHA256SUMS"
home="$work/home3"; mkdir -p "$home"
if out=$(HOME="$home" sh "$root/install.sh" 2>&1); then fail "a bad checksum exited 0"; fi
echo "$out" | grep -q "does not match SHA256SUMS" || fail "no checksum message: $out"
[ ! -e "$home/.local/bin/odd" ] || fail "a bad checksum installed odd"

echo PASS
