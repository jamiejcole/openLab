#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# The macOS app's merge gate, run on the dev Mac (owner decision 2026-12-01): GitHub's hosted macOS
# runners ran the app tests several times slower than a real Mac, stalled in the GPU driver and queued,
# so a pull request's app tests run here instead and their result is posted on the commit as the
# `mac-local` status, which branch protection requires beside "CI Result".
#
#   scripts/mac-local-gate.sh            run the gate on HEAD and post its result
#
# HEAD must be clean (no untracked file either: XcodeGen builds every file under mac/) and on GitHub, and
# it must still be HEAD, clean, when the run ends: the status names that exact commit. With no change to
# the app, the engine, the protocol or the tests since the merge base with origin/main, nothing runs and
# the status says so. Otherwise `make test-mac` (unit tests + UI smoke set) and `make test-mac-local-only`
# run, each under the machine-wide mac-test lock, so no other app test run shares the screen.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

lock=/tmp/openlab-xcuitest.lock
sha=$(git rev-parse HEAD)
repo=$(gh repo view --json nameWithOwner --jq .nameWithOwner)

clean() { [ "$(git rev-parse HEAD)" = "$sha" ] && [ -z "$(git status --porcelain)" ]; }
if ! clean; then
  echo "mac-local-gate: the tree has uncommitted or untracked files; commit or remove them first" >&2
  exit 2
fi
if ! gh api "repos/$repo/commits/$sha" --jq .sha >/dev/null 2>&1; then
  echo "mac-local-gate: $sha is not on GitHub; push it first" >&2
  exit 2
fi

post() { # state description
  gh api -X POST "repos/$repo/statuses/$sha" -f state="$1" -f context=mac-local -f description="$2" >/dev/null
  echo "mac-local: $1 ($2) on $sha"
}

git fetch -q origin main
base=$(git merge-base origin/main "$sha")
# Read the whole list before matching: a pipe into `grep -q` can end git early with SIGPIPE, which
# pipefail would read as "no match".
changed=$(git diff --name-only "$base" "$sha")
if ! grep -qE '^(mac/|engine/|docs/protocol\.md|scripts/|Makefile)' <<<"$changed"; then
  post success "no app, engine or test change"
  exit 0
fi

trap 'post error "the gate was interrupted"; exit 130' INT TERM
post pending "make test-mac and test-mac-local-only running on the dev Mac"
log_dir=$(mktemp -d)
for target in test-mac test-mac-local-only; do
  if ! lockf -k "$lock" make "$target" >"$log_dir/$target.log" 2>&1; then
    tail -40 "$log_dir/$target.log" >&2
    post failure "make $target failed on the dev Mac"
    exit 1
  fi
  grep -E 'Executed [0-9]+ tests' "$log_dir/$target.log" | tail -1 || true
done
if ! clean; then
  post error "HEAD or the tree changed during the run; run the gate again"
  exit 1
fi
post success "make test-mac and test-mac-local-only passed on the dev Mac"
