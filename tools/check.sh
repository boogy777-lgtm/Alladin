#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --example p3
cargo test --locked --example support
cargo test --locked --example meta
cargo run --locked --quiet -- demo
cargo run --locked --quiet --example scan -- 300 20 2
python3 tools/check_plan.py
