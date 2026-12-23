// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A Fade cue's effects tab (QLab 5 manual p. 203; UI map `inspector.fade-audio-target.audio-fx`): the left
/// column holds the button that takes the values of the target's effects, the box that fades the target's
/// playback rate with the rate to fade to (only while the target is an Audio or a Video cue, the cues that
/// play at a rate) and, at its foot, the stop flag and Preview, which the inspector places; the rest lists the
/// target's effects, a tick on each the Fade moves, or says there are none.
@MainActor
final class FadeRatePanel: NSObject, NSTextFieldDelegate {
    let view = NSStackView()
    /// The left column; the inspector adds the stop flag and Preview at its foot.
    let side = NSStackView()
    let rateCheck = NSButton(checkboxWithTitle: loc("fade.rate"), target: nil, action: nil)
    let rateField = NSTextField()
    private let rateRow: NSStackView
    let list = EffectListView()
    var note: NSTextField { list.note }
    let takeButton = NSButton(title: loc("fade.effects.take"), target: nil, action: nil)
    var onTake: (() -> Void)?
    /// The target has effects whose values can be taken.
    private var canTake = false
    /// The box ticked or not (`on`), or the rate typed (`to`, held in range).
    var onChange: ((_ on: Bool?, _ to: Double?) -> Void)?
    /// A typed rate was refused (its `Localizable.strings` key); the field shows the cue's again.
    var onInvalid: ((String) -> Void)?
    private var kind: JSONValue = .null
    var isLocked = false {
        didSet { applyLock() }
    }

    override init() {
        rateRow = NSStackView(views: [rateCheck, rateField])
        super.init()
        rateCheck.setAX("fade-rate")
        rateField.setAX("fade-rate-to", label: loc("fade.rate.label"))
        note.setAX("fade-audio-fx-note")
        list.canReorder = false
        takeButton.setAX("fade-effects-take")
        takeButton.controlSize = .small
        takeButton.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        takeButton.toolTip = loc("fade.effects.take.tip")
        takeButton.target = self
        takeButton.action = #selector(takeClicked)
        rateCheck.controlSize = .small
        rateCheck.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        rateCheck.target = self
        rateCheck.action = #selector(rateToggled)
        rateField.delegate = self
        rateField.usesSingleLineMode = true
        rateField.alignment = .center
        rateField.widthAnchor.constraint(equalToConstant: 50).isActive = true
        rateRow.spacing = 6
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        for v in [takeButton, rateRow, spacer] as [NSView] { side.addArrangedSubview(v) }
        side.orientation = .vertical
        side.distribution = .fill
        side.alignment = .leading
        side.spacing = 10
        side.widthAnchor.constraint(equalToConstant: LevelsPanel.sideWidth).isActive = true
        takeButton.widthAnchor.constraint(equalTo: side.widthAnchor).isActive = true

        view.orientation = .horizontal
        view.alignment = .top
        view.spacing = 12
        view.distribution = .fill
        for v in [side, list] as [NSView] {
            view.addArrangedSubview(v)
            v.heightAnchor.constraint(equalTo: view.heightAnchor).isActive = true
        }
    }

    /// Whether a Fade aimed at `target` fades its rate: an Audio or a Video cue (a movie with no sound too,
    /// whose picture plays at a rate).
    nonisolated static func fadesRate(of target: Cue?) -> Bool {
        target?.kindType == "audio" || target?.kindType == "video"
    }

    /// The rate fade's box and value as `kind` (a Fade cue's) has them; `applies`: the target is an Audio
    /// or a Video cue, whose rate the Fade can fade. A rate being typed keeps its text.
    func show(kind: JSONValue, applies: Bool) {
        self.kind = kind
        rateRow.isHidden = !applies
        rateCheck.state = on ? .on : .off
        if rateField.currentEditor() == nil { rateField.stringValue = PlaybackRate.text(to) }
        applyLock()
    }

    /// Whether the Fade fades its target's rate, and the rate it fades it to (absent: off, 1).
    var on: Bool { kind["rate"]?["on"] == .bool(true) }
    var to: Double { PlaybackRate.of(kind["rate"]?["to"]) }

    private func applyLock() {
        rateCheck.isEnabled = !isLocked
        rateField.isEnabled = !isLocked
        takeButton.isEnabled = !isLocked && canTake
        list.isLocked = isLocked
    }

    /// Shows the effects of the Fade's target, as the Fade has them.
    func show(effects: [FadeEffect], catalogue: EffectCatalogue?) {
        canTake = effects.contains { $0.isOnTarget && catalogue?.spec($0.entry.kind) != nil }
        list.show(
            effects.map { effect in
                let known = catalogue?.spec(effect.entry.kind) != nil
                return EffectListView.Row(
                    // One the target lost can only be unticked or taken off the Fade.
                    id: effect.entry.id, title: effect.entry.title, isOn: effect.entry.isOn,
                    canEdit: known && effect.isOnTarget, canTick: known || effect.entry.isOn,
                    canRemove: !effect.isOnTarget,
                    trouble: !effect.isOnTarget
                        ? loc("fade.effects.gone") : known ? nil : loc("effect.missing"))
            }, empty: loc("inspector.audioFx.none"))
        applyLock()
    }

    @objc private func takeClicked() { if !isLocked { onTake?() } }

    /// The box keeps the state clicked until the engine's answer redraws the tab (a refusal draws the
    /// stored one back), as the stop box does.
    @objc private func rateToggled() {
        guard !isLocked else { return }
        let want = rateCheck.state == .on
        if want != on { onChange?(want, nil) }
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        guard !isLocked, obj.object as? NSTextField === rateField else { return }
        guard let r = PlaybackRate.typed(rateField.stringValue) else {
            onInvalid?("timeLoops.invalid.rate")
            rateField.stringValue = PlaybackRate.text(to)
            return
        }
        if r != to { onChange?(nil, r) }
        rateField.stringValue = PlaybackRate.text(r)
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        control.endTyping(by: selector)
    }
}

extension InspectorViewController {
    func fadeAudioFxTab() -> NSTabViewItem {
        let p = fadeRate
        p.onChange = { [weak self] on, to in self?.sendFade(.rate(on: on, to: to)) }
        p.onInvalid = { [weak self] key in self?.showRefusal(loc(key)) }
        p.onTake = { [weak self] in
            guard let self, !isLocked, let cue, cue.kindType == "fade" else { return }
            let taken = FadeEffect.fromTarget(
                fade: effectEdits.effects(of: cue.id), target: effectEdits.targetEffects(of: cue.id),
                catalogue: store.effects)
            guard taken != effectEdits.effects(of: cue.id) else { return }
            effectEdits.send([.replace(taken)], to: cue.id)
        }
        p.list.onTick = { [weak self] id, on in
            guard let self, let cue,
                let shown = effectEdits.fadeEffects(of: cue.id).first(where: { $0.entry.id == id })
            else { return }
            effectEdits.setOn(shown, on, of: .cue(cue.id))
        }
        p.list.onRemove = { [weak self] id in
            guard let self, let cue else { return }
            effectEdits.send([.remove(id)], to: cue.id)
        }
        p.list.onEdit = { [weak self] id in self?.openEffect(id) }
        fadeFxPreviewButton.setAX("fade-fx-preview")
        fadeFxPreviewButton.controlSize = .small
        fadeFxPreviewButton.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        fadeFxPreviewButton.target = self
        fadeFxPreviewButton.action = #selector(previewClicked)
        p.side.addArrangedSubview(fadeSettings.fxStopCheck)
        p.side.addArrangedSubview(fadeFxPreviewButton)
        fadeFxPreviewButton.widthAnchor.constraint(equalTo: p.side.widthAnchor).isActive = true
        let box = NSView()
        p.view.translatesAutoresizingMaskIntoConstraints = false
        box.addSubview(p.view)
        NSLayoutConstraint.activate([
            p.view.topAnchor.constraint(equalTo: box.topAnchor, constant: 8),
            p.view.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: 12),
            p.view.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -12),
            p.view.bottomAnchor.constraint(equalTo: box.bottomAnchor, constant: -8),
        ])
        let item = NSTabViewItem(identifier: "fadeAudioFx")
        item.label = loc("inspector.tab.audioFx")
        item.view = box
        return item
    }

    /// Fills a Fade cue's Audio FX tab.
    func renderFadeRate(_ cue: Cue, model: WorkspaceModel) {
        guard cue.kindType == "fade" else { return }
        let target = cue.raw["kind"]?["target"]?.stringValue.flatMap { model.cue(ModelID($0)) }
        fadeRate.show(kind: cue.raw["kind"] ?? .null, applies: FadeRatePanel.fadesRate(of: target))
        fadeRate.isLocked = isLocked
        renderFadeEffects(cue)
    }

    func renderFadeEffects(_ cue: Cue) {
        guard cue.kindType == "fade" else { return }
        fadeRate.show(effects: effectEdits.fadeEffects(of: cue.id), catalogue: store.effects)
    }
}
