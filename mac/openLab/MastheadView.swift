// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// GO button, the standing-by cue as "number · name" on one line, and its notes. As in QLab the
/// notes are editable in Edit Mode and read-only in Show Mode.
final class MastheadView: NSView, NSTextViewDelegate {
    let goButton = GoButton(title: loc("masthead.go"), target: nil, action: nil)
    let standbyField = StandbyField()
    let notesView = NotesTextView()
    /// The cue the masthead shows; nil when nothing stands by.
    private(set) var cueID: ModelID?
    /// Show Mode (or no cue): the notes cannot be typed in.
    var isLocked = false { didSet { applyEditable() } }
    /// Another computer's show takes no GO from here now: the button is greyed. (Space still says why.)
    var isGoLocked = false {
        didSet {
            goButton.isEnabled = !isGoLocked
            goButton.alphaValue = isGoLocked ? 0.35 : 1
        }
    }
    /// The link to the show computer is down: the cue named is the one that stood by when it dropped.
    var isStale = false {
        didSet {
            for v in [standbyField, notesScroll] as [NSView] { v.alphaValue = isStale ? RemoteStrip.staleAlpha : 1 }
        }
    }
    /// The typed notes for the shown cue; the window sends them the way the inspector does.
    var onCommitNotes: ((ModelID, String) -> Void)?
    /// Show Mode: bigger GO, standby and notes (SM-01), the same colours.
    private(set) var isShowMode = false
    /// A cart is shown (CL-04): it has no playhead, so the GO button reads Preview and starts the selected
    /// tiles; in Show Mode there is no such button (QLab 5, manual p. 136).
    var showsCart = false {
        didSet {
            guard showsCart != oldValue else { return }
            applyGoTitle()
        }
    }
    private(set) var metrics = MastheadMetrics.make(showMode: false, window: NSSize(width: 1200, height: 800))
    private var heightConstraint: NSLayoutConstraint!
    private var goWidth: NSLayoutConstraint!
    private var goHeight: NSLayoutConstraint!
    let notesScroll = BoxedScrollView()
    /// The red area behind the GO button that flashes when a GO was ignored (double-GO protection).
    let goFlash = NSView()
    /// Whether the GO button shows its protection border.
    private(set) var goProtectionShown = false
    /// Always audition is on (PB-09): the button is blue, as its GO is not heard in the house.
    var alwaysAudition = false {
        didSet {
            guard alwaysAudition != oldValue else { return }
            applyGoTitle()
            applyColours()
        }
    }
    /// How many times the area flashed (tests: a flash fades by itself).
    private(set) var goFlashes = 0
    /// How long the flash stays up.
    var flashDuration: TimeInterval = 0.4
    private var flashEnd: DispatchWorkItem?
    /// Runs the clearing of the flash after a delay (a test fires it by hand instead).
    var scheduleFlashEnd: (TimeInterval, DispatchWorkItem) -> Void = { delay, work in
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: work)
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        setAX(AX.masthead)

        goButton.setAX(AX.goButton, label: loc("masthead.go.label"))
        goButton.isBordered = false
        goButton.wantsLayer = true
        goButton.layer?.cornerRadius = 4
        goButton.layer?.borderWidth = 3

        standbyField.stringValue = loc("masthead.standby.none")
        standbyField.setAX(AX.standbyField)
        standbyField.lineBreakMode = .byTruncatingTail
        standbyField.maximumNumberOfLines = 1
        // A long name is cut short with an ellipsis; it never widens the window to fit.
        standbyField.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)

        notesView.setAX(AX.standbyNotes, label: loc("masthead.notes.label"))
        // Only editable in Edit Mode with a cue. Locked, it takes no focus: a focused text view
        // swallows the transport keys (Space = GO).
        notesView.isEditable = false
        notesView.isSelectable = false
        // Styled, as the inspector's notes are; pictures are not kept.
        notesView.isRichText = true
        notesView.importsGraphics = false
        notesView.isAutomaticQuoteSubstitutionEnabled = false
        notesView.isAutomaticDashSubstitutionEnabled = false
        notesView.delegate = self
        notesView.drawsBackground = false
        notesScroll.documentView = notesView
        // A scroll bar only while the notes overflow: blank or a line or two fit the field.
        notesScroll.hasVerticalScroller = true
        notesScroll.autohidesScrollers = true
        notesView.isVerticallyResizable = true
        notesView.isHorizontallyResizable = false
        notesView.autoresizingMask = [.width]
        notesView.minSize = .zero
        notesView.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        notesView.textContainer?.widthTracksTextView = true
        notesScroll.drawsBackground = false
        notesScroll.borderType = .noBorder
        notesView.textContainerInset = NSSize(width: 4, height: 3)

        goFlash.wantsLayer = true
        goFlash.layer?.cornerRadius = 14
        goFlash.layer?.backgroundColor = NSColor.systemRed.withAlphaComponent(0.9).cgColor
        goFlash.alphaValue = 0
        goFlash.translatesAutoresizingMaskIntoConstraints = false
        goFlash.setAX("go-flash")
        addSubview(goFlash)

        let right = NSStackView(views: [standbyField, notesScroll])
        right.orientation = .vertical
        right.alignment = .leading
        // The notes field takes whatever height the GO button's leaves under the standby line.
        right.distribution = .fill
        notesScroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        notesScroll.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .vertical)
        right.spacing = 6
        for v in [standbyField, notesScroll] { v.widthAnchor.constraint(equalTo: right.widthAnchor).isActive = true }

        right.setHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let row = NSStackView(views: [goButton, right])
        row.orientation = .horizontal
        row.alignment = .top
        row.spacing = 12
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        heightConstraint = heightAnchor.constraint(equalToConstant: metrics.height)
        goWidth = goButton.widthAnchor.constraint(equalToConstant: metrics.goSize.width)
        goHeight = goButton.heightAnchor.constraint(equalToConstant: metrics.goSize.height)
        NSLayoutConstraint.activate([
            heightConstraint, goWidth, goHeight, right.heightAnchor.constraint(equalTo: goButton.heightAnchor),
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            row.topAnchor.constraint(equalTo: topAnchor, constant: 10),
            row.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -10),
            right.trailingAnchor.constraint(equalTo: row.trailingAnchor),
            goFlash.leadingAnchor.constraint(equalTo: goButton.leadingAnchor, constant: -8),
            goFlash.trailingAnchor.constraint(equalTo: goButton.trailingAnchor, constant: 8),
            goFlash.topAnchor.constraint(equalTo: goButton.topAnchor, constant: -8),
            goFlash.bottomAnchor.constraint(equalTo: goButton.bottomAnchor, constant: 8),
        ])
        apply(showMode: false, window: NSSize(width: 1200, height: 800))
    }

    /// Sizes and colours for the mode and the window's content size (called on a mode change and
    /// on every resize).
    func apply(showMode: Bool, window size: NSSize) {
        isShowMode = showMode
        let m = MastheadMetrics.make(showMode: showMode, window: size)
        metrics = m
        heightConstraint.constant = m.height
        goWidth.constant = m.goSize.width
        goHeight.constant = m.goSize.height
        applyGoTitle()
        standbyField.fullFont = .systemFont(ofSize: m.standbyFontSize)
        drawStandby()
        standbyField.textColor = goList == nil ? .labelColor : MarkColour.caution
        // Plain notes in the field's size and colour; styled parts scale with it.
        notesView.baseSize = Double(m.notesFontSize)
        applyColours()
        needsLayout = true
    }

    /// Edit Mode and Show Mode look the same (QLab's do); Show Mode only makes them larger. GO reads another word
    /// while always audition is on; a cart's reads Preview, and is gone in Show Mode.
    private func applyGoTitle() {
        // A word of its own while its GO auditions, as its colour is: a cart's Preview is one either way.
        let title = loc(showsCart ? "masthead.preview" : alwaysAudition ? "masthead.go.try" : "masthead.go")
        // A longer word than GO is set smaller until it fits inside the button's edge.
        var size = metrics.goFontSize
        let room = metrics.goSize.width - 16
        while size > 9,
            (title as NSString).size(withAttributes: [.font: NSFont.systemFont(ofSize: size)]).width > room
        {
            size -= 1
        }
        goButton.attributedTitle = NSAttributedString(
            string: title,
            attributes: [.font: NSFont.systemFont(ofSize: size, weight: .regular), .foregroundColor: Self.goText])
        nameGo()
        goButton.toolTip = alwaysAudition ? loc("masthead.go.auditions.tip") : nil
        goButton.isHidden = showsCart && isShowMode
    }

    /// What a screen reader calls the GO button: with the cue it fires, a cart's by its word alone.
    private func nameGo() {
        let go = String(format: loc("masthead.go.fires"), loc("masthead.go.label"), fires)
        let label = showsCart ? loc("masthead.preview") : go
        goButton.setAccessibilityLabel(
            alwaysAudition ? String(format: loc("masthead.go.auditions"), label) : label)
    }

    /// The cue GO fires now, by number and name: also while the line above still names another, whose notes
    /// are being typed.
    private var fires = loc("masthead.standby.none")

    /// Double-GO protection (QLab 5, manual p. 100): a red border around the GO button while a GO
    /// would be ignored.
    func setGoProtection(_ on: Bool) {
        goProtectionShown = on
        // The flash belongs to the protection: it is gone when the protection is.
        if !on {
            flashEnd?.cancel()
            goFlash.alphaValue = 0
        }
        applyColours()
    }

    /// A GO came while protected: the area around the button flashes red and fades.
    func flashGo() {
        goFlashes += 1
        goFlash.alphaValue = 1
        // Held, then gone: the drawn state is what a shot or a test reads, so no animation hides it.
        flashEnd?.cancel()
        let end = DispatchWorkItem { [weak self] in self?.goFlash.alphaValue = 0 }
        flashEnd = end
        scheduleFlashEnd(flashDuration, end)
    }

    /// The GO button's text: white on its grey-violet fill in both appearances.
    static let goText = NSColor.white
    /// QLab's GO button: a grey-violet face with a green edge. Dark enough under white text to read in the
    /// light appearance too.
    static let goFill = NSColor(srgbRed: 0.43, green: 0.43, blue: 0.56, alpha: 1)
    /// The GO button's face while always audition is on: a blue white text reads on in both appearances.
    static let auditionFill = NSColor(srgbRed: 0.05, green: 0.40, blue: 0.87, alpha: 1)
    static let auditionEdge = NSColor(srgbRed: 0.45, green: 0.72, blue: 1, alpha: 1)
    /// The standby line's and notes' boxes: a step off the window's background in either appearance.
    static let boxFill = NSColor(name: nil) { a in
        a.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            ? NSColor(white: 0.30, alpha: 1) : NSColor(white: 0.90, alpha: 1)
    }

    /// Layer colours are fixed when set: they are resolved again whenever the appearance changes.
    private func applyColours() {
        effectiveAppearance.performAsCurrentDrawingAppearance {
            goButton.layer?.backgroundColor = (alwaysAudition ? Self.auditionFill : Self.goFill).cgColor
            // The green edge (a light blue one while GO auditions), red while double-GO protection is in force.
            let edge = alwaysAudition ? Self.auditionEdge : NSColor.systemGreen
            goButton.layer?.borderWidth = goProtectionShown ? 4 : 3
            goButton.layer?.borderColor = (goProtectionShown ? NSColor.systemRed : edge).cgColor
            standbyField.layer?.backgroundColor = Self.boxFill.cgColor
            notesScroll.needsDisplay = true
        }
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        applyColours()
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        applyColours()
    }

    private func applyEditable() {
        let on = !isLocked && cueID != nil
        notesView.isEditable = on
        notesView.isSelectable = on
        // The hint says notes can be typed here: none in Show Mode or with no cue standing by, as QLab 5.
        notesView.placeholder = on ? loc("masthead.notes.placeholder") : nil
        if !on, notesView.window?.firstResponder === notesView { notesView.window?.makeFirstResponder(nil) }
    }

    /// The cue whose notes are being typed: fixed when typing starts, so the text always goes to
    /// the cue it was typed for even if the playhead moves meanwhile.
    private var editingID: ModelID?

    /// Typing ended (or its text was taken): the masthead may now show the standby cue that came
    /// while the operator typed. The window re-reads it, since the cue may have changed or gone.
    var onEditingEnded: (() -> Void)?
    /// Notes committed with Return or a click away, until the engine has answered: the field keeps
    /// them meanwhile, so the cue's old text is not drawn between the commit and the model's change.
    private var committing: (id: ModelID, text: String)?

    /// The commit of `id`'s notes was answered (saved or refused): the field shows what the cue holds.
    func notesCommitDone(_ id: ModelID) {
        if committing?.id == id { committing = nil }
    }

    /// The text last handed over by `pendingNotes`.
    private var handedOver: String?

    /// The list GO fires while the window shows another; nil: the one shown.
    private(set) var goList: String?

    /// The standing-by cue's words: the whole line unless GO is on another list.
    private var standing = loc("masthead.standby.none")

    /// The room and the words may both have changed: the line is fitted again before it is laid out.
    override func layout() {
        drawStandby()
        super.layout()
    }

    /// The standby line as it fits now.
    private func drawStandby() {
        var (text, size) = (standing, metrics.standbyFontSize)
        if let goList {
            // The row's margins and gap, the box's inset and the cell's own at each side.
            let room = bounds.width - 2 * 12 - metrics.goSize.width - 12 - 2 * (StandbyField.inset.width + 2)
            // Not laid out yet: whole.
            let width = bounds.width > 0 ? room : .greatestFiniteMagnitude
            (text, size) = Self.elsewhere(list: goList, cue: standing, width: width, size: size)
        }
        if standbyField.font?.pointSize != size { standbyField.font = .systemFont(ofSize: size) }
        if standbyField.stringValue != text { standbyField.stringValue = text }
    }

    /// The line while GO is on another list, and its size, for a room `width` wide. The cue GO fires is what
    /// must be read, its number first: the list's name is cut in the middle to what the cue leaves it, down to
    /// its ends; then the line is set smaller, down to its size in Edit Mode.
    static func elsewhere(list: String, cue: String, width: CGFloat, size: CGFloat) -> (text: String, size: CGFloat) {
        func line(_ name: String) -> String { String(format: loc("masthead.standby.otherList"), name, cue) }
        func wide(_ text: String, _ size: CGFloat) -> CGFloat {
            (text as NSString).size(withAttributes: [.font: NSFont.systemFont(ofSize: size)]).width
        }
        // A point to spare: the line laid out whole is rounded up.
        let width = width - 1
        let leastLetters = 3
        let least = line(WorkspaceSettingsModel.middleCut(list, limit: leastLetters))
        var size = size
        while size > MastheadMetrics.editStandbyFont, wide(least, size) > width {
            size = max(size - 1, MastheadMetrics.editStandbyFont)
        }
        let name = LevelMatrixView.middleCut(
            list, width: width - wide(line(""), size), font: .systemFont(ofSize: size))
        return (name.count < leastLetters ? least : line(name), size)
    }

    /// Shows `cue` as standing by; `goList` names its list when the window shows another one, so the line
    /// always says what GO starts. While notes are being typed for another cue the masthead keeps
    /// showing that cue, the text and the focus: a Space typed next must go into the text, not fire
    /// GO. The new standby cue is shown once typing ends.
    func show(standby cue: Cue?, name: String? = nil, goList: String? = nil) {
        let words = cue.map { cue in
            [cue.number, name ?? CueKindStyle.kindLabel(cue.kindType)].compactMap { $0 }
                .filter { !$0.isEmpty }
                .joined(separator: " \u{00B7} ")
        }
        fires = words ?? loc("masthead.standby.none")
        nameGo()
        if let editing = editingID, editing != cue?.id { return }
        let changed = cueID != cue?.id
        cueID = cue?.id
        standing = fires
        self.goList = goList
        drawStandby()
        standbyField.toolTip = goList.map { String(format: loc("go.elsewhere"), $0) }
        standbyField.textColor = goList == nil ? .labelColor : MarkColour.caution
        var notes = cue?.raw["notes"]?.stringValue ?? ""
        var runs = cue?.raw["notes_runs"]?.arrayValue ?? []
        if let held = committing, held.id == cue?.id {
            if notes == held.text { committing = nil } else { (notes, runs) = (held.text, notesView.styledRuns) }
        }
        if changed || editingID == nil { notesView.show(text: notes, runs: runs) }
        applyEditable()
    }

    /// Escape, Return and Tab end editing (the text is committed by the end-of-editing that follows)
    /// and give focus back, so Space fires GO again and the arrow keys work. Shift-Return types a
    /// new line.
    func textView(_ textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.cancelOperation(_:)) || textView.endsNotesTyping(selector) else {
            return false
        }
        window?.makeFirstResponder(nil)
        return true
    }

    func textDidBeginEditing(_ notification: Notification) {
        editingID = cueID
        handedOver = nil
    }

    func textDidEndEditing(_ notification: Notification) {
        guard let id = editingID else { return }
        editingID = nil
        if !isLocked {
            committing = (id, notesView.string)
            onCommitNotes?(id, notesView.string)
        }
        onEditingEnded?()
    }

    /// Notes typed and not yet handed over, for Show Mode, Save, Close, Quit and every edit command.
    /// The typing goes on (the focus stays, and AppKit reports no new start of editing), so the cue
    /// being typed for stays too: what is typed next goes to it, and the end of editing sends the
    /// whole text. Nil once handed over and unchanged, as sending it runs this again.
    func pendingNotes() -> (id: ModelID, text: String)? {
        guard let id = editingID, !isLocked, notesView.string != handedOver else { return nil }
        handedOver = notesView.string
        return (id, notesView.string)
    }

    /// The text handed over was refused or could not be sent, and the operator has the notice with
    /// Copy Text: the typing ends and the field shows what the cue holds, as the inspector's does.
    func endTypingAfterRefusal() {
        editingID = nil
        handedOver = nil
        if window?.firstResponder === notesView { window?.makeFirstResponder(nil) }
        onEditingEnded?()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }
}

/// The GO button, laid out by its frame so its edges are the ones the standby and notes fields line up with.
final class GoButton: NSButton {
    override var alignmentRectInsets: NSEdgeInsets { NSEdgeInsets() }
}

/// The standby line: the cue's number and name in a filled box with room inside it.
final class StandbyField: NSTextField {
    static let inset = NSSize(width: 6, height: standbyFieldInset)
    /// The font of a line that fits: the box keeps its height when a longer one is set smaller.
    var fullFont: NSFont = .systemFont(ofSize: 13) {
        didSet {
            font = fullFont
            lineHeight = super.intrinsicContentSize.height
            invalidateIntrinsicContentSize()
        }
    }
    private var lineHeight: CGFloat?

    init() {
        super.init(frame: .zero)
        cell = StandbyCell(textCell: "")
        isEditable = false
        isSelectable = false
        isBordered = false
        drawsBackground = false
        wantsLayer = true
        layer?.cornerRadius = 3
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var intrinsicContentSize: NSSize {
        let size = super.intrinsicContentSize
        return NSSize(width: size.width, height: (lineHeight ?? size.height) + 2 * Self.inset.height)
    }

    override var alignmentRectInsets: NSEdgeInsets { NSEdgeInsets() }

    private final class StandbyCell: NSTextFieldCell {
        override func drawingRect(forBounds rect: NSRect) -> NSRect {
            let room = super.drawingRect(
                forBounds: rect.insetBy(dx: StandbyField.inset.width, dy: StandbyField.inset.height))
            // A line set smaller than the box is made for stands in its middle.
            guard let font else { return room }
            let spare = room.height - (font.ascender - font.descender + font.leading).rounded(.up)
            return spare > 4 ? room.insetBy(dx: 0, dy: (spare / 2).rounded(.down)) : room
        }
    }
}

/// The notes box: filled and outlined by its own drawing, so it looks the same in both modes (a layer set on
/// a scroll view is replaced when AppKit makes its own).
final class BoxedScrollView: NSScrollView {
    /// Laid out by its frame, like the standby field beside it: AppKit's own alignment insets made it narrower.
    override var alignmentRectInsets: NSEdgeInsets { NSEdgeInsets() }

    override func draw(_ dirtyRect: NSRect) {
        let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 3, yRadius: 3)
        MastheadView.boxFill.setFill()
        path.fill()
        NSColor.separatorColor.setStroke()
        path.lineWidth = 1
        path.stroke()
        super.draw(dirtyRect)
    }
}
