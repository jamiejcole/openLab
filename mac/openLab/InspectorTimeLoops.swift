// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The timing and loops tab of an Audio cue (AUD-10, AUD-11, AUD-12, AUD-13, AUD-14), after Basics and
/// Triggers as in QLab. Trims, play counts, slices and the built-in fades are fields of the cue's
/// `kind`, so an edit sends only those fields (core's `CueProperty::KindFields`, as the Levels tab does).
extension InspectorViewController {
    func buildTimeLoopsTab() {
        timeLoops.onChange = { [weak self] change in self?.sendTimeLoops(change) }
        timeLoops.onHold = { [weak self] in self?.gestureHold($0) }
        timeLoops.onInvalid = { [weak self] key in self?.showRefusal(loc(key)) }
        timeLoops.onPreview = { [weak self] in self?.previewClicked() }
        timeLoops.onReset = { [weak self] in
            guard let self, let id = cue?.id, store.previewing.contains(id) else { return }
            onTransport?(.stopPreview(cue: id))
        }
        timeLoops.onSeek = { [weak self] cue, position in self?.seek(cue, to: position) }
        timeLoops.loadPeaks = { [weak self] cue, start, end, buckets, partial in
            guard let self else { return .failure(.notConnected) }
            return await self.store.waveform(
                cue: cue, start: start, end: end, buckets: buckets, onPartial: partial)
        }
        let item = NSTabViewItem(identifier: "timeLoops")
        item.label = loc("inspector.tab.timeLoops")
        let box = NSView()
        let content = timeLoops.view
        content.translatesAutoresizingMaskIntoConstraints = false
        box.addSubview(content)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: box.topAnchor, constant: 8),
            content.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: 12),
            content.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -12),
            content.bottomAnchor.constraint(equalTo: box.bottomAnchor, constant: -8),
        ])
        item.view = box
        timeLoopsItem = item
        buildBatchLoopsTab()
    }

    /// The tab several Audio or Video cues share (see `BatchPlayControls`).
    private func buildBatchLoopsTab() {
        batchLoops.onInvalid = { [weak self] key in self?.showRefusal(loc(key)) }
        batchLoops.onSet = { [weak self] change in
            guard let self else { return }
            // A cue with slices keeps its own counts: the one count is for cues with none.
            let kept = self.timeLoops.keptCounts
            self.sendKindEach(
                { cue, kind in
                    guard TimeLoopsPanel.marks(of: kind).isEmpty else { return kind }
                    let now = SlicePlay(json: kind["last_slice_play_count"]) ?? 1
                    switch change {
                    case .endless: return TimeLoopsPanel.apply(.playCount(.endless), to: kind)
                    case .count(let n): return TimeLoopsPanel.apply(.playCount(.times(n)), to: kind)
                    case .play:
                        guard now == .endless else { return kind }
                        return TimeLoopsPanel.apply(.playCount(.times(max(1, kept[cue.id] ?? 1))), to: kind)
                    }
                }, key: "timeLoops")
            if case .count(let n) = change {
                for cue in self.editCues where TimeLoopsPanel.marks(of: cue.raw["kind"] ?? .null).isEmpty {
                    self.timeLoops.keptCounts[cue.id] = n
                }
            }
        }
        let item = NSTabViewItem(identifier: "timeLoopsBatch")
        item.label = loc("inspector.tab.timeLoops")
        let box = NSView()
        let content = batchLoops.view
        content.translatesAutoresizingMaskIntoConstraints = false
        box.addSubview(content)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: box.topAnchor, constant: 8),
            content.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: 12),
            content.trailingAnchor.constraint(lessThanOrEqualTo: box.trailingAnchor, constant: -12),
        ])
        item.view = box
        batchLoopsItem = item
    }

    /// Several Audio or Video cues: the count they share, or mixed.
    func renderBatchLoops(_ cues: [Cue]) {
        guard cues.allSatisfy({ Self.timeLoopsKinds.contains($0.kindType) }) else { return }
        let counts: [SlicePlay?] = cues.map { cue in
            let kind = cue.raw["kind"] ?? .null
            guard TimeLoopsPanel.marks(of: kind).isEmpty else { return nil }
            return SlicePlay(json: kind["last_slice_play_count"]) ?? 1
        }
        // A cue shown as fixed counts its number as its own last one.
        for (cue, count) in zip(cues, counts) {
            if case .times(let n)? = count { timeLoops.keptCounts[cue.id] = n }
        }
        batchLoops.show(counts: counts, kept: cues.map { timeLoops.keptCounts[$0.id] ?? 1 })
    }

    /// Fills the tab (see `InspectorTabs`) for an Audio or Video cue. A movie's has the hold-at-end
    /// box and the waveform of the audio track it plays; one with no sound has its ruler alone.
    func renderTimeLoops(_ cue: Cue) {
        guard timeLoopsItem != nil else { return }
        guard Self.timeLoopsKinds.contains(cue.kindType) else {
            timeLoops.isActive = false
            return
        }
        let missing = (store.problems[cue.id] ?? []).contains {
            $0.type == "media_missing" || $0.type == "media_unsupported"
        }
        let probed = store.mediaDurations[cue.id]
        let media: TimeLoopsPanel.Media
        switch (cue.kindType, probed?.picture?.type) {
        case ("audio", _): media = .sound
        case (_, "still"): media = .still
        default: media = .movie(track: probed?.hasSound == true ? probed?.audioTrack ?? 0 : nil)
        }
        timeLoops.show(
            cue: cue.id, kind: cue.raw["kind"] ?? .null, duration: store.mediaDurations[cue.id]?.file,
            missing: missing, media: media)
        updateTimeLoopsActive()
        updateTimeLoopsProgress()
    }

    /// Peaks are fetched only while this tab is the one shown (and not in Show Mode, which the
    /// panel checks): a click through Audio cues on another tab reads no files.
    func updateTimeLoopsActive() {
        timeLoops.isActive = timeLoopsItem != nil && tabView.selectedTabViewItem === timeLoopsItem
    }

    /// Typing in the tab being left is taken while that tab is still the one shown: left to the swap, the field's
    /// commit runs in the middle of it, and the refresh it causes puts the tab view back on the tab being left.
    func tabView(_ tabView: NSTabView, willSelect tabViewItem: NSTabViewItem?) {
        guard let window = view.window, let editing = window.firstResponder as? NSTextView,
            let current = tabView.selectedTabViewItem?.view, editing.isDescendant(of: current)
        else { return }
        window.makeFirstResponder(nil)
    }

    func tabView(_ tabView: NSTabView, didSelect tabViewItem: NSTabViewItem?) {
        endGestures()
        // What a tab refused belongs to that tab.
        messageLabel.stringValue = ""
        // Every choice through the tab view is the user's (`syncTabs` detaches this delegate while it
        // falls back), and is kept for cues of the shown cue's type.
        if let id = tabViewItem?.identifier as? String { chosenTabs[shownKind] = id }
        tabBar.select(tabViewItem?.identifier as? String)
        updateTimeLoopsActive()
        // Shown again: it is asked about again.
        forgetRemoteStillsAsked()
        loadGeometryPicture()
    }

    /// A Geometry tab coming into view reads its picture.
    func loadGeometryPicture() {
        guard geometryTabShown, let c = cueForKindEdit ?? cue, let model = store.model else { return }
        if c.kindType == "video" {
            loadMediaFrame(for: c, into: geometry.thumbnail, shown: \.geometry.shownMedia)
        } else if c.kindType == "fade", let target = fadeVideoTarget(c, model: model) {
            loadMediaFrame(for: target, into: fadeGeometry.thumbnail, shown: \.fadeGeometry.shownMedia)
        }
    }

    /// The kinds with a time and loops tab.
    static let timeLoopsKinds: Set<String> = ["audio", "video"]

    /// The playhead line follows the selected cue's progress (inside a loop, the loop's pass: the
    /// engine sends where in the file the cue is).
    func updateTimeLoopsProgress() {
        guard let cue, Self.timeLoopsKinds.contains(cue.kindType) else { return }
        // Playing, paused or previewing: where it is; loaded: where it stands.
        timeLoops.showProgress(
            position: store.shownProgress(cue.id)?.position, loadedAt: store.loadedAt[cue.id]?.position)
    }

    /// A click in the timeline: the cue (Audio or Video) plays on (or is loaded, or its pre-wait ends) from
    /// `position` seconds into its file; the engine keeps it inside the trims. A broken cue gets
    /// only the line: nothing would load or sound. A refusal goes to the show log, as a transport
    /// key's does.
    func seek(_ id: ModelID, to position: Double) {
        // A still has no timeline to click in: the panel sends nothing for it.
        guard !isLocked, position.isFinite, position >= 0,
            let kind = store.model?.cue(id)?.kindType, Self.timeLoopsKinds.contains(kind)
        else { return }
        let problems = store.problems[id] ?? []
        let run = store.cueStates[id]
        // Marked broken, but by nothing that keeps it from playing.
        let plays = !problems.isEmpty && problems.allSatisfy(\.letsPlay) && run?.reason == nil
        guard plays || (run?.state ?? (problems.isEmpty ? .idle : .broken)) != .broken else { return }
        if store.refuses(store.controlRefusal) { return }
        let answer = store.press(.seek(cue: id, position: position))
        Task { [store] in
            if case .failure(let e)? = await answer.value {
                if store.isRemote { return store.tellRefusal(e) }
                _ = store.receive(.log(.warn, String(format: loc("error.transportFailed"), EngineSession.describe(e))))
            }
        }
    }

    /// Sends `change` made to the cue as the model has it plus any edit not yet answered
    /// (`cueForEdit`), then shows that at once, so the next edit and the waveform build on it.
    func sendTimeLoops(_ change: TimeLoopsPanel.Change) {
        // Every step of one drag of a fade's point shares a coalesce key: the drag is one undo step.
        // So does every step of one drag on the rate field.
        var coalesce: ((ModelID) -> String)?
        switch change {
        case .fadePoints(_, _, let g?): coalesce = { "fade_shape:\($0):\(Self.launchToken):\(g)" }
        case .rate(_, let g?): coalesce = { "rate:\($0):\(Self.launchToken):\(g)" }
        default: break
        }
        sendKind({ TimeLoopsPanel.apply(change, to: $0) }, key: "timeLoops", coalesce: coalesce)
        if let cue = cueForEdit, Self.timeLoopsKinds.contains(cue.kindType) { renderTimeLoops(cue) }
    }
}
