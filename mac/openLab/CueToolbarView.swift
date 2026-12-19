// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A group of cue-type buttons: a click acts as any segmented control's, a press that moves picks the
/// button up (`onDrag`), as QLab's toolbar buttons are dragged into the cue list.
final class CueToolbarButtons: NSSegmentedControl, NSDraggingSource {
    /// The pasteboard item for the segment pressed (nil: it adds nothing) and the picture to drag.
    var dragItem: ((Int) -> (NSPasteboardItem, NSImage)?)?
    /// A click (a press that did not move) on a segment. A momentary control reads no selected segment
    /// once its tracking ends, so a click tracked here names its segment itself.
    var onClick: ((Int) -> Void)?

    func draggingSession(_ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext)
        -> NSDragOperation
    { .copy }

    /// The segment under `point` (the segments are of one width).
    func segment(at point: NSPoint) -> Int? {
        guard segmentCount > 0, bounds.contains(point) else { return nil }
        return min(segmentCount - 1, Int(point.x / bounds.width * CGFloat(segmentCount)))
    }

    override func mouseDown(with event: NSEvent) {
        guard isEnabled, let window, let seg = segment(at: convert(event.locationInWindow, from: nil)),
            isEnabled(forSegment: seg), let (item, image) = dragItem?(seg)
        else { return super.mouseDown(with: event) }
        setSelected(true, forSegment: seg)
        var dragged = false
        window.trackEvents(matching: [.leftMouseDragged, .leftMouseUp], timeout: .infinity, mode: .eventTracking) {
            next, stop in
            guard let next else { return }
            if next.type == .leftMouseUp { stop.pointee = true }
            let (dx, dy) = (
                next.locationInWindow.x - event.locationInWindow.x, next.locationInWindow.y - event.locationInWindow.y
            )
            if next.type == .leftMouseDragged, dx * dx + dy * dy > 16 {
                dragged = true
                stop.pointee = true
            }
        }
        setSelected(false, forSegment: seg)
        if dragged {
            let drag = NSDraggingItem(pasteboardWriter: item)
            let at = convert(event.locationInWindow, from: nil)
            drag.setDraggingFrame(NSRect(x: at.x - 8, y: at.y - 8, width: 16, height: 16), contents: image)
            beginDraggingSession(with: [drag], event: event, source: self)
        } else {
            onClick?(seg)
        }
    }
}

/// Row of cue-type buttons in rounded segments; a click asks `onAdd` for a cue of that kind, and a
/// drag into the cue list makes one where it is dropped.
final class CueToolbarView: NSView {
    /// What a toolbar drag carries: the kind's raw value.
    static let dragType = NSPasteboard.PasteboardType("dev.openlab.new-cue-kind")

    /// The pasteboard item a drag of `group`'s `segment` button carries; nil for a button that adds nothing.
    func dragItem(group: Int, segment: Int) -> NSPasteboardItem? {
        guard !isLocked, Self.kinds.indices.contains(group), Self.kinds[group].indices.contains(segment),
            let kind = Self.kinds[group][segment]
        else { return nil }
        let item = NSPasteboardItem()
        item.setString(kind.rawValue, forType: Self.dragType)
        return item
    }

    /// QLab 5's order for the kinds openLab has: Group, Audio, Video, Fade, Network, MIDI and Timecode, then the cues
    /// that act on cues, with Wait and Memo last.
    static let groups: [[(icon: Icon, key: String)]] = [
        [(.kindGroup, "cue.type.group")],
        [(.kindAudio, "cue.type.audio")],
        [(.kindVideo, "cue.type.video"), (.kindText, "cue.type.text")],
        [(.kindFade, "cue.type.fade")],
        [(.kindNetwork, "cue.type.network"), (.kindMidi, "cue.type.midi"), (.kindTimecode, "cue.type.timecode")],
        [
            (.kindStart, "cue.type.start"), (.kindStop, "cue.type.stop"),
            (.kindPause, "cue.type.pause"), (.kindLoad, "cue.type.load"),
            (.kindReset, "cue.type.reset"), (.kindDevamp, "cue.type.devamp"),
            (.kindGoTo, "cue.type.goto"), (.kindTarget, "cue.type.target"), (.kindArm, "cue.type.arm"),
            (.kindDisarm, "cue.type.disarm"),
            (.kindWait, "cue.type.wait"), (.kindMemo, "cue.type.memo"),
        ],
    ]

    /// The icon a button of `kind` shows (the Toolbox's rows use it too).
    static func icon(for kind: NewCueKind) -> Icon? {
        for (g, group) in kinds.enumerated() {
            if let i = group.firstIndex(where: { $0 == kind }) { return groups[g][i].icon }
        }
        return nil
    }

    /// The icons shown, for tests.
    static var icons: [Icon] { groups.flatMap { $0.map(\.icon) } }

    private(set) var segmentedControls: [CueToolbarButtons] = []
    private let stack = NSStackView()
    private var segmentWidth: CGFloat = 34

    /// The buttons shrink (down to `leastSegmentWidth`) when the row is narrower than they need, as it is
    /// beside the sidebar at the least window width, so every button stays reachable. Where the regular
    /// buttons cannot be that narrow (some macOS versions keep a wider floor of their own), the small and
    /// then the mini buttons are used, whichever is the largest that fits.
    static let mostSegmentWidth: CGFloat = 34
    static let leastSegmentWidth: CGFloat = 16
    /// The sizes tried in turn, largest first.
    static let sizes: [NSControl.ControlSize] = [.regular, .small, .mini]

    /// What one group's control adds to its segments at a size, and the narrowest it draws a segment
    /// whatever width it is asked for, as measured on this macOS.
    struct Measure: Equatable {
        var segments: Int
        var bezel: CGFloat
        var floor: CGFloat

        /// The control's width with each segment asked to be `segment` wide.
        func width(_ segment: CGFloat) -> CGFloat { bezel + CGFloat(segments) * max(segment, floor) }
    }

    /// The size and segment width the groups take in `room` (the row less its insets), `spacing` apart:
    /// the first size of `sizes` whose least widths fit, its segments as wide as fit up to
    /// `mostSegmentWidth`; the last size at the least width when none fits.
    static func fit(room: CGFloat, spacing: CGFloat, sizes: [(NSControl.ControlSize, [Measure])])
        -> (size: NSControl.ControlSize, segment: CGFloat)
    {
        for (size, groups) in sizes {
            let total = { (w: CGFloat) in
                groups.reduce(spacing * CGFloat(max(0, groups.count - 1))) { $0 + $1.width(w) }
            }
            var w = mostSegmentWidth
            while w >= leastSegmentWidth {
                if total(w) <= room { return (size, w) }
                w -= 1
            }
        }
        return (sizes.last?.0 ?? .regular, leastSegmentWidth)
    }

    /// Each size's measures, taken once from controls built as the row's are but kept out of it, so a
    /// measure never changes the row (which would lay it out again).
    private lazy var measures: [(NSControl.ControlSize, [Measure])] = Self.sizes.map { size in
        (
            size,
            Self.groups.map { group in
                let probe = NSSegmentedControl()
                Self.style(probe, group: group, size: size)
                let n = CGFloat(group.count)
                let wide = probe.fittingSize.width
                for i in 0..<group.count { probe.setWidth(Self.leastSegmentWidth, forSegment: i) }
                let narrow = probe.fittingSize.width
                let bezel = max(0, wide - n * Self.mostSegmentWidth)
                return Measure(
                    segments: group.count, bezel: bezel,
                    floor: max(Self.leastSegmentWidth, (narrow - bezel) / n))
            }
        )
    }

    override func layout() {
        if !segmentedControls.isEmpty {
            let (size, fit) = Self.fit(room: bounds.width - 24, spacing: stack.spacing, sizes: measures)
            for control in segmentedControls where control.controlSize != size { control.controlSize = size }
            if fit != segmentWidth {
                segmentWidth = fit
                for control in segmentedControls {
                    for i in 0..<control.segmentCount { control.setWidth(fit, forSegment: i) }
                }
            }
        }
        super.layout()
    }

    /// Gives `control` the row's look for `group` at `size`: rounded segments, the group's icons, each
    /// segment `mostSegmentWidth` wide.
    private static func style(
        _ control: NSSegmentedControl, group: [(icon: Icon, key: String)], size: NSControl.ControlSize
    ) {
        control.segmentStyle = .texturedRounded
        control.controlSize = size
        control.segmentCount = group.count
        for (i, entry) in group.enumerated() {
            control.setImage(entry.icon.image(loc(entry.key), compact: true), forSegment: i)
            control.setWidth(mostSegmentWidth, forSegment: i)
        }
    }
    var onAdd: ((NewCueKind) -> Void)?

    /// The kind each button adds, in `groups` order.
    static let kinds: [[NewCueKind?]] = groups.map {
        $0.map { NewCueKind(rawValue: String($0.key.dropFirst("cue.type.".count))) }
    }

    /// Show Mode (SM-01): adding cues is locked.
    var isLocked = false {
        didSet { for c in segmentedControls { c.isEnabled = !isLocked } }
    }

    @objc private func clicked(_ sender: NSSegmentedControl) {
        guard let g = segmentedControls.firstIndex(where: { $0 === sender }) else { return }
        add(group: g, segment: sender.selectedSegment)
    }

    /// A click on a button; ignored while locked.
    func add(group: Int, segment: Int) {
        guard !isLocked, Self.kinds.indices.contains(group), Self.kinds[group].indices.contains(segment),
            let kind = Self.kinds[group][segment]
        else { return }
        onAdd?(kind)
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAX(AX.cueToolbar)
        stack.spacing = 10
        for group in Self.groups {
            let control = CueToolbarButtons()
            let groupIndex = segmentedControls.count
            control.dragItem = { [weak self, weak control] segment in
                guard let self, let item = self.dragItem(group: groupIndex, segment: segment),
                    let image = control?.image(forSegment: segment)
                else { return nil }
                return (item, image)
            }
            control.onClick = { [weak self] segment in self?.add(group: groupIndex, segment: segment) }
            control.target = self
            control.action = #selector(clicked(_:))
            Self.style(control, group: group, size: .regular)
            control.trackingMode = .momentary
            for (i, entry) in group.enumerated() {
                control.setToolTip(loc(entry.key), forSegment: i)
                control.setEnabled(Self.kinds[segmentedControls.count][i] != nil, forSegment: i)
            }
            control.setAccessibilityLabel(group.map { loc($0.key) }.joined(separator: ", "))
            segmentedControls.append(control)
            stack.addArrangedSubview(control)
        }
        stack.translatesAutoresizingMaskIntoConstraints = false
        // Where even the mini buttons do not fit (a row narrowed by a widened sidebar), the last are cut at
        // the row's edge rather than drawn over the sidebar.
        clipsToBounds = true
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -4),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }
}
