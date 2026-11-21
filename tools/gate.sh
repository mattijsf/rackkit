#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
#
# Push gate: formatting, lints across all feature sets, rustdoc, tests,
# wasm32 check, dependency hygiene, spelling, and script/workflow lints.
# Checks whose optional tool is missing are skipped and listed.
set -eu
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"

cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo clippy --no-default-features --all-targets -- -D warnings
cargo clippy --no-default-features --features lua --all-targets -- -D warnings
cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --quiet
cargo test --release
cargo test --no-default-features
cargo test -p rackkit-studio

if rustup target list --installed | grep -qx wasm32-unknown-unknown; then
    cargo check --no-default-features --target wasm32-unknown-unknown --quiet
else
    echo "gate: target wasm32-unknown-unknown is not installed, skipping"
fi

missing=""
if command -v cargo-machete >/dev/null 2>&1; then cargo machete; else missing="$missing cargo-machete"; fi
if command -v cargo-deny >/dev/null 2>&1; then cargo deny check; else missing="$missing cargo-deny"; fi
if command -v typos >/dev/null 2>&1; then typos; else missing="$missing typos"; fi
if command -v shellcheck >/dev/null 2>&1; then
    shellcheck tools/*.sh
else
    missing="$missing shellcheck"
fi
if command -v shfmt >/dev/null 2>&1; then
    shfmt -d tools/*.sh
else
    missing="$missing shfmt"
fi
if command -v taplo >/dev/null 2>&1; then
    taplo fmt --check 2>/dev/null
else
    missing="$missing taplo"
fi
if command -v actionlint >/dev/null 2>&1; then
    actionlint .github/workflows/*.yml
else
    missing="$missing actionlint"
fi
if [ -n "$missing" ]; then
    echo "gate: not installed, skipped:$missing"
fi

echo "gate: passed"
