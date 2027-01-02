# Active Cues

`ui/sidebar/active.rs` is the Mac's list, rows for previews and auditions with no run included: panic there stops the preview, and pause is off.

`ui/sidebar/scrub.rs` moves a cue by its row, with the Mac's rules for `of` and the length (skill `mac-app`).

- A row's cell is the row less 6 points a side; its width is the whole of what is counted, and the bar spans it.
- The press is read from the events (the row senses no drag, so the buttons keep theirs), and one `scrub` goes on release.
- The hold is kept in `Window::scrub` by cue and run, never by row. It ends, telling nothing, on Esc (every window, `App::panic`), on a pass in which the tab was not drawn, when the window loses focus or the release never comes, and when the cue ends or counts something else.
- A post-wait row reads its times for a guest who may only watch too.
- Where the state word and both times do not fit, a row reads the word and the time left; a held row drops the word and keeps both times.
