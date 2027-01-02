#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# `rustup toolchain install` with the arguments given (none: the toolchain engine/rust-toolchain.toml pins, when
# run in engine/), for CI: tried three times at most. rustup tries a component's download again by
# itself (RUSTUP_MAX_RETRIES), but not the release's manifest, and a cut download of that failed a job.
set -euo pipefail

for pause in 5 15 0; do
  if rustup toolchain install "$@"; then
    exit 0
  fi
  if [ "$pause" -gt 0 ]; then
    echo "rustup toolchain install failed; trying again in $pause s" >&2
    sleep "$pause"
  fi
done
echo "rustup toolchain install failed three times" >&2
exit 1
