// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// How a picture is drawn over the cues below it on its stage: core's `BlendMode`, in menu order, each group of
/// modes that do the same sort of thing apart from the next.
enum BlendModes {
    static let groups: [[String]] = [
        ["normal"],
        ["darken", "multiply", "color_burn", "linear_burn"],
        ["lighten", "screen", "color_dodge", "add"],
        ["overlay", "soft_light", "hard_light", "vivid_light", "linear_light", "pin_light", "hard_mix"],
        ["difference", "exclusion", "subtract", "divide"],
        ["hue", "saturation", "color", "luminosity"],
    ]
    static func title(_ mode: String) -> String { loc("blend.\(mode)") }
}

/// The Video FX tab of a Video or Text cue and of a Fade (VID-10), built as the Audio FX tab is: a column at the
/// left, then the list of effects, and the chosen effect's controls beside it (a picture's few settings need no
/// window of their own). A cue's column has its blend mode and the menu that adds an effect; a Fade's has the
/// button that takes the target's values and at its foot what the inspector puts there (the stop flag, how the
/// values are read, Preview).
@MainActor
final class VideoFxPanel: NSObject {
    let isFade: Bool
    let view = NSStackView()
    let side = NSStackView()
    let blendPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    let add = EffectAddMenu(.picture, id: "video-effect-add")
    let help = NSTextField(wrappingLabelWithString: loc("effect.help.picture"))
    let takeButton = NSButton(title: loc("fade.effects.take"), target: nil, action: nil)
    let list = EffectListView(chooses: true)
    let controls: EffectControlsView
    var onBlend: ((String) -> Void)?
    var onTake: (() -> Void)?
    private var canTake = false
    /// The effect chosen on each cue shown, with its place, which another takes when it goes.
    private var chosen: [ModelID: (id: String, place: Int)] = [:]
    /// The cue whose effects are held here: the last one the tab showed, also once the tab is gone.
    private(set) var cue: ModelID?
    private var effects: [FadeEffect] = []
    /// The drag of a control under way, whose edits are one undo step.
    var gesture: String?

    var isLocked = false {
        didSet {
            list.isLocked = isLocked
            add.isLocked = isLocked
            controls.isLocked = isLocked
            applyLock()
        }
    }

    /// The effect whose controls are shown, as it is now.
    var current: FadeEffect? { cue.flatMap { chosen[$0] }.flatMap { at in effects.first { $0.entry.id == at.id } } }

    init(isFade: Bool) {
        self.isFade = isFade
        controls = EffectControlsView(inFade: isFade)
        super.init()
        list.setAX("video-effect-list", label: loc("inspector.tab.videoFx"))
        list.canReorder = !isFade
        list.onChoose = { [weak self] id in
            // What is typed is the effect's it was typed for.
            self?.controls.commitTyping()
            self?.choose(id)
        }
        side.orientation = .vertical
        side.distribution = .fill
        side.alignment = .leading
        side.spacing = 10
        side.widthAnchor.constraint(equalToConstant: LevelsPanel.sideWidth).isActive = true
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        var rows: [NSView] = isFade ? [takeButton] : cueColumn()
        rows.append(spacer)
        for v in rows {
            side.addArrangedSubview(v)
            v.widthAnchor.constraint(equalTo: side.widthAnchor).isActive = true
        }
        takeButton.setAX("fade-video-fx-take")
        takeButton.toolTip = loc("fade.videoFx.take.tip")
        takeButton.controlSize = .small
        takeButton.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        takeButton.target = self
        takeButton.action = #selector(takeClicked)

        view.orientation = .horizontal
        view.alignment = .top
        view.spacing = 12
        view.distribution = .fill
        for v in [side, list, controls] as [NSView] {
            view.addArrangedSubview(v)
            v.heightAnchor.constraint(equalTo: view.heightAnchor).isActive = true
        }
        let least = [
            list.widthAnchor.constraint(greaterThanOrEqualToConstant: 110),
            controls.widthAnchor.constraint(greaterThanOrEqualToConstant: 150),
        ]
        least.forEach { $0.priority = NSLayoutConstraint.Priority(999) }
        let share = list.widthAnchor.constraint(equalTo: controls.widthAnchor, multiplier: 0.6)
        share.priority = NSLayoutConstraint.Priority(400)
        NSLayoutConstraint.activate(least + [share])
    }

    private func cueColumn() -> [NSView] {
        blendPopup.setAX("video-fx-blend", label: loc("blend.label"))
        blendPopup.controlSize = .small
        blendPopup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        blendPopup.toolTip = loc("blend.tip")
        for (n, group) in BlendModes.groups.enumerated() {
            if n > 0 { blendPopup.menu?.addItem(.separator()) }
            for mode in group {
                let item = NSMenuItem(title: BlendModes.title(mode), action: nil, keyEquivalent: "")
                item.representedObject = mode
                blendPopup.menu?.addItem(item)
            }
        }
        blendPopup.target = self
        blendPopup.action = #selector(blendPicked)
        blendPopup.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        blendPopup.setContentHuggingPriority(.defaultLow, for: .horizontal)
        let label = NSTextField(labelWithString: loc("blend.label"))
        label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        let blend = NSStackView(views: [label, blendPopup])
        blend.spacing = 6
        blend.distribution = .fill
        help.textColor = .secondaryLabelColor
        help.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        help.isSelectable = false
        // In a short inspector the words are cut, never the controls.
        help.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .vertical)
        return [blend, add.popup, help]
    }

    /// Shows the effects of `cue`: a cue's own, or for a Fade its target's as the Fade has them. `targets` are
    /// the target's own, `relative` whether the Fade adds to them.
    func show(
        cue: ModelID, _ effects: [FadeEffect], catalogue: EffectCatalogue?, blend: String? = nil,
        targets: [CueEffect] = [], relative: Bool = false
    ) {
        self.cue = cue
        self.effects = effects
        if !isFade {
            let index = blendPopup.itemArray.firstIndex { $0.representedObject as? String == blend ?? "normal" }
            blendPopup.selectItem(at: index ?? -1)
        }
        add.show(count: effects.count, catalogue: catalogue)
        canTake = effects.contains { $0.isOnTarget && catalogue?.spec($0.entry.kind) != nil }
        keepChoice()
        let spec: (String) -> EffectSpec? = { kind in
            catalogue?.spec(kind).map { relative ? $0.asAmounts : $0 }
        }
        list.show(
            effects.map { effect in
                guard isFade else { return EffectListView.Row(effect.entry, catalogue: catalogue) }
                return EffectListView.Row(
                    id: effect.entry.id, title: effect.entry.title, isOn: effect.entry.isOn,
                    canEdit: catalogue?.spec(effect.entry.kind) != nil, hasTick: false,
                    canRemove: !effect.isOnTarget, trouble: trouble(effect, spec(effect.entry.kind)))
            }, empty: loc(isFade ? "inspector.videoFx.none" : "effect.none"))
        let now = current?.entry
        list.chosen = now?.id
        var shown: EffectControlsView.Shown?
        if let now, let spec = spec(now.kind) {
            shown = EffectControlsView.Shown(
                key: "\(cue.raw) \(now.id)", effect: now, spec: spec,
                target: targets.first { $0.id == now.id && $0.kind == now.kind })
        }
        controls.show(shown, words: now == nil ? "" : loc("effect.noControls"))
        applyLock()
    }

    /// What is wrong with an effect of a Fade.
    private func trouble(_ effect: FadeEffect, _ spec: EffectSpec?) -> String? {
        if !effect.isOnTarget { return loc("fade.effects.gone") }
        guard let spec else { return loc("effect.missing") }
        if !effect.entry.isOn, !effect.entry.ticks.isEmpty { return loc("fade.videoFx.off") }
        return spec.params.contains { effect.entry.outOfRange($0) != nil } ? loc("fade.videoFx.outOfRange") : nil
    }

    /// The effect chosen stays chosen where it is moved to; when it goes the one in its place is.
    private func keepChoice() {
        guard let cue else { return }
        let was = chosen[cue]
        let place =
            effects.firstIndex { $0.entry.id == was?.id } ?? min(was?.place ?? 0, max(effects.count - 1, 0))
        chosen[cue] = effects.indices.contains(place) ? (id: effects[place].entry.id, place: place) : nil
    }

    /// Chooses the effect `id` of the cue shown; one just made is not in the list yet.
    func choose(_ id: String) {
        guard let cue else { return }
        let place = effects.firstIndex { $0.entry.id == id } ?? effects.count
        chosen[cue] = (id: id, place: place)
        onChosen?()
    }
    /// Another effect was chosen: the tab is to be shown again.
    var onChosen: (() -> Void)?

    private func applyLock() {
        blendPopup.isEnabled = !isLocked
        takeButton.isEnabled = !isLocked && canTake
    }

    @objc private func takeClicked() {
        controls.commitTyping()
        if !isLocked { onTake?() }
    }

    @objc private func blendPicked() {
        if !isLocked, let mode = blendPopup.selectedItem?.representedObject as? String { onBlend?(mode) }
    }
}

extension InspectorViewController {
    /// The tab of a Video or Text cue.
    func videoFxTab() -> NSTabViewItem {
        let p = videoFx
        p.onBlend = { [weak self] mode in
            guard let self, let cue else { return }
            messageLabel.stringValue = ""
            send(.setProperty(cue.id, .blendMode(mode)), cue: cue.id, key: "blendMode", revert: [])
        }
        p.add.onAdd = { [weak self] kind in self?.addVideoEffect(kind) }
        p.list.onTick = { [weak self] id, on in
            guard let self, let cue else { return }
            effectEdits.send([.setOn(id, on)], to: cue.id, in: .picture)
        }
        p.list.onMove = { [weak self] id, place in
            // The cue the drag began on, whatever is selected by its release.
            guard let self, let cue = cueForKindEdit else { return }
            effectEdits.send([.move(id, to: place)], to: cue.id, in: .picture)
        }
        p.list.onHold = { [weak self] in self?.gestureHold($0) }
        wire(p)
        let item = NSTabViewItem(identifier: "videoFx")
        item.label = loc("inspector.tab.videoFx")
        item.view = Self.padded(p.view)
        return item
    }

    /// The tab of a Fade aimed at a Video or Text cue, or at nothing yet.
    func fadeVideoFxTab() -> NSTabViewItem {
        let p = fadeVideoFx
        p.onTake = { [weak self] in
            guard let self, !isLocked, let cue, cue.kindType == "fade" else { return }
            let own = effectEdits.effects(of: cue.id, .picture)
            let taken = FadeEffect.picturesFromTarget(
                fade: own, target: effectEdits.targetEffects(of: cue.id, .picture), catalogue: store.effects,
                relative: effectEdits.isRelative(cue.id))
            if taken != own { effectEdits.send([.replace(taken)], to: cue.id, in: .picture) }
        }
        p.controls.onFade = { [weak self] key, on in
            guard let self, !isLocked, let cue, let shown = fadeVideoFx.current else { return }
            messageLabel.stringValue = ""
            effectEdits.setTick(shown, key, on, of: cue.id)
        }
        wire(p)
        fadeVideoFxPreviewButton.setAX("fade-video-fx-preview")
        fadeVideoFxPreviewButton.controlSize = .small
        fadeVideoFxPreviewButton.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        fadeVideoFxPreviewButton.target = self
        fadeVideoFxPreviewButton.action = #selector(previewClicked)
        let foot = NSStackView(views: [fadeSettings.videoFxModePopup, fadeVideoFxPreviewButton])
        foot.spacing = 6
        foot.distribution = .fillEqually
        p.side.addArrangedSubview(fadeSettings.videoFxStopCheck)
        p.side.addArrangedSubview(foot)
        foot.widthAnchor.constraint(equalTo: p.side.widthAnchor).isActive = true
        let item = NSTabViewItem(identifier: "fadeVideoFx")
        item.label = loc("inspector.tab.videoFx")
        item.view = Self.padded(p.view)
        return item
    }

    /// What the two tabs do alike.
    private func wire(_ p: VideoFxPanel) {
        p.onChosen = { [weak self] in
            if let self, let shown = cueForKindEdit ?? cue { renderVideoFx(shown) }
        }
        p.list.onRemove = { [weak self] id in
            guard let self, let cue else { return }
            effectEdits.send([.remove(id)], to: cue.id, in: .picture)
        }
        p.controls.onEdit = { [weak self, weak p] values, phase in
            if let self, let p { editVideoFx(p, values, phase) }
        }
        p.controls.onColour = { [weak self, weak p] values in
            // The colour panel stays open over a change of cue: only the cue the swatch is of takes its colour.
            guard let self, !isLocked, let cue, let p, cue.id == p.cue, let shown = p.current else { return }
            // As a Text cue's colours: the steps of the colour panel are one undo step.
            effectEdits.set(
                values, of: shown, in: .picture, cue: cue.id,
                gesture: "effect.colour:\(cue.raw):\(shown.entry.id):\(Self.launchToken)")
        }
        p.controls.onInvalid = { [weak self] in self?.showRefusal($0) }
        p.controls.onReset = { [weak self, weak p] in
            guard let self, !isLocked, let cue, let p, let shown = p.current,
                let own = store.effects?.spec(shown.entry.kind)
            else { return }
            messageLabel.stringValue = ""
            // A Fade's choices are its target's, and its ticks stay.
            let spec = p.isFade && effectEdits.isRelative(cue.id) ? own.asAmounts : own
            let values = spec.params.filter { !p.isFade || $0.isNumber }.compactMap { param in
                param.initial.map { (key: param.key, value: $0) }
            }
            effectEdits.set(values, of: shown, in: .picture, cue: cue.id, gesture: nil)
        }
    }

    /// One change of the controls: each step of a drag is sent as it is made, the last one too, and what it
    /// sets from its press to its release is one undo step of the cue it began on.
    private func editVideoFx(
        _ p: VideoFxPanel, _ values: [(key: String, value: JSONValue)], _ phase: EffectDrag
    ) {
        switch phase {
        case .began:
            guard let cue, let shown = p.current else { return }
            gestureHold(true)
            p.gesture = EffectEdits.gesture(cue.id, shown.entry.id)
        case .moved, .once:
            guard !isLocked, let cue = cueForKindEdit, let shown = p.current else { return }
            let gesture = phase == .moved ? p.gesture : nil
            if effectEdits.set(values, of: shown, in: .picture, cue: cue.id, gesture: gesture) {
                messageLabel.stringValue = ""
            }
        case .ended:
            guard p.gesture != nil else { return }
            p.gesture = nil
            gestureHold(false)
            // The tab shows the cue chosen now.
            render()
        }
    }

    /// Adds an effect of `kind` after the cue's others and shows its controls.
    func addVideoEffect(_ kind: String) {
        guard !isLocked, let cue, let spec = store.effects?.spec(kind) else { return }
        messageLabel.stringValue = ""
        videoFx.controls.commitTyping()
        let effect = CueEffect(new: spec)
        let count = effectEdits.effects(of: cue.id, .picture).count
        effectEdits.send([.add(effect, at: count)], to: cue.id, in: .picture)
        videoFx.choose(effect.id)
    }

    func renderVideoFx(_ cue: Cue) {
        if cue.hasPicture {
            videoFx.isLocked = isLocked
            videoFx.show(
                cue: cue.id,
                effectEdits.effects(of: cue.id, .picture).map {
                    FadeEffect(entry: $0, isStored: true, isOnTarget: true)
                }, catalogue: store.effects, blend: cue.raw["kind"]?["blend_mode"]?.stringValue)
        } else if cue.kindType == "fade" {
            fadeVideoFx.isLocked = isLocked
            fadeVideoFx.show(
                cue: cue.id, effectEdits.fadePictureEffects(of: cue.id), catalogue: store.effects,
                targets: effectEdits.targetEffects(of: cue.id, .picture), relative: effectEdits.isRelative(cue.id))
        }
    }
}
