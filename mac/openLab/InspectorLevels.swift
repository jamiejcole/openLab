// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The Levels tab of an Audio cue (AUD-06, AUD-08), of a Video cue whose movie has sound (VID-06: the
/// same tab on the same code) and the Fade tab of a Fade cue (CT-10, AUD-09).
/// Levels, routing, curve and stop flag are edited by sending only the kind fields the edit changed
/// (core's `CueProperty::KindFields`); the engine merges them into the kind it has; the Fade's duration has its own `duration` property. Dragging a
/// fader or a matrix cell sends every move with one `coalesce` key, so the whole drag is one undo step.
extension InspectorViewController {
    /// How many file channels the matrix shows for a cue whose file's channel count is not known (no
    /// file, missing, damaged, not probed yet): stereo, or more when the routing mentions more.
    static let defaultInputs = 2

    /// The matrix rows of an Audio cue: one per channel of its file as the engine probed it (AUD-06;
    /// for a Video cue, of the audio track it plays), else the unknown-file rows above.
    static func inputRows(of cue: Cue, durations: [ModelID: CueMediaDuration]) -> Int {
        // A Mic cue's rows are the input channels it takes (QLab 5 manual p. 187).
        if cue.kindType == "mic" {
            return min(max(Int(cue.raw["kind"]?["channels"]?.doubleValue ?? 1), 1), LevelSet.maxInputs)
        }
        if let n = durations[cue.id]?.fileChannels { return n }
        return max(defaultInputs, LevelSet(kind: cue.raw["kind"] ?? .null)?.inputExtent ?? 0)
    }

    /// Separates this launch's gesture keys from another client's or an earlier launch's: the engine
    /// joins consecutive edits with the same key into one undo step (#280).
    static let launchToken = UUID().uuidString

    /// The levels of the workspace's Audio cue template, which Set Default Levels gives an Audio cue; nil for
    /// any other cue, with no template stored, and on the template page itself (its own default is the built-in).
    func audioTemplateLevels() -> LevelSet? {
        guard templateKind == nil, cue?.kindType == "audio", let model = store.model,
            let template = CueTemplates.stored("audio", in: model)
        else { return nil }
        return template["kind"].flatMap { LevelSet(kind: $0) }
    }

    func buildLevelsTabs() {
        audioLevels.onEdit = { [weak self] set, gesture in self?.sendLevels(set, gesture: gesture) }
        audioLevels.onEditPatch = { [weak self] in self?.editPatchClicked() }
        audioLevels.templateLevels = { [weak self] in self?.audioTemplateLevels() }
        trimLevels.onEdit = { [weak self] set, gesture in self?.sendLevels(set, gesture: gesture) }
        trimLevels.onEditPatch = { [weak self] in self?.editPatchClicked() }
        trimLevels.onGestureEnd = { [weak self] in self?.render() }
        trimLevels.onHold = { [weak self] in self?.gestureHold($0) }
        trimLevels.onInvalid = { [weak self] message in self?.showRefusal(message) }
        fadeLevels.onEdit = { [weak self] set, gesture in self?.sendLevels(set, gesture: gesture) }
        audioLevels.onGestureEnd = { [weak self] in self?.render() }
        audioLevels.onHold = { [weak self] in self?.gestureHold($0) }
        fadeLevels.onHold = { [weak self] in self?.gestureHold($0) }
        fadeLevels.onGestureEnd = { [weak self] in self?.render() }
        fadeLevels.onSetFromTarget = { [weak self] in self?.setFadeLevelsFromTarget() }
        fadeSettings.onChange = { [weak self] change in self?.sendFade(change) }
        fadeSettings.onInvalid = { [weak self] message in self?.showRefusal(message) }
        fadeSettings.onGestureEnd = { [weak self] in self?.render() }
        fadeSettings.onHold = { [weak self] in self?.gestureHold($0) }

        // Under a Fade's level buttons, at the foot of the column: whether the target stops when the
        // fade is done, then how the levels are read and Preview.
        for (button, id) in [(fadePreviewButton, "fade-preview"), (fadeCurvePreviewButton, "fade-curve-preview")] {
            button.setAX(id)
            button.controlSize = .small
            button.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            button.target = self
            button.action = #selector(previewClicked)
        }
        // The same switch at the foot of the Curve tab's column, under the stop flag (as QLab 5 has it).
        fadeSettings.side.addArrangedSubview(fadeCurvePreviewButton)
        fadeCurvePreviewButton.widthAnchor.constraint(equalTo: fadeSettings.side.widthAnchor).isActive = true
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        let foot = NSStackView(views: [fadeSettings.modePopup, fadePreviewButton])
        foot.spacing = 6
        foot.distribution = .fillEqually
        // The room between the level's rows and the foot is the spacer's alone, so the column fits the least inspector.
        fadeLevels.side.setCustomSpacing(0, after: fadeLevels.activeCheck)
        fadeLevels.side.addArrangedSubview(spacer)
        fadeLevels.side.addArrangedSubview(fadeSettings.levelsStopCheck)
        fadeLevels.side.addArrangedSubview(foot)
        foot.widthAnchor.constraint(equalTo: fadeLevels.side.widthAnchor).isActive = true
        fadeLevels.side.heightAnchor.constraint(equalTo: fadeLevels.view.heightAnchor).isActive = true

        let levels = NSTabViewItem(identifier: "levels")
        levels.label = loc("inspector.tab.levels")
        levels.view = Self.padded(audioLevels.view)
        levelsItem = levels
        // After Levels, as in QLab (manual p. 183).
        let trim = NSTabViewItem(identifier: "trim")
        trim.label = loc("inspector.tab.trim")
        trim.view = Self.padded(trimLevels.view)
        trimItem = trim

        // The curve comes before the levels, as in QLab (Basics, Triggers, Curve, Levels).
        let curve = NSTabViewItem(identifier: "curve")
        curve.label = loc("inspector.tab.curve")
        curve.view = Self.padded(fadeSettings.view)
        curveItem = curve
        let fadeLevelsTab = NSTabViewItem(identifier: "fadeLevels")
        fadeLevelsTab.label = loc("inspector.tab.levels")
        fadeLevelsTab.view = Self.padded(fadeLevels.view)
        fadeLevelsItem = fadeLevelsTab
    }

    static func padded(_ content: NSView) -> NSView {
        let box = NSView()
        content.translatesAutoresizingMaskIntoConstraints = false
        box.addSubview(content)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: box.topAnchor, constant: 8),
            content.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: 12),
            content.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -12),
            content.bottomAnchor.constraint(equalTo: box.bottomAnchor, constant: -8),
        ])
        return box
    }

    /// Fills the Levels tab of an Audio cue or a Video cue with sound, and the Curve and Levels tabs
    /// of a Fade cue.
    func renderLevels(_ cue: Cue, model: WorkspaceModel) {
        followVolumeLimits()
        let kind = cue.raw["kind"] ?? .null
        let audio = cue.sounds(store.mediaDurations[cue.id])
        let fade = cue.kindType == "fade"
        let set = LevelSet(kind: kind)
        syncTabBar()
        audioLevels.meter.bank = store.meters
        audioLevels.meter.source = audio ? .cue(cue.id) : nil
        audioLevels.matrix.outputNames = Self.outputNames(of: cue, model: model, find: store.cueByID)
        audioLevels.hasPatch = Self.sharedPatch(of: [cue], model: model) != nil
        if audio, let set {
            audioLevels.show(
                set, inputs: Self.inputRows(of: cue, durations: store.mediaDurations),
                outputs: Self.shownOutputs(of: cue, set, model: model))
        }
        // The Trim tab: the main trim and one per cue output of the patch, with the cue's meters.
        trimLevels.meter.bank = store.meters
        trimLevels.meter.source = audio ? .cue(cue.id) : nil
        trimLevels.matrix.outputNames = audioLevels.matrix.outputNames
        trimLevels.hasPatch = audioLevels.hasPatch
        if audio, let set, let trim = LevelSet(trim: kind) {
            trimLevels.show(trim, inputs: 0, outputs: Self.shownOutputs(of: cue, set, model: model))
        }
        if fade {
            // Aimed at a patch, the top row's boxes are device outputs, drawn with their numbers.
            fadeLevels.matrix.outputNames =
                PatchTarget.isPatch(cue) ? [] : Self.outputNames(of: cue, model: model, find: store.cueByID)
            fadeSettings.show(kind: kind)
            showFadeLevels(kind: kind, model: model)
            renderFadeRate(cue, model: model)
        }
    }

    /// The cue outputs the Levels tab of an Audio cue (or a Video cue) shows: as many as its patch has
    /// now (QLab 5 manual p. 189), a level the cue has not set being silent, as the engine plays it;
    /// the cue's own when its patch is gone or it has none.
    static func shownOutputs(of cue: Cue, _ set: LevelSet, model: WorkspaceModel) -> Int {
        let id = cue.raw["kind"]?["patch"]?.stringValue
        guard let outputs = model.patches.first(where: { $0.id.raw == id })?.raw["outputs"]?.arrayValue else {
            return set.outputs.count
        }
        return outputs.count
    }

    /// The patch every one of `cues` plays through, when it is one patch the workspace has.
    static func sharedPatch(of cues: [Cue], model: WorkspaceModel) -> ModelID? {
        let ids = Set(cues.map { $0.raw["kind"]?["patch"]?.stringValue })
        guard ids.count == 1, let raw = ids.first ?? nil else { return nil }
        return model.patches.first { $0.id.raw == raw }?.id
    }

    /// The names of the cue outputs of the patch an Audio or Video cue plays through, or a Fade's target's.
    /// `find`: how the target is found (nil: searched for in the show).
    static func outputNames(of cue: Cue, model: WorkspaceModel, find: ((ModelID) -> Cue?)? = nil) -> [String] {
        let find = find ?? { model.cue($0) }
        let audio =
            cue.kindType == "fade" ? cue.raw["kind"]?["target"]?.stringValue.flatMap { find(ModelID($0)) } : cue
        guard let id = audio?.raw["kind"]?["patch"]?.stringValue,
            let outputs = model.patches.first(where: { $0.id.raw == id })?.raw["outputs"]?.arrayValue
        else { return [] }
        return outputs.map { $0["name"]?.stringValue ?? "" }
    }

    /// The panels draw and read levels in the workspace's limits, which a settings edit can change
    /// under a shown cue. A Fade aimed at a Group or a cue list holds changes in dB,
    /// which the maximum does not limit.
    func followVolumeLimits() {
        let limits = store.volumeLimits
        audioLevels.limits = limits
        trimLevels.limits = limits

        let target = cue?.raw["kind"]?["target"]?.stringValue.flatMap { store.targetByID(ModelID($0)) }
        let holdsChanges = target.map { $0.kindType == "group" || ListAsCue.isList($0) } ?? false
        fadeLevels.limits =
            holdsChanges ? VolumeLimits(max: LevelText.maxDb, min: limits.min) : limits
    }

    private func showFadeLevels(kind: JSONValue, model: WorkspaceModel, onlyIfRowsChange: Bool = false) {
        if kind["target_type"]?.stringValue == "patch" {
            return showPatchFadeLevels(kind: kind, model: model, onlyIfRowsChange: onlyIfRowsChange)
        }
        // An input level not yet turned on starts at 0 dB, where a cue's input is unless it says otherwise.
        fadeLevels.startLevel = { slot in
            if case .input = slot { return 0 }
            return LevelText.silence
        }
        let set = LevelSet(kind: kind)
        let target = kind["target"]?.stringValue.flatMap { store.targetByID(ModelID($0)) }
        let extent =
            target.map { Self.levelExtent(of: $0, durations: store.mediaDurations, model: model) }
            ?? (inputs: 0, outputs: 0)
        let sound = target.flatMap { Self.levels(of: $0, durations: store.mediaDurations) } != nil
        fadeLevels.canSetFromTarget = sound
        fadeLevels.canGang = true
        // A cue with sound has input levels to fade; with no target yet the boxes are there to set
        // beforehand. A Group's Fade moves none.
        fadeLevels.matrix.showsInputs = target == nil || sound
        if let set {
            // With no target: the main level, outputs 1 and 2 and every input a cue can have.
            let rows =
                target == nil
                ? LevelSet.maxInputs : max(set.inputExtent, extent.inputs, extent.inputs == 0 ? Self.defaultInputs : 0)
            let outputs = max(set.outputExtent, extent.outputs, target == nil ? Self.defaultInputs : 0)
            if onlyIfRowsChange && rows == fadeLevels.matrix.inputs { return }
            fadeLevels.show(set, inputs: rows, outputs: outputs)
        } else {
            fadeLevels.show(nil, inputs: 0, outputs: 0)
        }
    }

    /// A Fade aimed at a patch: a row per cue output of its patch and a column per device output the
    /// patch reaches (cue output n plays on device output n until routed otherwise) or its routing or
    /// the Fade names. Nothing to take from a target.
    private func showPatchFadeLevels(kind: JSONValue, model: WorkspaceModel, onlyIfRowsChange: Bool) {
        guard let set = LevelSet(patchFade: kind) else { return fadeLevels.show(nil, inputs: 0, outputs: 0) }
        let id = kind["target_patch"]?.stringValue
        let patch = model.patches.first { $0.id.raw == id }?.raw
        fadeLevels.startLevel = { [weak self] slot in
            guard let self, let patch = self.store.model?.patches.first(where: { $0.id.raw == id }) else {
                return LevelText.silence
            }
            return PatchLive.level(of: PatchLive.overlay(patch.raw, self.store.livePatchLevels[patch.id] ?? []), slot)
        }
        let routing = patch.map { PatchRouting(patch: $0, mapping: nil) }
        // A patch's routing has no input levels.
        fadeLevels.matrix.showsInputs = false
        let cueOutputs = patch?["outputs"]?.arrayValue?.count ?? 0
        let rows = max(set.inputExtent, cueOutputs)
        if onlyIfRowsChange && rows == fadeLevels.matrix.inputs { return }
        fadeLevels.canSetFromTarget = false
        fadeLevels.canGang = false
        let columns = max(set.outputExtent, cueOutputs, routing?.namedDeviceOutputs ?? 0)
        fadeLevels.show(set, inputs: rows, outputs: min(columns, PatchRouting.maxDeviceOutputs))
    }

    /// A probe answered (or the file changed) while the cue is shown: the matrix rows follow the
    /// file's channel count. Nothing else of the tab is touched, so an edit in progress is kept.
    func refreshMatrixRows(_ cue: Cue) {
        let kind = cue.raw["kind"] ?? .null
        if cue.sounds(store.mediaDurations[cue.id]), let set = LevelSet(kind: kind) {
            let rows = Self.inputRows(of: cue, durations: store.mediaDurations)
            if rows != audioLevels.matrix.inputs, let model = store.model {
                audioLevels.show(set, inputs: rows, outputs: Self.shownOutputs(of: cue, set, model: model))
            }
        } else if cue.kindType == "fade", let model = store.model {
            showFadeLevels(kind: kind, model: model, onlyIfRowsChange: true)
        }
    }

    /// The file channels and cue outputs a cue with sound has (an Audio cue, a Video cue whose movie
    /// has sound; its outputs as its Levels tab shows them), or the most any such cue inside a Group has.
    static func levelExtent(
        of cue: Cue, durations: [ModelID: CueMediaDuration], model: WorkspaceModel
    ) -> (inputs: Int, outputs: Int) {
        var inputs = 0
        var outputs = 0
        func visit(_ c: Cue) {
            if c.sounds(durations[c.id]), let s = LevelSet(kind: c.raw["kind"] ?? .null) {
                inputs = max(inputs, inputRows(of: c, durations: durations))
                outputs = max(outputs, shownOutputs(of: c, s, model: model))
            }
            c.children.forEach(visit)
        }
        visit(cue)
        return (inputs, outputs)
    }

    /// The levels of a cue with sound (an Audio cue, a Video cue whose movie has sound); nil for any
    /// other cue.
    static func levels(of cue: Cue, durations: [ModelID: CueMediaDuration]) -> LevelSet? {
        cue.sounds(durations[cue.id]) ? LevelSet(kind: cue.raw["kind"] ?? .null) : nil
    }

    // MARK: Sending

    func sendKind(
        _ build: (JSONValue) -> JSONValue, key: String, coalesce: ((ModelID) -> String)? = nil
    ) {
        guard !isLocked, let cue = cueForKindEdit, let kind = cue.raw["kind"] else { return }
        let new = build(kind)
        guard new != kind else { return }
        // Only the fields this edit changed go out, so a change another client made to the others
        // (a stop flag set elsewhere, say) before the engine answers is not written back (#457).
        var changed: [String: JSONValue] = [:]
        for (field, value) in new.objectValue ?? [:] where kind[field] != value { changed[field] = value }
        messageLabel.stringValue = ""
        send(.setProperty(cue.id, .kindFields(changed)), cue: cue.id, key: key, revert: [], coalesce: coalesce?(cue.id))
    }

    func sendLevels(_ set: LevelSet, gesture: Int?) {
        // Several cues show no Trim tab: their trims are set one cue at a time.
        if isBatch { return set.isTrim ? () : sendBatchLevels(set, gesture: gesture) }
        let onPatch = cueForKindEdit.map(PatchTarget.isPatch) ?? false
        sendKind(
            { onPatch ? set.patchJSON(into: $0) : set.json(into: $0) }, key: "levels",
            coalesce: gesture.map { g in { "levels:\($0):\(Self.launchToken):\(g)" } })
    }

    func sendFade(_ change: FadeSettingsPanel.Change) {
        // The duration has its own property: the rest of the kind is not resent.
        if case .duration(let seconds) = change {
            guard !isLocked, let cue = cueForEdit else { return }
            messageLabel.stringValue = ""
            send(.setProperty(cue.id, .duration(seconds)), cue: cue.id, key: "duration", revert: [.duration])
            return
        }
        // Every step of one drag of a curve's point shares a coalesce key: the drag is one undo step.
        var gesture: Int?
        if case .curve(_, let g) = change { gesture = g }
        sendKind(
            { kind in
                var kind = kind
                switch change {
                case .duration: break  // sent above
                case .curve(let curve, _): kind.set("curve", curve)
                case .stopTarget(let stop): kind.set("stop_target_when_done", .bool(stop))
                case .mode(let mode): kind.set("mode", .string(mode))
                case .rate(let on, let to):
                    var rate = kind["rate"] ?? .object(["on": .bool(false), "to": .double(1)])
                    if let on { rate.set("on", .bool(on)) }
                    if let to { rate.set("to", .double(PlaybackRate.held(to))) }
                    kind.set("rate", rate)
                }
                return kind
            }, key: "fade", coalesce: gesture.map { g in { "curve:\($0):\(Self.launchToken):\(g)" } })
    }

    /// Whether Tools > Take Levels from Target applies: a Fade of a cue whose levels it can read, outside
    /// Show Mode's lock.
    var canSetFadeLevelsFromTarget: Bool {
        guard !isLocked, let cue, cue.kindType == "fade", cue.raw["kind"]?["target_type"]?.stringValue != "patch"
        else { return false }
        return fadeLevels.canSetFromTarget
    }

    /// "Set Levels from Target" (QLab, manual p. 200): the Fade moves every level of its Audio target
    /// (or Video target with sound) to the level the target has now, so the fade starts from where
    /// the target is.
    func setFadeLevelsFromTarget() {
        guard let cue = cue, let model = store.model,
            let id = cue.raw["kind"]?["target"]?.stringValue, let target = model.cue(ModelID(id)),
            let source = Self.levels(of: target, durations: store.mediaDurations), var set = fadeLevels.levels
        else { return }
        set.master = source.master
        set.outputs = source.outputs.map { LevelSet.Output(db: $0.db) }
        set.crosspoints = source.crosspoints.filter { $0.value.db > LevelText.silence }
            .mapValues { LevelSet.Cross(db: $0.db) }
        // Every input of the target, each at the level it has (at most 0 dB, as a Fade's input box).
        set.fadeInputs = []
        for i in 0..<min(Self.inputRows(of: target, durations: store.mediaDurations), LevelSet.maxInputs) {
            set.set(.input(i), db: source.db(.input(i)) ?? 0, limits: fadeLevels.limits)
        }
        fadeLevels.replace(with: set)
    }
}
