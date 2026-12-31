#!/bin/sh
# Changes PATH, one variable and the hosts file of this computer, undoes each
# change, and compares the values before and after. The unit tests use fakes,
# so this is the check that a real change goes back on a real host.
#
# It changes the computer that runs it. So it runs only in the CI, where the
# computer is temporary.
#
# Usage: sh scripts/roundtrip.sh <path of odd>

set -eu

fail() { echo "FAIL: $*" >&2; exit 1; }

[ -n "${CI:-}" ] || fail "this script changes PATH and the hosts file of this computer, so it runs only in the CI"
[ $# = 1 ] || fail "usage: sh scripts/roundtrip.sh <path of odd>"
odd=$1

# On Windows, bash must give an argument that starts with / as it is.
export MSYS_NO_PATHCONV=1

run() {
    echo "== $*"
    "$@" || fail "$* exited $?"
}

# same <what> <before> <after>
same() {
    [ "$2" = "$3" ] || fail "undo did not put back $1. Before: [$2] After: [$3]"
    echo "$1 is the same as before."
}

# The mode, the owner and the checksum of each file, or that it is not there.
files() {
    for f in "$@"; do
        if [ -e "$f" ]; then
            ls -ld "$f" | awk '{ print substr($1, 1, 10), $3, $4 }'
            cksum < "$f"
        else
            echo "no $f"
        fi
    done
}

hosts_round() {
    file=$1
    shift
    before=$(files "$file")
    run "$@" "$odd" hosts add 127.0.0.1 odd-ci.test --yes
    grep -q '^127\.0\.0\.1 odd-ci\.test' "$file" || fail "odd hosts add wrote no line in $file"
    # After sudo, the person must still read the record.
    "$odd" list > /dev/null || fail "odd list exited $? after odd hosts add"
    run "$odd" hosts list
    run "$@" "$odd" hosts --undo --yes
    same "$file" "$before" "$(files "$file")"
}

unix() {
    profiles="$HOME/.profile $HOME/.bash_profile $HOME/.bash_login $HOME/.bashrc $HOME/.zprofile $HOME/.zshrc"
    for shell in bash zsh; do
        SHELL=$(command -v "$shell") || continue
        export SHELL
        # A new login shell, with nothing from this one.
        login() { env -i HOME="$HOME" PATH=/usr/bin:/bin "$SHELL" -l -c "$1"; }

        # shellcheck disable=SC2086
        before=$(files $profiles)
        run "$odd" path add /opt/odd-ci-dir --yes
        login 'echo ":$PATH:"' | grep -qF ':/opt/odd-ci-dir:' || fail "a new $shell has no /opt/odd-ci-dir on PATH"
        run "$odd" path --undo --yes
        # shellcheck disable=SC2086
        same "each profile, after path in $shell" "$before" "$(files $profiles)"

        run "$odd" env set ODD_CI_TEST "it's a \$b" --yes
        login 'echo "[$ODD_CI_TEST]"' | grep -qF "[it's a \$b]" || fail "a new $shell has a different ODD_CI_TEST"
        run "$odd" env --undo --yes
        # shellcheck disable=SC2086
        same "each profile, after env in $shell" "$before" "$(files $profiles)"
    done

    hosts_round /etc/hosts sudo
    root=$(find "$HOME/.local" -user root 2>/dev/null || true)
    [ -z "$root" ] || fail "sudo left files of root: $root"
}

# The type and the text of a variable of the user, or None. The text is in
# the form of a URL, so each letter goes through the console.
user_value() {
    powershell -NoProfile -Command "\$k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment'); if (\$k.GetValueNames() -contains '$1') { [string]\$k.GetValueKind('$1'); [Uri]::EscapeDataString([string]\$k.GetValue('$1', \$null, 'DoNotExpandEnvironmentNames')) } else { 'None' }" | tr -d '\r'
}

windows() {
    # A part with %NAME% must stay as it is.
    run powershell -NoProfile -Command "[Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', \$true).SetValue('Path', '%USERPROFILE%\\odd-ci-one;C:\\odd-ci-two', 'ExpandString')"
    before=$(user_value Path)
    case "$before" in *%25USERPROFILE%25*) ;; *) fail "the test could not set Path: $before" ;; esac
    run "$odd" path add 'C:\odd-ci-dir' --yes
    case "$(user_value Path)" in *odd-ci-dir*) ;; *) fail "the user Path has no C:\\odd-ci-dir: $(user_value Path)" ;; esac
    run "$odd" path --undo --yes
    same "the user Path" "$before" "$(user_value Path)"

    before=$(user_value ODD_CI_TEST)
    # PowerShell makes the letter, so no code page can change it on the way.
    exe=$(cygpath -aw "${odd%.exe}.exe")
    run powershell -NoProfile -Command "& '$exe' env set ODD_CI_TEST ('caf' + [char]233) --yes; exit \$LASTEXITCODE"
    now=$(user_value ODD_CI_TEST)
    case "$now" in *caf%C3%A9) ;; *) fail "ODD_CI_TEST has a different value: $now" ;; esac
    run "$odd" env --undo --yes
    same "ODD_CI_TEST" "$before" "$(user_value ODD_CI_TEST)"

    hosts_round /c/Windows/System32/drivers/etc/hosts env
}

case "$(uname -s)" in
    Darwin | Linux) unix ;;
    MINGW* | MSYS* | CYGWIN*) windows ;;
    *) fail "this script does not know $(uname -s)" ;;
esac
echo PASS
