// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// Transport commands from menu items and keys: each workspace's transport keys, GO, the
/// selected-cue actions, Panic, Reset All, Find Missing Files and the show log they report failures to.
extension AppController {
    // MARK: Transport commands (menu items and keys)

    /// The transport keys of `store`'s workspace. A show file whose hotkeys conflict or are
    /// unusable is logged to that store once per change (never a crash).
    func keys(for store: WorkspaceStore) -> TransportKeys {
        let settings = store.model?.settings
        let hotkeys = settings?["hotkeys"]
        let id = ObjectIdentifier(store)
        let cueChords = Set(store.cueHotkeys.map(\.chord))
        let menu = menuChords()
        let cached = keyCache[id]
        // Only the key map moves keys: another setting or a cue hotkey changing re-reads and re-warns nothing
        // about the map (a cue hotkey moving is told through `shadowed` below).
        let same = cached?.hotkeys == hotkeys
        let keys = same ? (cached?.keys ?? TransportKeys(settings: settings)) : TransportKeys(settings: settings)
        // Keys from the show's settings win over cue hotkeys (a cue hotkey on one does not fire), V and S included.
        // A menu command's key (Cmd-J, Shift-Cmd-Down, ...) is taken before a cue hotkey is looked
        // at (`fireCueHotkeys`), so a cue on one never fires either: warn for it the same way.
        let transportShadowed = cueChords.intersection(keys.bound.values)
        let menuShadowed = cueChords.intersection(menu).subtracting(transportShadowed)
        let shadowed = transportShadowed.union(menuShadowed)
        // A key-map chord a menu command also owns still binds (the key monitor takes it first, as
        // QLab does): the menu command has lost its key in this workspace, and the operator is told.
        let lost = keys.bound.filter { menu.contains($0.value) }
        if let cached, same, cached.shadowed == shadowed, cached.lost == lost { return cached.keys }
        keyCache[id] = (hotkeys, shadowed, lost, keys)
        if !same {
            for warning in keys.warnings { _ = store.receive(.log(.warn, warning)) }
        }
        for chord in shadowed.subtracting(cached?.shadowed ?? []) {
            let key = transportShadowed.contains(chord) ? "hotkeys.warn.shadowed" : "hotkeys.warn.menuShadowed"
            _ = store.receive(.log(.warn, String(format: loc(key), chord.display)))
        }
        if cached?.lost != lost {
            func text(_ entry: (key: WorkspaceKey, value: KeyChord)) -> String {
                String(format: loc("hotkeys.warn.menuLost"), loc(entry.key.titleKey), entry.value.display)
            }
            store.setAppNotices(lost.sorted { $0.key.rawValue < $1.key.rawValue }.map(text))
            for entry in lost where cached?.lost[entry.key] != entry.value {
                _ = store.receive(.log(.warn, text(entry)))
            }
        }
        return keys
    }

    /// The key window's keys (the defaults when no workspace window is key).
    var frontKeys: TransportKeys {
        frontController.map { keys(for: $0.store) } ?? TransportKeys(settings: nil)
    }

    /// Select Next / Select Previous: the selection of the front window's cue list moves by `delta`
    /// rows (one cue selected, the playhead follows).
    func selectAdjacentCue(by delta: Int) {
        frontController?.keyList.selectAdjacent(by: delta)
    }

    /// View > Playhead Next / Previous: the front list's playhead moves by `delta` rows.
    func movePlayheadAdjacent(by delta: Int) {
        frontController?.keyList.movePlayhead(by: delta)
    }

    /// View > Move Playhead to Next / Previous Sequence, of the front list.
    func movePlayheadBySequence(_ delta: Int) {
        frontController?.keyList.movePlayheadBySequence(delta)
    }

    /// View > Select Next / Previous Inspector Tab (the inspector must be showing).
    func selectAdjacentInspectorTab(by delta: Int) {
        guard let front = frontController, front.isVisible(.inspector) else { return }
        if front.inspector.shownCueList != nil {
            front.inspector.cueListView.chooseAdjacent(by: delta)
        } else if delta > 0 {
            front.inspector.tabView.selectNextTabViewItem(nil)
        } else {
            front.inspector.tabView.selectPreviousTabViewItem(nil)
        }
    }

    /// View > Inspector / Toolbar / GO Area / Sidebar: the footer toggle buttons' action.
    func toggleLayout(_ area: LayoutArea) {
        guard let front = frontController else { return }
        front.setVisible(area, !front.isVisible(area))
    }

    /// Whether the menu item for `command` may fire now. Disabled items also let their key through
    /// to the text field being edited (see `KeyMap` for the precedence rule).
    func canPerform(_ command: TransportCommand) -> Bool {
        if command == .panic { return true }
        guard frontController != nil else { return false }
        if let chord = frontKeys.chord(for: command), chord.typesCharacters, isTextEditing() { return false }
        return true
    }

    /// Runs `command` on `target`, else the key window's workspace (Panic: every workspace), sent in the order
    /// pressed (`PressLine`) and for what the operator saw at the press: the list, its selection and the cues'
    /// states as of now. A held key is ignored after its first press: a repeating GO would fire cue after cue.
    /// The task ends with the answers. `audition`: whether GO and Preview audition (PB-09; nil: as the GO
    /// button shows now). It changes nothing else: a cart tile's start and a cue hotkey play in the show.
    @discardableResult
    func perform(
        _ command: TransportCommand, isRepeat: Bool = false, on target: WorkspaceWindowController? = nil,
        cues: [ModelID]? = nil, list shown: CueListViewController? = nil, audition: Bool? = nil
    ) -> Task<Void, Never> {
        guard !isRepeat else { return Task {} }
        if command == .panic {
            let answer = panicNow(and: target?.store ?? remoteInFront)
            return Task { _ = await answer.value }
        }
        guard let wc = target ?? frontController else { return Task {} }
        let store = wc.store
        // The list the keys or the menu were used in: a list window's own when that one is key.
        let cueList = shown ?? wc.keyList
        let selected = cues ?? cueList.selectedIDs()
        let audition = command.isAudition || (audition ?? store.alwaysAudition)
        switch command {
        case .go, .auditionGo: return go(store, list: cueList, audition: audition)
        case .pauseAll: return runAll([.pauseAll], on: store)
        case .resumeAll: return runAll([.resumeAll], on: store)
        // QLab's sidebar reset: no confirmation, as for the other workspace transport buttons.
        case .resetAll: return runAll([.resetAll], on: store)
        case .stopAll: return runAll([.stopAll], on: store)  // atomic in the engine: every cue and preview
        case .panic: return Task {}
        case .loadSelected: return runAll(selected.last.map { [.load(cue: $0, at: 0)] } ?? [], on: store)
        case .startSelected: return runAll(selected.map { .start(cue: $0) }, on: store)
        case .stopSelected:
            return runAll(selected.map { .hardStop(cue: $0) }, alongside: previewStops(of: selected, in: wc), on: store)
        case .resetSelected: return runAll(selected.map { .reset(cue: $0) }, on: store)
        // A second press on cues still fading from the first stops them at once: the engine
        // decides that per cue (QLab: S twice is a hard stop of the selection).
        // A group's panic already fades its whole subtree, so a selected descendant of a selected
        // cue is left out: its own panic_cue would read as a second press and hard-cut it.
        case .panicSelected:
            let roots = CueEditor.topLevel(selected.compactMap { cueList.node($0) })
            return runAll(roots.map { .panicCue(cue: $0.id) }, alongside: previewStops(of: selected, in: wc), on: store)
        case .previewSelected, .auditionPreview:
            // QLab starts a preview of every selected audio cue and group; a press on one already being
            // previewed does nothing (checks V1, V3), so it is left out rather than sent for the engine to
            // refuse. A Network cue's preview sends its message once (the inspector's Send) and holds no
            // state, so it is never in `previewing` and goes out on every press.
            let nodes = selected.compactMap { cueList.node($0) }
            let previewable = nodes.filter { node in
                switch node.cue.kindType {
                // A Fade's preview runs the Fade on its target now, the playhead left where it is.
                case "network", "fade": return true
                case "audio", "video", "group":
                    return !store.isPreviewing(node.id)
                        && !coveredByGroupPreview(
                            node, nodes, previewing: store.previewing.subtracting(store.previewsFading))
                default: return false
                }
            }
            return runAll(
                previewable.map {
                    $0.cue.kindType == "fade"
                        ? .start(cue: $0.id, audition: audition) : .preview(cue: $0.id, audition: audition)
                }, on: store)
        case .pauseResumeSelected:
            let actions: [TransportAction] = selected.compactMap { id in
                switch store.cueStates[id]?.state {
                // A cue that broke while paused (a playlist child held under Pause) reads `broken`;
                // the wire does not say it is also paused. Resume on a broken cue that is not paused
                // is a no-op in the engine, so offering it is safe and the only way to release the hold.
                case .paused?, .broken?: return .resume(cue: id)
                case .running?, .fading?, .preWaiting?, .postWaiting?: return .pause(cue: id)
                default: return nil
                }
            }
            return runAll(actions, on: store)
        }
    }

    /// A selected audio cue or group inside a selected, armed group is already started by that group's
    /// preview, so a press names only the group (the engine would warn "already being previewed"). A
    /// child under a disarmed group is not covered: the group's preview leaves it out.
    private func coveredByGroupPreview(_ node: CueNode, _ selected: [CueNode], previewing: Set<ModelID>) -> Bool {
        let ids = Set(selected.map(\.id))
        var disarmedBelow = node.cue.raw["armed"] == .bool(false)
        var up = node.parent
        while let ancestor = up {
            let armed = ancestor.cue.raw["armed"] != .bool(false)
            // An ancestor already previewing is not sent by this press, so it starts nothing.
            if ids.contains(ancestor.id), armed, !disarmedBelow, !previewing.contains(ancestor.id) { return true }
            disarmedBelow = disarmedBelow || !armed
            up = ancestor.parent
        }
        return false
    }

    /// A preview is a playing cue to the operator, so Stop and Panic on the selection end it too (QLab
    /// treats a previewed cue as an ordinary playing one). One stop per selected previewing cue: a
    /// group's stop ends only the previews it started, not a child previewed on its own. They go
    /// apart from the cue's own stop or panic, which a batch could not hold (it cannot name a cue
    /// twice), but in the same send, so nothing lands between them.
    private func previewStops(of selected: [ModelID], in wc: WorkspaceWindowController) -> [TransportAction] {
        selected.filter { wc.store.previewing.contains($0) }.map { .stopPreview(cue: $0) }
    }

    /// The selected cues act together: one `batch`, which the engine carries out at one scheduling
    /// time, so cues started together start on the same sample (NFR-21). A selection past the
    /// engine's batch limit goes as several batches, all out before any result is awaited. A
    /// repeated action is dropped (the engine refuses a batch naming a cue twice). Each failure is
    /// logged; one beep.
    /// `alongside` actions go as messages of their own, ahead of the batches but in the same send.
    private func runAll(
        _ actions: [TransportAction], alongside separate: [TransportAction] = [], on store: WorkspaceStore
    ) -> Task<Void, Never> {
        var seen = Set<TransportAction>()
        let actions = actions.filter { seen.insert($0).inserted }
        let separate = separate.filter { seen.insert($0).inserted }
        let batches: [TransportAction] =
            actions.count > 1
            ? stride(from: 0, to: actions.count, by: TransportAction.maxBatch).map {
                .batch(actions: Array(actions[$0..<min($0 + TransportAction.maxBatch, actions.count)]))
            } : actions
        let messages = separate + batches
        guard !messages.isEmpty else { return Task {} }
        // What another computer's show does not allow now is not sent, so it cannot happen later.
        if store.refuses(store.controlRefusal) {
            beep()
            return Task {}
        }
        let answers = store.press(messages)
        return Task {
            let failures = (await answers.value ?? []).compactMap { r -> EngineError? in
                if case .failure(let e) = r { return e } else { return nil }
            }
            guard let first = failures.first else { return }
            // A second press for one cue is no fault, and nobody in the house needs to hear of it.
            var isSecond = false
            if case .engine(.alreadyStarted, _) = first { isSecond = true }
            if !isSecond { beep() }
            if store.isRemote { return store.tellRefusal(first) }
            if case .engine(let code, _) = first, code == .alreadyStarted || code == .goOutdated {
                let text = RemoteText.reason(first) ?? first.detailText
                controllers[ObjectIdentifier(store)]?.quietNotice(text, error: !isSecond)
                return
            }
            for e in failures { log(e, on: store) }
        }
    }

    /// Says that something was not done, as nobody knew what it was for: a press of the operator's own before it
    /// is on its way.
    func tellNotKnown(_ store: WorkspaceStore) {
        beep()
        let text = loc("collab.notKnown")
        if store.isRemote { return store.refused.send(RemoteRefusal(text: text)) }
        controllers[ObjectIdentifier(store)]?.quietNotice(text, error: true)
    }

    /// Takes the guides off every route of `store` that shows them, and the test grids off every
    /// region (both cover a display), sent before this returns; the task ends with the answers. Nil when
    /// none shows.
    static func hideGuides(on store: WorkspaceStore) -> Task<Void, Never>? {
        let routes = store.videoOutputs.routes.filter(\.guides).map(\.route)
        let grids = store.videoOutputs.stages.filter { !$0.grids.isEmpty }
        var asks = grids.map { Request.setRegionGrids(stage: $0.stage, regions: $0.grids, show: false) }
        if !routes.isEmpty { asks.insert(.setRouteGuides(routes: routes, show: false), at: 0) }
        guard !asks.isEmpty else { return nil }
        let (answers, answered) = AsyncStream.makeStream(of: Void.self)
        for ask in asks {
            store.client.sendNow({ .request(id: $0, ask) }, completion: { _ in answered.yield() })
        }
        return Task { [count = asks.count] in
            var left = count
            for await _ in answers {
                left -= 1
                if left == 0 { return }
            }
        }
    }

    /// Esc: every workspace, by the engine's app-scope panic. The app's own black over the stages'
    /// displays goes at once, whether or not an engine answers: the operator is never locked out.
    ///
    /// `far`: another computer's show whose window the key or button was used in. The engine's own panic never
    /// reaches it, so it gets one of its own, in the same press; the shows here do not wait for its answer.
    func panicAll(and far: WorkspaceStore? = nil) async -> Result<OkBody, EngineError> {
        await panicNow(and: far).value
    }

    /// `panicAll`, everything sent before this returns: an alert opened from a task holds the main queue
    /// while it is up, and a panic queued there as a task would go out only once the alert is closed.
    @discardableResult
    func panicNow(and far: WorkspaceStore?) -> Task<Result<OkBody, EngineError>, Never> {
        backstop.dismiss()
        // A row's line still held is let go of with nothing told: the release would come after the panic.
        for window in windows.values { window.sidebar.endScrub() }
        if let far, far.isRemote { run(.panic, on: far) }
        let (answers, answer) = AsyncStream.makeStream(of: Result<OkBody, EngineError>.self)
        session.panicAll(now: isModalUp()) { [weak self] result in
            if case .failure(let e) = result, let self {
                beep()
                for (_, store) in session.orderedStores where !store.isRemote { log(e, on: store) }
            }
            answer.yield(result)
            answer.finish()
        }
        // Alignment guides cover their display like a stage does: Esc takes them off too (each
        // workspace's ticked routes, sent with the panic), so they never lock the operator out.
        let hides = session.orderedStores.filter { !$0.store.isRemote }.compactMap { Self.hideGuides(on: $0.store) }
        return Task {
            for hide in hides { await hide.value }
            for await result in answers { return result }
            return .failure(.disconnected)
        }
    }

    /// Sends one press's transport action, in the order pressed. A refused or undeliverable one (not
    /// connected, timeout, refusal) beeps and goes to the show log (over another computer's show: its strip):
    /// an operator pressing GO must never be left guessing. `text`: typing the engine must have taken first.
    /// The task gives nil when a stop called it off.
    @discardableResult
    func run(
        _ action: TransportAction, on store: WorkspaceStore, after text: (@MainActor () async -> Bool)? = nil
    ) -> Task<Result<OkBody, EngineError>?, Never> {
        // What another computer's show does not allow now is not sent, so it cannot happen later.
        if let code = store.controlRefusal {
            let refusal = EngineError.engine(code: code, message: "")
            report(refusal, on: store)
            return Task { .failure(refusal) }
        }
        let answers = store.press([action], after: text)
        return Task {
            let result = await answers.value?.first
            if case .failure(let e)? = result { report(e, on: store) }
            return result
        }
    }

    private func report(_ error: EngineError, on store: WorkspaceStore) {
        beep()
        if store.isRemote { return store.tellRefusal(error) }
        log(error, on: store)
    }

    func log(_ error: EngineError, on store: WorkspaceStore) {
        _ = store.receive(.log(.error, String(format: loc("error.transportFailed"), describe(error))))
    }

    /// Tools > Find Missing Files (WS-03): the tool's window for `store`, and on opening it, the
    /// folder to search. Not in Show Mode (SM-01), and not while no cue is missing its file.
    func findMissingFiles(on store: WorkspaceStore) async {
        guard let wc = controllers[ObjectIdentifier(store)] else { return }
        guard wc.canFindMissingFiles else { return beep() }
        let tool = wc.missingFiles
        tool.pickFolder = { [weak self] in self?.pickFolderURL() }
        let opening = tool.window?.isVisible != true
        tool.showWindow(nil)
        if opening { await tool.chooseFolderAndSearch() }
    }

    /// GO from the window `shown` is in (nil: from the key window): on the list GO is on
    /// (`WorkspaceWindowController.goTarget`), which the GO area names when it is not the one shown. `target`:
    /// that list, where the caller knows it. `audition`: on the audition outputs (nil: while always audition is
    /// on, as the GO button shows). The task ends with the answer.
    @discardableResult
    func go(
        _ store: WorkspaceStore, list shown: CueListViewController? = nil, target: ModelID? = nil,
        audition: Bool? = nil
    ) -> Task<Void, Never> {
        let audition = audition ?? store.alwaysAudition
        guard let wc = controllers[ObjectIdentifier(store)] else { return Task {} }
        let cueList = shown ?? wc.keyList
        guard cueList.listID != nil else { return Task {} }
        // A cart has no playhead: its GO (the Preview button, Space) starts the selected tiles, and moves
        // nothing (QLab 5, manual p. 136).
        if cueList.showsCart {
            return runAll(cueList.selectedIDs().map { .start(cue: $0, audition: audition) }, on: store)
        }
        guard let list = target ?? wc.goTarget(from: cueList) else { return Task {} }
        guard let action = store.go(on: list, audition: audition) else {
            tellNotKnown(store)
            return Task {}
        }
        return runAll([action], on: store)
    }
}
