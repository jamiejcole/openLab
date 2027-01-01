#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Which paths need which checks. Sourced by scripts/prepush.sh and by the `changes` job in
# .github/workflows/ci.yml, so the local gate and CI choose their jobs from the same diff.
# ERE patterns, matched with `grep -E` against repo-relative paths.

# A CI, Makefile or gate-script change re-runs everything.
PATHS_ALL_RE='^(\.github/workflows/|Makefile$|scripts/(paths|rust-checks|run-mac-tests|install-toolchain)\.sh$|scripts/(ui-smoke|core-flows|ui-local-only|mac-test-shards)\.txt$)'
# The Rust workspace (Cargo files, toolchain pin and deny.toml all live under engine/), and the OSC
# reference, which an engine test holds to the addresses the engine answers.
PATHS_ENGINE_RE='^(engine/|docs/osc\.md$)'
# The macOS app job. On a pull request it runs for app changes and for what the app reads from the
# engine: the protocol and show file (Swift Codable types, fixtures), the engine's command line and
# engine.json (host/), the bundled stage host (crates/video), and the bundled build. On main every
# engine change rebuilds the app.
PATHS_MAC_PR_RE='^(mac/|engine/fixtures/protocol/|engine/crates/core/src/(protocol|show_file)|engine/crates/engine/src/(main\.rs|host/)|engine/crates/video/|engine/Cargo\.(toml|lock)$|engine/rust-toolchain\.toml$)'
PATHS_MAC_MAIN_RE='^(mac|engine)/'
# The paths that reach the app built with the engine (the engine, its client, the tests, the test shows,
# the project): with `PATHS_MAC_PR_RE` they decide whether a pull request or push runs the macOS job (its
# format lint and, with `PATHS_BUNDLE_RE`, the Release bundle). The app tests themselves gate on a
# developer's Mac (scripts/mac-local-gate.sh) and run nightly and on demand on the hosted runners.
PATHS_APP_ENGINE_RE='^(engine/|mac/openLab/Engine/|mac/TestShows/|mac/scripts/build-(engine|stage-host)\.sh$|mac/openLabTests/|mac/openLabUITests/|mac/project\.yml$)'
# The Release universal build and bundle check (`make mac`, `make verify-bundle`): on main always,
# on a pull request only when the build itself changes.
PATHS_BUNDLE_RE='^(mac/(project\.yml|scripts/)|engine/crates/video/|engine/crates/[^/]+/Cargo\.toml$|engine/Cargo\.(toml|lock)$|engine/rust-toolchain\.toml$)'
# The Windows packages (the `windows-package` job): on a pull request when the programs, the package
# scripts or what the packages hold besides change.
PATHS_WINDOWS_PACKAGE_RE='^(engine/|windows/|LICENSE$|THIRD-PARTY-NOTICES\.txt$|scripts/third-party-notices\.py$)'
