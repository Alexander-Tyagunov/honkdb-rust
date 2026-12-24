#!/bin/sh
# Runs all checks: scripts/check.sh PATH_OF_LOBSTER
# It installs and loads nothing. Get the crates one time with "cargo fetch --locked".
set -eu

if [ $# -ne 1 ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo "usage: scripts/check.sh PATH_OF_LOBSTER" >&2
    exit 2
fi
bin=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
cd "$(dirname "$0")/.."

# Only these variables come from outside, so no token, proxy or option of the caller changes a test.
clean() {
    env -i PATH="$PATH" HOME="$HOME" TMPDIR="${TMPDIR:-/tmp}" \
        CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}" RUSTDOCFLAGS="-D warnings" LOBSTER_BIN="$bin" "$@"
}

echo "== secrets and private paths"
patterns='lob_[A-Za-z0-9]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|AKIA[A-Z0-9]{16}|BEGIN [A-Z ]*PRIVATE KEY|/Users/|/home/'
# The shared cases have this wrong token as an example. It is allowed only as a whole and only in this file.
example_file=conformance/tokens.json
example=lob_0000000000000000000000000000000000000000000

# Reads lines and shows each one that matches, but not because of the example. With "example", all lines are
# from the file of the example. With "patch", the lines are those of "git log -p", which name their file.
find_secrets() {
    awk -v mode="$1" -v file="$example_file" -v example="$example" -v patterns="$patterns" '
        BEGIN { is_example = mode == "example" }
        mode == "patch" && /^commit / { is_example = is_head = 0 }
        mode == "patch" && /^diff --git / {
            is_head = 1
            is_example = $0 == "diff --git a/" file " b/" file
        }
        mode == "patch" && /^@@ / { is_head = 0 }
        {
            text = $0
            rest = ""
            # Another letter or digit beside the example makes it another token.
            while (is_example && !is_head && (at = index(text, example))) {
                before = substr(text, 1, at - 1)
                after = substr(text, at + length(example))
                is_whole = before !~ /[A-Za-z0-9_]$/ && after !~ /^[A-Za-z0-9_]/
                rest = rest before (is_whole ? " " : example)
                text = after
            }
            if (rest text ~ patterns) { print NR ": " $0; found = 1 }
        }
        END { exit !found }
    '
}

# The patterns of this file match themselves.
if git grep --untracked -nIE "$patterns" -- . ':!scripts/check.sh' ":!$example_file" ||
    find_secrets example <"$example_file"; then
    echo "remove the lines above" >&2
    exit 1
fi
if git log -p --no-renames --format='commit %H%n%B' HEAD -- . ':!scripts/check.sh' | find_secrets patch; then
    echo "the history has the lines above" >&2
    exit 1
fi

echo "== shared cases of the API"
(cd conformance && tail -n +2 SOURCE | shasum -a 256 -c -)

echo "== format"
clean cargo fmt --check
echo "== clippy"
clean cargo clippy -j 2 --locked --offline --all-targets -- -D warnings
echo "== documents"
clean cargo doc -j 2 --locked --offline --no-deps
echo "== tests, also those with the server"
# With --all-targets, Cargo does not make the programs of the examples, and a test runs them.
# The test that is left out fails because of a rule of the server. COMPATIBILITY.md has the reason.
clean cargo test -j 2 --locked --offline -- --include-ignored --skip a_json_number_keeps_each_digit
echo "Not run: a_json_number_keeps_each_digit in tests/server.rs."
echo "All other checks passed. SKIPPED in tests/conformance.rs has the shared cases that this client cannot run."
