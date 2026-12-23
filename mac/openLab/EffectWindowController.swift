// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The window of one effect of one cue: what the effect does as a graph, and every value it has. On a Fade
/// cue it edits what the Fade moves its target's effect to. It follows its cue and closes with it, with the
/// effect, and with the workspace.
@MainActor
final class EffectWindowController: NSWindowController, NSWindowDelegate {
    let edits: EffectEdits
    let cue: ModelID
    let effectID: String
    let editor: EffectEditorView
    let onCheck: NSButton
    let messageLabel = NSTextField(labelWithString: "")
    var onClosed: ((EffectWindowController) -> Void)?
    private var subs: [AnyCancellable] = []
    private var gesture: String?
    private var isGone = false

    var isLocked = false {
        didSet {
            // A drag under way ends here: Show Mode takes no edit, and one already sent stays.
            editor.isLocked = isLocked
            onCheck.isEnabled = !isLocked
            if isLocked { window?.makeFirstResponder(nil) }
        }
    }

    /// Nil when the cue has no such effect, or one openLab has no controls for.
    init?(edits: EffectEdits, cue: ModelID, effect: String) {
        guard let shown = Self.shown(effect, of: cue, in: edits),
            let spec = edits.store.effects?.spec(shown.entry.kind)
        else { return nil }
        self.edits = edits
        self.cue = cue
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
        editor.onInvalid = { [weak self] in self?.say($0) }
        subs = [
            edits.store.changes.sink { [weak self] change in
                switch change {
                case .reset, .model: MainActor.assumeIsolated { self?.render() }
                case .runtime, .progress, .waits, .notices: break
                }
            },
            edits.changed.sink { [weak self] changed in
                guard let self, changed == self.cue else { return }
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

    /// The effect as this window shows it: the cue's own, or on a Fade the Fade's entry for its target's.
    private static func shown(_ effect: String, of cue: ModelID, in edits: EffectEdits) -> FadeEffect? {
        guard let holder = edits.cue(cue) else { return nil }
        guard holder.kindType == "fade" else {
            return edits.effects(of: cue).first { $0.id == effect }.map {
                FadeEffect(entry: $0, isStored: true, isOnTarget: true)
            }
        }
        return edits.fadeEffects(of: cue).first { $0.entry.id == effect && $0.isOnTarget }
    }

    private var isFade: Bool { edits.cue(cue)?.kindType == "fade" }

    func render() {
        guard !isGone else { return }
        guard let shown = Self.shown(effectID, of: cue, in: edits), shown.entry.kind == editor.spec.kind,
            let holder = edits.cue(cue)
        else {
            // The cue or the effect has gone (deleted, undone, taken off elsewhere): so does the window.
            isGone = true
            editor.letGo()
            window?.close()
            return
        }
        editor.show(shown.entry)
        onCheck.title = loc(isFade ? "effect.window.fades" : "effect.window.on")
        onCheck.state = shown.entry.isOn ? .on : .off
        let name = holder.shownName(lookup: { [edits] in edits.store.model?.cue($0) })
        let cueTitle = [holder.number ?? "", name].filter { !$0.isEmpty }.joined(separator: " \u{00B7} ")
        window?.title = String(format: loc("effect.window.title"), cueTitle, shown.entry.title)
    }

    private func say(_ text: String) {
        messageLabel.stringValue = text
        messageLabel.toolTip = text
    }

    /// A refusal of an edit made here or in the inspector.
    func refused(_ text: String) { say(text) }

    /// One change of the controls: what a drag sets, from its press to its release, is one undo step.
    private func edit(_ values: [(key: String, value: JSONValue)], _ phase: EffectDrag) {
        switch phase {
        case .began: gesture = EffectEdits.gesture(cue, effectID)
        case .ended: gesture = nil
        case .moved, .once:
            guard !isLocked else { return }
            send(values, gesture: phase == .moved ? gesture : nil)
        }
    }

    private func send(_ values: [(key: String, value: JSONValue)], gesture: String?) {
        guard let shown = Self.shown(effectID, of: cue, in: edits) else { return }
        if edits.set(values, of: shown, cue: cue, gesture: gesture) { say("") }
    }

    @objc private func onClicked() {
        // Read before what is typed is taken, which draws the tick as stored.
        let on = onCheck.state == .on
        commitTyping()
        guard !isLocked, let shown = Self.shown(effectID, of: cue, in: edits) else { return }
        edits.setOn(shown, on, of: cue)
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

    /// Ticks or unticks an effect of `cue`; on a Fade with no entry for it yet, that adds one at the defaults.
    func setOn(_ shown: FadeEffect, _ on: Bool, of cue: ModelID) {
        guard shown.entry.isOn != on || !shown.isStored else { return }
        if shown.isStored {
            send([.setOn(shown.entry.id, on)], to: cue)
        } else {
            var entry = shown.entry
            entry.raw.set("on", .bool(on))
            send([.add(entry, at: effects(of: cue).count)], to: cue)
        }
    }
}

extension EffectEdits {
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
        send(
            edits, to: cue, in: .picture, gesture: edits.count > 1 ? Self.gesture(cue, shown.entry.id) : nil)
    }
}

/// The effect windows open from one inspector: one for each effect of each cue.
@MainActor
final class EffectWindows {
    let edits: EffectEdits
    private(set) var open: [EffectWindowController] = []
    /// Off in tests that must not put windows on the screen.
    var presents = true
    var isLocked = false { didSet { for window in open { window.isLocked = isLocked } } }
    /// The window a new one is placed by.
    var beside: () -> NSWindow? = { nil }

    init(edits: EffectEdits) { self.edits = edits }

    func window(of cue: ModelID, _ effect: String) -> EffectWindowController? {
        open.first { $0.cue == cue && $0.effectID == effect }
    }

    /// Opens the window of an effect, or brings its window forward. Nil for one with no controls.
    @discardableResult
    func show(_ effect: String, of cue: ModelID) -> EffectWindowController? {
        if let window = window(of: cue, effect) {
            if presents { window.window?.makeKeyAndOrderFront(nil) }
            return window
        }
        guard let made = EffectWindowController(edits: edits, cue: cue, effect: effect) else { return nil }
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
