// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The editing area of the Text tab: styled text on black. The font panel's changes are sent on to the panel:
/// with characters selected they restyle those, otherwise the font chosen is the cue's own.
final class TextEditorView: NSTextView {
    var onFontChange: ((NSFontManager) -> Void)?
    /// Edit > Format, asked while this area has the keys.
    var onFormat: ((TextFormat) -> Void)?

    override func changeFont(_ sender: Any?) {
        guard let manager = sender as? NSFontManager else { return }
        onFontChange?(manager)
    }
}

/// Words and their styled parts sent to the engine and not yet answered.
private struct SentText: Equatable {
    var text: String
    var runs: [JSONValue]

    init(text: String, runs: [JSONValue]) {
        self.text = text
        self.runs = StyledText.canonical(runs)
    }
}

/// The Text tab (QLab 5 manual pp. 222-224; UI map `inspector.text.text`): an editing area drawn black with
/// the text in the cue's font, size, colour and alignment and its styled parts in theirs (one Text cue holds
/// several styles, p. 223; Edit > Format restyles the selected characters), and under it the controls that
/// style the cue as a whole: the font panel, the text and background colours, the four alignments, the width with the size
/// the picture comes out at, the line spacing and the preview zoom. The zoom only scales the editing area.
@MainActor
final class TextPanel: NSObject, NSTextViewDelegate, NSTextFieldDelegate {
    let view = NSView()
    let textView = TextEditorView()
    let scroll = NSScrollView()
    let fontButton = NSButton(title: "", target: nil, action: nil)
    let fontNote = NSTextField(labelWithString: "")
    let colourWell = NSColorWell()
    let backgroundWell = NSColorWell()
    let backgroundClear = NSButton(title: "", target: nil, action: nil)
    let alignment = NSSegmentedControl()
    let widthField = NSTextField()
    let sizeLabel = NSTextField(labelWithString: "")
    let spacingField = NSTextField()
    let spacingStepper = NSStepper()
    let zoomPopup = NSPopUpButton()

    /// The preview zooms, in percent.
    static let zooms = [25, 50, 75, 100, 150, 200, 300, 400]

    /// The fields to set on the shown cue, and the key edits of one gesture are merged under (nil: none).
    var onEdit: (([String: JSONValue], String?) -> Void)?
    /// Says why an edit was not made (a width that is not a number above zero).
    var onRefuse: ((String) -> Void)?
    /// The cue shown, and what it holds now.
    private(set) var shownCue: ModelID?
    private(set) var spec = TextSpec()
    /// What was typed and sent that the engine has not yet answered with.
    private var sentTexts: [SentText] = []
    /// The style the editing area's characters were last laid in: what its styled parts are read against.
    private var laidBase = TextSpec().base(editor: true)
    /// A change to the selected characters' style is under way (Format, the font or colour panel): it is sent
    /// as its own undo step, merged only under this key (a panel's drag).
    private var formatting = false
    private var formatKey: String?
    /// The preview zoom: a view only, never sent and never saved.
    private(set) var zoom = 1.0
    var isLocked = false {
        didSet { applyLock() }
    }

    override init() {
        super.init()
        build()
    }

    private func build() {
        textView.onFormat = { [weak self] in self?.perform(format: $0) }
        textView.isRichText = true
        textView.importsGraphics = false
        textView.allowsUndo = false
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.isAutomaticSpellingCorrectionEnabled = false
        textView.drawsBackground = true
        textView.insertionPointColor = .white
        textView.textContainerInset = NSSize(width: 4, height: 4)
        textView.isHorizontallyResizable = false
        textView.isVerticallyResizable = true
        textView.minSize = NSSize(width: 0, height: 0)
        textView.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        textView.autoresizingMask = [.width]
        textView.delegate = self
        textView.onFontChange = { [weak self] manager in self?.changeFont(manager) }
        textView.setAX("inspector-text-view", label: loc("inspector.text.editor"))
        scroll.documentView = textView
        scroll.contentView.postsBoundsChangedNotifications = true
        scroll.contentView.postsFrameChangedNotifications = true
        NotificationCenter.default.addObserver(
            forName: NSView.frameDidChangeNotification, object: scroll.contentView, queue: .main
        ) { [weak self] _ in MainActor.assumeIsolated { self?.fitWidth() } }
        scroll.hasVerticalScroller = true
        // Always there, so text running past the editor is plainly more to scroll to.
        scroll.autohidesScrollers = false
        scroll.scrollerStyle = .legacy
        scroll.borderType = .noBorder
        scroll.drawsBackground = true
        scroll.backgroundColor = .black
        scroll.translatesAutoresizingMaskIntoConstraints = false

        fontButton.title = "Aa"
        fontButton.bezelStyle = .texturedRounded
        fontButton.toolTip = loc("inspector.text.font")
        fontButton.setAX("inspector-text-font", label: loc("inspector.text.font"))
        fontButton.target = self
        fontButton.action = #selector(fontClicked)
        fontNote.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        fontNote.textColor = .systemOrange
        fontNote.lineBreakMode = .byTruncatingTail
        fontNote.setAX("inspector-text-font-note")
        fontNote.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)

        colourWell.setAX("inspector-text-colour", label: loc("inspector.text.colour"))
        colourWell.toolTip = loc("inspector.text.colour")
        colourWell.target = self
        colourWell.action = #selector(colourChanged(_:))
        backgroundWell.setAX("inspector-text-background", label: loc("inspector.text.background"))
        backgroundWell.toolTip = loc("inspector.text.background")
        backgroundWell.target = self
        backgroundWell.action = #selector(backgroundChanged(_:))
        for well in [colourWell, backgroundWell] {
            well.widthAnchor.constraint(equalToConstant: 34).isActive = true
            well.heightAnchor.constraint(equalToConstant: 22).isActive = true
        }
        backgroundClear.isBordered = false
        backgroundClear.image = Icon.fieldClear.image(loc("inspector.text.noBackground"), compact: true)
        backgroundClear.imagePosition = .imageOnly
        backgroundClear.toolTip = loc("inspector.text.noBackground")
        backgroundClear.setAX("inspector-text-background-clear", label: loc("inspector.text.noBackground"))
        backgroundClear.target = self
        backgroundClear.action = #selector(backgroundCleared)

        alignment.segmentCount = 4
        alignment.trackingMode = .selectOne
        alignment.segmentStyle = .texturedRounded
        for (i, (icon, key)) in [
            (Icon.alignLeft, "left"), (.alignCentre, "centre"), (.alignJustified, "justified"), (.alignRight, "right"),
        ].enumerated() {
            alignment.setImage(icon.image(loc("inspector.text.align.\(key)"), compact: true), forSegment: i)
            alignment.setWidth(28, forSegment: i)
            alignment.setToolTip(loc("inspector.text.align.\(key)"), forSegment: i)
        }
        alignment.target = self
        alignment.action = #selector(alignChanged(_:))
        alignment.setAX("inspector-text-align", label: loc("inspector.text.align"))

        widthField.alignment = .center
        widthField.placeholderString = loc("inspector.text.auto")
        widthField.widthAnchor.constraint(equalToConstant: 76).isActive = true
        widthField.delegate = self
        widthField.target = self
        widthField.action = #selector(widthCommitted)
        widthField.setAX("inspector-text-width", label: loc("inspector.text.width"))
        sizeLabel.setAX("inspector-text-size", label: loc("inspector.text.size.ax"))
        sizeLabel.textColor = .secondaryLabelColor
        sizeLabel.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        sizeLabel.setContentCompressionResistancePriority(.required, for: .horizontal)

        spacingField.alignment = .center
        spacingField.widthAnchor.constraint(equalToConstant: 44).isActive = true
        spacingField.delegate = self
        spacingField.target = self
        spacingField.action = #selector(spacingCommitted)
        spacingField.setAX("inspector-text-spacing", label: loc("inspector.text.spacing"))
        spacingStepper.minValue = 0.1
        spacingStepper.maxValue = 10
        spacingStepper.increment = 0.1
        spacingStepper.valueWraps = false
        spacingStepper.target = self
        spacingStepper.action = #selector(spacingStepped)
        spacingStepper.setAX("inspector-text-spacing-stepper", label: loc("inspector.text.spacing"))

        for z in Self.zooms { zoomPopup.addItem(withTitle: "\(z)%") }
        zoomPopup.selectItem(at: Self.zooms.firstIndex(of: 100) ?? 0)
        zoomPopup.target = self
        zoomPopup.action = #selector(zoomChosen)
        zoomPopup.setAX("inspector-text-zoom", label: loc("inspector.text.preview"))

        func small(_ s: String) -> NSTextField {
            let l = NSTextField(labelWithString: s)
            l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            l.textColor = .secondaryLabelColor
            return l
        }
        for c in [widthField, spacingField, zoomPopup] as [NSControl] {
            c.controlSize = .small
            c.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let bar = NSStackView(views: [
            fontButton, colourWell, backgroundWell, backgroundClear, alignment, small(loc("inspector.text.width")),
            widthField, sizeLabel, fontNote, spacer, small(loc("inspector.text.spacing")), spacingField,
            spacingStepper, small(loc("inspector.text.preview")), zoomPopup,
        ])
        bar.orientation = .horizontal
        bar.alignment = .centerY
        bar.spacing = 8
        bar.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        view.addSubview(bar)
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: view.topAnchor, constant: 8),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -12),
            bar.topAnchor.constraint(equalTo: scroll.bottomAnchor, constant: 8),
            bar.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
            bar.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -12),
            bar.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -8),
            scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 40),
        ])
    }

    // MARK: Showing the cue

    /// Puts the cue's text and style in the controls. The editing area keeps what is typed while it holds
    /// the keys (the engine's answer is the same text), so a key is never lost to a redraw.
    func render(cue: ModelID, kind: JSONValue?) {
        let newCue = shownCue != cue
        shownCue = cue
        spec = TextSpec(kind: kind)
        // While the keys are held the engine's answers to what was typed come back as the same text; any other
        // text (an undo or redo, another window's edit) is the cue's and replaces what is shown.
        var echo = false
        if let i = sentTexts.firstIndex(of: SentText(text: spec.text, runs: spec.runs)), !newCue {
            sentTexts.removeFirst(i + 1)
            echo = true
        } else {
            sentTexts.removeAll()
        }
        let editing = textView.window?.firstResponder === textView && !newCue && echo
        restyle(text: editing ? nil : spec.text, runs: editing ? nil : spec.runs)
        colourWell.color = spec.textColour
        backgroundWell.color = spec.backgroundColour ?? .black
        backgroundClear.isEnabled = spec.background != nil && !isLocked
        alignment.selectedSegment = TextSpec.aligns.firstIndex(of: spec.align) ?? 1
        let typing = widthField.currentEditor() != nil
        if !typing { widthField.stringValue = spec.width.map(Self.number) ?? "" }
        if spacingField.currentEditor() == nil { spacingField.stringValue = Self.number(spec.lineSpacing) }
        spacingStepper.doubleValue = spec.lineSpacing
        if let size = spec.pictureSize() {
            sizeLabel.stringValue = String(format: loc("inspector.text.size"), Int(size.width), Int(size.height))
        } else {
            sizeLabel.stringValue = loc("inspector.text.sizeInvalid")
        }
        fontNote.stringValue =
            spec.installedFont() == nil ? String(format: loc("inspector.text.fontMissing"), spec.font) : ""
        applyLock()
    }

    /// The editing area drawn as the cue's style says at the preview zoom: black behind the text (the
    /// cue's background colour behind the lines only), the text in its font, colour and alignment, and its
    /// styled parts over it. `text` and `runs` nil: the words and parts the area holds, laid again (a zoom,
    /// a change to the cue's own style while typing).
    private func restyle(text: String? = nil, runs: [JSONValue]? = nil) {
        guard let storage = textView.textStorage else { return }
        let parts = runs ?? StyledText.runs(of: storage, base: laidBase)
        let base = spec.base(scale: zoom, editor: true)
        laidBase = base
        // The editing area stays black; the cue's background is drawn behind the text only, as on the stage.
        textView.backgroundColor = .black
        let wanted = StyledText.attributed(text ?? textView.string, runs: parts, base: base)
        if !storage.isEqual(to: wanted) {
            let selection = textView.selectedRange()
            storage.setAttributedString(wanted)
            let end = storage.length
            let start = min(selection.location, end)
            textView.setSelectedRange(NSRange(location: start, length: min(selection.length, end - start)))
        }
        if storage.length == 0 || textView.window?.firstResponder !== textView {
            textView.typingAttributes = base.attributes
        }
        textView.defaultParagraphStyle = spec.paragraph
        fitWidth()
    }

    /// The styled parts the editing area holds, as the engine stores them.
    var currentRuns: [JSONValue] { textView.textStorage.map { StyledText.runs(of: $0, base: laidBase) } ?? [] }

    /// Wraps the editing area at the cue's Width, as the stage does (centred in the editor); with an auto width
    /// it wraps at the editor's own width.
    func fitWidth() {
        guard let container = textView.textContainer else { return }
        let available = scroll.contentSize.width
        if let width = spec.width, width >= 1 {
            let picture = CGFloat(width.rounded()) * CGFloat(zoom)
            container.widthTracksTextView = false
            container.lineFragmentPadding = 0
            container.size = NSSize(width: picture, height: TextSpec.unbounded)
            textView.textContainerInset = NSSize(width: max(4, ((available - picture) / 2).rounded(.down)), height: 4)
        } else {
            container.widthTracksTextView = true
            container.lineFragmentPadding = 5
            textView.textContainerInset = NSSize(width: 4, height: 4)
        }
    }

    static func number(_ v: Double) -> String {
        var text = String(format: "%.3f", v)
        while text.hasSuffix("0") { text.removeLast() }
        if text.hasSuffix(".") { text.removeLast() }
        return text
    }

    private func applyLock() {
        for c in [fontButton, colourWell, backgroundWell, alignment, widthField, spacingField, spacingStepper]
            as [NSControl]
        {
            c.isEnabled = !isLocked
        }
        backgroundClear.isEnabled = !isLocked && spec.background != nil
        textView.isEditable = !isLocked
        // The zoom is a view only: it works in Show Mode too.
        zoomPopup.isEnabled = true
    }

    // MARK: Editing

    func textDidChange(_ notification: Notification) {
        guard !isLocked, let cue = shownCue else { return }
        let runs = currentRuns
        // Styled text pasted from elsewhere keeps only what a Text cue stores, in the cue's alignment: what is
        // shown is what the stage draws. Never while a character is being composed.
        if !textView.hasMarkedText() { restyle(runs: runs) }
        sentTexts.append(SentText(text: textView.string, runs: runs))
        if sentTexts.count > 100 { sentTexts.removeFirst() }
        onEdit?(
            ["text": .string(textView.string), "runs": .array(runs)],
            formatting ? formatKey : "text.typing:\(cue.raw)")
    }

    /// A change to the selected characters' style, sent as its own step (`key`: merged with others under it).
    private func formatSelection(key: String? = nil, _ body: () -> Void) {
        formatting = true
        formatKey = key
        body()
        formatting = false
        formatKey = nil
    }

    @objc private func fontClicked() {
        guard !isLocked else { return }
        let manager = NSFontManager.shared
        manager.target = self
        manager.setSelectedFont(spec.drawnFont(), isMultiple: false)
        NSFontPanel.shared.orderFront(nil)
    }

    /// The font panel's choice, sent to us as the font manager's target or through the editing area: the
    /// selected characters' fonts, or with none selected the cue's own.
    @objc func changeFont(_ sender: NSFontManager?) {
        guard let manager = sender, !isLocked, let cue = shownCue else { return }
        if textView.selectedRange().length > 0, textView.window?.firstResponder === textView {
            formatSelection(key: "text.font:\(cue.raw)") {
                SelectionFormat.restyleFonts(in: textView, range: textView.selectedRange(), base: laidBase) {
                    manager.convert($0)
                }
            }
            return
        }
        // Converted from the cue's own font (the panel shows its size, not the zoomed one).
        apply(font: manager.convert(spec.drawnFont()))
    }

    /// Edit > Format on the cue being edited: with characters selected, those characters (the alignments are
    /// always the cue's: all its text shares one); with none, the cue's own style as a whole, the same fields
    /// the controls under the editing area set.
    func perform(format: TextFormat) {
        guard !isLocked, shownCue != nil else { return }
        if textView.selectedRange().length > 0, format.align == nil {
            if format == .showColours { return showColourPanel() }
            return formatSelection { SelectionFormat.apply(format, to: textView, base: laidBase) }
        }
        switch format {
        case .showFonts: fontClicked()
        case .bold: apply(font: spec.fontToggling(.boldFontMask))
        case .italic: apply(font: spec.fontToggling(.italicFontMask))
        case .underline: break  // a Text cue has no underline to store
        case .bigger, .smaller:
            let size = spec.steppedSize(bigger: format == .bigger)
            if size != spec.size { onEdit?(["font_size": .double(size)], nil) }
        case .showColours: showColourPanel()
        case .copyStyle: TextStyleBoard.shared.copy(spec)
        case .pasteStyle:
            if let style = TextStyleBoard.shared.cueFields { onEdit?(style, nil) }
        case .alignLeft, .alignCentre, .alignRight:
            if let align = format.align, align != spec.align { onEdit?(["align": .string(align)], nil) }
        }
    }

    /// Format > Show Colors: the colour panel's choice is the selected characters' colour, or with none
    /// selected the cue's text colour.
    private func showColourPanel() {
        let range = textView.selectedRange()
        let storage = textView.textStorage
        let colour =
            range.length > 0 && range.location < (storage?.length ?? 0)
            ? storage?.attribute(.foregroundColor, at: range.location, effectiveRange: nil) as? NSColor
                ?? spec.textColour : spec.textColour
        SelectionColour.shared.open(
            for: textView, colour: colour,
            selection: { [weak self] colour in
                guard let self, !self.isLocked, let cue = self.shownCue else { return }
                self.formatSelection(key: "text.colour:\(cue.raw)") {
                    SelectionFormat.setColour(colour, in: self.textView)
                }
            },
            whole: { [weak self] colour in
                guard let self, !self.isLocked, let cue = self.shownCue,
                    TextSpec.hex(colour) != TextSpec.hex(self.spec.textColour)
                else { return }
                self.onEdit?(["text_colour": .string(TextSpec.hex(colour))], "text.colour:\(cue.raw)")
            })
    }

    /// A font chosen in the font panel: its name and size are the cue's.
    func apply(font: NSFont) {
        guard !isLocked else { return }
        onEdit?(["font": .string(font.fontName), "font_size": .double((font.pointSize * 100).rounded() / 100)], nil)
    }

    @objc private func colourChanged(_ sender: NSColorWell) {
        guard !isLocked, let cue = shownCue else { return }
        onEdit?(["text_colour": .string(TextSpec.hex(sender.color))], "text.colour:\(cue.raw)")
    }

    @objc private func backgroundChanged(_ sender: NSColorWell) {
        guard !isLocked, let cue = shownCue else { return }
        onEdit?(["background": .string(TextSpec.hex(sender.color))], "text.background:\(cue.raw)")
    }

    @objc private func backgroundCleared() {
        guard !isLocked else { return }
        onEdit?(["background": .null], nil)
    }

    @objc private func alignChanged(_ sender: NSSegmentedControl) {
        guard !isLocked, TextSpec.aligns.indices.contains(sender.selectedSegment) else { return }
        onEdit?(["align": .string(TextSpec.aligns[sender.selectedSegment])], nil)
    }

    /// The width typed: nothing or "auto" is as wide as the text; a number above zero is the picture's width in
    /// pixels. Anything else is refused and the field shows the width the cue has.
    @objc private func widthCommitted() {
        let text = widthField.stringValue.trimmingCharacters(in: .whitespaces)
        if text.isEmpty || text.lowercased() == loc("inspector.text.auto").lowercased() || text.lowercased() == "auto" {
            if spec.width != nil { onEdit?(["width": .null], nil) }
            widthField.stringValue = spec.width.map(Self.number) ?? ""
            return
        }
        guard let value = Double(text), value.isFinite, value > 0 else {
            widthField.stringValue = spec.width.map(Self.number) ?? ""
            onRefuse?(loc("inspector.text.widthRefused"))
            return
        }
        guard value <= TextSpec.maxWidth else {
            widthField.stringValue = spec.width.map(Self.number) ?? ""
            onRefuse?(loc("inspector.text.widthTooWide"))
            return
        }
        if spec.width != value { onEdit?(["width": .double(value)], nil) }
    }

    @objc private func spacingCommitted() {
        guard let value = Double(spacingField.stringValue.trimmingCharacters(in: .whitespaces)), value.isFinite,
            (0.1...10).contains(value)
        else {
            spacingField.stringValue = Self.number(spec.lineSpacing)
            onRefuse?(loc("inspector.text.spacingRefused"))
            return
        }
        if spec.lineSpacing != value { onEdit?(["line_spacing": .double(value)], nil) }
    }

    @objc private func spacingStepped() {
        guard !isLocked, let cue = shownCue else { return }
        let value = (spacingStepper.doubleValue * 10).rounded() / 10
        spacingField.stringValue = Self.number(value)
        onEdit?(["line_spacing": .double(value)], "text.spacing:\(cue.raw)")
    }

    /// The preview zoom: the editing area scales, nothing is sent and nothing is saved.
    @objc private func zoomChosen() {
        let i = zoomPopup.indexOfSelectedItem
        guard Self.zooms.indices.contains(i) else { return }
        zoom = Double(Self.zooms[i]) / 100
        restyle()
    }

    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? NSTextField else { return }
        if field === widthField { widthCommitted() } else if field === spacingField { spacingCommitted() }
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        control.endTyping(by: selector)
    }
}

extension InspectorViewController {
    /// The Text tab, with the cue's style sent as fields of its kind.
    func textTab() -> NSTabViewItem {
        let p = textPanel
        p.onEdit = { [weak self] fields, coalesce in self?.sendText(fields, coalesce: coalesce) }
        p.onRefuse = { [weak self] message in self?.showRefusal(message) }
        let item = NSTabViewItem(identifier: "text")
        item.label = loc("inspector.tab.text")
        item.view = p.view
        return item
    }

    /// The Video FX tab: present for a Text cue as QLab 5's is, with nothing to set yet.
    func videoFxTab() -> NSTabViewItem {
        let note = NSTextField(wrappingLabelWithString: loc("inspector.videoFx.none"))
        note.textColor = .secondaryLabelColor
        note.setAX("inspector-video-fx-note")
        let content = NSView()
        note.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(note)
        NSLayoutConstraint.activate([
            note.topAnchor.constraint(equalTo: content.topAnchor, constant: 12),
            note.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 12),
            note.trailingAnchor.constraint(lessThanOrEqualTo: content.trailingAnchor, constant: -12),
        ])
        let item = NSTabViewItem(identifier: "videoFx")
        item.label = loc("inspector.tab.videoFx")
        item.view = content
        return item
    }

    func renderText(_ cue: Cue) {
        guard cue.kindType == "text" else { return }
        textPanel.isLocked = isLocked
        textPanel.render(cue: cue.id, kind: cue.raw["kind"])
    }

    /// Sets the Text cue's fields: one undo step each (typing, a colour drag and the spacing stepper merge).
    func sendText(_ fields: [String: JSONValue], coalesce: String?) {
        guard !isLocked, let cue = cueForEdit, cue.kindType == "text" else { return }
        messageLabel.stringValue = ""
        send(
            .setProperty(cue.id, .kindFields(fields)), cue: cue.id,
            key: "text.\(fields.keys.sorted().joined(separator: ","))", revert: [], coalesce: coalesce,
            refusedAs: loc("inspector.text.refused"))
        // Shown at once, so the size beside the width follows the edit before the engine answers.
        if let cue = cueForEdit, let model = store.model {
            renderText(cue)
            renderGeometry(cue, model: model)
        }
    }
}
