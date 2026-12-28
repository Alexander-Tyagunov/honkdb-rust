#!/bin/sh
# Builds the package for crates.io and checks the list of its files: scripts/package.sh FOLDER
# It publishes nothing.
set -eu
mkdir -p "$1"
out=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."

target=$(mktemp -d)
trap 'rm -rf "$target"' EXIT
cargo package --locked --target-dir "$target"
crate=$(echo "$target"/package/honkdb-*.crate)
name=$(basename "$crate" .crate)

# A new file goes into the package only when it is on this list.
{
    printf '%s\n' .cargo_vcs_info.json .gitattributes .gitignore CHANGELOG.md COMPATIBILITY.md Cargo.lock Cargo.toml \
        Cargo.toml.orig LICENSE README.md SECURITY.md docs/guide.md rustfmt.toml
    git ls-files examples src tests | grep -v '^tests/conformance.rs$'
} | sort >"$target/expected"
tar -tzf "$crate" | sed "s#^$name/##" | sort >"$target/found"
diff "$target/expected" "$target/found"

mkdir "$target/open"
tar -xzf "$crate" -C "$target/open"
# In parts, so that a search for such texts does not find this file.
secrets='hnk''_[A-Za-z0-9]{16,}|gh''[pousr]_[A-Za-z0-9]{20,}|AK''IA[A-Z0-9]{16}|PRIVATE'' KEY-|/Use''rs/|/ho''me/'
if grep -rnE "$secrets" "$target/open"; then
    echo "remove the lines above" >&2
    exit 1
fi
cp "$crate" "$out"
echo "$name.crate has only the files of the list"
