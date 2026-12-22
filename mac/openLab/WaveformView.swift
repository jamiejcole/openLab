// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// File seconds to view points and back, for a visible stretch `start..<end` of the file drawn
/// across `width` points.
struct WaveformScale: Equatable {
    var start: Double
    var end: Double
    var width: CGFloat

    func x(_ seconds: Double) -> CGFloat {
        guard end > start, width > 0 else { return 0 }
        return CGFloat((seconds - start) / (end - start)) * width
    }

    func seconds(_ x: CGFloat) -> Double {
        guard width > 0 else { return start }
        return start + Double(x / width) * (end - start)
    }
}

/// What the waveform draws (AUD-14), worked out once per set of peaks and size so a redraw (the
/// playhead moving, a handle dragged) only strokes what is here. All the file's channels are
/// drawn as one waveform, as QLab does: each pixel column is a vertical line from the highest to
/// the lowest sample of any channel under it. Pure: tests check it without drawing.
struct WaveformDrawing: Equatable {
    struct Column: Equatable {
        let x: CGFloat
        let top: CGFloat
        let bottom: CGFloat
    }
    let rect: CGRect
    let columns: [Column]

    static let empty = WaveformDrawing(rect: .zero, columns: [])

    init(rect: CGRect, columns: [Column]) {
        self.rect = rect
        self.columns = columns
    }

    /// `peaks` drawn in `rect` (flipped: y grows down) at `scale`; columns outside the peaks' range
    /// are left out.
    init(peaks: WaveformPeaks, scale: WaveformScale, in rect: CGRect) {
        self.rect = rect
        let width = Int(rect.width.rounded(.down))
        let n = peaks.channels.map { min($0.min.count, $0.max.count) }.min() ?? 0
        guard width > 0, n > 0, peaks.end > peaks.start else {
            self.columns = []
            return
        }
        let perBucket = (peaks.end - peaks.start) / Double(n)
        let half = (rect.height / 2) * 0.95
        var out: [Column] = []
        out.reserveCapacity(width)
        for px in 0..<width {
            let t0 = scale.seconds(CGFloat(px))
            let t1 = scale.seconds(CGFloat(px + 1))
            guard t1 > peaks.start, t0 < peaks.end else { continue }
            let first = max(0, Int(((t0 - peaks.start) / perBucket).rounded(.down)))
            let last = min(n, max(first + 1, Int(((t1 - peaks.start) / perBucket).rounded(.up))))
            guard first < last else { continue }
            var lo = Int16.max
            var hi = Int16.min
            for channel in peaks.channels {
                for i in first..<last {
                    lo = min(lo, channel.min[i])
                    hi = max(hi, channel.max[i])
                }
            }
            let top = rect.midY - CGFloat(Float(hi) / WaveformPeaks.fullScale) * half
            let bottom = rect.midY - CGFloat(Float(lo) / WaveformPeaks.fullScale) * half
            // Silence still shows as a hairline, as a centre line does.
            out.append(Column(x: rect.minX + CGFloat(px) + 0.5, top: top, bottom: max(bottom, top + 1)))
        }
        self.columns = out
    }
}

/// The waveform of an Audio cue's file with its trims, slices and built-in fades (AUD-10, AUD-11,
/// AUD-12, AUD-14): a time ruler on top with the start and end handles at its ends, the file's
/// channels drawn as one waveform below, the trimmed-off parts dimmed, slice markers with each slice's play count
/// along the bottom, the fade-in and fade-out envelope along the top, and the playhead while the
/// cue plays. Dragging a handle moves that trim, marker or fade; a trim's new time is reported as
/// it moves, and every drag is committed once when the mouse goes up. A slice marker dragged out
/// of the view is deleted (QLab: drag its handle out of the waveform). A click elsewhere places the
/// position line (where a new slice marker and the set-start and set-end keys go) and moves the cue's
/// playback there; a drag elsewhere selects a section, which those keys and a new slice use instead.
@MainActor
class WaveformView: NSView {
    enum Handle: Equatable {
        case start, end
        case slice(Int)
        case fadeIn, fadeOut
        /// A control point of the fade in's shape (`rising`) or the fade out's.
        case fadePoint(rising: Bool, index: Int)
    }

    static let rulerHeight: CGFloat = 18
    /// The width of a trim handle's triangle in the ruler.
    static let handleWidth: CGFloat = 8
    /// How near a handle (points) a click must be to take it.
    static let grab: CGFloat = 6
    /// The band along the top of the waves where the fade handles are taken, and along the bottom
    /// where the slice play counts are (double-click to edit one), points.
    static let fadeBand: CGFloat = 12
    static let countBand: CGFloat = 16

    var scale = WaveformScale(start: 0, end: 1, width: 0) {
        didSet {
            if scale != oldValue {
                drawing = nil
                needsDisplay = true
                window?.invalidateCursorRects(for: self)
            }
        }
    }
    var peaks: WaveformPeaks? {
        didSet {
            if peaks != oldValue {
                drawing = nil
                needsDisplay = true
            }
        }
    }
    /// The start of the waves, drawn while the file is still being read (the columns so far; the
    /// rest stands empty). Only drawn while there are no whole `peaks`.
    var partialPeaks: WaveformPeaks? {
        didSet {
            if partialPeaks != oldValue, peaks == nil {
                drawing = nil
                needsDisplay = true
            }
        }
    }
    /// The file's length; nil while it is not known (nothing to draw or drag).
    var duration: Double? { didSet { needsDisplay = true } }
    /// The trims, file seconds; `end` nil is the end of the file.
    var trimStart: Double = 0 { didSet { needsDisplay = true } }
    var trimEnd: Double? { didSet { needsDisplay = true } }
    /// Where the cue is playing in the file, or nil.
    var playhead: Double? {
        didSet {
            guard playhead != oldValue else { return }
            // Only the two thin strips the line leaves and enters are drawn again.
            for t in [oldValue, playhead].compactMap({ $0 }) {
                setNeedsDisplay(NSRect(x: scale.x(t) - 2, y: 0, width: 4, height: bounds.height))
            }
        }
    }
    /// Slice markers (file seconds, increasing) and how each slice plays, one more than the
    /// markers. While a marker is dragged the view keeps its own copy.
    var sliceMarks: [Double] = [] { didSet { needsDisplay = true } }
    var sliceCounts: [SlicePlay] = [] { didSet { needsDisplay = true } }
    /// The built-in fades (seconds from the start trim and back from the end trim) and their curve
    /// (core's `FadeCurve` name); drawn and draggable only while `fadesShown`.
    var fadesShown = false { didSet { needsDisplay = true } }
    var fadeIn: Double = 0 { didSet { needsDisplay = true } }
    var fadeOut: Double = 0 { didSet { needsDisplay = true } }
    var fadeCurve = "linear" { didSet { needsDisplay = true } }
    /// The fades' own shape, followed instead of `fadeCurve`, or nil. While a point is dragged the
    /// view keeps its own copy.
    var fadeShape: BuiltInFadeShape? {
        didSet {
            guard fadeShape != oldValue else { return }
            // The chosen point follows its time when the points are replaced from outside (an undo,
            // another client), so Delete never removes whichever point now has its old index.
            if !draggingFadePoint, let c = chosenFadePoint {
                let before = oldValue?.side(rising: c.rising).points ?? []
                let now = fadeShape?.side(rising: c.rising).points ?? []
                chosenFadePoint =
                    before.indices.contains(c.index)
                    ? now.firstIndex { abs($0.t - before[c.index].t) < 1e-9 }.map { (c.rising, $0) } : nil
            }
            needsDisplay = true
        }
    }
    /// The fades' lines take points (an Audio cue's; a Video cue's fades have no shape of their own).
    var fadePointsEditable = true
    /// The fade point last pressed, which Delete removes.
    private(set) var chosenFadePoint: (rising: Bool, index: Int)? { didSet { needsDisplay = true } }
    /// Where a click left the position line (file seconds), or nil.
    var insertion: Double? { didSet { needsDisplay = true } }
    /// The section a drag across the waves selected (file seconds, at least `minLength` long), or nil.
    var selection: ClosedRange<Double>? { didSet { needsDisplay = true } }
    var isLocked = false
    /// The read of this file's waveform failed: clicks still move the cue, with nothing drawn.
    var readFailed = false { didSet { needsDisplay = true } }
    /// The file's waveform is still being read (its length known, its first drawing not in yet):
    /// a press does nothing until it is drawn. Worked out from what the view has, so it ends with
    /// the first peaks or a failed read, whichever read brought them.
    var isReading: Bool { duration != nil && peaks == nil && !readFailed && !silent }
    /// The file has no sound to draw (a movie): no waves, no message; the ruler, trims, slices,
    /// fades and lines are drawn over the empty background, and presses work at once.
    var silent = false {
        didSet {
            if silent != oldValue { needsDisplay = true }
        }
    }
    /// A text shown in the middle when there is nothing to draw ("reading", why not).
    var message: String? { didSet { needsDisplay = true } }
    /// A handle moved (live, during the drag).
    var onTrimChanging: ((Handle, Double) -> Void)?
    /// The waves' background, the same in light and dark appearance.
    static let waveBackground = NSColor(calibratedRed: 0.02, green: 0.02, blue: 0.1, alpha: 1)
    /// The message's colour: light, to read on `waveBackground` in either appearance.
    static let messageColour = NSColor(calibratedWhite: 0.82, alpha: 1)
    /// The position line, and the selected section's wash and faint edges (all over the waves).
    static let positionLine = NSColor.systemYellow
    static let sectionWash = NSColor.systemYellow.withAlphaComponent(0.22)
    static let sectionEdge = NSColor.systemYellow.withAlphaComponent(0.35)
    /// A drag moved a handle: its new time (for the end, nil is the end of the file).
    var onTrimCommit: ((Handle, Double?) -> Void)?
    /// A drag moved the slice marker that was at `from` to `to`, or (nil) took it out of the view.
    var onSliceCommit: ((_ from: Double, _ to: Double?) -> Void)?
    /// A handle was taken: a drag begins.
    var onDragBegan: (() -> Void)?
    /// A drag ended, committed or not: what the view kept for it is to be shown afresh.
    var onDragEnded: (() -> Void)?
    /// A drag changed the fades: the new fade-in and fade-out lengths.
    var onFadesCommit: ((Double, Double) -> Void)?
    /// A fade's points changed: the fade in's (`rising`) or the fade out's new points, and how far
    /// the edit has got (one drag: `began`, `moved`..., `ended`; a point removed: `once`).
    var onFadePoints: ((_ rising: Bool, [FadeCurveSpec.Point], FadeCurveView.Phase) -> Void)?
    /// The position line or the section changed.
    var onInsertion: (() -> Void)?
    /// A plain click asks the cue to play from this file time.
    var onSeek: ((Double) -> Void)?
    /// One of the waveform's own keys was pressed while it had the focus.
    var onEditKey: ((EditKey) -> Void)?
    /// A slice's play count was double-clicked: edit slice `index`'s count.
    var onEditCount: ((Int) -> Void)?
    /// The width changed: the peaks drawn no longer fit it.
    var onResize: (() -> Void)?
    /// A gesture, wheel or key asks to zoom: the factor on the visible span (below 1 zooms in) and
    /// where in the view's width (0...1) the time under it stays.
    var onZoom: ((_ factor: Double, _ anchor: Double) -> Void)?
    /// A scroll asks to pan: the fraction of the view's width the content moves right by.
    var onPan: ((_ fraction: Double) -> Void)?

    private(set) var dragging: Handle?
    /// Where a press away from every handle went down (file seconds): a click, or the start of a
    /// section, until the mouse goes up.
    private(set) var pressAt: Double?
    /// Where (view x) the press went down, and whether it has moved past `dragSlop` since.
    private var pressX: CGFloat = 0
    private var pulled = false
    /// Where (view x) a handle was taken, and whether the mouse has moved past `dragSlop` since:
    /// a handle press that never does is a click on the waves there.
    private var handleX: CGFloat = 0
    private var handleY: CGFloat = 0
    private var handleMoved = false
    /// The dragged slice marker is outside the view: letting go there deletes it.
    private(set) var removing = false
    /// The trims, marker and fades when the drag began: letting go there sends nothing.
    private var dragOrigin: (start: Double, end: Double?) = (0, nil)
    private var markOrigin: Double = 0
    private var fadeOrigin: (in: Double, out: Double) = (0, 0)
    private var drawing: WaveformDrawing?
    /// The width changed during a live resize: [`onResize`] is owed when it ends.
    private var resizedLive = false

    nonisolated override var isFlipped: Bool { true }

    var waveRect: CGRect {
        CGRect(x: 0, y: Self.rulerHeight, width: bounds.width, height: max(0, bounds.height - Self.rulerHeight))
    }

    var endTime: Double { trimEnd ?? duration ?? 0 }

    // MARK: Built-in fades' place and shape

    /// Where the fade in starts (file seconds): the start trim, or with the shape's lock off the
    /// start of the file.
    var fadeInStart: Double { fadeShape?.lock == false ? 0 : trimStart }
    /// Where the fade out ends: the end of what plays, or with the lock off the end of the file.
    var fadeOutEnd: Double { fadeShape?.lock == false ? (duration ?? endTime) : endTime }

    /// The height the fade lines are drawn in: the waves, less a little at the top and bottom.
    var fadeArea: CGRect { waveRect.insetBy(dx: 0, dy: 3) }

    /// The span (file seconds) a fade covers.
    private func fadeSpan(rising: Bool) -> (start: Double, length: Double) {
        rising ? (fadeInStart, fadeIn) : (fadeOutEnd - fadeOut, fadeOut)
    }

    /// Where the point `p` of the fade in (`rising`) or the fade out is drawn.
    func fadeLocation(_ p: FadeCurveSpec.Point, rising: Bool) -> NSPoint {
        let span = fadeSpan(rising: rising)
        let area = fadeArea
        return NSPoint(x: scale.x(span.start + p.t * span.length), y: area.maxY - CGFloat(p.v) * area.height)
    }

    /// The point of the fade in (`rising`) or the fade out drawn at `location`, within its fade.
    func fadePoint(at location: NSPoint, rising: Bool) -> FadeCurveSpec.Point {
        let span = fadeSpan(rising: rising)
        let area = fadeArea
        let t = span.length > 0 ? (scale.seconds(location.x) - span.start) / span.length : 0
        let v = area.height > 0 ? Double((area.maxY - location.y) / area.height) : 0
        return FadeCurveSpec.Point(t: min(max(t, 0), 1), v: min(max(v, 0), 1))
    }

    /// The fade's gain (0 to 1) `f` of the way through the fade in (`rising`) or the fade out, as
    /// drawn: its own shape's, else its standard curve's.
    func fadeValue(rising: Bool, at f: Double) -> Double {
        if let shape = fadeShape { return FadeCurveSpec.drawn(shape.side(rising: rising), rising: rising, at: f) }
        return Self.shape(fadeCurve, rising ? f : 1 - f)
    }

    private var draggingFadePoint: Bool {
        if case .fadePoint = dragging { return true }
        return false
    }

    /// The fade point drawn within `grab` of `location`, the nearest; nil with none.
    private func fadePointNear(_ location: NSPoint) -> (rising: Bool, index: Int)? {
        guard let shape = fadeShape else { return nil }
        var best: (rising: Bool, index: Int, d: CGFloat)?
        for rising in [true, false] where fadeSpan(rising: rising).length > 0 {
            for (i, p) in shape.side(rising: rising).points.enumerated() {
                let at = fadeLocation(p, rising: rising)
                let d = hypot(at.x - location.x, at.y - location.y)
                if d <= Self.grab, d < (best?.d ?? .infinity) { best = (rising, i, d) }
            }
        }
        return best.map { ($0.rising, $0.index) }
    }

    /// The fade whose drawn line passes within `grab` of `location` (inside the fade, clear of its
    /// ends, where the trim and the length handles are taken), or nil.
    private func fadeLineNear(_ location: NSPoint) -> Bool? {
        for rising in [true, false] {
            let span = fadeSpan(rising: rising)
            guard span.length > 0 else { continue }
            let a = scale.x(span.start)
            let b = scale.x(span.start + span.length)
            guard location.x > a + Self.grab, location.x < b - Self.grab else { continue }
            let f = (scale.seconds(location.x) - span.start) / span.length
            let y = fadeLocation(FadeCurveSpec.Point(t: f, v: fadeValue(rising: rising, at: f)), rising: rising).y
            if abs(y - location.y) <= Self.grab { return rising }
        }
        return nil
    }

    /// A press on a fade point takes it; one on a fade's line adds a point there (a cue with no
    /// shape of its own gets a straight, locked one) and takes it. Whether the press is the fade's:
    /// a press on the line that cannot add a point (the shape is full, or another point is too near
    /// in time) still is, so it never falls through to a click that moves the cue.
    private func takeFadePoint(at location: NSPoint, adding: Bool) -> Bool {
        guard fadePointsEditable else { return false }
        if let near = fadePointNear(location) {
            chosenFadePoint = near
        } else {
            guard adding, let rising = fadeLineNear(location) else { return false }
            var shape = fadeShape ?? BuiltInFadeShape()
            let side = shape.side(rising: rising)
            // The point goes on the line where it is drawn; the drag then moves it.
            var p = fadePoint(at: location, rising: rising)
            p.v = fadeValue(rising: rising, at: p.t)
            guard let added = FadeCurveSpec.adding(p, to: side.points) else { return true }
            if rising { shape.rising.points = added.points } else { shape.falling.points = added.points }
            fadeShape = shape
            chosenFadePoint = (rising, added.index)
        }
        guard let c = chosenFadePoint, let shape = fadeShape else { return false }
        dragging = .fadePoint(rising: c.rising, index: c.index)
        onDragBegan?()
        onFadePoints?(c.rising, shape.side(rising: c.rising).points, .began)
        return true
    }

    /// No fade point is chosen (another cue shown, Show Mode).
    func forgetFadePoint() { chosenFadePoint = nil }

    /// Removes the chosen fade point. Whether there was one.
    @discardableResult
    func removeChosenFadePoint() -> Bool {
        // A fade of no length draws no points, so none can be removed unseen.
        guard !isLocked, dragging == nil, let c = chosenFadePoint, var shape = fadeShape,
            shape.side(rising: c.rising).points.indices.contains(c.index),
            fadeSpan(rising: c.rising).length > 0
        else { return false }
        if c.rising { shape.rising.points.remove(at: c.index) } else { shape.falling.points.remove(at: c.index) }
        chosenFadePoint = nil
        fadeShape = shape
        onFadePoints?(c.rising, shape.side(rising: c.rising).points, .once)
        return true
    }

    override func setFrameSize(_ newSize: NSSize) {
        let changed = newSize.width != frame.width
        if newSize.height != frame.height { drawing = nil }  // built for the old height
        super.setFrameSize(newSize)
        guard changed else { return }
        scale.width = newSize.width
        // While the window is dragged to a new size the drawing stretches to fit; the peaks for
        // the new width are asked for once, when the drag ends.
        if inLiveResize {
            resizedLive = true
        } else {
            onResize?()
        }
    }

    override func viewDidEndLiveResize() {
        super.viewDidEndLiveResize()
        if resizedLive {
            resizedLive = false
            onResize?()
        }
    }

    /// The drawing for the current peaks and size, built once.
    func currentDrawing() -> WaveformDrawing {
        if let drawing { return drawing }
        let d = (peaks ?? partialPeaks).map { WaveformDrawing(peaks: $0, scale: scale, in: waveRect) } ?? .empty
        drawing = d
        return d
    }

    // MARK: Dragging (also the seam tests drive)

    /// Takes the handle under `x` (at height `y`; the default is the ruler), if any: a fade handle
    /// in the band along the top of the waves, otherwise the nearest trim handle or slice marker
    /// (not in Show Mode, nor before the file's length is known).
    @discardableResult
    func beginDrag(atX x: CGFloat, y: CGFloat = 0) -> Bool {
        // A handle drags once the file's length is known, drawn waves or not: a trim never waits on
        // the waveform read.
        guard !isLocked, duration != nil else { return false }
        removing = false
        handleX = x
        handleY = y
        handleMoved = false
        if fadesShown, y >= waveRect.minY, y <= waveRect.minY + Self.fadeBand {
            let di = abs(scale.x(fadeInStart + fadeIn) - x)
            let dout = abs(scale.x(fadeOutEnd - fadeOut) - x)
            if min(di, dout) <= Self.grab {
                dragging = di <= dout ? .fadeIn : .fadeOut
                fadeOrigin = (fadeIn, fadeOut)
                onDragBegan?()
                return true
            }
        }
        let at = NSPoint(x: x, y: y)
        if fadesShown, takeFadePoint(at: at, adding: false) { return true }
        var best: (handle: Handle, distance: CGFloat)?
        let marks = sliceMarks.enumerated().map { (Handle.slice($0), $1) }
        for (handle, t) in [(Handle.start, trimStart), (.end, endTime)] + marks {
            let d = abs(scale.x(t) - x)
            if d <= Self.grab, d < (best?.distance ?? .infinity) { best = (handle, d) }
        }
        guard let handle = best?.handle else {
            // Off every handle, a press on a fade's line adds a point to it there.
            return fadesShown && takeFadePoint(at: at, adding: true)
        }
        dragging = handle
        dragOrigin = (trimStart, trimEnd)
        if case .slice(let i) = handle { markOrigin = sliceMarks[i] }
        onDragBegan?()
        return true
    }

    /// Moves what is being dragged to `x`; a slice marker dragged above or below the view (`y`
    /// outside it) is shown as gone.
    func drag(toX x: CGFloat, y: CGFloat = 0) {
        guard let dragging, let duration else { return }
        let t = scale.seconds(x)
        switch dragging {
        case .start:
            // Core drops a marker the trims pass (with a warning): the trims stop short of them.
            trimStart = Self.clampStart(t, end: sliceMarks.first ?? endTime)
            onTrimChanging?(.start, trimStart)
        case .end:
            let e = Self.clampEnd(t, start: sliceMarks.last ?? trimStart, duration: duration)
            trimEnd = e
            onTrimChanging?(.end, e)
        case .slice(let i):
            guard sliceMarks.indices.contains(i) else { return }
            removing = y < 0 || y > bounds.height
            let lo = (i == 0 ? trimStart : sliceMarks[i - 1]) + Self.minLength
            let hi = (i == sliceMarks.count - 1 ? endTime : sliceMarks[i + 1]) - Self.minLength
            if lo <= hi { sliceMarks[i] = Self.clampRounded(t, lo, hi) }
        case .fadeIn:
            fadeIn = Self.clampRounded(t - fadeInStart, 0, max(0, fadeOutEnd - fadeInStart - fadeOut))
        case .fadeOut:
            fadeOut = Self.clampRounded(fadeOutEnd - t, 0, max(0, fadeOutEnd - fadeInStart - fadeIn))
        case .fadePoint(let rising, let i):
            guard var shape = fadeShape,
                let points = FadeCurveSpec.moving(
                    i, to: fadePoint(at: NSPoint(x: x, y: y), rising: rising), in: shape.side(rising: rising).points)
            else { return }
            if rising { shape.rising.points = points } else { shape.falling.points = points }
            fadeShape = shape
            onFadePoints?(rising, points, .moved)
        }
    }

    /// Commits the drag when it moved the handle from where it was taken. An end at the file's end
    /// is no trim at all (nil), as if never set. A slice marker let go outside the view is deleted.
    /// A press away from the handles ends with the section it has, as it is: this is also how a
    /// lost release is put away, so it is no click and moves nothing.
    func endDrag() {
        if endPress() { return }
        guard let handle = dragging else { return }
        dragging = nil
        defer { onDragEnded?() }
        switch handle {
        case .start:
            if trimStart != dragOrigin.start { onTrimCommit?(.start, trimStart) }
        case .end:
            let end: Double? = endTime >= (duration ?? .infinity) ? nil : endTime
            trimEnd = end
            if end != dragOrigin.end { onTrimCommit?(.end, end) }
        case .slice(let i):
            guard sliceMarks.indices.contains(i) else { return }
            if removing {
                removing = false
                sliceMarks.remove(at: i)
                if sliceCounts.indices.contains(i) { sliceCounts.remove(at: i) }
                onSliceCommit?(markOrigin, nil)
            } else if sliceMarks[i] != markOrigin {
                onSliceCommit?(markOrigin, sliceMarks[i])
            }
        case .fadeIn, .fadeOut:
            if fadeIn != fadeOrigin.in || fadeOut != fadeOrigin.out { onFadesCommit?(fadeIn, fadeOut) }
        case .fadePoint(let rising, _):
            onFadePoints?(rising, fadeShape?.side(rising: rising).points ?? [], .ended)
        }
    }

    /// A click away from every handle: any section goes, the position line goes there (inside the
    /// file, trimmed-off parts too, for the keys) and the cue is asked to play from there.
    func click(atX x: CGFloat) {
        guard !isLocked, !isReading, let duration else { return }
        let t = Self.clampRounded(scale.seconds(x), 0, duration)
        selection = nil
        insertion = t
        onInsertion?()
        onSeek?(t)
    }

    /// A press away from every handle: a click or a section, decided as the mouse moves.
    @discardableResult
    func beginPress(atX x: CGFloat) -> Bool {
        guard !isLocked, !isReading, let duration else { return false }
        pressAt = Self.clampRounded(scale.seconds(x), 0, duration)
        pressX = x
        pulled = false
        onDragBegan?()
        return true
    }

    /// The press moved to `x`: the section between it and where it went down, once that is at
    /// least `minLength` long (shorter is still a click). Past either edge of the view the view
    /// scrolls that way, a step per move, and stops at the file's ends.
    func dragSection(toX x: CGFloat) {
        guard let from = pressAt, let duration, !isLocked else { return }
        let width = bounds.width
        if width > 0, x < 0 || x > width {
            let over = Double((x < 0 ? x : x - width) / width)
            onPan?(-min(max(over, -Self.edgeStep), Self.edgeStep))
        }
        // A hand moves a pixel or two between press and release: that is a click, however much
        // file a pixel covers (on a long file it is more than `minLength`).
        if !pulled, abs(x - pressX) < Self.dragSlop { return }
        pulled = true
        let t = Self.clampRounded(scale.seconds(min(max(x, 0), width)), 0, duration)
        let section = abs(t - from) >= Self.minLength - 1e-9 ? min(from, t)...max(from, t) : nil
        guard section != selection else { return }
        // The position line stays: it shows where the cue is loaded, so where GO starts.
        selection = section
        onInsertion?()
    }

    /// The press let go at `x`: a section stays selected; anything shorter is a click where it
    /// went down.
    func endPress(atX x: CGFloat) {
        guard let from = pressAt else { return }
        dragSection(toX: x)
        // A press that never left its slop is a click, whatever section was selected before it.
        let section = pulled ? selection : nil
        pressAt = nil
        if section == nil { click(atX: scale.x(from)) }
        onDragEnded?()
    }

    /// Ends a press under way with no click (its release, if it comes, does nothing). Whether
    /// there was one.
    @discardableResult
    func endPress() -> Bool {
        guard pressAt != nil else { return false }
        pressAt = nil
        onDragEnded?()
        return true
    }

    /// How far (points) the pointer must move from a press before it is a section, not a click.
    static let dragSlop: CGFloat = 4

    /// The most of the view's width one move past its edge scrolls.
    static let edgeStep = 0.25

    /// The waveform's own keys while it has the focus: Shift-I and Shift-O set the start and end
    /// time, M adds a slice.
    enum EditKey: Equatable {
        case setStart, setEnd, addSlice
    }

    static func editKey(for event: NSEvent) -> EditKey? {
        guard event.type == .keyDown else { return nil }
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
            .subtracting([.capsLock, .numericPad, .function])
        switch (event.charactersIgnoringModifiers?.lowercased(), flags) {
        case ("i", .shift): return .setStart
        case ("o", .shift): return .setEnd
        case ("m", []): return .addSlice
        default: return nil
        }
    }

    override func keyDown(with event: NSEvent) {
        if Self.isDeleteKey(event), removeChosenFadePoint() { return }
        guard let key = Self.editKey(for: event) else { return super.keyDown(with: event) }
        if !isLocked, !event.isARepeat { onEditKey?(key) }
    }

    /// Delete or forward delete with no modifier: removes the chosen fade point.
    static func isDeleteKey(_ event: NSEvent) -> Bool {
        guard event.type == .keyDown else { return false }
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
            .subtracting([.capsLock, .numericPad, .function])
        return flags.isEmpty && (event.charactersIgnoringModifiers.map { $0 == "\u{7F}" || $0 == "\u{F728}" } ?? false)
    }

    /// Whether a key goes to the waveform before the app's cue hotkeys: its own edit keys, and
    /// Delete while a fade point is chosen.
    func takesKey(_ event: NSEvent) -> Bool {
        Self.editKey(for: event) != nil || (chosenFadePoint != nil && Self.isDeleteKey(event))
    }

    /// The slice (0-based, the last after the final marker) that plays file time `t`, or nil
    /// when `t` is outside the trims or there are no markers.
    func slice(at t: Double) -> Int? {
        guard !sliceMarks.isEmpty, t >= trimStart, t <= endTime else { return nil }
        return sliceMarks.filter { $0 <= t }.count
    }

    /// A double-click on a slice's play count asks to edit it.
    /// Whether it was on a count: a fast second click anywhere else is a click like the first.
    @discardableResult
    func doubleClick(atX x: CGFloat, y: CGFloat) -> Bool {
        guard !isLocked, let i = slice(at: scale.seconds(x)), countRect(i).contains(NSPoint(x: x, y: y)) else {
            return false
        }
        onEditCount?(i)
        return true
    }

    /// Where slice `index`'s play count is drawn: the middle of the visible part of the slice,
    /// along the bottom of the waves.
    func countRect(_ index: Int) -> NSRect {
        let a = index > 0 && index <= sliceMarks.count ? sliceMarks[index - 1] : trimStart
        let b = index < sliceMarks.count ? sliceMarks[index] : endTime
        let mid = (max(scale.x(a), 0) + min(scale.x(b), bounds.width)) / 2
        return NSRect(x: mid - 25, y: waveRect.maxY - Self.countBand, width: 50, height: Self.countBand)
    }

    /// Whether `p` is on a slice's drawn play count: a press there is for editing the count (a
    /// double-click), so it neither moves the cue nor starts a section.
    func onCount(_ p: NSPoint) -> Bool {
        guard !sliceMarks.isEmpty else { return false }
        return (0...sliceMarks.count).contains { countRect($0).contains(p) }
    }

    /// The shortest stretch core keeps between the trims (`MIN_SLICE_SECONDS`).
    static let minLength = 0.05

    static func clampStart(_ t: Double, end: Double) -> Double {
        rounded(min(max(0, t), max(0, end - minLength)))
    }

    static func clampEnd(_ t: Double, start: Double, duration: Double) -> Double {
        rounded(max(min(duration, t), min(duration, start + minLength)))
    }

    /// To the millisecond, as the fields show and core keeps.
    private static func rounded(_ t: Double) -> Double { (t * 1000).rounded() / 1000 }

    /// `t` within `lo...hi`, to the millisecond unless that would leave the range (core keeps
    /// markers 50 ms apart to within 1 ns, so a bound is never rounded past).
    static func clampRounded(_ t: Double, _ lo: Double, _ hi: Double) -> Double {
        min(max(rounded(min(max(t, lo), hi)), lo), hi)
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        let p = convert(event.locationInWindow, from: nil)
        // A second click within the system's double-click time is a click when it is not on a count:
        // clicking around the waves faster than twice a second must still move the cue each time.
        if event.clickCount == 2, doubleClick(atX: p.x, y: p.y) {
            return
        }
        if !beginDrag(atX: p.x, y: p.y), !onCount(p) {
            beginPress(atX: p.x)
        }
    }

    override func mouseDragged(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        if pressAt != nil {
            dragSection(toX: p.x)
        } else {
            if dragging != nil, !handleMoved {
                // A hand moves a pixel or two on a click, so a press on a handle that stays within
                // the slop moves nothing and ends as a click.
                // A fade point moves up and down too: a straight vertical drag raises its level.
                let still =
                    abs(p.x - handleX) < Self.dragSlop
                    && (!draggingFadePoint || abs(p.y - handleY) < Self.dragSlop)
                if still, p.y >= 0, p.y <= bounds.height { return }
                handleMoved = true
            }
            drag(toX: p.x, y: p.y)
        }
    }

    override func mouseUp(with event: NSEvent) {
        if pressAt != nil {
            endPress(atX: convert(event.locationInWindow, from: nil).x)
        } else if dragging != nil, !handleMoved, !isLocked, !draggingFadePoint {
            // A press on a handle that never moved is a click like any other on the waves.
            dragging = nil
            removing = false
            onDragEnded?()
            click(atX: handleX)
        } else {
            endDrag()
        }
    }

    // MARK: Zoom and pan

    override var acceptsFirstResponder: Bool { true }

    private func anchor(of event: NSEvent) -> Double {
        guard bounds.width > 0 else { return 0.5 }
        let x = convert(event.locationInWindow, from: nil).x
        return Double(min(max(x / bounds.width, 0), 1))
    }

    /// Pinch: spreading the fingers zooms in about the pointer.
    override func magnify(with event: NSEvent) {
        let m = Double(event.magnification)
        guard m.isFinite, m > -0.9 else { return }
        onZoom?(1 / (1 + m), anchor(of: event))
    }

    /// Option + vertical scroll or a mouse wheel zooms about the pointer (up zooms in); on a
    /// trackpad a horizontal scroll pans, and Shift + wheel pans for a mouse.
    override func scrollWheel(with event: NSEvent) {
        let precise = event.hasPreciseScrollingDeltas
        let dx = Double(event.scrollingDeltaX)
        let dy = Double(event.scrollingDeltaY)
        let width = max(1, Double(bounds.width))
        if !precise && event.modifierFlags.contains(.shift) {
            let d = dx != 0 ? dx : dy
            if d != 0 { onPan?(d * Self.wheelPoints / width) }
        } else if event.modifierFlags.contains(.option) || !precise {
            guard dy != 0 else { return }
            onZoom?(exp(-dy * (precise ? 0.02 : 0.2)), anchor(of: event))
        } else if abs(dx) > abs(dy) {
            onPan?(dx / width)
        } else {
            super.scrollWheel(with: event)
        }
    }

    /// Points a mouse-wheel notch moves a pan.
    static let wheelPoints = 20.0

    /// Cmd-= (or Cmd-+) zooms in and Cmd-- out about the middle while the waveform is focused.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask).subtracting([.shift, .numericPad])
        guard window?.firstResponder === self, flags == .command,
            let key = event.charactersIgnoringModifiers
        else { return super.performKeyEquivalent(with: event) }
        switch key {
        case "=", "+": onZoom?(0.5, 0.5)
        case "-": onZoom?(2, 0.5)
        default: return super.performKeyEquivalent(with: event)
        }
        return true
    }

    override func resetCursorRects() {
        guard !isLocked, duration != nil else { return }
        for t in [trimStart, endTime] + sliceMarks {
            addCursorRect(
                NSRect(x: scale.x(t) - Self.grab, y: 0, width: Self.grab * 2, height: bounds.height),
                cursor: .resizeLeftRight)
        }
    }

    // MARK: Drawing

    override func draw(_ dirtyRect: NSRect) {
        // `clipsToBounds` defaults to false since the macOS 14 SDK: a line at an x outside the
        // visible span would land on the neighbouring views. Clipping here does the same on
        // every system, whatever the SDK default.
        NSBezierPath.clip(bounds)
        Self.waveBackground.setFill()
        waveRect.fill()
        NSColor.controlBackgroundColor.setFill()
        NSRect(x: 0, y: 0, width: bounds.width, height: Self.rulerHeight).fill()
        drawRuler(dirtyRect)
        let wave = waveRect
        NSColor.systemTeal.setStroke()
        let path = NSBezierPath()
        path.lineWidth = 1
        for c in currentDrawing().columns where c.x >= dirtyRect.minX - 1 && c.x <= dirtyRect.maxX + 1 {
            path.move(to: NSPoint(x: c.x, y: c.top))
            path.line(to: NSPoint(x: c.x, y: c.bottom))
        }
        path.stroke()
        if duration != nil {
            // What the trims leave out is dimmed.
            NSColor.black.withAlphaComponent(0.55).setFill()
            let a = scale.x(trimStart)
            let b = scale.x(endTime)
            NSRect(x: 0, y: wave.minY, width: max(0, a), height: wave.height).fill()
            NSRect(x: b, y: wave.minY, width: max(0, bounds.width - b), height: wave.height).fill()
            // A skipped slice is darker than the slices that play, less so than what the trims
            // leave out.
            Self.skippedTint.setFill()
            for r in skippedRects() { r.fill() }
            if let selection {
                // The section: a light wash across the waves with faint edges, so the brighter
                // position line stands out against them.
                let a = scale.x(selection.lowerBound)
                let b = scale.x(selection.upperBound)
                Self.sectionWash.setFill()
                NSRect(x: a, y: wave.minY, width: max(1, b - a), height: wave.height).fill()
                Self.sectionEdge.setFill()
                for x in [a, b] { NSRect(x: x - 0.5, y: wave.minY, width: 1, height: wave.height).fill() }
            }
            // Under the handles and markers: a marker placed where the line is stays seen.
            if let insertion {
                Self.positionLine.setFill()
                NSRect(x: scale.x(insertion) - 0.5, y: wave.minY, width: 1, height: wave.height).fill()
            }
            drawHandle(at: a, start: true)
            drawHandle(at: b, start: false)
            drawSlices()
            if fadesShown { drawFades() }
        }
        if let playhead {
            NSColor.systemYellow.setFill()
            NSRect(x: scale.x(playhead) - 0.5, y: wave.minY, width: 1, height: wave.height).fill()
        }
        if let message, peaks == nil, !(silent && duration != nil) {
            let attrs: [NSAttributedString.Key: Any] = [
                .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
                .foregroundColor: Self.messageColour,
            ]
            let size = message.size(withAttributes: attrs)
            message.draw(
                at: NSPoint(x: wave.midX - size.width / 2, y: wave.midY - size.height / 2), withAttributes: attrs)
        }
    }

    /// The dark tint over a slice that is skipped.
    static let skippedTint = NSColor.black.withAlphaComponent(0.4)

    /// The part of the waves each skipped slice covers (a cue without markers is one slice).
    func skippedRects() -> [NSRect] {
        guard duration != nil else { return [] }
        let wave = waveRect
        let edges = [trimStart] + sliceMarks + [endTime]
        return sliceCounts.enumerated().compactMap { i, count in
            guard count == .skip, i + 1 < edges.count else { return nil }
            let a = scale.x(edges[i])
            let b = scale.x(edges[i + 1])
            return b > a ? NSRect(x: a, y: wave.minY, width: b - a, height: wave.height) : nil
        }
    }

    /// Each marker as a green line with a handle in the ruler (the one being dragged out, not at
    /// all), and each slice's play count along the bottom (∞: until devamped, 0: skipped).
    private func drawSlices() {
        guard !sliceMarks.isEmpty else { return }
        let wave = waveRect
        for (i, t) in sliceMarks.enumerated() where !(removing && dragging == .slice(i)) {
            let x = scale.x(t)
            NSColor.systemGreen.setFill()
            NSRect(x: x - 0.5, y: wave.minY, width: 1, height: wave.height).fill()
            NSRect(x: x - 3, y: Self.rulerHeight - 8, width: 6, height: 8).fill()
        }
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 10, weight: .semibold),
            .foregroundColor: NSColor.systemGreen,
        ]
        for i in 0...sliceMarks.count {
            let text = (sliceCounts.indices.contains(i) ? sliceCounts[i] : 1).label
            let r = countRect(i)
            let size = text.size(withAttributes: attrs)
            text.draw(at: NSPoint(x: r.midX - size.width / 2, y: r.midY - size.height / 2), withAttributes: attrs)
        }
    }

    /// The fade-in rising on its curve or shape from where it starts (the start trim, or the file's
    /// start with the shape's lock off) and the fade-out falling to where it ends, across the height
    /// of the waves, with a length handle at the top of each; a shape's control points on its fade,
    /// a custom one's guide line under them.
    private func drawFades() {
        let wave = fadeArea
        let a = fadeInStart
        let b = fadeOutEnd
        func point(_ rising: Bool, _ f: Double) -> NSPoint {
            fadeLocation(FadeCurveSpec.Point(t: f, v: fadeValue(rising: rising, at: f)), rising: rising)
        }
        /// Enough steps for a smooth line at the width the fade is drawn (2 points a step), at least 32.
        func steps(_ length: Double) -> Int {
            let width = abs(scale.x(length) - scale.x(0))
            return min(max(32, Int(width / 2)), 2048)
        }
        let path = NSBezierPath()
        path.lineWidth = 1.5
        path.move(to: fadeIn > 0 ? point(true, 0) : NSPoint(x: scale.x(a), y: wave.minY))
        if fadeIn > 0 {
            let n = steps(fadeIn)
            for k in 1...n { path.line(to: point(true, Double(k) / Double(n))) }
        }
        path.line(to: fadeOut > 0 ? point(false, 0) : NSPoint(x: scale.x(b), y: wave.minY))
        if fadeOut > 0 {
            let n = steps(fadeOut)
            for k in 1...n { path.line(to: point(false, Double(k) / Double(n))) }
        }
        if let shape = fadeShape, shape.kind == .custom {
            for rising in [true, false] where (rising ? fadeIn : fadeOut) > 0 {
                FadeCurveView.drawGuide(shape.side(rising: rising), rising: rising) {
                    self.fadeLocation($0, rising: rising)
                }
            }
        }
        NSColor.systemYellow.setStroke()
        path.stroke()
        NSColor.systemYellow.setFill()
        for t in [a + fadeIn, b - fadeOut] {
            NSRect(x: scale.x(t) - 3, y: wave.minY - 3, width: 6, height: 6).fill()
        }
        guard let shape = fadeShape else { return }
        for rising in [true, false] where (rising ? fadeIn : fadeOut) > 0 {
            let chosen = chosenFadePoint.flatMap { $0.rising == rising ? $0.index : nil }
            FadeCurveView.drawPoints(
                shape.side(rising: rising).points.map { fadeLocation($0, rising: rising) }, chosen: chosen)
        }
    }

    /// A rising fade's gain at fraction `t` on core's curve `curve`; a
    /// falling one at fraction `t` is `shape(1 - t)`. For drawing only: the engine computes what is
    /// heard.
    static func shape(_ curve: String, _ t: Double) -> Double {
        let t = min(max(t, 0), 1)
        let k = log(1000.0)
        let e = { (t: Double) in (exp(k * t) - 1) / (exp(k) - 1) }
        switch curve {
        case "equal_power": return sin(Double.pi / 2 * t)
        case "s_curve": return (1 - cos(Double.pi * t)) / 2
        case "exponential": return e(t)
        case "logarithmic": return 1 - e(1 - t)
        default: return t
        }
    }

    private func drawHandle(at x: CGFloat, start: Bool) {
        // A handle at the very edge of the view is drawn whole, not half cut by the clip.
        guard x >= -1, x <= bounds.width + 1 else { return }
        let x = min(max(x, 0.5), bounds.width - 0.5)
        NSColor.systemOrange.setFill()
        NSRect(x: x - 0.5, y: Self.rulerHeight, width: 1, height: waveRect.height).fill()
        let tri = NSBezierPath()
        let w = Self.handleWidth
        tri.move(to: NSPoint(x: x, y: Self.rulerHeight))
        tri.line(to: NSPoint(x: x, y: 2))
        tri.line(to: NSPoint(x: start ? x + w : x - w, y: 2))
        tri.close()
        tri.fill()
    }

    /// The ruler's ticks (x, time) at a step that leaves room for a label, and where each label starts.
    /// The handles' triangles lie over the ruler's lower part: a label starting under the start handle
    /// starts beside it, and one running under the end handle is left out (its tick stays).
    func rulerMarks(labelWidth: (String) -> CGFloat) -> [(x: CGFloat, text: String, labelX: CGFloat?)] {
        guard scale.end > scale.start, bounds.width > 0 else { return [] }
        let span = scale.end - scale.start
        let minStep = span * 70 / Double(bounds.width)
        let steps: [Double] = [0.01, 0.05, 0.1, 0.25, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 1800, 3600]
        let step = steps.first { $0 >= minStep } ?? 3600
        let handles = duration != nil
        let startEdge = min(max(scale.x(trimStart), 0.5), bounds.width - 0.5)
        let endEdge = min(max(scale.x(endTime), 0.5), bounds.width - 0.5)
        var marks: [(x: CGFloat, text: String, labelX: CGFloat?)] = []
        var t = (scale.start / step).rounded(.up) * step
        while t <= scale.end {
            let x = scale.x(t)
            let text = CueTime.running(t)
            let width = labelWidth(text)
            var at: CGFloat? = x + 2
            let clear = startEdge + Self.handleWidth + 2
            if handles, let a = at, a < clear, a + width > startEdge { at = clear }
            if handles, let a = at, a + width > endEdge - Self.handleWidth, a < endEdge { at = nil }
            // A label that would run past the view's edge is left out, never drawn cut.
            if let a = at, a + width > bounds.width { at = nil }
            marks.append((x, text, at))
            t += step
        }
        return marks
    }

    /// Times are marked along the top only once the file's length is known: a still, or a file not
    /// read or missing, has no time to mark.
    var showsRuler: Bool { duration != nil }

    private func drawRuler(_ dirtyRect: NSRect) {
        guard showsRuler else { return }
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 9, weight: .regular),
            .foregroundColor: NSColor.secondaryLabelColor,
        ]
        NSColor.tertiaryLabelColor.setFill()
        for mark in rulerMarks(labelWidth: { $0.size(withAttributes: attrs).width }) {
            NSRect(x: mark.x, y: Self.rulerHeight - 6, width: 1, height: 6).fill()
            if let labelX = mark.labelX { mark.text.draw(at: NSPoint(x: labelX, y: 2), withAttributes: attrs) }
        }
    }
}
