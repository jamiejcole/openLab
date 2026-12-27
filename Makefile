# SPDX-License-Identifier: GPL-3.0-or-later
XCODEBUILD := xcodebuild -project mac/openLab.xcodeproj -scheme openLab -derivedDataPath build
# A hung test fails by name in minutes, not as a job stuck until the runner's limit; a hang the spindump
# proves is the runner's WindowServer, not the test, runs again once (scripts/run-mac-tests.sh).
MAC_TESTS_WITH_LIMIT := scripts/run-mac-tests.sh $(XCODEBUILD) -destination "platform=macOS,arch=$$(uname -m)" \
	-test-timeouts-enabled YES -default-test-execution-time-allowance 60
# The per-PR UI tests (scripts/ui-smoke.txt) as -only-testing arguments.
UI_SMOKE := $(foreach t,$(shell grep -Ev '^[[:space:]]*(\#|$$)' scripts/ui-smoke.txt),-only-testing:$(t))
# The unit test classes `make test-mac` runs in its second test process.
LATE_TEST_CLASSES := $(shell grep -hoE 'class [M-Z][A-Za-z0-9_]*: XCTestCase' mac/openLabTests/*.swift | sed 's/class //; s/:.*//' | sort -u)
# The unit test classes shard 1 of `make test-mac-shard` runs and shard 2 skips (scripts/mac-test-shards.txt):
# field 1 is the shard, field 2 the class; a comment's first field is `#`.
SHARD1_CLASSES := $(shell awk '$$1 == "1" { print $$2 }' scripts/mac-test-shards.txt)
# The everyday-flow tests (scripts/core-flows.txt), unit and UI, as -only-testing arguments.
CORE_FLOWS := $(foreach t,$(shell grep -Ev '^[[:space:]]*(\#|$$)' scripts/core-flows.txt),-only-testing:$(t))
# The UI tests the hosted CI runners cannot pass (scripts/ui-local-only.txt).
UI_LOCAL_ONLY_LIST := $(shell grep -Ev '^[[:space:]]*(\#|$$)' scripts/ui-local-only.txt)

FUZZ_TIME ?= 30
FUZZ_TOOLCHAIN ?= nightly
# Sanitizers need nightly (-Zsanitizer, -Zbuild-std); pinned like the fuzz job, bump deliberately.
SAN_TOOLCHAIN ?= nightly-2026-10-15
SAN_TARGET ?= $(shell rustc -vV | sed -n 's/^host: //p')

.PHONY: run-app app-shots ui-shots lint test test-rust test-mac test-mac-shard test-mac-unit test-mac-core-flows test-mac-ui test-mac-ui-full test-mac-local-only mac verify-bundle test-bundle-rebuild dmg project fuzz sanitize sanitize-address sanitize-thread miri prepush hooks

lint:
	scripts/check-repo.sh
	# Same command lines as CI (scripts/rust-checks.sh): the test build, then the shipped one (--lib --bins).
	scripts/rust-checks.sh fmt
	scripts/rust-checks.sh clippy
	cd engine && cargo deny check
	scripts/rust-checks.sh fuzz-lint
	swift format lint --strict -r mac/

test: test-rust test-mac

# Installs the pre-push hook (scripts/hooks/pre-push): a push is refused unless scripts/prepush.sh
# passed for the commit being pushed. core.hooksPath is shared by every worktree of this clone and
# replaces .git/hooks; bypass once with `--no-verify`.
hooks:
	git config core.hooksPath scripts/hooks
	@echo "pre-push hook installed"

# Pre-push gate; picks checks from the diff against origin/main (see scripts/prepush.sh).
prepush:
	scripts/prepush.sh

test-rust:
	scripts/rust-checks.sh test

# What a fuzz, sanitizer or Miri run needs in memory is not known beforehand, so outside GitHub's runners each goes
# through scripts/mem-capped.py (run from engine/), which holds the cap: a run that passes it, meets memory
# pressure or finds another capped run going is killed or not started. make then fails with its own error; the
# `mem-capped:` line above that says which and why, and is what to report.
CAPPED := $(if $(GITHUB_ACTIONS),,../scripts/mem-capped.py -- )
# Short fuzz run per target (nightly + cargo-fuzz). Fixtures and fuzz/seeds seed the corpus;
# crashes land in engine/fuzz/artifacts/.
fuzz:
	mkdir -p engine/fuzz/corpus/show_file engine/fuzz/corpus/decode engine/fuzz/corpus/osc \
		engine/fuzz/corpus/osc_session engine/fuzz/corpus/protocol engine/fuzz/corpus/stage_link \
		engine/fuzz/corpus/qlab engine/fuzz/corpus/midi engine/fuzz/corpus/collab
	cd engine && $(CAPPED)cargo +$(FUZZ_TOOLCHAIN) fuzz run show_file fuzz/corpus/show_file fixtures/show fuzz/seeds \
		-- -max_total_time=$(FUZZ_TIME) -dict=fuzz/show_file.dict
	cd engine && $(CAPPED)cargo +$(FUZZ_TOOLCHAIN) fuzz run decode fuzz/corpus/decode crates/audio/tests/fixtures fuzz/decode-seeds \
		-- -max_total_time=$(FUZZ_TIME) -max_len=65536
	cd engine && $(CAPPED)cargo +$(FUZZ_TOOLCHAIN) fuzz run osc fuzz/corpus/osc fuzz/osc-seeds \
		-- -max_total_time=$(FUZZ_TIME) -max_len=65536
	cd engine && $(CAPPED)cargo +$(FUZZ_TOOLCHAIN) fuzz run osc_session fuzz/corpus/osc_session fuzz/osc-session-seeds \
		-- -max_total_time=$(FUZZ_TIME) -max_len=65536 -timeout=10
	cd engine && $(CAPPED)cargo +$(FUZZ_TOOLCHAIN) fuzz run protocol fuzz/corpus/protocol fixtures/protocol/client \
		fixtures/protocol/server fuzz/protocol-seeds -- -max_total_time=$(FUZZ_TIME) -max_len=65536 -timeout=10
	cd engine && $(CAPPED)cargo +$(FUZZ_TOOLCHAIN) fuzz run stage_link fuzz/corpus/stage_link fuzz/stage-link-seeds \
		-- -max_total_time=$(FUZZ_TIME) -max_len=600000 -timeout=10
	cd engine && $(CAPPED)cargo +$(FUZZ_TOOLCHAIN) fuzz run qlab fuzz/corpus/qlab fuzz/qlab-seeds \
		-- -max_total_time=$(FUZZ_TIME) -max_len=1048576 -timeout=10
	cd engine && $(CAPPED)cargo +$(FUZZ_TOOLCHAIN) fuzz run midi fuzz/corpus/midi fuzz/midi-seeds \
		-- -max_total_time=$(FUZZ_TIME) -max_len=65536 -timeout=10
	cd engine && $(CAPPED)cargo +$(FUZZ_TOOLCHAIN) fuzz run collab fuzz/corpus/collab fuzz/collab-seeds \
		-- -max_total_time=$(FUZZ_TIME) -max_len=8192 -timeout=10

# Nightly CI and local: engine tests under ASan and TSan, then Miri on openlab-core (QA-09).
# Needs: rustup toolchain install $(SAN_TOOLCHAIN) --profile minimal -c rust-src -c miri
# Rust has no -Zsanitizer=undefined; Miri is the undefined-behaviour check, and runs on core only (no I/O, no FFI).
# --lib --tests skips doctests (rustdoc does not support -Zsanitizer reliably). Ignored tests (real-time, perf,
# soak, CPU budget) stay ignored: their bounds are wall-clock and mean nothing under a 2-10x slowdown.
# Skipped by name, each because a sanitizer cannot give a meaningful answer:
#   ThreadSanitizer: long_start_chains_validate_in_linear_time builds a 200k-cue chain, and TSan's ~5-15x
#   slowdown made it miss its old time bound. That bound is gone, so the skip may be unneeded; it stays until
#   the sanitizer job has run without it. It passes under ASan, so only the thread leg skips it.
# The Windows app (openlab-app) is left out: its file dialogs have no Linux backend, so it does not build on the
# Linux runner; it is checked on macOS and Windows.
# SAN_PART picks one part of a run, as CI does (the whole takes it past a job's time limit); empty is the
# whole. The parts of a sanitizer: `control` is the engine's control tests, `engine` its other tests, `core`
# openlab-core's, `rest` every other package's. `rest` is what is left after naming the two crates, and
# `engine` names every test file there is but control, so a new crate or test file is in a part by itself.
SAN_PART ?=
ENGINE_TESTS_DIR := engine/crates/engine/tests
ENGINE_TESTS_BUT_CONTROL := $(filter-out control,$(patsubst $(ENGINE_TESTS_DIR)/%.rs,%,$(wildcard $(ENGINE_TESTS_DIR)/*.rs)) \
	$(patsubst $(ENGINE_TESTS_DIR)/%/main.rs,%,$(wildcard $(ENGINE_TESTS_DIR)/*/main.rs)))
SAN_SEL_ := --workspace --exclude openlab-app --lib --tests
SAN_SEL_control := -p openlab-engine --test control
SAN_SEL_engine := -p openlab-engine --lib --bins $(addprefix --test ,$(ENGINE_TESTS_BUT_CONTROL))
SAN_SEL_core := -p openlab-core --lib --tests
SAN_SEL_rest := --workspace --exclude openlab-app --exclude openlab-engine --exclude openlab-core --lib --tests
SAN_PART_CHECK = @test -n "$(SAN_SEL_$(SAN_PART))" || { echo "SAN_PART=$(SAN_PART): use control, engine, core or rest"; exit 2; }
SAN_TEST = $(CAPPED)cargo +$(SAN_TOOLCHAIN) test -Zbuild-std --target $(SAN_TARGET) $(SAN_SEL_$(SAN_PART)) --locked --no-fail-fast
sanitize: sanitize-address sanitize-thread miri

# Both sanitizer builds set openlab_sanitizer, and nothing else does (scripts/check-repo.sh): a join code is then
# stretched with few rounds. Instrumented, the shipped 600 000 take longer than the connection's time limits.
SAN_CFG := --cfg openlab_sanitizer

sanitize-address:
	$(SAN_PART_CHECK)
	cd engine && RUSTFLAGS="-Zsanitizer=address $(SAN_CFG)" RUSTDOCFLAGS="-Zsanitizer=address $(SAN_CFG)" $(SAN_TEST)

# Many times slower under TSan, and real connections keep real time limits (a handshake's 5 s): the engine's
# tests run two at a time, or a busy runner misses them.
TSAN_THREADS = $(if $(filter engine,$(SAN_PART)),--test-threads=2)
# TSan needs every crate instrumented, hence -Zbuild-std; on macOS it is not supported for all targets.
sanitize-thread:
	$(SAN_PART_CHECK)
	cd engine && TSAN_OPTIONS="suppressions=$(CURDIR)/engine/tsan.supp" RUSTFLAGS="-Zsanitizer=thread $(SAN_CFG)" RUSTDOCFLAGS="-Zsanitizer=thread $(SAN_CFG)" $(SAN_TEST) -- --skip long_start_chains_validate_in_linear_time $(TSAN_THREADS)

# Subset: core unit tests with a short proptest budget (Miri is ~100x slower). Skipped by name:
#   too_many_workspaces_are_truncated_quickly: serialises thousands of settings entries; hours under Miri.
#   the_largest_stage_set_fits_one_line: a 1.7 MB line. Native time grows with the line's length; Miri's about
#   trebles per doubling, past the job's 2 h limit. Core forbids unsafe code, messages_survive_a_round_trip_as_one_line
#   takes a small set the same way under Miri, and the full size runs natively and under both sanitizers.
#   too_many_warp_points_are_refused: encodes and decodes 320,000 warp points to hit the link's limit; the
#   round trip of a warp stays under Miri in a_regions_warp_crosses_the_link.
#   more_warped_regions_than_the_link_carries_are_refused: the same limit in regions; 8 to 11 minutes.
#   stepping_mesh_splits_up_leaves_the_picture_as_it_was, no_region_is_drawn_in_more_than_the_most_vertices
#   (every mesh size up to 32 x 32) and partly_overlapping_regions_keep_the_brightness_constant (a grid of
#   20,000 points at three gammas): 20 to 45 minutes each, over 85% of a run that then passed the job's 2 h
#   limit on a slow runner. Plain arithmetic in safe code: smaller meshes, splits and overlaps stay under Miri
#   in the modules' other tests, and these run natively and under both sanitizers.
#   a_guests_history_and_each_step_of_it_are_bounded (megabytes of notes): ran 90 minutes without finishing.
#   an_edits_cost_counts_cues_texts_and_the_size_of_the_show: not reached in that time, and builds more text
#   still beside 10,000 cues. Both run natively and under both sanitizers.
#   a_list_is_cut_at_the_most_names_and_bytes: 10,001 names and 1.2 MB of long ones, to pass both limits;
#     more than 11 minutes without finishing. a_list_names_only_what_is_in_the_show_folder stays under Miri.
MIRI_SKIP := --skip too_many_workspaces_are_truncated_quickly --skip the_largest_stage_set_fits_one_line \
	--skip too_many_warp_points_are_refused --skip more_warped_regions_than_the_link_carries_are_refused \
	--skip stepping_mesh_splits_up_leaves_the_picture_as_it_was \
	--skip no_region_is_drawn_in_more_than_the_most_vertices \
	--skip partly_overlapping_regions_keep_the_brightness_constant \
	--skip a_guests_history_and_each_step_of_it_are_bounded \
	--skip an_edits_cost_counts_cues_texts_and_the_size_of_the_show \
	--skip a_list_is_cut_at_the_most_names_and_bytes
# Miri's parts (SAN_PART): three slow modules by name filter, and `rest` skips the same filters, so every
# test is in one. Empty is the whole.
MIRI_SEL_collab := collab::
MIRI_SEL_histories := histories::
MIRI_SEL_still := still::
MIRI_SEL_rest := --skip $(MIRI_SEL_collab) --skip $(MIRI_SEL_histories) --skip $(MIRI_SEL_still)
# MIRI_ARGS adds to the test binary's arguments, to run one test: MIRI_ARGS="--exact module::tests::name".
MIRI_ARGS ?=
miri:
	@test -z "$(SAN_PART)" || test -n "$(MIRI_SEL_$(SAN_PART))" || { echo "SAN_PART=$(SAN_PART): use collab, histories, still or rest"; exit 2; }
	cd engine && PROPTEST_CASES=4 MIRIFLAGS="-Zmiri-disable-isolation" $(CAPPED)cargo +$(SAN_TOOLCHAIN) miri test -p openlab-core --lib --locked -- $(MIRI_SEL_$(SAN_PART)) $(MIRI_SKIP) $(MIRI_ARGS)

# Two test processes one after the other: $(1) names the target in messages, $(2) the first selection, $(3)
# the second. The second does not start after a run cut short by a proven stall (exit 75 of
# scripts/run-mac-tests.sh) or a hang (76): the runner is wedged, so it would most likely hang to the step's
# limit. Otherwise both run, and the failing code is kept (the second's if both fail).
define two_test_processes
	rc=0; \
	$(MAC_TESTS_WITH_LIMIT) -- $(2) || rc=$$?; \
	if [ "$$rc" = 75 ]; then echo "$(1): the first test process was cut short by a WindowServer stall on the runner; not starting the second. Re-run the job."; exit $$rc; fi; \
	if [ "$$rc" = 76 ]; then echo "$(1): a test hung in the first test process; not starting the second, which would most likely hang to the step's limit. Read the hang report in the result bundle, then re-run the job."; exit $$rc; fi; \
	$(MAC_TESTS_WITH_LIMIT) -- $(3) || rc=$$?; \
	exit $$rc
endef

# The engine-free unit tests (a quick local run). The tests that start the real engine report a
# skip (OPENLAB_ENGINE_TESTS=skip reaches the test process through xcodebuild's TEST_RUNNER_ prefix).
test-mac-unit: project
	TEST_RUNNER_OPENLAB_ENGINE_TESTS=skip $(MAC_TESTS_WITH_LIMIT) -- -only-testing:openLabTests

# Every unit test, real-engine ones included, plus the UI smoke set (scripts/ui-smoke.txt): what a PR
# that changes the engine, the protocol, the app's engine client, its tests or project runs (scripts/paths.sh).
# The local run; scripts/mac-local-gate.sh runs it as a PR's macOS gate. `test-mac-shard` below splits it in two.
# Two test processes: later classes ran about twice as fast in a fresh one when a hang forced a restart
# (one process gathers windows and connections over 1,100 tests). Both always run, so a failure in the
# first still reports the second's, except after a run cut short by a proven stall (exit 75 of
# scripts/run-mac-tests.sh): the runner is wedged, so the second would most likely hang to the step's limit. A class the name match misses stays in the first run, so it still runs.
test-mac: project
	@test -n "$(UI_SMOKE)" || { echo "scripts/ui-smoke.txt lists no tests"; exit 1; }
	@test -n "$(LATE_TEST_CLASSES)" || { echo "no test classes for the second test process"; exit 1; }
	$(call two_test_processes,test-mac,-only-testing:openLabTests $(foreach c,$(LATE_TEST_CLASSES),-skip-testing:openLabTests/$(c)),$(foreach c,$(LATE_TEST_CLASSES),-only-testing:openLabTests/$(c)) $(UI_SMOKE))

# Half of `make test-mac`, as the CI app job runs them in parallel (SHARD=1 or 2; the list is
# scripts/mac-test-shards.txt). Shard 1 runs its listed classes. Shard 2 runs every other unit test (the
# whole target minus the list, so an unlisted class still runs), then the UI smoke set in a second
# process; like `test-mac`, it starts none after a run cut short by a stall (75) or a hang (76).
test-mac-shard: project
	@case "$(SHARD)" in 1|2) ;; *) echo "usage: make test-mac-shard SHARD=1|2"; exit 2;; esac
	@test -n "$(SHARD1_CLASSES)" || { echo "scripts/mac-test-shards.txt lists no classes"; exit 1; }
ifeq ($(SHARD),2)
	@test -n "$(UI_SMOKE)" || { echo "scripts/ui-smoke.txt lists no tests"; exit 1; }
	$(call two_test_processes,test-mac-shard,-only-testing:openLabTests $(foreach c,$(SHARD1_CLASSES),-skip-testing:openLabTests/$(c)),$(UI_SMOKE))
else
	$(MAC_TESTS_WITH_LIMIT) -- $(foreach c,$(SHARD1_CLASSES),-only-testing:openLabTests/$(c))
endif

# The everyday QLab-user flows on the real engine (scripts/core-flows.txt): nightly before the UI suite,
# and on demand after a big feature change. It waits for any other mac test run on this machine (the lock
# `make prepush` and `make ui-shots` take).
test-mac-core-flows: project
	@test -n "$(CORE_FLOWS)" || { echo "scripts/core-flows.txt lists no tests"; exit 1; }
	lockf -k /tmp/openlab-xcuitest.lock $(MAC_TESTS_WITH_LIMIT) -- $(CORE_FLOWS)

# The whole UI suite alone: the nightly run does it in one job, beside the unit tests in two
# (`test-mac-shard`). On CI (CI set) it skips the tests in scripts/ui-local-only.txt, which
# `make test-mac-local-only` runs on a Mac.
test-mac-ui: project
	$(if $(CI),@printf 'test-mac-ui: skipped on CI (scripts/ui-local-only.txt): %s\n' $(UI_LOCAL_ONLY_LIST))
	$(MAC_TESTS_WITH_LIMIT) -- -only-testing:openLabUITests $(if $(CI),$(foreach t,$(UI_LOCAL_ONLY_LIST),-skip-testing:$(t)))

# Every unit test and the whole UI suite in one run.
test-mac-ui-full: project
	$(MAC_TESTS_WITH_LIMIT) --

# The UI tests CI skips (scripts/ui-local-only.txt), on a Mac.
test-mac-local-only: project
	$(if $(UI_LOCAL_ONLY_LIST),$(MAC_TESTS_WITH_LIMIT) -- $(foreach t,$(UI_LOCAL_ONLY_LIST),-only-testing:$(t)),@echo "scripts/ui-local-only.txt lists no tests: nothing to run")

# Pictures of the real workspace window driven through a scenario on the real engine, drawn offscreen
# (no focus taken): `make ui-shots SCENARIO=mac/scenarios/<name>.json [OUT=<dir>]`. It waits for any other
# mac test run on this machine (the lock `make prepush` takes for UI tests).
ui-shots:
	@test -n "$(SCENARIO)" || { echo "usage: make ui-shots SCENARIO=mac/scenarios/<name>.json [OUT=<dir>]"; exit 2; }
	lockf -k /tmp/openlab-xcuitest.lock mac/scenarios/ui-shots.sh "$(SCENARIO)" "$(or $(OUT),build/ui-shots/$(basename $(notdir $(SCENARIO))))"

# Built for Apple silicon and Intel whatever the scheme says: XcodeGen 2.47 and later give the scheme
# "Match Run Destination", which builds for the destination's architecture only, and a setting on the
# command line is the one that wins over it.
mac: project
	$(XCODEBUILD) -configuration Release build ONLY_ACTIVE_ARCH=NO ARCHS="arm64 x86_64"
	@echo "Built build/Build/Products/Release/openLab.app"

# The Windows app (skill `windows-app`), here for developing it: on this machine's devices, or drawn to
# PNGs in OUT with no screen, over the test engine.
run-app:
	cd engine && cargo build --locked -p openlab-engine && cargo run --locked -p openlab-app

app-shots:
	@test -n "$(OUT)" || { echo "usage: make app-shots OUT=<folder>"; exit 1; }
	cd engine && cargo build --locked -p openlab-engine --features test-support && cargo run --locked -p openlab-app --example shots -- "$(abspath $(OUT))"

verify-bundle:
	mac/scripts/verify-bundle.sh build/Build/Products/Release/openLab.app

# Engine-only rebuild still gives a validly signed bundle (slow: Release builds; run in CI nightly).
test-bundle-rebuild:
	mac/scripts/check-incremental-bundle.sh

# The release disk image from the Release app (`make mac` first): build/openLab-<version>.dmg.
dmg:
	mac/scripts/make-dmg.sh build/Build/Products/Release/openLab.app build

project:
	cd mac && xcodegen --quiet
