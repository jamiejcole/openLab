// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The menu that adds an effect to a cue or an output.
@MainActor
final class EffectAddMenu: NSObject {
    let popup = NSPopUpButton(frame: .zero, pullsDown: true)
    /// The kind chosen.
    var onAdd: ((String) -> Void)?
    var isLocked = false { didSet { applyLock() } }
    private var kinds: [String] = []
    private var isFull = false

    init(identifier: String, label: String) {
        super.init()
        popup.setAX(identifier, label: label)
        popup.addItem(withTitle: loc("effect.add"))
        popup.target = self
        popup.action = #selector(picked)
    }

    /// Offers the catalogue's kinds while `count` effects leave room for one more of `most`; `full` says that
    /// they do not.
    func show(_ catalogue: EffectCatalogue?, count: Int, most: Int, full: String) {
        let offered = catalogue?.offered.map(\.kind) ?? []
        if offered != kinds {
            kinds = offered
            while popup.numberOfItems > 1 { popup.removeItem(at: 1) }
            for kind in offered {
                popup.addItem(withTitle: loc("effect.kind.\(kind)"))
                popup.lastItem?.representedObject = kind
            }
        }
        isFull = count >= most
        popup.toolTip = catalogue != nil && isFull ? String(format: loc(full), most) : nil
        applyLock()
    }

    private func applyLock() { popup.isEnabled = !isLocked && !isFull && !kinds.isEmpty }

    @objc private func picked() {
        if !isLocked, let kind = popup.selectedItem?.representedObject as? String { onAdd?(kind) }
    }
}

/// The effects tab of an Audio, Mic or Video cue (AUD-16; UI map `inspector.audio.audio-fx`,
/// `inspector.mic.audio-fx`): on the left the menu that adds an effect with a line on what the order means, on
/// the right the cue's effects.
@MainActor
final class CueEffectsPanel: NSObject {
    let view = NSStackView()
    let list = EffectListView()
    let add = EffectAddMenu(identifier: "effect-add", label: loc("effect.add"))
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
        add.show(catalogue, count: effects.count, most: catalogue?.maxPerCue ?? 0, full: "effect.add.full")
        list.show(effects.map { EffectListView.Row($0, catalogue: catalogue) }, empty: loc("effect.none"))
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
        effectEdits.refused.sink { [weak self] refusal in
            // The patch editor says an output's.
            if case .cue = refusal.holder { self?.showRefusal(refusal.text) }
        }.store(in: &effectSubs)
        effectEdits.changed.sink { [weak self] holder in
            // A Fade's rows follow its target's effects too.
            guard let self, let cue, holder == .cue(cue.id) || cue.kindType == "fade" else { return }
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
        guard !isLocked, let cue else { return }
        messageLabel.stringValue = ""
        effectWindows.add(kind, to: .cue(cue.id))
    }

    func openEffect(_ id: String) {
        guard let cue else { return }
        effectWindows.show(id, of: .cue(cue.id))
    }
}
