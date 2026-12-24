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
# The patterns of this file match themselves.
if git grep --untracked -nIE "$patterns" -- . ':!scripts/check.sh'; then
    echo "remove the lines above" >&2
    exit 1
fi
if git log -p --format=%B HEAD -- . ':!scripts/check.sh' | grep -nE "$patterns"; then
    echo "the history has the lines above" >&2
    exit 1
fi

echo "== format"
clean cargo fmt --check
echo "== clippy"
clean cargo clippy -j 2 --locked --offline --all-targets -- -D warnings
echo "== documents"
clean cargo doc -j 2 --locked --offline --no-deps
echo "== tests, also those with the server"
clean cargo test -j 2 --locked --offline --all-targets -- --include-ignored
clean cargo test -j 2 --locked --offline --doc
echo "All checks passed. The shared test cases of the API are not here yet."
