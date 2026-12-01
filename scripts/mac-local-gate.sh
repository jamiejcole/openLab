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
# HEAD must be committed, clean and pushed (the status names that exact commit). With no change to the
# app, the engine, the protocol or the tests since the merge base with origin/main, nothing runs and the
# status says so. Otherwise `make test-mac` (unit tests + UI smoke set) and `make test-mac-local-only`
# run; each takes the machine-wide mac-test lock itself, so this script must not be wrapped in lockf.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

sha=$(git rev-parse HEAD)
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  echo "mac-local-gate: the tree has uncommitted changes; commit them first" >&2
  exit 2
fi
git fetch -q origin main
if [ -z "$(git branch -r --contains "$sha" 2>/dev/null)" ]; then
  echo "mac-local-gate: $sha is not on any pushed branch; push it first" >&2
  exit 2
fi
repo=$(gh repo view --json nameWithOwner --jq .nameWithOwner)

post() { # state description
  gh api -X POST "repos/$repo/statuses/$sha" -f state="$1" -f context=mac-local -f description="$2" >/dev/null
  echo "mac-local: $1 ($2) on $sha"
}

base=$(git merge-base origin/main "$sha")
if ! git diff --name-only "$base" "$sha" | grep -qE '^(mac/|engine/|docs/protocol\.md|scripts/|Makefile)'; then
  post success "no app, engine or test change"
  exit 0
fi

post pending "make test-mac and test-mac-local-only running on the dev Mac"
log_dir=$(mktemp -d)
for target in test-mac test-mac-local-only; do
  if ! make "$target" >"$log_dir/$target.log" 2>&1; then
    tail -40 "$log_dir/$target.log" >&2
    post failure "make $target failed on the dev Mac"
    exit 1
  fi
  grep -E 'Executed [0-9]+ tests' "$log_dir/$target.log" | tail -1
done
post success "make test-mac and test-mac-local-only passed on the dev Mac"
