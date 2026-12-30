// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The window of one effect of one cue or of one output of a patch: what the effect does as a graph, and every
/// value it has. On a Fade cue it edits what the Fade moves its target's effect to. It follows its cue or patch
/// and closes with it, with the effect, and with the workspace.
@MainActor
final class EffectWindowController: NSWindowController, NSWindowDelegate {
    let edits: EffectEdits
    /// Whose effect it is.
    let holder: EffectHolder
    /// The cue it belongs to; nil for an output's.
    var cue: ModelID? {
        if case .cue(let id, _) = holder { return id }
        return nil
    }
    let effectID: String
    let editor: EffectEditorView
    let onCheck: NSButton
    let messageLabel = NSTextField(labelWithString: "")
    var onClosed: ((EffectWindowController) -> Void)?
    private var subs: [AnyCancellable] = []
    private var gesture: String?
    private var isGone = false
    /// The number (from 1) of the output whose effects this one's output goes through as the second of a pair,
    /// which leaves this effect unused.
    private var usedInstead: Int?
    /// Why a value was not taken, or an edit refused.
    private var said = ""

    var isLocked = false {
        didSet { applyLock() }
    }

    /// Nothing can be set in Show Mode, nor on an effect that is not used.
    private var isHeld: Bool { isLocked || usedInstead != nil }

    private func applyLock() {
        // A drag under way ends here: Show Mode takes no edit, and one already sent stays.
        editor.isLocked = isHeld
        onCheck.isEnabled = !isHeld
        if isHeld { window?.makeFirstResponder(nil) }
    }

    /// Nil when the cue or output has no such effect, or one openLab has no controls for.
    init?(edits: EffectEdits, holder: EffectHolder, effect: String) {
        guard let shown = Self.shown(effect, of: holder, in: edits),
            let spec = edits.store.effects?.spec(shown.entry.kind)
        else { return nil }
        self.edits = edits
        self.holder = holder
        effectID = effect
        editor = EffectEditorView(spec: spec)
        onCheck = NSButton(checkboxWithTitle: "", target: nil, action: nil)
        let window = PanicKeyWindow(
            contentRect: NSRect(x: 0, y: 0, width: 560, height: 300),
            styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.level = .floating
        window.hidesOnDeactivate = true
        window.tabbingMode = .disallowed
        window.identifier = NSUserInterfaceItemIdentifier(AX.effectWindow)
        super.init(window: window)
        window.delegate = self
        window.contentView = content()
        window.contentView?.layoutSubtreeIfNeeded()
        let least = window.contentView?.fittingSize ?? .zero
        window.contentMinSize = least
        if editor.graphIsBeside {
            window.contentMaxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: least.height)
        }
        window.setContentSize(
            NSSize(width: least.width + 40, height: least.height + (editor.graphIsBeside ? 0 : 20)))
        editor.onEdit = { [weak self] values, phase in self?.edit(values, phase) }
        editor.onInvalid = { [weak self] in
            self?.edits.countRefusal()
            self?.say($0)
        }
        subs = [
            edits.store.changes.sink { [weak self] change in
                switch change {
                case .reset, .model: MainActor.assumeIsolated { self?.render() }
                case .runtime, .progress, .waits, .shownTimes, .notices: break
                }
            },
            edits.changed.sink { [weak self] changed in
                guard let self, concerns(changed) else { return }
                render()
            },
        ]
        render()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    private func content() -> NSView {
        onCheck.setAX("effect-on")
        onCheck.target = self
        onCheck.action = #selector(onClicked)
        messageLabel.setAX("effect-message")
        messageLabel.textColor = MarkColour.caution
        messageLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        messageLabel.lineBreakMode = .byTruncatingTail
        messageLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        messageLabel.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let bar = NSStackView(views: [messageLabel, onCheck])
        bar.distribution = .fill
        let stack = NSStackView(views: [bar, editor])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.distribution = .fill
        stack.spacing = 10
        stack.edgeInsets = NSEdgeInsets(top: 10, left: 14, bottom: 14, right: 14)
        for view in [bar, editor] as [NSView] {
            view.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -28).isActive = true
        }
        bar.setContentHuggingPriority(.required, for: .vertical)
        editor.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        return stack
    }

    /// Whether an edit of `changed` can change what this window shows: a pair is made on the output before.
    private func concerns(_ changed: EffectHolder) -> Bool {
        if case .output(let mine, _) = holder, case .output(let other, _) = changed { return mine == other }
        return changed == holder
    }

    /// The effect as this window shows it: its holder's own, or on a Fade the Fade's entry for its target's.
    private static func shown(_ effect: String, of holder: EffectHolder, in edits: EffectEdits) -> FadeEffect? {
        if case .cue(let id, _) = holder {
            guard let cue = edits.cue(id) else { return nil }
            if cue.kindType == "fade" {
                return edits.fadeEffects(of: id).first { $0.entry.id == effect && $0.isOnTarget }
            }
        }
        return edits.effects(of: holder).first { $0.id == effect }.map {
            FadeEffect(entry: $0, isStored: true, isOnTarget: true)
        }
    }

    private var isFade: Bool { cue.flatMap { edits.cue($0) }?.kindType == "fade" }

    /// Whose effect it is, as the title says: the cue's number and name, or the patch and its output, or both
    /// outputs of a pair.
    private var holderTitle: String? {
        switch holder {
        case .cue(let id, _):
            guard let cue = edits.cue(id) else { return nil }
            let name = cue.shownName(lookup: { [edits] in edits.store.model?.targetCue($0) })
            return [cue.number ?? "", name].filter { !$0.isEmpty }.joined(separator: " \u{00B7} ")
        case .output(let id, let place):
            guard let patch = edits.patch(id), let chain = OutputChain.of(patch, at: place) else { return nil }
            let name = patch["name"]?.stringValue ?? ""
            return [
                name.isEmpty ? loc("settings.audio.untitledPatch") : name,
                chain.channels == 2 ? place.pairTitle : place.title,
            ].joined(separator: " \u{00B7} ")
        }
    }

    /// The output whose effects are used in place of this one's, from 1.
    private var instead: Int? {
        guard case .output(let id, let place) = holder, let patch = edits.patch(id),
            OutputPairing.of(patch, at: place, count: .max) == .second
        else { return nil }
        return place.number
    }

    func render() {
        guard !isGone else { return }
        guard let shown = Self.shown(effectID, of: holder, in: edits), shown.entry.kind == editor.spec.kind,
            let whose = holderTitle
        else {
            // The cue, the output or the effect has gone (deleted, undone, taken off elsewhere): so does the window.
            isGone = true
            editor.letGo()
            window?.close()
            return
        }
        let partner = instead
        if partner != usedInstead {
            usedInstead = partner
            applyLock()
            showMessage()
        }
        editor.show(shown.entry)
        onCheck.title = loc(isFade ? "effect.window.fades" : "effect.window.on")
        onCheck.state = shown.entry.isOn ? .on : .off
        window?.title = String(format: loc("effect.window.title"), whose, shown.entry.title)
    }

    private func say(_ text: String) {
        said = text
        showMessage()
    }

    /// What was said last, or that the effect is not used.
    private func showMessage() {
        guard said.isEmpty, let usedInstead else {
            messageLabel.stringValue = said
            messageLabel.toolTip = said
            return
        }
        messageLabel.stringValue = String(format: loc("effect.unused"), usedInstead)
        messageLabel.toolTip = String(format: loc("effect.unused.tip"), usedInstead)
    }

    /// A refusal of an edit made here or in the inspector.
    func refused(_ text: String) { say(text) }

    /// One change of the controls: what a drag sets, from its press to its release, is one undo step.
    private func edit(_ values: [(key: String, value: JSONValue)], _ phase: EffectDrag) {
        switch phase {
        case .began: gesture = EffectEdits.gesture(effectID)
        case .ended: gesture = nil
        case .moved, .once:
            guard !isHeld else { return }
            send(values, gesture: phase == .moved ? gesture : nil)
        }
    }

    private func send(_ values: [(key: String, value: JSONValue)], gesture: String?) {
        guard let shown = Self.shown(effectID, of: holder, in: edits) else { return }
        if edits.set(values, of: shown, in: holder, gesture: gesture) { say("") }
    }

    @objc private func onClicked() {
        // Read before what is typed is taken, which draws the tick as stored.
        let on = onCheck.state == .on
        commitTyping()
        guard !isHeld, let shown = Self.shown(effectID, of: holder, in: edits) else { return }
        edits.setOn(shown, on, of: holder)
    }

    /// Takes what is typed in the window's boxes, as leaving them does.
    func commitTyping() { if window?.firstResponder is NSText { window?.makeFirstResponder(nil) } }

    func windowWillClose(_ notification: Notification) {
        if !isGone {
            editor.letGo()
            commitTyping()
        }
        isGone = true
        subs = []
        onClosed?(self)
    }
}

extension EffectEdits {
    /// What the effects tab of the Fade cue `fade` lists.
    func fadeEffects(of fade: ModelID) -> [FadeEffect] {
        FadeEffect.list(fade: effects(of: fade), target: targetEffects(of: fade), catalogue: store.effects)
    }

    /// The same for the picture of its target (`FadeEffect.pictures`).
    func fadePictureEffects(of fade: ModelID) -> [FadeEffect] {
        FadeEffect.pictures(
            fade: effects(of: fade, .picture), target: targetEffects(of: fade, .picture), catalogue: store.effects,
            relative: isRelative(fade))
    }

    /// Whether the Fade `fade` adds its values to its target's.
    func isRelative(_ fade: ModelID) -> Bool { cue(fade)?.raw["kind"]?["mode"]?.stringValue == "relative" }

    /// The effects of the cue the Fade `fade` aims at.
    func targetEffects(of fade: ModelID, _ medium: EffectMedium = .sound) -> [CueEffect] {
        guard let kind = cue(fade)?.raw["kind"], kind["target_type"]?.stringValue != "patch",
            let target = kind["target"]?.stringValue
        else { return [] }
        return effects(of: ModelID(target), medium)
    }

    /// Ticks or unticks an effect of `holder`; on a Fade with no entry for it yet, that adds one at the defaults.
    func setOn(_ shown: FadeEffect, _ on: Bool, of holder: EffectHolder) {
        guard shown.entry.isOn != on || !shown.isStored else { return }
        if shown.isStored {
            send([.setOn(shown.entry.id, on)], to: holder)
        } else {
            var entry = shown.entry
            entry.raw.set("on", .bool(on))
            send([.add(entry, at: effects(of: holder).count)], to: holder)
        }
    }

    /// Ticks or unticks one number of a picture's effect in the Fade `cue`. A tick also switches on an entry
    /// that is off, which would move nothing.
    func setTick(_ shown: FadeEffect, _ key: String, _ on: Bool, of cue: ModelID) {
        guard shown.isStored else {
            guard on else { return }
            var entry = shown.entry
            entry.setTick(key, true)
            return send([.add(entry, at: effects(of: cue, .picture).count)], to: cue, in: .picture)
        }
        var edits: [EffectEdit] = []
        if on, !shown.entry.isOn { edits.append(.setOn(shown.entry.id, true)) }
        if shown.entry.ticks.contains(key) != on { edits.append(.setFade(shown.entry.id, key: key, on)) }
        send(edits, to: cue, in: .picture, gesture: edits.count > 1 ? Self.gesture(shown.entry.id) : nil)
    }
}

/// The effect windows open from one inspector and its workspace's patch editors: one for each effect of each cue
/// and output.
@MainActor
final class EffectWindows {
    let edits: EffectEdits
    private(set) var open: [EffectWindowController] = []
    /// Off in tests that must not put windows on the screen.
    var presents = true
    var isLocked = false { didSet { for window in open { window.isLocked = isLocked } } }
    /// The window a new one is placed by.
    var beside: () -> NSWindow? = { nil }

    private var refusals: AnyCancellable?

    init(edits: EffectEdits) {
        self.edits = edits
        refusals = edits.refused.sink { [weak self] refusal in
            guard let self else { return }
            for window in open where window.holder == refusal.holder { window.refused(refusal.text) }
        }
    }

    func window(of holder: EffectHolder, _ effect: String) -> EffectWindowController? {
        open.first { $0.holder == holder && $0.effectID == effect }
    }

    func window(of cue: ModelID, _ effect: String) -> EffectWindowController? { window(of: .cue(cue), effect) }

    /// Adds an effect of `kind` after the others of `holder` and opens its window; gives the one added.
    func add(_ kind: String, to holder: EffectHolder) -> CueEffect? {
        guard !isLocked, let effect = edits.add(kind, to: holder) else { return nil }
        show(effect.id, of: holder)
        return effect
    }

    /// Opens the window of an effect, or brings its window forward. Nil for one with no controls.
    @discardableResult
    func show(_ effect: String, of holder: EffectHolder) -> EffectWindowController? {
        if let window = window(of: holder, effect) {
            if presents { window.window?.makeKeyAndOrderFront(nil) }
            return window
        }
        guard let made = EffectWindowController(edits: edits, holder: holder, effect: effect) else { return nil }
        made.isLocked = isLocked
        made.onClosed = { [weak self] closed in self?.open.removeAll { $0 === closed } }
        place(made)
        open.append(made)
        if presents {
            made.window?.makeKeyAndOrderFront(nil)
            // Ordering it in gives the first box the caret, which would take GO's key from the workspace.
            made.window?.makeFirstResponder(nil)
        }
        return made
    }

    /// Over the upper right of the workspace window, clear of the inspector, each a step down from the last.
    private func place(_ made: EffectWindowController) {
        guard let new = made.window else { return }
        guard let near = beside() else { return new.center() }
        let step = CGFloat(open.count % 8) * 26
        new.setFrameTopLeftPoint(
            NSPoint(x: near.frame.midX - new.frame.width / 2 + step, y: near.frame.maxY - 60 - step))
        if let fitted = WindowLayout.fit(
            new.frame, screens: NSScreen.screens.map(\.visibleFrame), minSize: new.minSize)
        {
            new.setFrame(fitted, display: false)
        }
    }

    func owns(_ window: NSWindow?) -> Bool { window != nil && open.contains { $0.window === window } }
    func commitTyping() { for window in open { window.commitTyping() } }
    /// As `commitTyping`, the caret left where it is.
    func commitTypingInPlace() {
        for case let window? in open.map(\.window) {
            if let content = window.contentView { window.commitTypingInPlace(in: content) }
        }
    }
    func closeAll() { for window in open { window.window?.close() } }
}
