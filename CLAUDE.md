# openLab — Agent Instructions

openLab is an open-source (GPLv3-or-later) show-playback system for theatre, a QLab 5 alternative. It runs live shows: **a crash or wrong behaviour can stop a performance.** Correctness beats speed. No human reads the code or reviews PRs: CI checks and an independent review agent are the only gates, so a rule that matters is a check, not a sentence here.

This file is the only copy of every rule below; other files link here instead of restating it. Load the skills (`.claude/skills/`) for the area you touch, found by their descriptions or named in your brief; they hold the architecture, behaviour and invariants for that area. Open work is GitHub issues and milestones; there is no other tracker. An ID like `AUD-07` in code, tests, skills, docs or an old issue is a label from a requirements list that is gone: the words beside it are the rule; new text uses none.

Paths that differ by machine (a copy of the QLab manual, reference shots) are in `CLAUDE.local.md`, which is never committed.

## When rules or facts conflict
1. **Show safety at risk, or your brief asks for something a skill rules out:** stop that task and report to the orchestrator. It decides, fixes the skill in the same PR, or escalates scope, dependency and security questions to the maintainer.
2. **A doc or skill is stale** (a skill or a contract doc disagrees with the code or with known QLab 5 behaviour): follow the code or QLab, carry on, and report the stale line.
3. **Unknown QLab behaviour:** never block; see "Behaviour". On a show-safety path, rule 1 applies instead.
4. **Style and everything else:** proceed and say what you chose in your report.

## Layout and commands
`engine/` Rust workspace (`crates/core` pure logic, `crates/adapters` Windows network adapters, `crates/audio` devices/decode/mixer/render, `crates/video` stage host `openlab-stage`, `crates/engine` binary, `crates/app` the Windows app `openlab-app`). `mac/` Swift + AppKit app (XcodeGen from `mac/project.yml`; never commit `.xcodeproj`). `docs/` contracts. Machine setup: `docs/dev-setup.md`.
`make lint`, `make test`, `make test-rust`, `make test-mac` (unit tests + the UI smoke set, `scripts/ui-smoke.txt`), `scripts/mac-local-gate.sh` (a PR's macOS app gate, run on a developer's Mac: `make test-mac` and `make test-mac-local-only`, posted as the `mac-local` status), `make test-mac-ui` (every UI test; nightly in CI, which skips `scripts/ui-local-only.txt`), `make test-mac-ui-full` (every UI and unit test), `make test-mac-local-only` (the tests CI skips, on a Mac), `make mac`, `make verify-bundle`, `make run-app`, `make app-shots OUT=<dir>` (the Windows app, which also runs and draws on a Mac), `make prepush` (the pre-push gate; prints `PREPUSH PASS <sha>` or `PREPUSH FAIL: <step>`).

## Real-time audio thread (anything the audio callback calls)
- No allocation/deallocation, locks, syscalls, logging, formatting or disk I/O. Preallocate; hand objects to the control thread to free.
- Only `rtrb` SPSC queues and atomics. `assert_no_alloc` stays enabled in debug/test.

## Engine Rust code
- No `unwrap`, `expect`, `panic!` or unchecked indexing outside tests; return `Result`. Failures become broken-cue state, warnings or log entries.
- `openlab-core` is pure: no threads, clocks, files, sockets. Time is passed in. `unsafe` only outside core, with `// SAFETY:` and a test.
- Validate every external input (show files, media, OSC, protocol). Bad input → warning, never crash or hang. A limit or validation applies on every path that creates or changes that data, each path tested.
- Debug and release behave the same: `cfg(debug_assertions)` may add checks that log or count, never change behaviour.
- A caught fault is confined to the smallest unit (voice, cue, peer, document), which is dropped or marked broken and reported; the show keeps running.

## Tests
- Every change ships with tests; every bug fix with one regression test that failed before the fix. No variant matrices.
- No real-time sleeps or wall-clock in tests: use the virtual clock or offline render driver.
- A user-visible behaviour is proven end to end: the test performs the user's action on the app with the real engine and asserts what the user sees (selected row, standby, the icon and text actually drawn, a window's frame, no system beep). A test that only asserts the app sent a message or set a property does not prove a UI behaviour (Medium).
- An app test that needs an engine uses the real engine; the only double is a raw-socket stub for wire-codec failures.
- A feature issue's Checklist is acceptance flows, written before implementation from QLab 5's behaviour (manual pages cited): starting state → user action → what the user sees, including the states a user meets along the way (playing, looping, scrolled or zoomed, a narrow window, Show Mode). The implementer does not edit them; each flow has a real-engine test named after it, and a box is ticked only when that test passes.
- Tests lock in what was seen; they do not replace looking. A mac change that alters what is drawn is seen before review: the implementer drives the real app through each flow and its edge states with scenarios (`make ui-shots`, skill `mac-app`), reads every shot, and lists the shots in its report.
- Unit tests prove logic; an XCUITest covers a flow unit tests cannot drive (real key events, focus, window ordering, layout). Say in the PR whether it joins the smoke set (`scripts/ui-smoke.txt`) or only the nightly full suite (the default).
- CI cost and the macOS gate: GitHub's hosted macOS runners ran the app tests several times slower than a Mac and stalled, so a PR or push runs no app tests there: CI runs the Rust, repo, fuzz and lint jobs (and the Release bundle when the build changes), and the app tests gate on a developer's Mac through `scripts/mac-local-gate.sh`, whose `mac-local` status branch protection requires beside "CI Result". The full UI suite and every app test run nightly and on demand in three hosted jobs, minus `scripts/ui-local-only.txt`; a nightly failure opens a `ci-red` issue and never blocks a PR. The nightly run (every slow, timing, graphics and sanitizer job) stands on a commit of its own on the branch `nightly`, never on `main`'s; a push to `main` runs the repo checks, lints and a short fuzz run, and only builds what its PR tested. The core-flows set (`scripts/core-flows.txt`, `make test-mac-core-flows`) runs before the UI suite in the nightly run, and on demand after big feature changes.
- Extend the existing test file and `tests/common`; no new harness types. `tests/common/mod.rs` starts with `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`.
- A test that cannot run here fails or reports a skip; it never passes by returning early.
- A UI test that passes on a Mac but fails on the hosted CI runners, where investigation shows the cause is the runner and not openLab (GPU, WindowServer, input events), goes into `scripts/ui-local-only.txt` citing its issue: CI skips it and `make test-mac-local-only` runs it on a Mac before the PR that lands a milestone merges.
- Test-only code (fakes, fault switches, fixtures) never compiles into a Release product.
- Before reporting done: `make prepush`. It, `make ui-shots` and `make test-mac-core-flows` take the machine-wide mac-test lock (`/tmp/openlab-xcuitest.lock`) themselves; never wrap them in `lockf`, since a nested lock on the same file waits forever. Windows paths: expect `\` or use `to_portable`; APFS refuses non-UTF-8 names.

## Contracts (same commit)
- Protocol change: Rust types in core, fixtures in `engine/fixtures/protocol/`, Swift `Codable` types, `docs/protocol.md`.
- Show-file change: update `docs/file-format.md` and edit the current-version fixture in place. Until v1.0.0 `format_version` stays where it is, with no new migration steps, old-version fixtures or handling for old files: no show saved before v1.0.0 has to keep loading, and openLab is not meant for production shows before then. The existing chain stays: a new required key also goes into its last step, so older test shows still load. A crash or hang on any file is still High.
- New dependency: GPLv3-compatible, justified, listed in `.claude/skills/architecture/references/dependencies.md`. Prefer stdlib or an existing one.
- A behaviour change updates its skill in the same commit. Code comments never cite skills or doc paths other than `docs/protocol.md` and `docs/file-format.md`, so a skill's description must say when it applies. Skills hold no milestone or task IDs.
- Docs describe what exists; plans are issues. A claim about CI, lints or tests is checked against `ci.yml` / `Cargo.toml` when written.
- Every source file starts with `SPDX-License-Identifier: GPL-3.0-or-later`.

## Windows app
- Rust with eframe/egui, drawn with wgpu (DX12, WARP with no GPU); system fonts, none bundled. User-facing strings go through `strings.rs`. Views push `Do`s and never touch the client. Skill `windows-app`.
- It looks and behaves as the macOS app does, every surface and window size: each surface is built from the Mac app's code and checked by a Windows/Mac shot pair (`twins` example, `make ui-shots`); a difference left is reported.

## macOS app
- Swift 6, AppKit only, macOS 12.0 target: no SwiftUI, no Observation, no newer API without an `#available` fallback. No third-party Swift packages. Assets are original or SF Symbols.
- View controllers talk to `WorkspaceStore`, never the socket. User-facing strings go through `Localizable.strings`.

## Behaviour: match QLab 5
- openLab builds what QLab 5 has and drops what it doesn't, including openLab extras already built.
- Where QLab's behaviour is known, copy it and say so in your report. Look it up: a local copy of the manual, if you have one, then https://qlab.app/docs/v5/. Paraphrase and cite pages. UI layout: a local set of reference shots of QLab's windows, if you have one (never in this repo); cite its surface ids.
- Every UI element is built and checked against its reference shot: the brief names the shots, the report lists the differences side by side. With no shot, an element's layout is not guessed (this overrides rule 3 for layout): the implementer leaves that element as it is and reports it, and the orchestrator asks the maintainer for a shot (video surfaces only: assume, and list them on #816).
- Where it is unknown: search skill `qlab-behaviour` (every settled answer is there; never ask twice), then implement the likeliest behaviour and add an `assumed` row to its references (assumption, what you searched).
- Public repo: never copy QLab text, labels, tooltips, icons, artwork or screenshots into the repo, issues or PRs. Describe in our own words; give our controls our own similar names. Never put personal account or machine details in the repo, issues or PRs.

## Heavy tools and memory
Miri, the fuzzers and the sanitizers are fine to use, but a run that eats all of a computer's memory can force it to reboot, and that must not happen. The rest of this section is how that is prevented.
- Miri, `make fuzz` and `make sanitize-address` / `sanitize-thread` run under a memory cap, only through their make targets, which outside GitHub's runners go through `scripts/mem-capped.py`; `cargo miri` and `cargo fuzz` are not called by hand.
- Any other run whose memory use is not known (a scaling, stress or fuzz experiment, a tool not run here before) goes through that script too, at its smallest size first. Known loads (builds, `make prepush`, the test suites) do not.
- Capped: the memory of the command and what it starts, compressed and swapped pages included, and one such run at a time. Not capped: processor, disk, GPU, other runs beside it, and work other processes do for it: an app test's memory is mostly in a test host launchd starts, so the script does not bound it. In a capped run cargo compiles without sccache, so rustc is counted and a run may be killed while compiling. The script's header lists what can still get past it.
- A `mem-capped:` line saying killed or not started (exit 86 or 87; under make, make's own error) is reported as it stands. Never go round it or raise the cap.
- After a gap in a session the orchestrator checks `last reboot` and the JetsamEvent and panic reports before resuming any agent; if a run caused the stop, that run is ruled out first.

## Findings policy
- **High:** a show can stop, sound wrong, fire or stop the wrong cue, lose data, or the process can crash, panic or hang, on any input (fuzzers and property tests included; any input from outside the process is reachable).
- **Medium:** wrong behaviour; a false or stale claim in a contract doc, a skill or this file; a behaviour change that did not update its skill; wrong drawing or layout (drawn outside its area, clipped, overlapping, sized wrong); a comment in shipped code that admits an approximation, shortcut or TODO without citing an open issue; a missing test on a changed path; debug/release difference; duplication, dead code or a parallel harness the change adds.
- **Low:** everything else.
- Only a High blocks a merge. A Medium is fixed in the same PR when the fix is small (the orchestrator decides), otherwise dropped with one line in the PR; it is not filed. Lows are fixed in the same PR or dropped with one line in the PR; they are never filed as issues.
- Review covers the diff. A pre-existing problem in a touched file is reported only if High (fixed in this PR, or the PR waits for its fix). Audits file only Highs.
- Open `low` and `severity:medium` issues do not hold up a batch or a release; they are worked down afterwards. Open `severity:high` issues do.
- Every known exception (an allowlist or known-failure entry, an accepted finding) cites an open issue, or says why it is permanent (a dropped Low's one-line reason in the PR counts).
- A generator, fuzzer or oracle finding that is not a crash, panic or hang and needs input the loader already rejects: fix the generator or oracle.

## Review
- Every change is reviewed by a `pr-reviewer` agent on a different model or a fresh context from its implementer (Sonnet work: Opus review; Opus work: a fresh Opus review). The orchestrator never reviews its own change.
- For a feature or other user-visible change (not a simple fix), review also covers the issue's flows: what the user sees after each step, including reactions that should exist but are missing (no diff shows those).
- A change that alters what the mac app draws also gets a `ui-qa` agent: a fresh agent that only uses the app through scenarios and compares it with QLab 5, and never reads the diff. Its defects are findings like a reviewer's, under the same findings policy and review limit.
- A High finding comes with the test or command the reviewer ran and its output; a Medium with a concrete scenario. The orchestrator re-runs it before acting, and checks reports by running the named tests, not by reading summaries.
- Review limit: one full round per PR. After it the reviewer checks only the fix commits, and only a High blocks the PR.

## Work and git
- Features are built in the order of the open release milestones, one milestone at a time. Faults found by using the app and Highs come first.
- Work only on assigned issues. Tick an issue's Checklist box when that part is implemented **and tested**; say what is missing for any left open. Report extra work found; don't expand scope. Niche QLab parity → the `v0.1.1-beta.1` milestone; what QLab users do every rehearsal (GO, panic, playhead, editing in the list, targeting) is never niche.
- Fewer, flow-complete batches: an issue closes only when every flow on it passes and, for a change to what the app draws, `ui-qa` reports no open High.
- Milestone and task IDs (`M5.4`) may appear in issues, PR titles and orchestrator state, never in code, comments, skills or test names.
- Notes and decisions go in the issue, the PR or the skill.
- Commit with plain `git add` / `git commit`; author is the repo-local identity (`docs/dev-setup.md`); no `Co-authored-by` or AI trailer. Subject: area prefix + imperative, e.g. `core: add continue-mode state transitions`.
- No release, tag, version bump or published package without the maintainer's explicit approval of that release, given in the session; an approval covers one release.
- Never push to `main`, force-push or rebase shared history. Changes reach `main` only through a PR the orchestrator merges after green CI. Implementers and reviewers never push or merge.
- Comments explain why. Boring over clever; small modules; no speculative abstractions or scaffolding for future features. Match surrounding code.

The orchestrator follows `.claude/skills/orchestrate/SKILL.md`; agent roles are in `.claude/agents/`.
