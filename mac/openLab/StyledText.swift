// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A text's own style, against which its styled parts are read and drawn: a Text cue's font, size, colours
/// (QLab 5 manual p. 223: one Text cue holds several styles), or the notes field's (p. 127: notes can be
/// styled). `scale` is the drawn size of one stored size unit: the Text tab's preview zoom, or a notes field
/// drawn larger than the standard notes size.
struct TextBase {
    /// The font drawn, at the drawn size.
    var font: NSFont
    var colour: NSColor
    /// Behind the characters, or nil: none.
    var background: NSColor?
    var scale: Double = 1
    /// A Text cue's alignment and line spacing, for all its text.
    var paragraph: NSParagraphStyle?

    /// The size the base is stored at.
    var storedSize: Double { Double(font.pointSize) / scale }

    /// The notes' standard size: a stored notes size is in points at it.
    static let notesSize = Double(NSFont.systemFontSize)

    /// The notes field's base at `size` points.
    static func notes(size: Double) -> TextBase {
        TextBase(
            font: .systemFont(ofSize: CGFloat(size)), colour: .labelColor, background: nil, scale: size / notesSize)
    }

    /// The base attributes.
    var attributes: [NSAttributedString.Key: Any] {
        var a: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: colour]
        if let background { a[.backgroundColor] = background }
        if let paragraph { a[.paragraphStyle] = paragraph }
        return a
    }
}

/// Styled parts of a text as the engine stores them (core's `TextRun`: a UTF-16 range and only what differs
/// from the text's own style), read from and laid onto an attributed string.
enum StyledText {
    /// Most parts one text holds (core's `MAX_TEXT_RUNS`); the rest are dropped rather than refused.
    static let maxRuns = 1024

    /// `text` in `base` with `runs` laid over it; a part outside the text is skipped.
    static func attributed(_ text: String, runs: [JSONValue], base: TextBase) -> NSAttributedString {
        let out = NSMutableAttributedString(string: text, attributes: base.attributes)
        lay(runs, on: out, base: base)
        return out
    }

    /// Lays `runs` onto `storage`, whose text is the one they were counted in.
    static func lay(_ runs: [JSONValue], on storage: NSMutableAttributedString, base: TextBase) {
        let length = storage.length
        for run in runs {
            guard let a = run["start"]?.doubleValue, let n = run["length"]?.doubleValue, a >= 0, n > 0,
                a + n <= Double(length)
            else { continue }
            let range = NSRange(location: Int(a), length: Int(n))
            if run["font"] != nil || run["font_size"] != nil || run["bold"] == .bool(true)
                || run["italic"] == .bool(true)
            {
                storage.addAttribute(.font, value: font(of: run, base: base), range: range)
            }
            if let hex = run["colour"]?.stringValue, let c = TextSpec.nsColour(hex) {
                storage.addAttribute(.foregroundColor, value: c, range: range)
            }
            if let hex = run["background"]?.stringValue, let c = TextSpec.nsColour(hex) {
                storage.addAttribute(.backgroundColor, value: c, range: range)
            }
            if run["underline"] == .bool(true) {
                storage.addAttribute(.underlineStyle, value: NSUnderlineStyle.single.rawValue, range: range)
            }
        }
    }

    /// A part's font at the drawn size: its own (or the base's) face, made bold or italic by its family where
    /// it asks; a face this Mac lacks is the base's family at that size.
    static func font(of run: JSONValue, base: TextBase) -> NSFont {
        let stored = run["font_size"]?.doubleValue ?? base.storedSize
        let size = CGFloat(max(1, stored * base.scale))
        let manager = NSFontManager.shared
        var font =
            run["font"]?.stringValue.flatMap { NSFont(name: $0, size: size) }
            ?? manager.convert(base.font, toSize: size)
        if run["bold"] == .bool(true) { font = manager.convert(font, toHaveTrait: .boldFontMask) }
        if run["italic"] == .bool(true) { font = manager.convert(font, toHaveTrait: .italicFontMask) }
        return font
    }

    /// `runs` with every number a double, for comparing: a whole size the engine sends back reads as an integer.
    static func canonical(_ runs: [JSONValue]) -> [JSONValue] {
        runs.map { run in
            guard case .object(let fields) = run else { return run }
            return .object(
                fields.mapValues { value in
                    switch value {
                    case .int(let v): return .double(Double(v))
                    case .uint(let v): return .double(Double(v))
                    default: return value
                    }
                })
        }
    }

    static func same(_ a: NSColor, _ b: NSColor) -> Bool { a == b || TextSpec.hex(a) == TextSpec.hex(b) }

    /// The styled parts of `text`: each stretch whose attributes differ from `base`, as core stores them,
    /// neighbours that are alike joined.
    static func runs(of text: NSAttributedString, base: TextBase) -> [JSONValue] {
        var out: [[String: JSONValue]] = []
        var ranges: [NSRange] = []
        let manager = NSFontManager.shared
        let baseTraits = manager.traits(of: base.font)
        text.enumerateAttributes(in: NSRange(location: 0, length: text.length)) { attributes, range, _ in
            var run: [String: JSONValue] = [:]
            let font = attributes[.font] as? NSFont ?? base.font
            if font.fontName.hasPrefix(".") {
                // The system's own faces have no name to store: their bold and italic are traits.
                let traits = manager.traits(of: font)
                if traits.contains(.boldFontMask) && !baseTraits.contains(.boldFontMask) { run["bold"] = .bool(true) }
                if traits.contains(.italicFontMask) && !baseTraits.contains(.italicFontMask) {
                    run["italic"] = .bool(true)
                }
            } else if font.fontName != base.font.fontName {
                run["font"] = .string(font.fontName)
            }
            let size = min(1000, max(1, (Double(font.pointSize) / base.scale * 100).rounded() / 100))
            if abs(size - base.storedSize) >= 0.005 { run["font_size"] = .double(size) }
            if let c = attributes[.foregroundColor] as? NSColor, !same(c, base.colour) {
                run["colour"] = .string(TextSpec.hex(c))
            }
            if let c = attributes[.backgroundColor] as? NSColor, !(base.background.map { same(c, $0) } ?? false) {
                run["background"] = .string(TextSpec.hex(c))
            }
            if let u = attributes[.underlineStyle] as? Int, u != 0 { run["underline"] = .bool(true) }
            guard !run.isEmpty else { return }
            if let last = ranges.last, last.location + last.length == range.location, out.last == run {
                ranges[ranges.count - 1].length += range.length
            } else {
                out.append(run)
                ranges.append(range)
            }
        }
        return zip(out, ranges).prefix(maxRuns).map { run, range in
            var r = run
            r["start"] = .int(Int64(range.location))
            r["length"] = .int(Int64(range.length))
            return .object(r)
        }
    }
}

/// Edit > Format on the selected characters of a styled text area (a cue's notes, or a Text cue's text with a
/// range selected): each item restyles the selection only, as one change the area reports (`didChangeText`).
/// With nothing selected the style of what is typed next changes instead.
@MainActor
enum SelectionFormat {
    /// Applies `format` to `view`'s selection; false for an item this area does not take (the alignments,
    /// which belong to a Text cue as a whole).
    @discardableResult
    static func apply(_ format: TextFormat, to view: NSTextView, base: TextBase) -> Bool {
        let range = view.selectedRange()
        let manager = NSFontManager.shared
        switch format {
        case .bold, .italic:
            let trait: NSFontTraitMask = format == .bold ? .boldFontMask : .italicFontMask
            let on = !manager.traits(of: font(at: range, in: view, base: base)).contains(trait)
            restyleFonts(in: view, range: range, base: base) {
                on ? manager.convert($0, toHaveTrait: trait) : manager.convert($0, toNotHaveTrait: trait)
            }
        case .bigger, .smaller:
            restyleFonts(in: view, range: range, base: base) { font in
                let stored = Double(font.pointSize) / base.scale
                let stepped = TextSpec.steppedSize(stored, bigger: format == .bigger)
                return manager.convert(font, toSize: CGFloat(stepped * base.scale))
            }
        case .underline:
            let on = underlined(at: range, in: view) == false
            change(view, range) { storage, r in
                if on {
                    storage.addAttribute(.underlineStyle, value: NSUnderlineStyle.single.rawValue, range: r)
                } else {
                    storage.removeAttribute(.underlineStyle, range: r)
                }
            } typing: { typing in
                typing[.underlineStyle] = on ? NSUnderlineStyle.single.rawValue : nil
            }
        case .copyStyle:
            TextStyleBoard.shared.copy(
                font: font(at: range, in: view, base: base), scale: base.scale,
                colour: attributes(at: range, in: view)[.foregroundColor] as? NSColor ?? base.colour,
                underline: underlined(at: range, in: view))
        case .pasteStyle:
            guard let copied = TextStyleBoard.shared.copied else { return true }
            let font = NSFontManager.shared.convert(copied.font, toSize: CGFloat(copied.size * base.scale))
            change(view, range) { storage, r in
                storage.addAttribute(.font, value: font, range: r)
                storage.addAttribute(.foregroundColor, value: copied.colour, range: r)
                if copied.underline {
                    storage.addAttribute(.underlineStyle, value: NSUnderlineStyle.single.rawValue, range: r)
                } else {
                    storage.removeAttribute(.underlineStyle, range: r)
                }
            } typing: { typing in
                typing[.font] = font
                typing[.foregroundColor] = copied.colour
                typing[.underlineStyle] = copied.underline ? NSUnderlineStyle.single.rawValue : nil
            }
        case .showFonts:
            // The panel's changes come to the area holding the keys (`changeFont`), for its selection.
            manager.target = nil
            manager.setSelectedFont(font(at: range, in: view, base: base), isMultiple: false)
            NSFontPanel.shared.orderFront(nil)
        case .showColours:
            SelectionColour.shared.open(
                for: view, colour: attributes(at: range, in: view)[.foregroundColor] as? NSColor ?? base.colour,
                selection: { [weak view] colour in view.map { setColour(colour, in: $0) } })
        case .alignLeft, .alignCentre, .alignRight:
            return false
        }
        return true
    }

    /// Whether a character of `range` in `view` is drawn in a colour other than `colour`.
    static func differs(_ colour: NSColor, in view: NSTextView, _ range: NSRange) -> Bool {
        guard let storage = view.textStorage, NSMaxRange(range) <= storage.length else { return false }
        var differs = false
        storage.enumerateAttribute(.foregroundColor, in: range) { value, _, stop in
            if !StyledText.same(value as? NSColor ?? .textColor, colour) {
                differs = true
                stop.pointee = true
            }
        }
        return differs
    }

    /// Sets the text colour of `view`'s selection (the colour panel's choice).
    static func setColour(_ colour: NSColor, in view: NSTextView) {
        change(view, view.selectedRange()) { storage, r in
            storage.addAttribute(.foregroundColor, value: colour, range: r)
        } typing: { typing in
            typing[.foregroundColor] = colour
        }
    }

    /// Each font of the selection, as `convert` makes it (a font panel's change, Bold, Bigger).
    static func restyleFonts(in view: NSTextView, range: NSRange, base: TextBase, _ convert: (NSFont) -> NSFont) {
        change(view, range) { storage, r in
            storage.enumerateAttribute(.font, in: r) { value, sub, _ in
                storage.addAttribute(.font, value: convert(value as? NSFont ?? base.font), range: sub)
            }
        } typing: { typing in
            typing[.font] = convert(typing[.font] as? NSFont ?? base.font)
        }
    }

    /// One change to the selection's attributes, told to the area as an edit; with nothing selected, to the
    /// attributes the next characters typed take.
    private static func change(
        _ view: NSTextView, _ range: NSRange, _ body: (NSTextStorage, NSRange) -> Void,
        typing: (inout [NSAttributedString.Key: Any]) -> Void
    ) {
        guard range.length > 0 else {
            var attributes = view.typingAttributes
            typing(&attributes)
            view.typingAttributes = attributes
            return
        }
        guard let storage = view.textStorage, NSMaxRange(range) <= storage.length,
            view.shouldChangeText(in: range, replacementString: nil)
        else { return }
        storage.beginEditing()
        body(storage, range)
        storage.endEditing()
        view.didChangeText()
    }

    private static func attributes(at range: NSRange, in view: NSTextView) -> [NSAttributedString.Key: Any] {
        guard range.length > 0, let storage = view.textStorage, range.location < storage.length else {
            return view.typingAttributes
        }
        return storage.attributes(at: range.location, effectiveRange: nil)
    }

    static func font(at range: NSRange, in view: NSTextView, base: TextBase) -> NSFont {
        attributes(at: range, in: view)[.font] as? NSFont ?? base.font
    }

    private static func underlined(at range: NSRange, in view: NSTextView) -> Bool {
        ((attributes(at: range, in: view)[.underlineStyle] as? Int) ?? 0) != 0
    }
}

/// The colour panel's target for Format > Show Colors in a styled text area. It lives as long as the app: the
/// panel does not keep its target, and a styled text area taking the keys sets the panel's colour, which sends
/// the panel's action, so a target that went with its window would be called after it was freed.
@MainActor
final class SelectionColour: NSObject {
    static let shared = SelectionColour()
    /// The area the panel colours, and only while that area holds the keys.
    private(set) weak var view: NSTextView?
    private var selection: ((NSColor) -> Void)?
    /// With nothing selected: the text's own colour (a Text cue's); nil: what is typed next.
    private var whole: ((NSColor) -> Void)?

    /// Shows the colour panel at `colour` for `view`: `selection` colours its selected characters, `whole`
    /// the text as a whole when none are selected.
    func open(
        for view: NSTextView, colour: NSColor, selection: @escaping (NSColor) -> Void,
        whole: ((NSColor) -> Void)? = nil
    ) {
        self.view = view
        self.selection = selection
        self.whole = whole
        let panel = NSColorPanel.shared
        panel.setTarget(self)
        panel.setAction(#selector(changed(_:)))
        panel.color = colour
        panel.orderFront(nil)
    }

    /// The panel's colour. Taken only when it differs from what is drawn: the area sets the panel to its own
    /// colour as it takes the keys or its selection moves, and that must change nothing.
    @objc func changed(_ sender: NSColorPanel) {
        guard let view, view.isEditable, view.window?.firstResponder === view else { return }
        let colour = sender.color
        let range = view.selectedRange()
        if range.length > 0 {
            if SelectionFormat.differs(colour, in: view, range) { selection?(colour) }
        } else if let whole {
            whole(colour)
        } else {
            view.typingAttributes[.foregroundColor] = colour
        }
    }
}
