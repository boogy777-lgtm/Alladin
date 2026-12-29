#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo run --locked --quiet -- demo
cargo run --locked --quiet --example scan -- 300 20 2
python3 tools/check_plan.py
