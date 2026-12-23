// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The effects tab of an Audio, Mic or Video cue (AUD-16; UI map `inspector.audio.audio-fx`,
/// `inspector.mic.audio-fx`): on the left the menu that adds an effect with a line on what the order means, on
/// the right the cue's effects.
@MainActor
final class CueEffectsPanel: NSObject {
    let view = NSStackView()
    let list = EffectListView()
    let add = EffectAddMenu(.sound, id: "effect-add")
    var addPopup: NSPopUpButton { add.popup }
    let help = NSTextField(wrappingLabelWithString: loc("effect.help"))
    var isLocked = false {
        didSet {
            list.isLocked = isLocked
            add.isLocked = isLocked
        }
    }

    static let sideWidth: CGFloat = 210

    override init() {
        super.init()
        help.textColor = .secondaryLabelColor
        help.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        help.isSelectable = false
        let side = NSStackView(views: [addPopup, help])
        side.orientation = .vertical
        side.alignment = .leading
        side.spacing = 10
        side.widthAnchor.constraint(equalToConstant: Self.sideWidth).isActive = true
        addPopup.widthAnchor.constraint(equalTo: side.widthAnchor).isActive = true
        help.widthAnchor.constraint(equalTo: side.widthAnchor).isActive = true
        view.orientation = .horizontal
        view.alignment = .top
        view.spacing = 12
        view.distribution = .fill
        for v in [side, list] as [NSView] { view.addArrangedSubview(v) }
        list.heightAnchor.constraint(equalTo: view.heightAnchor).isActive = true
    }

    func show(_ effects: [CueEffect], catalogue: EffectCatalogue?) {
        add.show(count: effects.count, catalogue: catalogue)
        list.show(effects.map { EffectListView.Row($0, catalogue: catalogue) }, empty: loc("effect.none"))
    }
}

/// The menu that adds an effect to a cue's list of `medium`: off at the most a cue may hold.
@MainActor
final class EffectAddMenu: NSObject {
    let popup = NSPopUpButton(frame: .zero, pullsDown: true)
    /// What the button says while it is pointed at, but for a cue that is full.
    var tip: String?
    /// The kind chosen.
    var onAdd: ((String) -> Void)?
    var isLocked = false { didSet { applyLock() } }
    private let medium: EffectMedium
    private var kinds: [String] = []
    private var isFull = false

    init(_ medium: EffectMedium, id: String) {
        self.medium = medium
        super.init()
        popup.setAX(id, label: loc("effect.add"))
        popup.addItem(withTitle: loc("effect.add"))
        popup.target = self
        popup.action = #selector(picked)
    }

    func show(count: Int, catalogue: EffectCatalogue?) {
        let offered = catalogue?.offered(medium).map(\.kind) ?? []
        if offered != kinds {
            kinds = offered
            while popup.numberOfItems > 1 { popup.removeItem(at: 1) }
            for kind in offered {
                popup.addItem(withTitle: loc("effect.kind.\(kind)"))
                popup.lastItem?.representedObject = kind
            }
        }
        isFull = count >= catalogue?.maxPerCue ?? 0
        popup.toolTip =
            catalogue != nil && isFull ? String(format: loc("effect.add.full"), catalogue?.maxPerCue ?? 0) : tip
        applyLock()
    }

    private func applyLock() { popup.isEnabled = !isLocked && !isFull && !kinds.isEmpty }

    @objc private func picked() {
        if !isLocked, let kind = popup.selectedItem?.representedObject as? String { onAdd?(kind) }
    }
}

extension EffectListView.Row {
    /// The row of one of a cue's own effects.
    init(_ effect: CueEffect, catalogue: EffectCatalogue?) {
        let known = catalogue?.spec(effect.kind) != nil
        self.init(
            id: effect.id, title: effect.title, isOn: effect.isOn, canEdit: known,
            trouble: known ? nil : loc("effect.missing"))
    }
}

extension InspectorViewController {
    /// The tab of a cue's own effects, and what the Fade's tab does with its target's.
    func audioFxTab() -> NSTabViewItem {
        let p = cueEffects
        p.add.onAdd = { [weak self] kind in self?.addEffect(kind) }
        p.list.onTick = { [weak self] id, on in
            guard let self, let cue else { return }
            effectEdits.send([.setOn(id, on)], to: cue.id)
        }
        p.list.onRemove = { [weak self] id in
            guard let self, let cue else { return }
            effectEdits.send([.remove(id)], to: cue.id)
        }
        p.list.onMove = { [weak self] id, place in
            // The cue the drag began on, whatever is selected by its release.
            guard let self, let cue = cueForKindEdit else { return }
            effectEdits.send([.move(id, to: place)], to: cue.id)
        }
        p.list.onHold = { [weak self] in self?.gestureHold($0) }
        p.list.onEdit = { [weak self] id in self?.openEffect(id) }
        effectEdits.onRefused = { [weak self] cue, text in
            guard let self else { return }
            showRefusal(text)
            for window in effectWindows.open where window.cue == cue { window.refused(text) }
        }
        effectEdits.changed.sink { [weak self] id in
            // A Fade's rows follow its target's effects too.
            guard let self else { return }
            if let cue, cue.id == id || cue.kindType == "fade" { renderEffects(cue) }
            // The picture's controls hold the cue a drag began on.
            if let cue = cueForKindEdit, cue.id == id || cue.kindType == "fade" { renderVideoFx(cue) }
        }.store(in: &effectSubs)
        let item = NSTabViewItem(identifier: "audioFx")
        item.label = loc("inspector.tab.audioFx")
        item.view = Self.padded(p.view)
        return item
    }

    func renderEffects(_ cue: Cue) {
        switch cue.kindType {
        case "audio", "mic", "video":
            cueEffects.isLocked = isLocked
            cueEffects.show(effectEdits.effects(of: cue.id), catalogue: store.effects)
        case "fade": renderFadeEffects(cue)
        default: break
        }
    }

    /// Adds an effect of `kind` after the cue's others and opens its window.
    func addEffect(_ kind: String) {
        guard !isLocked, let cue, let spec = store.effects?.spec(kind) else { return }
        messageLabel.stringValue = ""
        let effect = CueEffect(new: spec)
        effectEdits.send([.add(effect, at: effectEdits.effects(of: cue.id).count)], to: cue.id)
        cueEffects.list.reveal(effect.id)
        openEffect(effect.id)
    }

    func openEffect(_ id: String) {
        guard let cue else { return }
        effectWindows.show(id, of: cue.id)
    }
}
