# Orchestrator state

Policy health (update at milestone end): 2026-11-29 (v0.1.0 end) open `low` 0 (140 closed), `severity:medium` 4 (#662, #669, #725, #768, all old CI/perf-gate flakes on the closed v0.0.2 milestone), `severity:high` 1 (#875, fixed in PR #877). Claims the repo did not back, found by the audit and #877 review: 3 (REQUIREMENTS soak line, getting-started Fade row, CHANGELOG missing merges since v0.0.1). Earlier: 2026-11-11 open `low` 0, `severity:medium` 1; baseline 2026-10-28 was 94.

Rules learned:
- Delete a worktree and its `engine/target` once its branch is pushed (disks fill).
- Delete stale branches instead of pushing them: an old workflow file runs old CI.
- A red `main` is fixed through a PR before new work.
- Never reuse another agent's branch name in a scratch worktree.
- A mac test run from a new worktree builds a new UI test runner, and macOS asks again for accessibility access; until it is answered the UI smoke tests fail. Reuse one worktree for mac runs where possible.
- Test several small branches in one integration worktree (one build), then land them as one PR when the user asks for combined PRs.
- A test that compares against the list's visible width must force always-shown scroll bars (`scrollerStyle = .legacy`): the CI Mac shows them, a dev Mac may not.
- An agent short of disk must never link its build/ or engine/target into another worktree (its builds overwrote another branch's binaries, 2026-11-24): it deletes its own build output or stops and reports. Say so in every brief that builds.
- A test engine is shared by its whole test class: a test that plugs, unplugs or maps devices runs on its own `TestEngine.start()`.
- A CI app shard that run-mac-tests.sh ends with exit 75 (its sample shows WindowServer stuck in the GPU driver) is the hosted runner, so the cause is known: when that is the run's only failure, the `Re-run runner stall` workflow re-runs its failed jobs once by itself (scripts/ci-rerun-stall.sh), so wait for the second attempt.
- A stall on that re-run, or beside any other failure, is not re-run by itself: investigate it (beside another failure: fix that, then re-run by hand).
- "Ready to release" needs a surface parity pass, not only green suites: more than green suites; owner 2026-11-30 declined a whole-app parity sweep for 0.1.0, so each batch's ui-qa compares its surfaces with the ~/qlab-ref/ui tree (missing/extra controls, menu options) as well as shots. On 2026-11-30 green tests plus an empty milestone were called ready and the owner found 37 faults in an hour (sidebar, video settings, inspector, GO area).
- An engine worktree's engine/target grows to ~19 GB, and the disk filled twice on 2026-11-30 (agents died with ENOSPC). Every brief that builds says: delete your own engine/target when done; check `df -h /` before starting agents.
- Before calling a CI app-test hang new, grep the job log for "window server stuck in the GPU driver": the 2026-11-30 hangs on #903 and #907 were that known runner stall (auto re-run handles it), not openLab. A shard ending at the 35-minute step limit while tests still progress is runner slowness: re-run once.
- qlab-behaviour row ids clash across parallel branches (2026-12-01: Q886/Q887 in three branches). Give each branch brief its own unused id range (next free after the highest on main, e.g. +10 per branch) and check `grep -hoE "^Q[0-9]+[a-z]? " references/*.md | sort | uniq -d` before each merge.
- Engine-only agents never run the mac app tests, but app tests encode engine behaviour (2026-12-01: #886 changed live slice edits and TimeLoopsTests still asserted the old rule; CI caught it). A brief for an engine behaviour change names the mac test classes that cover that behaviour, to run before push.
- Agents in worktrees have edited the main checkout's skill files (2026-11-30: stray mac-app/qlab-behaviour edits found at merge time). Every brief says: edit only inside your worktree, never /Users/jamie/openLab itself; check `git status` in the main checkout before each pull.
- Before `make test-mac-local-only`, look at the screen (`screencapture`): a system dialog over the test window (a permission prompt, a crash reporter box) makes its drag and scroll tests fail. The orchestrator cannot answer those dialogs, so the owner clears them (2026-11-29).

In flight 2026-11-30 (verify against git first):
- Owner feedback round 3 (2026-11-30, 37 notes) → issues #879-#899 plus follow-ups #900, #902, #905, #910, #911, #913, #914. Owner decisions this session: features owner reported (#889 stage editor/warp/blends/masks, #890 pop-out inspector, #636 list window, #832 live fade preview, #891 Text cue, #892 playback rate) are in v0.1.0;
  - video effects and carts stay v0.2
  - PB-06 whole-show load to time dropped (REQUIREMENTS edited locally, uncommitted — ride along in a PR)
  - tree-diff picks filed (#895-#898
  - rest #899 v0.2)
  - rotation fields show the cue's actual angles
  - CI shard step limit 45 (PR #912).
- Owner 2026-12-01: combine reviewed branches into one PR so CI runs once. #918 merged 9f9f8af1 (CI step 45;
  - #887 #888 #896 #911 #913 #914
  - #905 engine half). Next batch: #894 (worktree agent-ae3634e5053cd2d57, head 740c07f9, fix-checked, no High) (Opus agent merging main into it: conflicts in control/voices with #918's fades/refade
  - must keep both and re-test) + #898 (worktree agent-af83a4f884147a261, head 9b243d1b, fix-checked, no High
  - dropped M1 no real-engine fadeGeometry test, M2 pastedOntoFade duplicates setFadeLevelsFromTarget) + the local REQUIREMENTS.md PB-06 drop + this state file → one PR.
- Next after those: #905 mac half (BLOCKED: owner QLab shot of a built-in fade with points drawn), #910 (OSC sent/received log rows), #891, #892, then #889 (stage editor grid/warp/blends/masks;
  - big), #890 pop-out inspector, #636 list window (+#897's last item), #832 live fade preview. Owner questions open: list Cut/Copy/Paste semantics (Q880)
  - the QLab fade shot. Usage 2026-12-01 ~10:50 Sydney: weekly 65%. Tree-diff: scratchpad/treediff (run.sh before release). Before a release: re-run tree-diff, full UI sweep, owner checks a build.

In flight 2026-11-29 ~22:50 Sydney (verify against git first):
- #877 merged 92386ce0 (Closes #875 + settings-window fix + audit cleanup + docs). v0.1.0 milestone: 0 open. Worktrees removed. Policy-health line updated.
- #878 merged 9021547c. Owner 2026-11-30: NO release/tag until they build and check it. Validation done: nightly dispatch run 46315655942 all green (#864 closed);
  - local ui-full 2193 unit + 55/55 UI (3 first failed under a leftover crash dialog from the deliberate stage/diag crash tests
  - pass once dismissed). Recap .claude/feedback-recap-2026-11-30.md (48 fixed, 5 not a bug, 3 open + #876, 2 unclear). Owner pinged
  - waiting on their build check. Then: version bump PR 0.1.0 + tag only on their word.
- Watch tonight's nightly (#864: AppControllerTests one-off hang; VideoUITests fix landed in #877).

