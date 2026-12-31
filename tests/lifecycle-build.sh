#!/usr/bin/env bash
# Build synthetic formats in a private source copy. Keep release binaries separate.
set -euo pipefail
umask 077
mkdir -- "$1"
directory=$(realpath "$1")
mkdir "$directory/source"
git ls-files -z --cached --others --exclude-standard -- \
    Cargo.toml Cargo.lock build.rs rust-toolchain.toml src examples web |
    tar --null -cf - -T - | tar -C "$directory/source" -xf -
cd "$directory/source"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$directory/target}/sqlite-test"
sed -i 's/all(test, target_os = "linux")/target_os = "linux"/g' src/admission/schema/registry.rs
for count in 1 2; do
    sed -i "s/^const COUNT: usize = .;/const COUNT: usize = $count;/" \
        src/admission/schema/registry/synthetic.rs
    cargo build --release --locked --bin rustward
    cp "$CARGO_TARGET_DIR/release/rustward" "$directory/cli$count"
    sha256sum "$directory/cli$count"
done
