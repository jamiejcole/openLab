#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The Rust gate's command lines, in one place: `make lint`, `make test-rust`, scripts/prepush.sh and the
# `rust` job in .github/workflows/ci.yml all call this, so the local gate and CI cannot drift apart.
# scripts/check-repo.sh fails if one of them spells these commands out itself.
#
#   fmt              rustfmt, check only
#   clippy           lints the test build (--all-targets), then the shipped build (--lib --bins): without
#                    --all-targets the test-only features (test-support) are not unified in, so a warning
#                    only the shipped build shows is caught
#                    and checks no test-only feature (test-support, fault-injection) is in the shipped
#                    engine's dependency graph, so test seams never compile into a release build
#   clippy-windows   the same lints for the Windows target (needs `rustup target add x86_64-pc-windows-gnu`)
#   test             the workspace tests, every failure listed, then every test skipped (a test that
#                    cannot run on this machine records why in $OPENLAB_TEST_SKIPS; without that
#                    variable it fails instead) and what the machine reported, passing or not
#   test-no-video    test without the openlab-video crate: what CI's Windows `rust` job runs
#   test-video       the openlab-video crate's tests (builds the engine with test-support first: its stage
#                    tests start it), then the app's flow that plays a movie on the stage host. CI runs it
#                    on Windows in a job of its own, `video-windows`
#   test-release     the same, optimised (debug-only checks off)
#   test-release-no-video  test-release without the openlab-video crate: what CI's `rust` job runs
#   test-release-video  the openlab-video crate's tests, optimised (builds the engine with test-support first:
#                    its stage tests start it). CI runs it in a job of its own on a fresh hosted arm64 VM:
#                    after the rest of the tests on the same VM, every movie open there waits 30 s (#751)
#   fuzz-lint        fmt and clippy for engine/fuzz, which is outside the workspace
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../engine"

lints() { cargo clippy --workspace "$@" --locked -- -D warnings; }

# The engine, stage host and Windows app binaries as shipped (`cargo build --release --bin openlab-engine`,
# `--bin openlab-stage` and `--bin openlab-app`: no dev-dependencies) must not enable a test-only feature on any crate, for any
# target. The tree is inverted on each workspace crate (-i): a plain tree does not list the root package's
# own features, so a `default = ["test-support"]` in a package's Cargo.toml would slip through.
shipped_features() {
  local tree hits
  tree=$(cargo tree --locked --target all -p openlab-engine -e normal,build,features --prefix none \
    -i openlab-engine -i openlab-audio -i openlab-core)
  tree+=$'\n'$(cargo tree --locked --target all -p openlab-video -e normal,build,features --prefix none \
    -i openlab-video -i openlab-core)
  tree+=$'\n'$(cargo tree --locked --target all -p openlab-app -e normal,build,features --prefix none \
    -i openlab-app -i openlab-core)
  hits=$(printf '%s\n' "$tree" | grep -E 'feature "(test-support|fault-injection)"' | sort -u || true)
  if [ -n "$hits" ]; then
    echo "test-only features in the shipped engine, stage host or Windows app build:" >&2
    echo "$hits" >&2
    return 1
  fi
}

# Runs the tests the arguments select with skips recorded, then prints them (and the decoders the video tests
# found) as one block, also when the tests pass, and exits with the tests' status.
tests() {
  local skips status=0
  mkdir -p target/tmp
  skips="$PWD/target/tmp/openlab-test-skips.txt"
  : > "$skips"
  OPENLAB_TEST_SKIPS="$skips" cargo test "$@" --locked --no-fail-fast || status=$?
  echo "== machine, as the tests found it:"
  grep '^decoder ' "$skips" | sed 's/^/   /' || echo "   (nothing reported)"
  echo "== SKIPPED $(grep -c '^skip ' "$skips" || true) test(s):"
  grep '^skip ' "$skips" | sed 's/^skip /   /' || true
  return "$status"
}

case "${1:-}" in
  fmt) cargo fmt --all --check ;;
  clippy)
    lints --all-targets
    lints --lib --bins
    shipped_features
    ;;
  clippy-windows)
    lints --target x86_64-pc-windows-gnu --all-targets
    lints --target x86_64-pc-windows-gnu --lib --bins
    ;;
  test) tests --workspace ;;
  test-no-video) tests --workspace --exclude openlab-video ;;
  test-video)
    cargo build --locked -p openlab-engine --features test-support
    tests -p openlab-video
    # The Windows app's flow that runs a movie on the stage host built just above, beside the engine.
    OPENLAB_REQUIRE_STAGE=1 tests -p openlab-app --test flows a_video_cue
    ;;
  fuzz-lint)
    # The fuzz crate is outside the workspace, so the modes above never see it.
    cd fuzz
    cargo fmt --check
    cargo clippy --locked -- -D warnings
    ;;
  test-release) tests --release --workspace ;;
  test-release-no-video) tests --release --workspace --exclude openlab-video ;;
  test-release-video)
    cargo build --release --locked -p openlab-engine --features test-support
    tests --release -p openlab-video
    ;;
  *)
    echo "usage: scripts/rust-checks.sh fmt|clippy|clippy-windows|fuzz-lint|test|test-no-video|test-video|test-release|test-release-no-video|test-release-video" >&2
    exit 2
    ;;
esac
