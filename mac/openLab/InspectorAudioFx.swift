// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The effects tab of an Audio, Mic or Video cue (AUD-16; UI map `inspector.audio.audio-fx`,
/// `inspector.mic.audio-fx`): on the left the menu that adds an effect with a line on what the order means, on
/// the right the cue's effects.
@MainActor
final class CueEffectsPanel: NSObject {
    let view = NSStackView()
    let list = EffectListView()
    let addPopup = NSPopUpButton(frame: .zero, pullsDown: true)
    let help = NSTextField(wrappingLabelWithString: loc("effect.help"))
    /// The kind chosen in the add menu.
    var onAdd: ((String) -> Void)?
    private var kinds: [String] = []
    private var isFull = false
    var isLocked = false {
        didSet {
            list.isLocked = isLocked
            applyLock()
        }
    }

    static let sideWidth: CGFloat = 210

    override init() {
        super.init()
        addPopup.setAX("effect-add", label: loc("effect.add"))
        addPopup.addItem(withTitle: loc("effect.add"))
        addPopup.target = self
        addPopup.action = #selector(picked)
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
        let offered = catalogue?.offered.map(\.kind) ?? []
        if offered != kinds {
            kinds = offered
            while addPopup.numberOfItems > 1 { addPopup.removeItem(at: 1) }
            for kind in offered {
                addPopup.addItem(withTitle: loc("effect.kind.\(kind)"))
                addPopup.lastItem?.representedObject = kind
            }
        }
        isFull = effects.count >= catalogue?.maxPerCue ?? 0
        addPopup.toolTip =
            catalogue != nil && isFull ? String(format: loc("effect.add.full"), catalogue?.maxPerCue ?? 0) : nil
        list.show(
            effects.map { effect in
                let known = catalogue?.spec(effect.kind) != nil
                return EffectListView.Row(
                    id: effect.id, title: effect.title, isOn: effect.isOn, canEdit: known,
                    trouble: known ? nil : loc("effect.missing"))
            }, empty: loc("effect.none"))
        applyLock()
    }

    private func applyLock() { addPopup.isEnabled = !isLocked && !isFull && !kinds.isEmpty }

    @objc private func picked() {
        if !isLocked, let kind = addPopup.selectedItem?.representedObject as? String { onAdd?(kind) }
    }
}

extension InspectorViewController {
    /// The tab of a cue's own effects, and what the Fade's tab does with its target's.
    func audioFxTab() -> NSTabViewItem {
        let p = cueEffects
        p.onAdd = { [weak self] kind in self?.addEffect(kind) }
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
            guard let self, let cue, cue.id == id || cue.kindType == "fade" else { return }
            renderEffects(cue)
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
        openEffect(effect.id)
    }

    func openEffect(_ id: String) {
        guard let cue else { return }
        effectWindows.show(id, of: cue.id)
    }
}
