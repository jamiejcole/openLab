// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// What the Load to Time tool holds for one workspace window.
struct LoadTimeState {
    /// The bar is up, in the place of the cue-type row.
    var isOpen = false
    /// Whether the cue-type row was hidden when the bar opened; it comes back so.
    var toolbarWasHidden = false
    /// The standing-by cue the bar was last set up for: another one starts the bar afresh.
    var cue: ModelID?
    /// What the slider's span was last asked for: the cue, the model's revision and the media
    /// lengths' version. The span is asked again only when one of them changes.
    var spanFor: SpanKey?
    /// Counts the span requests, so only the newest answer sets the slider.
    var spanAsked = 0

    struct SpanKey: Equatable {
        let cue: ModelID?
        let revision: UInt64
        let media: UInt64
    }
}

/// Load to Time (QLab manual p. 149): Tools > Load to Time cycles the bar through three states, and a
/// time typed or the slider let go loads the standing-by cue to it. Show Mode turns it off, as it does
/// Find (QLab manual p. 96).
extension WorkspaceWindowController {
    func wireLoadTime() {
        loadBar.onLoad = { [weak self] seconds in self?.loadStandingBy(to: seconds) }
        loadBar.onSubmit = { [weak self] text in
            guard let self else { return }
            if let id = standingByCue, let problem = applyLoadTime(text, to: id) {
                showNotice(problem)
            } else if standingByCue == nil {
                showNotice(loc("loadTime.nothing"))
            }
        }
        loadBar.onDone = { [weak self] in self?.closeLoadBar() }
    }

    /// Cmd-T cycles: the bar opens; then the cursor goes to its field; then, with the cursor in the
    /// field, the bar closes and the focus returns to the cue list.
    func toggleLoadToTime() {
        guard !isShowMode else { return }
        if !loadTime.isOpen {
            openLoadBar()
        } else if !loadBar.fieldHasFocus {
            loadBar.focusField()
        } else {
            closeLoadBar()
        }
    }

    /// The cue GO would start, the one the GO area names: the playhead's on the list GO is on (none over a
    /// cart, which has no playhead).
    var standingByCue: ModelID? { standbyList.flatMap { store.playheads[$0] } }

    /// The list whose standing-by cue the GO area shows.
    var standbyList: ModelID? { cueList.showsCart ? cueList.listID : store.goList ?? cueList.listID }

    /// The bar takes the place of the cue-type row (and of Find's bar, which shares it).
    func openLoadBar() {
        guard !loadTime.isOpen else { return }
        closeFind()
        loadTime.isOpen = true
        loadTime.toolbarWasHidden = cueToolbar.isHidden
        cueToolbar.isHidden = true
        loadBar.isHidden = false
        syncLoadBar()
    }

    func closeLoadBar() {
        guard loadTime.isOpen else { return }
        let hadFocus = loadBar.fieldHasFocus || (window?.firstResponder as? NSView)?.isDescendant(of: loadBar) == true
        let hidden = loadTime.toolbarWasHidden
        loadTime = LoadTimeState()
        loadBar.clear()
        loadBar.isHidden = true
        cueToolbar.isHidden = hidden
        if hadFocus { window?.makeFirstResponder(cueList.outlineView) }
    }

    /// The slider spans the standing-by cue's whole sequence, as the engine times it (a group, a
    /// chain of auto-continues and auto-follows); it follows the playhead, and a new standing-by cue
    /// clears the time shown for the last one. Called on every masthead sync (each progress tick
    /// while a cue plays), it asks the engine only when the cue, the model or a media length
    /// changed. The answer comes later; only the newest counts.
    func syncLoadBar() {
        guard loadTime.isOpen else { return }
        let id = standingByCue
        if id != loadTime.cue {
            loadTime.cue = id
            loadBar.clear()
        }
        let key = LoadTimeState.SpanKey(cue: id, revision: store.revision, media: store.mediaDurationsVersion)
        guard key != loadTime.spanFor else { return }
        loadTime.spanFor = key
        loadTime.spanAsked += 1
        let asked = loadTime.spanAsked
        guard let id else { return loadBar.setLength(nil) }
        Task { [weak self] in
            guard let self else { return }
            let span = await store.sequenceSpan(id)
            guard loadTime.isOpen, loadTime.spanAsked == asked else { return }
            loadBar.setLength(span)
        }
    }

    /// The field's answer for Load to Time. Nil: the load was sent; else the notice to show, and the
    /// field goes back to the last time loaded. A negative time counts back from the end of the cue's
    /// sequence (the engine's `load` takes it as such).
    func applyLoadTime(_ text: String, to id: ModelID) -> String? {
        guard let seconds = CueTime.parseSigned(text) else {
            loadBar.revert()
            return loc("cue.prompt.badTime")
        }
        loadBar.show(loaded: seconds)
        loadToTime(id, seconds)
        return nil
    }

    /// Loads the standing-by cue and its sequence to `seconds`; negative counts back from its end.
    func loadStandingBy(to seconds: Double) {
        guard let id = standingByCue else { return showNotice(loc("loadTime.nothing")) }
        loadToTime(id, seconds)
    }
}
