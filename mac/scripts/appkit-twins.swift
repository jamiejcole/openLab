// SPDX-License-Identifier: GPL-3.0-or-later
// Draws the AppKit controls the macOS app uses, one PNG per control and state, so the Windows app's
// own controls (engine/crates/app/examples/controls.rs, the same names and canvases) can be put
// beside them and compared. Also writes colours.txt: the system colours the app draws with, as sRGB
// in each appearance.
//
//   swift mac/scripts/appkit-twins.swift OUT_DIR [--active]
//
// Writes OUT_DIR/<dark|light>-<1|2>x-<sample>.png. Each canvas is filled with the window background
// and the control sits at a fixed frame in it. By default the window is never shown, and AppKit
// draws controls as in a window behind (grey default button and selection). With --active the
// script makes itself the active app and each window key (placed off every screen), so controls
// draw as in the front window; that takes the keys from other apps for a moment, so run it under
// the machine's mac-test lock.

import AppKit
import UniformTypeIdentifiers

final class KeyWindow: NSWindow {
    override var isKeyWindow: Bool { true }
    override var isMainWindow: Bool { true }
    override var canBecomeKey: Bool { true }
}

/// A view that draws an AppKit focus ring around its one subview, as the key view's ring looks.
final class FocusHost: NSView {
    weak var focused: NSView?
    override var isFlipped: Bool { true }
    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
    }
    func drawRing(in context: NSGraphicsContext) {
        guard let focused else { return }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        let origin = focused.frame.origin
        let transform = NSAffineTransform()
        transform.translateX(by: origin.x, yBy: origin.y)
        transform.concat()
        NSFocusRingPlacement.only.set()
        focused.drawFocusRingMask()
        NSGraphicsContext.restoreGraphicsState()
    }
}

struct Sample {
    var name: String
    var canvas: NSSize
    var frame: NSRect
    var focus = false
    var make: () -> NSView
}

func label(_ text: String, size: NSControl.ControlSize = .regular) -> NSTextField {
    let l = NSTextField(labelWithString: text)
    l.controlSize = size
    l.font = .systemFont(ofSize: NSFont.systemFontSize(for: size))
    return l
}

func button(
    _ title: String, bezel: NSButton.BezelStyle, size: NSControl.ControlSize = .regular,
    highlighted: Bool = false, enabled: Bool = true, isDefault: Bool = false
) -> NSButton {
    let b = NSButton(title: title, target: nil, action: nil)
    b.bezelStyle = bezel
    b.controlSize = size
    b.font = .systemFont(ofSize: NSFont.systemFontSize(for: size))
    b.isEnabled = enabled
    if isDefault { b.keyEquivalent = "\r" }
    b.isHighlighted = highlighted
    return b
}

func imageButton(
    _ symbol: String, bezel: NSButton.BezelStyle, highlighted: Bool = false, enabled: Bool = true,
    bordered: Bool = true
) -> NSButton {
    let image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) ?? NSImage()
    let b = NSButton(image: image, target: nil, action: nil)
    b.bezelStyle = bezel
    b.isBordered = bordered
    b.isEnabled = enabled
    b.isHighlighted = highlighted
    return b
}

func check(
    _ title: String, state: NSControl.StateValue, enabled: Bool = true, size: NSControl.ControlSize = .regular,
    radio: Bool = false, highlighted: Bool = false
) -> NSButton {
    let b =
        radio
        ? NSButton(radioButtonWithTitle: title, target: nil, action: nil)
        : NSButton(checkboxWithTitle: title, target: nil, action: nil)
    b.allowsMixedState = state == .mixed
    b.state = state
    b.controlSize = size
    b.font = .systemFont(ofSize: NSFont.systemFontSize(for: size))
    b.isEnabled = enabled
    b.isHighlighted = highlighted
    return b
}

func popup(
    _ title: String, pullsDown: Bool = false, size: NSControl.ControlSize = .regular, enabled: Bool = true,
    highlighted: Bool = false
) -> NSPopUpButton {
    let p = NSPopUpButton(frame: .zero, pullsDown: pullsDown)
    p.addItems(withTitles: [title, "Other"])
    p.controlSize = size
    p.font = .systemFont(ofSize: NSFont.systemFontSize(for: size))
    p.isEnabled = enabled
    p.isHighlighted = highlighted
    return p
}

func field(
    _ text: String, placeholder: String? = nil, size: NSControl.ControlSize = .regular,
    enabled: Bool = true, editable: Bool = true
) -> NSTextField {
    let f = NSTextField(string: text)
    f.placeholderString = placeholder
    f.controlSize = size
    f.font = .systemFont(ofSize: NSFont.systemFontSize(for: size))
    f.isEnabled = enabled
    f.isEditable = editable
    return f
}

func segments(
    _ labels: [String], style: NSSegmentedControl.Style, selected: Int = -1, enabled: Bool = true,
    symbols: Bool = false, tracking: NSSegmentedControl.SwitchTracking = .selectOne
) -> NSSegmentedControl {
    let s = NSSegmentedControl()
    s.segmentStyle = style
    s.trackingMode = tracking
    s.segmentCount = labels.count
    for (i, l) in labels.enumerated() {
        if symbols, let image = NSImage(systemSymbolName: l, accessibilityDescription: nil) {
            s.setImage(image, forSegment: i)
            s.setWidth(34, forSegment: i)
        } else {
            s.setLabel(l, forSegment: i)
        }
    }
    if selected >= 0 { s.selectedSegment = selected }
    s.isEnabled = enabled
    return s
}

func table(selected: Int?, emphasized: Bool, alternate: Bool) -> NSView {
    final class Source: NSObject, NSTableViewDataSource, NSTableViewDelegate {
        func numberOfRows(in tableView: NSTableView) -> Int { 4 }
        func tableView(_ t: NSTableView, viewFor col: NSTableColumn?, row: Int) -> NSView? {
            let l = NSTextField(labelWithString: col?.identifier.rawValue == "n" ? "\(row + 1)" : "Row \(row + 1)")
            let cell = NSTableCellView()
            cell.addSubview(l)
            cell.textField = l
            l.frame = NSRect(x: 2, y: 2, width: 200, height: 17)
            return cell
        }
    }
    let scroll = NSScrollView()
    let t = NSTableView()
    for (id, title, w) in [("n", "Number", 70.0), ("name", "Name", 180.0)] {
        let c = NSTableColumn(identifier: NSUserInterfaceItemIdentifier(id))
        c.title = title
        c.width = w
        t.addTableColumn(c)
    }
    t.style = .fullWidth
    t.usesAlternatingRowBackgroundColors = alternate
    let source = Source()
    objc_setAssociatedObject(t, "src", source, .OBJC_ASSOCIATION_RETAIN)
    t.dataSource = source
    t.delegate = source
    t.rowHeight = 20
    scroll.documentView = t
    scroll.hasVerticalScroller = false
    scroll.borderType = .noBorder
    t.reloadData()
    if let selected { t.selectRowIndexes([selected], byExtendingSelection: false) }
    objc_setAssociatedObject(t, "emph", emphasized, .OBJC_ASSOCIATION_RETAIN)
    return scroll
}

/// The macOS app's inspector tab strip, drawn as `InspectorTabBar`'s buttons draw themselves.
final class TabStrip: NSView {
    let titles = ["Basics", "Triggers", "Levels"]
    let chosen = 0, marked = 2
    static let font = NSFont.systemFont(ofSize: 11)
    override var isFlipped: Bool { true }
    override func draw(_ dirtyRect: NSRect) {
        var x: CGFloat = 0
        for (i, title) in titles.enumerated() {
            let w = ((title as NSString).size(withAttributes: [.font: Self.font]).width).rounded(.up) + 24
            let r = NSRect(x: x, y: 0, width: w, height: bounds.height)
            if i == chosen {
                NSColor.labelColor.withAlphaComponent(0.10).setFill()
                r.fill()
                NSColor.controlAccentColor.setFill()
                NSRect(x: r.minX, y: r.maxY - 2, width: w, height: 2).fill()
            }
            if i == marked {
                let p = NSBezierPath()
                p.move(to: NSPoint(x: r.maxX - 8, y: 0))
                p.line(to: NSPoint(x: r.maxX, y: 0))
                p.line(to: NSPoint(x: r.maxX, y: 8))
                p.close()
                NSColor.secondaryLabelColor.setFill()
                p.fill()
            }
            let s = NSAttributedString(
                string: title, attributes: [.font: Self.font, .foregroundColor: NSColor.labelColor])
            let size = s.size()
            s.draw(at: NSPoint(x: r.minX + (w - size.width) / 2, y: (r.height - size.height) / 2))
            x += w
        }
    }
}

func samples() -> [Sample] {
    var out: [Sample] = []
    func add(
        _ name: String, _ w: CGFloat, _ h: CGFloat, _ frame: NSRect, focus: Bool = false, _ make: @escaping () -> NSView
    ) {
        out.append(Sample(name: name, canvas: NSSize(width: w, height: h), frame: frame, focus: focus, make: make))
    }
    let wide = NSRect(x: 10, y: 8, width: 120, height: 24)
    // Push buttons (bezel .rounded), regular and small.
    add("push", 140, 40, wide) { button("Choose…", bezel: .rounded) }
    add("push-pressed", 140, 40, wide) { button("Choose…", bezel: .rounded, highlighted: true) }
    add("push-disabled", 140, 40, wide) { button("Choose…", bezel: .rounded, enabled: false) }
    add("push-default", 140, 40, wide) { button("Choose…", bezel: .rounded, isDefault: true) }
    add("push-focused", 140, 40, wide, focus: true) { button("Choose…", bezel: .rounded) }
    let small = NSRect(x: 10, y: 10, width: 100, height: 20)
    add("push-small", 140, 40, small) { button("New List", bezel: .rounded, size: .small) }
    add("push-small-pressed", 140, 40, small) { button("New List", bezel: .rounded, size: .small, highlighted: true) }
    add("push-small-disabled", 140, 40, small) { button("New List", bezel: .rounded, size: .small, enabled: false) }
    // Icon buttons.
    let icon = NSRect(x: 10, y: 8, width: 36, height: 24)
    add("textured", 60, 40, icon) { imageButton("gearshape", bezel: .texturedRounded) }
    add("textured-pressed", 60, 40, icon) { imageButton("gearshape", bezel: .texturedRounded, highlighted: true) }
    add("textured-disabled", 60, 40, icon) { imageButton("gearshape", bezel: .texturedRounded, enabled: false) }
    add("borderless", 60, 40, icon) { imageButton("gearshape", bezel: .rounded, bordered: false) }
    add("borderless-pressed", 60, 40, icon) {
        imageButton("gearshape", bezel: .rounded, highlighted: true, bordered: false)
    }
    add("roundrect", 140, 40, NSRect(x: 10, y: 10, width: 100, height: 20)) { button("Edit", bezel: .roundRect) }
    add("inline", 140, 40, NSRect(x: 10, y: 11, width: 60, height: 18)) { button("Edit", bezel: .inline) }
    // A matrix's mute and solo: a toggle with a letter.
    add("smallsquare", 60, 40, NSRect(x: 10, y: 9, width: 24, height: 22)) { button("M", bezel: .smallSquare) }
    add("smallsquare-on", 60, 40, NSRect(x: 10, y: 9, width: 24, height: 22)) {
        let b = button("M", bezel: .smallSquare)
        b.setButtonType(.pushOnPushOff)
        b.state = .on
        return b
    }
    add("regularsquare", 80, 70, NSRect(x: 10, y: 10, width: 44, height: 44)) {
        imageButton("play.fill", bezel: .regularSquare)
    }
    add("help", 60, 40, NSRect(x: 10, y: 7, width: 25, height: 25)) { button("", bezel: .helpButton) }
    add("disclosure-closed", 40, 30, NSRect(x: 10, y: 6, width: 13, height: 13)) {
        let b = button("", bezel: .disclosure)
        b.setButtonType(.onOff)
        b.state = .off
        return b
    }
    add("disclosure-open", 40, 30, NSRect(x: 10, y: 6, width: 13, height: 13)) {
        let b = button("", bezel: .disclosure)
        b.setButtonType(.onOff)
        b.state = .on
        return b
    }
    // Segmented controls: the toolbar's clusters (textured rounded, momentary) and a select-one pair.
    let toolbar = NSRect(x: 10, y: 6, width: 110, height: 24)
    add("segments-toolbar", 140, 36, toolbar) {
        segments(
            ["folder", "speaker.wave.2", "play.rectangle"], style: .texturedRounded, symbols: true, tracking: .momentary
        )
    }
    add("segments-toolbar-disabled", 140, 36, toolbar) {
        segments(
            ["folder", "speaker.wave.2", "play.rectangle"], style: .texturedRounded, enabled: false, symbols: true,
            tracking: .momentary)
    }
    // At their own fitting width, as the macOS app's mode switch is laid out.
    let pairWidth = segments(["Edit", "Show"], style: .rounded, selected: 0).fittingSize.width
    let pair = NSRect(x: 10, y: 8, width: pairWidth, height: 24)
    add("segments-select", 140, 40, pair) { segments(["Edit", "Show"], style: .rounded, selected: 0) }
    add("segments-select-disabled", 140, 40, pair) {
        segments(["Edit", "Show"], style: .rounded, selected: 0, enabled: false)
    }
    add("segments-textured-select", 140, 40, pair) { segments(["Edit", "Show"], style: .texturedRounded, selected: 0) }
    // Pop-up buttons.
    let pop = NSRect(x: 10, y: 8, width: 160, height: 25)
    add("popup", 180, 40, pop) { popup("Do not continue") }
    add("popup-pressed", 180, 40, pop) { popup("Do not continue", highlighted: true) }
    add("popup-disabled", 180, 40, pop) { popup("Do not continue", enabled: false) }
    add("popup-focused", 180, 40, pop, focus: true) { popup("Do not continue") }
    add("pulldown", 180, 40, pop) { popup("Add", pullsDown: true) }
    add("popup-small", 180, 40, NSRect(x: 10, y: 10, width: 140, height: 22)) { popup("Do not continue", size: .small) }
    add("popup-mini", 180, 40, NSRect(x: 10, y: 12, width: 120, height: 16)) { popup("Do not continue", size: .mini) }
    // Text fields.
    let text = NSRect(x: 10, y: 9, width: 160, height: 22)
    add("field", 180, 40, text) { field("00:00.000") }
    add("field-placeholder", 180, 40, text) { field("", placeholder: "Notes") }
    add("field-focused", 180, 40, text, focus: true) { field("00:00.000") }
    add("field-disabled", 180, 40, text) { field("00:30.000", enabled: false) }
    add("field-small", 180, 40, NSRect(x: 10, y: 10, width: 160, height: 19)) { field("00:00.000", size: .small) }
    add("search", 180, 40, text) {
        let s = NSSearchField()
        s.placeholderString = "Search"
        return s
    }
    // Check boxes and radio buttons.
    let box = NSRect(x: 10, y: 10, width: 140, height: 18)
    add("check-off", 160, 38, box) { check("Armed", state: .off) }
    add("check-on", 160, 38, box) { check("Armed", state: .on) }
    add("check-mixed", 160, 38, box) { check("Armed", state: .mixed) }
    add("check-pressed", 160, 38, box) { check("Armed", state: .off, highlighted: true) }
    add("check-disabled-on", 160, 38, box) { check("Armed", state: .on, enabled: false) }
    add("check-disabled-off", 160, 38, box) { check("Armed", state: .off, enabled: false) }
    add("check-focused", 160, 38, box, focus: true) { check("Armed", state: .on) }
    add("check-small", 160, 38, NSRect(x: 10, y: 11, width: 140, height: 16)) {
        check("Armed", state: .on, size: .small)
    }
    add("radio-off", 160, 38, box) { check("Playlist", state: .off, radio: true) }
    add("radio-on", 160, 38, box) { check("Playlist", state: .on, radio: true) }
    add("radio-disabled-on", 160, 38, box) { check("Playlist", state: .on, enabled: false, radio: true) }
    add("radio-small", 160, 38, NSRect(x: 10, y: 11, width: 140, height: 16)) {
        check("Playlist", state: .on, size: .small, radio: true)
    }
    // The Timecode tab's: a regular radio button with the small font.
    add("radio-small-title", 160, 38, box) {
        let b = check("Playlist", state: .on, radio: true)
        b.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        return b
    }
    // Stepper, slider, progress, colour well, path control, separator.
    add("stepper", 40, 40, NSRect(x: 10, y: 6, width: 19, height: 28)) { NSStepper() }
    // The Geometry tab's Layer stepper.
    add("stepper-small", 40, 40, NSRect(x: 11, y: 9, width: 17, height: 22)) {
        let s = NSStepper()
        s.controlSize = .small
        return s
    }
    add("slider", 180, 40, NSRect(x: 10, y: 10, width: 160, height: 21)) {
        let s = NSSlider(value: 0.4, minValue: 0, maxValue: 1, target: nil, action: nil)
        return s
    }
    add("slider-disabled", 180, 40, NSRect(x: 10, y: 10, width: 160, height: 21)) {
        let s = NSSlider(value: 0.4, minValue: 0, maxValue: 1, target: nil, action: nil)
        s.isEnabled = false
        return s
    }
    // The launcher's spinner: small, standing still.
    add("spinner", 40, 40, NSRect(x: 12, y: 12, width: 16, height: 16)) {
        let p = NSProgressIndicator()
        p.style = .spinning
        p.controlSize = .small
        p.isIndeterminate = true
        return p
    }
    // The Text tab's wells, at the size the macOS app gives them.
    add("colourwell", 80, 40, NSRect(x: 10, y: 9, width: 34, height: 22)) {
        let w = NSColorWell()
        w.color = .systemRed
        return w
    }
    // The inspector's Target path, as the macOS app sets it up: small, in a bordered box 20 high,
    // its items the folders and the file with generic icons.
    add("path", 300, 40, NSRect(x: 10, y: 10, width: 280, height: 20)) {
        let p = NSPathControl()
        p.pathStyle = .standard
        p.isEditable = false
        p.controlSize = .small
        p.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        let items = ["Show", "media", "a.wav"].enumerated().map { (i, name) -> NSPathControlItem in
            let item = NSPathControlItem()
            item.title = name
            item.image = NSWorkspace.shared.icon(for: i == 2 ? .wav : .folder)
            item.image?.size = NSSize(width: 16, height: 16)
            return item
        }
        p.pathItems = items
        let box = NSBox()
        box.boxType = .custom
        box.borderType = .lineBorder
        box.borderWidth = 1
        box.cornerRadius = 3
        box.borderColor = .tertiaryLabelColor
        box.fillColor = NSColor(name: nil) {
            $0.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? NSColor(white: 1, alpha: 0.08) : .textBackgroundColor
        }
        box.titlePosition = .noTitle
        box.contentViewMargins = NSSize(width: 2, height: 1)
        box.contentView = p
        return box
    }
    add("separator", 180, 20, NSRect(x: 10, y: 9, width: 160, height: 1)) {
        let b = NSBox()
        b.boxType = .separator
        return b
    }
    // Labels: the type scale.
    add("label-13", 200, 30, NSRect(x: 10, y: 6, width: 180, height: 17)) { label("Pre-Wait 00:00.00") }
    add("label-11", 200, 30, NSRect(x: 10, y: 8, width: 180, height: 14)) { label("Pre-Wait 00:00.00", size: .small) }
    add("label-9", 200, 30, NSRect(x: 10, y: 10, width: 180, height: 12)) { label("Pre-Wait 00:00.00", size: .mini) }
    add("label-secondary", 200, 30, NSRect(x: 10, y: 6, width: 180, height: 17)) {
        let l = label("Pre-Wait 00:00.00")
        l.textColor = .secondaryLabelColor
        return l
    }
    add("label-bold-22", 260, 40, NSRect(x: 10, y: 6, width: 240, height: 28)) {
        let l = label("1 · Intro")
        l.font = .systemFont(ofSize: 22)
        return l
    }
    // Tables: header, rows, alternate rows and the selection.
    let tableFrame = NSRect(x: 0, y: 0, width: 260, height: 110)
    add("table", 260, 110, tableFrame) { table(selected: nil, emphasized: true, alternate: true) }
    add("table-selected", 260, 110, tableFrame) { table(selected: 1, emphasized: true, alternate: true) }
    add("tabstrip", 240, 40, NSRect(x: 10, y: 8, width: 220, height: 24)) { TabStrip() }
    return out
}

func render(_ sample: Sample, dark: Bool, scale: CGFloat) -> NSBitmapImageRep? {
    let window = KeyWindow(
        contentRect: NSRect(origin: .zero, size: sample.canvas), styleMask: [.titled],
        backing: .buffered, defer: false)
    window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    let host = FocusHost(frame: NSRect(origin: .zero, size: sample.canvas))
    window.contentView = host
    defer { if active { window.orderOut(nil) } }
    var drawn: NSBitmapImageRep?
    window.appearance?.performAsCurrentDrawingAppearance {
        let view = sample.make()
        view.frame = sample.frame
        host.addSubview(view)
        if sample.focus { host.focused = view }
        if active {
            window.setFrameOrigin(NSPoint(x: -30000, y: -30000))
            window.makeKeyAndOrderFront(nil)
            if let table = (view as? NSScrollView)?.documentView as? NSTableView { window.makeFirstResponder(table) }
            RunLoop.current.run(until: Date().addingTimeInterval(0.05))
        }
        host.layoutSubtreeIfNeeded()
        guard
            let rep = NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: Int(sample.canvas.width * scale),
                pixelsHigh: Int(sample.canvas.height * scale),
                bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                bytesPerRow: 0, bitsPerPixel: 0), let context = NSGraphicsContext(bitmapImageRep: rep)
        else { return }
        context.cgContext.setFillColor(NSColor.windowBackgroundColor.cgColor)
        context.cgContext.fill(CGRect(x: 0, y: 0, width: rep.pixelsWide, height: rep.pixelsHigh))
        context.cgContext.scaleBy(x: scale, y: scale)
        host.displayIgnoringOpacity(host.bounds, in: context)
        if sample.focus {
            // The ring is drawn outside the control, as AppKit's key view's is; flipped like the host.
            context.cgContext.translateBy(x: 0, y: sample.canvas.height)
            context.cgContext.scaleBy(x: 1, y: -1)
            host.drawRing(in: context)
        }
        drawn = rep
    }
    return drawn
}

let colourNames: [(String, NSColor)] = [
    ("windowBackground", .windowBackgroundColor), ("underPageBackground", .underPageBackgroundColor),
    ("controlBackground", .controlBackgroundColor), ("textBackground", .textBackgroundColor),
    ("control", .controlColor), ("label", .labelColor), ("secondaryLabel", .secondaryLabelColor),
    ("tertiaryLabel", .tertiaryLabelColor), ("quaternaryLabel", .quaternaryLabelColor),
    ("placeholderText", .placeholderTextColor), ("disabledControlText", .disabledControlTextColor),
    ("controlText", .controlTextColor), ("separator", .separatorColor), ("grid", .gridColor),
    ("selectedContentBackground", .selectedContentBackgroundColor),
    ("unemphasizedSelectedContentBackground", .unemphasizedSelectedContentBackgroundColor),
    ("alternateSelectedControlText", .alternateSelectedControlTextColor),
    ("controlAccent", .controlAccentColor), ("keyboardFocusIndicator", .keyboardFocusIndicatorColor),
    ("findHighlight", .findHighlightColor), ("headerText", .headerTextColor),
    ("alternatingRow0", NSColor.alternatingContentBackgroundColors[0]),
    (
        "alternatingRow1",
        NSColor.alternatingContentBackgroundColors.count > 1 ? NSColor.alternatingContentBackgroundColors[1] : .clear
    ),
    ("systemRed", .systemRed), ("systemOrange", .systemOrange), ("systemYellow", .systemYellow),
    ("systemGreen", .systemGreen), ("systemBlue", .systemBlue), ("systemTeal", .systemTeal),
    ("systemIndigo", .systemIndigo), ("systemGray", .systemGray), ("systemPurple", .systemPurple),
    ("systemPink", .systemPink), ("systemBrown", .systemBrown), ("systemMint", .systemMint),
    ("systemCyan", .systemCyan),
]

func colourLine(_ name: String, _ colour: NSColor) -> String {
    guard let c = colour.usingColorSpace(.sRGB) else { return "\(name) (no sRGB)" }
    let v = [c.redComponent, c.greenComponent, c.blueComponent].map { Int(($0 * 255).rounded()) }
    return "\(name) \(v[0]) \(v[1]) \(v[2]) \(String(format: "%.3f", c.alphaComponent))"
}

let arguments = CommandLine.arguments
let active = arguments.count == 3 && arguments[2] == "--active"
guard arguments.count == 2 || active else {
    FileHandle.standardError.write("usage: swift appkit-twins.swift OUT_DIR [--active]\n".data(using: .utf8)!)
    exit(2)
}
let out = URL(fileURLWithPath: arguments[1], isDirectory: true)
try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
_ = NSApplication.shared
NSApp.setActivationPolicy(active ? .accessory : .prohibited)
if active {
    NSApp.activate(ignoringOtherApps: true)
    RunLoop.current.run(until: Date().addingTimeInterval(0.3))
}
var colourText = ""
for dark in [true, false] {
    let theme = dark ? "dark" : "light"
    NSAppearance(named: dark ? .darkAqua : .aqua)?.performAsCurrentDrawingAppearance {
        for (name, colour) in colourNames { colourText += "\(theme) \(colourLine(name, colour))\n" }
    }
    for sample in samples() {
        for scale in [1, 2] as [CGFloat] {
            guard let rep = render(sample, dark: dark, scale: scale),
                let png = rep.representation(using: .png, properties: [:])
            else {
                print("failed: \(sample.name)")
                continue
            }
            try png.write(to: out.appendingPathComponent("\(theme)-\(Int(scale))x-\(sample.name).png"))
        }
    }
}
try colourText.write(to: out.appendingPathComponent("colours.txt"), atomically: true, encoding: .utf8)
print("wrote \(samples().count * 4) pictures and colours.txt to \(out.path)")
