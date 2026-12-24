// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The edits made in the workspace settings window, sent one at a time in the order they were made:
/// each waits for the engine's answer to the one before it, so none overtakes another whatever the
/// engine's delay. An edit decides what it acts on when its turn comes, from what the engine then has.
@MainActor
final class SettingsEdits {
    private let model: WorkspaceSettingsModel
    private var last: Task<Void, Never>?
    private var unanswered = 0
    /// What each control waits to hear about, oldest first (a field's texts; nil for a box or pop-up).
    private var waiting: [String: [String?]] = [:]
    /// The refusals shown until their control's next edit is taken, its field is reverted or left, or the
    /// page is: an edit of something else does not hide them. One with no field to revert (`passing`: a
    /// button's, a row's that is gone) goes at the next edit.
    private var refused: [(key: String, text: String, serial: Int, passing: Bool, field: SettingsField?)] = []
    private var serial = 0
    /// Called after each answer; true when it was a refusal.
    var onAnswer: @MainActor (Bool) -> Void = { _ in }

    init(model: WorkspaceSettingsModel) { self.model = model }

    /// Runs `step` (false: refused, the reason in the model's message) after the edits before it.
    /// `key` names the control it came from, which goes on showing it (`text`) until it is answered.
    /// `field`: the one its text was typed in.
    func add(
        _ key: String, showing text: String? = nil, from field: SettingsField? = nil,
        _ step: @escaping @MainActor () async -> Bool
    ) {
        if unanswered == 0 {
            refused.removeAll(where: \.passing)
            model.message = refused.last?.text
        }
        unanswered += 1
        let isField = text != nil
        waiting[key, default: []].append(text)
        let previous = last
        last = Task { [self] in
            await previous?.value
            let taken = await step()
            let before = refused.count
            refused.removeAll { $0.key == key }
            if !taken {
                serial += 1
                let text = model.message ?? ""
                refused.append((key, text, serial, !isField || text == loc("settings.rowGone"), field))
            }
            if let newest = refused.last {
                model.message = newest.text
            } else if before > 0 {
                model.message = nil
            }
            unanswered -= 1
            waiting[key]?.removeFirst()
            if waiting[key]?.isEmpty == true { waiting[key] = nil }
            onAnswer(!taken)
        }
    }

    /// Whether an edit made with the control `key` has not been answered yet.
    func isWaiting(_ key: String) -> Bool { waiting[key] != nil }

    /// The newest text sent from the field `key` and not answered yet.
    func shown(_ key: String) -> String? { waiting[key]?.last ?? nil }

    /// Waits until every edit made so far, and any made meanwhile, is answered.
    func answered() async { while unanswered > 0, let last { await last.value } }

    /// A point in the edits' order, for `refusedSince`.
    var mark: Int { serial }
    /// Whether an edit answered since `mark` was refused and not made good by a later one.
    func refusedSince(_ mark: Int) -> Bool { refused.contains { $0.serial > mark } }

    /// The field `key` shows the engine's value again by the operator's doing: its refusal is done with.
    func forgetRefusal(of key: String) {
        guard refused.contains(where: { $0.key == key }) else { return }
        refused.removeAll { $0.key == key }
        model.message = refused.last?.text
    }

    /// The refusals about rows that are gone since (deleted here, by an undo or by another client): there is
    /// nothing left to put right. The line saying that an edit's own row was gone stays.
    func forgetGoneRows() {
        let before = refused.count
        refused.removeAll { !$0.passing && $0.field?.isRowGone == true }
        if refused.count < before { model.message = refused.last?.text }
    }

    /// The page or the window the refusals were about is left.
    func forgetRefusals() {
        refused = []
        model.message = nil
    }
}

/// The field editor of the workspace settings window: its fields hold numbers, ports, passcodes and
/// names, so nothing checks spelling or grammar, swaps quotes or dashes, completes words or finds
/// dates and links in them. A stock field editor runs those checks when a field is left, waiting on
/// other processes on the main thread; a field of numbers gains nothing from them.
@MainActor
enum PlainFieldEditor {
    static func make() -> NSTextView {
        let editor = NSTextView(frame: .zero)
        editor.isFieldEditor = true
        editor.isContinuousSpellCheckingEnabled = false
        editor.isGrammarCheckingEnabled = false
        editor.isAutomaticSpellingCorrectionEnabled = false
        editor.isAutomaticQuoteSubstitutionEnabled = false
        editor.isAutomaticDashSubstitutionEnabled = false
        editor.isAutomaticTextReplacementEnabled = false
        editor.isAutomaticLinkDetectionEnabled = false
        editor.isAutomaticDataDetectionEnabled = false
        editor.isAutomaticTextCompletionEnabled = false
        return editor
    }
}

/// A text field of the workspace settings window. It shows the engine's value whenever that changes,
/// the caret in it or not, except over text typed in it and not yet committed.
@MainActor
final class SettingsField: NSTextField {
    /// Names the field (its page, row and column), the same each time its table is built.
    let key: String
    /// The table row it stands for, by an identity that never moves to another row; nil outside a table.
    let row: String?
    /// The engine's text for it now; nil when its row is gone.
    var engineText: @MainActor () -> String? = { nil }
    /// It stands for a table row the engine no longer has.
    var isRowGone: Bool { row != nil && engineText() == nil }
    /// Sends what was typed in it; false: refused, the reason in the model's message.
    var send: @MainActor (String) async -> Bool = { _ in true }
    /// The text it was last drawn with or that was last committed.
    private var drawn = ""
    private var marked = false

    init(key: String, row: String? = nil) {
        self.key = key
        self.row = row
        super.init(frame: .zero)
        // One line that scrolls: a port as wide as its field is never wrapped.
        cell?.wraps = false
        cell?.isScrollable = true
        lineBreakMode = .byClipping
        alignment = .natural
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// The caret is in it.
    var isHeld: Bool { currentEditor() != nil }
    private var text: String { currentEditor()?.string ?? stringValue }
    /// Something was typed since it was drawn or committed, also when the text is the old one again.
    var isTyped: Bool { marked || text != drawn }

    func markTyped() { marked = true }

    /// Whether it can be used (or typed in); set only on a change. AppKit watches a field last typed in, and
    /// setting one of these, even to the same value, orders its window in again when that is closed. Not
    /// while it holds the caret: AppKit would end the typing, at a moment the operator did not choose.
    func allow(enabled: Bool? = nil, editable: Bool? = nil) {
        if isHeld { return }
        if let enabled { enable(enabled) }
        if let editable, isEditable != editable { isEditable = editable }
    }

    /// Shows `value` unless something typed here is not committed yet; the caret stays.
    func show(_ value: String) {
        guard !isTyped else { return }
        drawn = value
        if let editor = currentEditor() {
            if editor.string != value { editor.string = value }
        } else if stringValue != value {
            stringValue = value
        }
    }

    /// What was typed, to be committed; nil when nothing was: an untouched field sends nothing.
    func takeTyped() -> String? {
        guard isTyped else { return nil }
        marked = false
        drawn = text
        return drawn
    }

    /// Drops what was typed, and the caret.
    func dropTyped() {
        marked = false
        abortEditing()
        stringValue = drawn
    }
}

extension NSControl {
    /// Sets `enabled` only on a change: AppKit orders the closed window of a box last typed in in again when it
    /// is set, the same value too.
    func enable(_ on: Bool) { if isEnabled != on { isEnabled = on } }
}
