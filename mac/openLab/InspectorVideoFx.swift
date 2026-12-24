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

/// What the Video FX tabs share (VID-10): a narrow column, a sixth of the tab, and beside it the controls.
@MainActor
class PictureEffectsPanel: NSObject {
    let view = NSStackView()
    let side = NSStackView()
    /// The cue whose effects are held here: the last one the tab showed, also once the tab is gone.
    fileprivate(set) var cue: ModelID?
    fileprivate(set) var effects: [FadeEffect] = []
    /// The drag of a control under way, whose edits are one undo step.
    var gesture: String?

    /// The effect `id` as it is now.
    func effect(_ id: String) -> FadeEffect? { effects.first { $0.entry.id == id } }

    fileprivate func lay(_ rows: [NSView], beside controls: NSView) {
        side.orientation = .vertical
        side.distribution = .fill
        side.alignment = .leading
        side.spacing = 10
        for v in rows { side.addArrangedSubview(v) }
        view.orientation = .horizontal
        view.alignment = .top
        view.spacing = 12
        view.distribution = .fill
        for v in [side, controls] as [NSView] {
            view.addArrangedSubview(v)
            v.heightAnchor.constraint(equalTo: view.heightAnchor).isActive = true
        }
        let share = side.widthAnchor.constraint(equalTo: view.widthAnchor, multiplier: 1 / 6)
        // Under what keeps the window its size: at the column's least width, a sixth would ask for a wider tab.
        share.priority = NSLayoutConstraint.Priority(NSLayoutConstraint.Priority.windowSizeStayPut.rawValue - 10)
        NSLayoutConstraint.activate([
            side.widthAnchor.constraint(greaterThanOrEqualToConstant: LevelsPanel.sideWidth), share,
        ])
    }

    fileprivate static func spacer() -> NSView {
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        return spacer
    }
}

/// The Video FX tab of a Video or Text cue: in the column its blend mode, the menu that adds an effect and under it
/// the effects; the controls are the chosen one's (a picture's few settings need no window of their own).
@MainActor
final class VideoFxPanel: PictureEffectsPanel {
    let blendPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    let add = EffectAddMenu(.picture, id: "video-effect-add")
    let list = EffectListView(chooses: true)
    let controls = EffectControlsView()
    var onBlend: ((String) -> Void)?
    /// The effect chosen on each cue shown, with its place, which another takes when it goes.
    private var chosen: [ModelID: (id: String, place: Int)] = [:]

    var isLocked = false {
        didSet {
            list.isLocked = isLocked
            add.isLocked = isLocked
            controls.isLocked = isLocked
            blendPopup.isEnabled = !isLocked
        }
    }

    /// The effect whose controls are shown, as it is now.
    var current: FadeEffect? { cue.flatMap { chosen[$0] }.flatMap { effect($0.id) } }

    override init() {
        super.init()
        list.setAX("video-effect-list", label: loc("inspector.tab.videoFx"))
        list.onChoose = { [weak self] id in
            // What is typed is the effect's it was typed for.
            self?.controls.commitTyping()
            self?.choose(id)
        }
        add.tip = loc("effect.help.picture")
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
        // The list has the height the two over it leave.
        list.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        lay([blend, add.popup, list], beside: controls)
        for v in [blend, add.popup, list] as [NSView] {
            v.widthAnchor.constraint(equalTo: side.widthAnchor).isActive = true
        }
    }

    /// Shows the effects of `cue`.
    func show(cue: ModelID, _ own: [CueEffect], catalogue: EffectCatalogue?, blend: String?) {
        self.cue = cue
        effects = own.map { FadeEffect(entry: $0, isStored: true, isOnTarget: true) }
        let index = blendPopup.itemArray.firstIndex { $0.representedObject as? String == blend ?? "normal" }
        blendPopup.selectItem(at: index ?? -1)
        add.show(count: own.count, catalogue: catalogue)
        keepChoice()
        list.show(own.map { EffectListView.Row($0, catalogue: catalogue) }, empty: loc("effect.none"))
        let now = current?.entry
        list.chosen = now?.id
        var shown: EffectSettingsView.Shown?
        if let now, let spec = catalogue?.spec(now.kind) {
            shown = EffectSettingsView.Shown(key: "\(cue.raw) \(now.id)", effect: now, spec: spec)
        }
        controls.show(shown, words: now == nil ? "" : loc("effect.noControls"))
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

    @objc private func blendPicked() {
        if !isLocked, let mode = blendPopup.selectedItem?.representedObject as? String { onBlend?(mode) }
    }
}

/// The Video FX tab of a Fade: in the column the button that takes the target's values, the rate it fades and at
/// its foot what the inspector puts there (the stop flag, Preview); beside it every effect it can move.
@MainActor
final class FadeVideoFxPanel: PictureEffectsPanel {
    let takeButton = NSButton(title: loc("fade.effects.take"), target: nil, action: nil)
    let rate = FadeRateRow(id: "fade-video-fx-rate")
    let list = FadeEffectsView()
    var onTake: (() -> Void)?
    private var canTake = false

    var isLocked = false {
        didSet {
            list.isLocked = isLocked
            rate.isLocked = isLocked
            takeButton.isEnabled = !isLocked && canTake
        }
    }

    override init() {
        super.init()
        takeButton.setAX("fade-video-fx-take")
        takeButton.toolTip = loc("fade.videoFx.take.tip")
        takeButton.controlSize = .small
        takeButton.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        takeButton.target = self
        takeButton.action = #selector(takeClicked)
        lay([takeButton, rate.view, Self.spacer()], beside: list)
        takeButton.widthAnchor.constraint(equalTo: side.widthAnchor).isActive = true
    }

    /// Shows the effects of the target of the Fade `cue` as the Fade has them. `targets` are the target's own,
    /// `relative` whether the Fade adds to them.
    func show(
        cue: ModelID, _ effects: [FadeEffect], catalogue: EffectCatalogue?, targets: [CueEffect], relative: Bool
    ) {
        self.cue = cue
        self.effects = effects
        canTake = effects.contains { $0.isOnTarget && catalogue?.spec($0.entry.kind) != nil }
        takeButton.isEnabled = !isLocked && canTake
        list.show(
            cue: cue.raw,
            effects.map { effect in
                let now = effect.entry
                let own = catalogue?.spec(now.kind)
                return FadeEffectSection.Shown(
                    id: now.id, title: now.title, trouble: trouble(effect, isKnown: own != nil),
                    canRemove: !effect.isOnTarget,
                    settings: own.map { spec in
                        EffectSettingsView.Shown(
                            key: "\(cue.raw) \(now.id)", effect: now, spec: relative ? spec.asAmounts : spec,
                            target: targets.first { $0.id == now.id && $0.kind == now.kind })
                    })
            })
    }

    /// What is wrong with an effect; a number out of range is told under it.
    private func trouble(_ effect: FadeEffect, isKnown: Bool) -> String? {
        if !effect.isOnTarget { return loc("fade.effects.gone") }
        if !isKnown { return loc("effect.missing") }
        return !effect.entry.isOn && !effect.entry.ticks.isEmpty ? loc("fade.videoFx.off") : nil
    }

    @objc private func takeClicked() {
        list.commitTyping()
        if !isLocked { onTake?() }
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
        p.list.onRemove = { [weak self] id in
            guard let self, let cue else { return }
            effectEdits.send([.remove(id)], to: cue.id, in: .picture)
        }
        p.onChosen = { [weak self] in
            if let self, let shown = cueForKindEdit ?? cue { renderVideoFx(shown) }
        }
        p.controls.settings.onEdit = { [weak self, weak p] values, phase in
            if let self, let p { editVideoFx(p, p.current, values, phase) }
        }
        p.controls.settings.onColour = { [weak self, weak p] values in
            // The colour panel stays open over a change of cue: only the cue the swatch is of takes its colour.
            guard let self, !isLocked, let cue, let p, cue.id == p.cue, let shown = p.current else { return }
            // As a Text cue's colours: the steps of the colour panel are one undo step.
            effectEdits.set(
                values, of: shown, in: .picture, cue: cue.id,
                gesture: "effect.colour:\(cue.id.raw):\(shown.entry.id):\(Self.launchToken)")
        }
        p.controls.settings.onInvalid = { [weak self] in self?.showRefusal($0) }
        p.controls.onReset = { [weak self, weak p] in
            guard let self, !isLocked, let cue, let shown = p?.current,
                let spec = store.effects?.spec(shown.entry.kind)
            else { return }
            messageLabel.stringValue = ""
            let values = spec.params.compactMap { param in param.initial.map { (key: param.key, value: $0) } }
            effectEdits.set(values, of: shown, in: .picture, cue: cue.id, gesture: nil)
        }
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
        p.rate.onChange = { [weak self] on, to in self?.sendFade(.rate(on: on, to: to)) }
        p.rate.onInvalid = { [weak self] key in self?.showRefusal(loc(key)) }
        p.list.onMade = { [weak self, weak p] section, id in
            section.settings.onEdit = { [weak self, weak p] values, phase in
                if let self, let p { editVideoFx(p, p.effect(id), values, phase) }
            }
            section.settings.onFade = { [weak self, weak p] key, on in
                guard let self, !isLocked, let cue, let shown = p?.effect(id) else { return }
                messageLabel.stringValue = ""
                effectEdits.setTick(shown, key, on, of: cue.id)
            }
            section.settings.onInvalid = { [weak self] in self?.showRefusal($0) }
            section.onRemove = { [weak self] in
                guard let self, let cue else { return }
                effectEdits.send([.remove(id)], to: cue.id, in: .picture)
            }
        }
        fadeVideoFxPreviewButton.setAX("fade-video-fx-preview")
        fadeVideoFxPreviewButton.controlSize = .small
        fadeVideoFxPreviewButton.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        fadeVideoFxPreviewButton.target = self
        fadeVideoFxPreviewButton.action = #selector(previewClicked)
        p.side.addArrangedSubview(fadeSettings.videoFxStopCheck)
        p.side.addArrangedSubview(fadeVideoFxPreviewButton)
        fadeVideoFxPreviewButton.widthAnchor.constraint(equalTo: p.side.widthAnchor).isActive = true
        let item = NSTabViewItem(identifier: "fadeVideoFx")
        item.label = loc("inspector.tab.videoFx")
        item.view = Self.padded(p.view)
        return item
    }

    /// One change of the controls: each step of a drag is sent as it is made, the last one too, and what it
    /// sets from its press to its release is one undo step of the cue it began on.
    private func editVideoFx(
        _ p: PictureEffectsPanel, _ shown: FadeEffect?, _ values: [(key: String, value: JSONValue)], _ phase: EffectDrag
    ) {
        switch phase {
        case .began:
            guard let cue, let shown else { return }
            gestureHold(true)
            p.gesture = EffectEdits.gesture(cue.id, shown.entry.id)
        case .moved, .once:
            guard !isLocked, let cue = cueForKindEdit, let shown else { return }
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
        videoFx.list.reveal(effect.id)
    }

    func renderVideoFx(_ cue: Cue) {
        if cue.hasPicture {
            videoFx.isLocked = isLocked
            videoFx.show(
                cue: cue.id, effectEdits.effects(of: cue.id, .picture), catalogue: store.effects,
                blend: cue.raw["kind"]?["blend_mode"]?.stringValue)
        } else if cue.kindType == "fade" {
            fadeVideoFx.isLocked = isLocked
            fadeVideoFx.show(
                cue: cue.id, effectEdits.fadePictureEffects(of: cue.id), catalogue: store.effects,
                targets: effectEdits.targetEffects(of: cue.id, .picture), relative: effectEdits.isRelative(cue.id))
        }
    }
}
