#!/usr/bin/env bash
# Checks this workspace the way the gate of Autoxide checks the core: format, lints, then every test
# on SQLite and — when a PostgreSQL server is given — on PostgreSQL.
#
#   ./check.sh                                         SQLite only
#   POSTGRES_URL=postgres://user:password@host:5432/postgres ./check.sh
#                                                      SQLite, then PostgreSQL (the user must be
#                                                      allowed to CREATE DATABASE)
#
# REQUIRE_AUTOXIDE_CHECK=1 makes a missing `cargo autoxide` command an error instead of a skipped step (CI sets it).
#
# In a repository of your own, keep a script like this one and run it in CI.
set -euo pipefail
cd "$(dirname "$0")"

# Inside a checkout of the Autoxide repository only (`examples/external-module`, next to the core's
# `crates/kernel`): resolve the same library versions as the core, so that this example is tested
# against exactly what the core is tested with. Anywhere else your own `Cargo.lock` is left alone:
# commit it. To start from the versions a release was tested with, copy the `Cargo.lock` of its tag
# once, then run `cargo update --workspace`.
if [ -f ../../Cargo.lock ] && [ -f ../../crates/kernel/Cargo.toml ] && [ -f ../../examples/external-module/check.sh ]; then
  cp ../../Cargo.lock Cargo.lock
fi

echo "== format"
cargo fmt --check -p acme-bookmarks -p acme-hello -p acme-server
echo "== rules of the core"
if command -v cargo-autoxide >/dev/null 2>&1; then
  cargo autoxide check
elif [ -n "${REQUIRE_AUTOXIDE_CHECK:-}" ]; then
  # CI sets this variable (.github/workflows/ci.yml): it installs the command first and must not skip the rules.
  echo "error: \`cargo autoxide\` is not installed, so the rules of the core cannot run" >&2
  exit 1
else
  echo "skipped: install the \`cargo autoxide\` command to run them (README.md, \"Next\")"
fi
echo "== lints"
cargo clippy --workspace --all-targets -- -D warnings
echo "== build"
# The server as `cargo run` builds it. Tests compile the core with the features of the test kit, a
# server must not: this is a second build of the core, done here once so that `cargo run` starts at once.
cargo build --workspace
echo "== tests on SQLite"
env -u TEST_DATABASE_URL cargo test --workspace
if [ -n "${POSTGRES_URL:-}" ]; then
  echo "== tests on PostgreSQL"
  # Every test creates a database of its own: keep the number of tests running at once below the
  # connection limit of the server.
  TEST_DATABASE_URL="$POSTGRES_URL" cargo test --workspace -- --test-threads=4
else
  echo "== tests on PostgreSQL: skipped (set POSTGRES_URL to run them)"
fi
echo "all checks passed"
