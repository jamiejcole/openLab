# What a selection or a key press costs

- A cue list cell (`CueCell`) places its own label and marks by frames in `layout()` and holds only the views its column can show: a constraint or a stack view in a cell puts the constraint solver into every row that scrolls in. A test counts the cells filled and laid out for a Down and fails on any constraint.
- The selection benchmark (`SelectionResponsivenessBenchmark`, skipped unless `TEST_RUNNER_OPENLAB_BENCH=1`) times a click, a Down and 30-a-second Downs on mixed cues from the input to the highlight, arrow, masthead and inspector being drawn, and to the main thread's next sleep ("frame ready"). It prints a Down's time by cue kind too.
- Its settings, each with the prefix `TEST_RUNNER_OPENLAB_BENCH_`: `ROWS` (200) the list's length, `TAB` the inspector tab shown for Audio cues (its id), `PLAYING=1` four cues playing throughout, `DOWNS=n` a long Down run to profile with `sample`.
- Single presses come after 80 ms of quiet and read about twice as slow as a held key's on the same rows, so compare a change with its baseline, run in turn on a quiet Mac, never one flow with the other.
