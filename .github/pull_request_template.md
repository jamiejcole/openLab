<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
Closes #

## Tasks
- one line each

## Requirements
IDs (e.g. AUD-07, NFR-02):

## Tests
`PREPUSH PASS <sha>` line (the sha must be the PR head; `scripts/prepush.sh --check` verifies it):

## Flows
Acceptance flows passing on the real engine: n/n (tests: …), or "none: simple change"

## Review
R1, R2: H n fixed · M n fixed · M downgraded by the user: <quote + link, or none> · Lows fixed n · Lows dropped: <one line each, or none>
Highs filed (pre-existing High findings only; Mediums and Lows are never filed): #… (or none)
`make test-mac-local-only` result, for the PR that lands a milestone: <pass line, or n/a>

## Docs and skills
Skills updated for behaviour changes (or none):
Claims about CI/lints/tests/versions changed: none / <files>, checked against <ci.yml/Cargo.toml/code>

## QLab questions added
`assumed` rows added to skill `qlab-behaviour` (or none):
