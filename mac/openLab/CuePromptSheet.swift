// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The sheet of View > Select Cue and View > Move Playhead to Cue: a cue-number field with one button
/// under it. There is no Cancel button; a small close control in the corner and Command-W close it without
/// a panic (Esc closes it too, and is still the panic key everywhere). Select Cue adds a second button
/// under a rule, which takes the playhead's cue.
@MainActor
final class CuePromptSheet {
    let window: CuePromptWindow
    let field = NSTextField(string: "")
    let primary: NSButton
    /// Select Cue's "Select Playhead" button; nil for Move Playhead to Cue.
    let playhead: NSButton?

    /// The corner control that closes the sheet without answering.
    let close: NSButton

    /// The text typed when the primary button (or Return) answered; nil when the sheet was closed.
    var onDone: ((_ number: String?, _ usePlayhead: Bool) -> Void)?

    init(titleKey key: String, hasPlayhead: Bool, playheadAvailable: Bool) {
        window = CuePromptWindow(
            contentRect: NSRect(x: 0, y: 0, width: 300, height: hasPlayhead ? 162 : 112),
            styleMask: [.titled], backing: .buffered, defer: true)
        primary = NSButton(title: loc(key + ".ok"), target: nil, action: nil)
        playhead = hasPlayhead ? NSButton(title: loc("cue.prompt.playhead"), target: nil, action: nil) : nil
        close = NSButton(title: "", target: nil, action: nil)
        window.title = loc(key + ".title")
        window.isReleasedWhenClosed = false

        field.placeholderString = nil
        field.setAccessibilityLabel(loc("cue.prompt.number"))
        field.setAccessibilityIdentifier(AX.cuePromptField)
        let label = NSTextField(labelWithString: loc("cue.prompt.number"))
        primary.bezelStyle = .rounded
        primary.keyEquivalent = "\r"
        primary.setAccessibilityIdentifier(AX.cuePromptOK)
        primary.target = self
        primary.action = #selector(primaryPressed)

        close.image = NSImage(systemSymbolName: "xmark.circle", accessibilityDescription: loc("cue.prompt.close"))
        close.imagePosition = .imageOnly
        close.isBordered = false
        close.setAccessibilityLabel(loc("cue.prompt.close"))
        close.setAccessibilityIdentifier(AX.cuePromptClose)
        close.target = self
        close.action = #selector(closePressed)

        let top = NSStackView(views: [label, field])
        top.spacing = 8
        let content = NSStackView(views: [top, primary])
        content.orientation = .vertical
        content.alignment = .trailing
        content.spacing = 10
        field.widthAnchor.constraint(equalToConstant: 170).isActive = true
        primary.widthAnchor.constraint(equalToConstant: 170).isActive = true
        if let playhead {
            let rule = NSBox()
            rule.boxType = .separator
            let or = NSTextField(labelWithString: loc("cue.prompt.or"))
            playhead.title = loc("cue.prompt.playhead")
            playhead.bezelStyle = .rounded
            playhead.keyEquivalent = "p"
            playhead.keyEquivalentModifierMask = [.command]
            playhead.setAccessibilityIdentifier(AX.cuePromptPlayhead)
            playhead.isEnabled = playheadAvailable
            playhead.target = self
            playhead.action = #selector(playheadPressed)
            playhead.widthAnchor.constraint(equalToConstant: 170).isActive = true
            let bottom = NSStackView(views: [or, playhead])
            bottom.spacing = 8
            content.addArrangedSubview(rule)
            content.addArrangedSubview(bottom)
            rule.widthAnchor.constraint(equalTo: content.widthAnchor).isActive = true
        }
        let holder = NSView()
        content.translatesAutoresizingMaskIntoConstraints = false
        holder.addSubview(content)
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: 20),
            content.trailingAnchor.constraint(equalTo: holder.trailingAnchor, constant: -20),
            content.topAnchor.constraint(equalTo: holder.topAnchor, constant: 30),
            content.bottomAnchor.constraint(equalTo: holder.bottomAnchor, constant: -16),
        ])
        close.translatesAutoresizingMaskIntoConstraints = false
        holder.addSubview(close)
        NSLayoutConstraint.activate([
            close.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: 8),
            close.topAnchor.constraint(equalTo: holder.topAnchor, constant: 6),
        ])
        window.contentView = holder
        window.initialFirstResponder = field
        window.onEscape = { [weak self] in self?.finish(nil, false) }
    }

    @objc private func primaryPressed() { finish(field.stringValue, false) }
    @objc private func closePressed() { finish(nil, false) }
    @objc private func playheadPressed() { finish(nil, true) }

    /// Closes it without an answer, if it has none yet.
    func cancel() { if onDone != nil { finish(nil, false) } }

    private func finish(_ number: String?, _ usePlayhead: Bool) {
        let done = onDone
        onDone = nil
        if let parent = window.sheetParent { parent.endSheet(window) } else { window.close() }
        done?(number, usePlayhead)
    }
}

/// The sheet's window: Esc and Command-W close it (a plain window answers Esc with the system's no-such-key beep).
final class CuePromptWindow: NSWindow {
    var onEscape: (() -> Void)?

    override func sendEvent(_ event: NSEvent) {
        if event.type == .keyDown, event.keyCode == 53,
            event.modifierFlags.intersection([.command, .option, .control, .shift]).isEmpty
        {
            onEscape?()
            return
        }
        super.sendEvent(event)
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        let mods = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if event.type == .keyDown, mods == [.command], event.charactersIgnoringModifiers == "w" {
            onEscape?()
            return true
        }
        return super.performKeyEquivalent(with: event)
    }

    override func performClose(_ sender: Any?) { onEscape?() }

    override func cancelOperation(_ sender: Any?) { onEscape?() }
}
