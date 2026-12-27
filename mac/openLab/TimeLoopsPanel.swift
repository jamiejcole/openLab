// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The time and loops tab of an Audio or Video cue (AUD-10, AUD-11, AUD-12, AUD-14, VID-07; QLab
/// surfaces `inspector.audio.time-loops`, `inspector.video.time-loops`): start and end trim fields
/// and how many times the cue plays on the left, the file's waveform with draggable trims, slice
/// markers and fades filling the rest, and under it the slice buttons, the built-in fade switch
/// with its curve, a Video cue's hold-at-end box, and zoom. A file with no sound the engine can
/// read (every movie until sound from video files is built) shows the time ruler alone, its
/// trims, slices and fades over it. Edits are reported as `Change`s; the inspector turns them into
/// model commands. Peaks come from the engine (`waveform` request) and are kept per file and zoom.
/// An Audio or Video cue's playback rate (AUD-13, QLab 5 manual pp. 179-180), and a Fade cue's
/// rate to fade to (p. 203): 1 plays the file as it is, 2 in half the time. As the engine holds it:
/// a value above 0 outside `range` is held at the nearest end; 0, a negative or no number is refused.
enum PlaybackRate {
    static let range = 0.03...33.0

    /// The value a field's `text` stands for, held in `range` and kept to thousandths, or nil when
    /// the text is no rate (empty, not a plain decimal number, 0 or below).
    static func typed(_ text: String) -> Double? {
        let t = text.trimmingCharacters(in: .whitespaces)
        let plain =
            !t.isEmpty && t.filter { $0 == "." }.count <= 1 && t != "."
            && t.allSatisfy { $0 == "." || ("0"..."9").contains($0) }
        guard plain, let v = Double(t), v.isFinite, v > 0 else { return nil }
        return held((v * 1000).rounded() / 1000)
    }

    /// `value` held in `range`.
    static func held(_ value: Double) -> Double { min(max(value, range.lowerBound), range.upperBound) }

    /// A stored rate (absent or not a number: 1).
    static func of(_ json: JSONValue?) -> Double {
        guard let v = json?.doubleValue, v.isFinite, v > 0 else { return 1 }
        return v
    }

    /// As a field shows it: up to three decimals, no trailing zeros (`1`, `0.5`, `1.25`).
    static func text(_ value: Double) -> String {
        var s = String(format: "%.3f", value)
        while s.hasSuffix("0") { s.removeLast() }
        if s.hasSuffix(".") { s.removeLast() }
        return s
    }
}

/// How a slice plays (QLab 5 manual p. 179): a number of times, until devamped, or not at all.
enum SlicePlay: Equatable, ExpressibleByIntegerLiteral {
    case times(Int)
    /// Loops until devamped or stopped.
    case endless
    /// Not played: the cue goes from the slice before it straight to the next that plays.
    case skip

    /// The most plays a count field takes.
    static let most = 1_000_000

    /// As stored (docs/file-format.md §5): a number of plays, the number 0 for until devamped,
    /// the text "skip" for a skipped slice. Anything else is no play count.
    init?(json: JSONValue?) {
        if json?.stringValue == "skip" {
            self = .skip
        } else if let n = json?.doubleValue, n >= 0, n == n.rounded(), n <= Double(UInt32.max) {
            self = n == 0 ? .endless : .times(Int(n))
        } else {
            return nil
        }
    }

    /// A stored number: 0 is until devamped.
    init(integerLiteral value: Int) {
        self = value == 0 ? .endless : .times(value)
    }

    /// What a user typed for a slice: a whole number of plays, 0 to skip it, a letter (or the
    /// endless mark) to loop it until devamped. Anything else is refused.
    init?(typed text: String) {
        if let n = Int(text) {
            guard (0...Self.most).contains(n) else { return nil }
            self = n == 0 ? .skip : .times(n)
        } else if text == Self.endlessMark || text.first?.isLetter == true {
            self = .endless
        } else {
            return nil
        }
    }

    static let endlessMark = "\u{221E}"

    var json: JSONValue {
        switch self {
        case .times(let n): return .int(Int64(n))
        case .endless: return .int(0)
        case .skip: return .string("skip")
        }
    }

    /// As drawn on the slice and offered for editing: the number, 0 for a skipped slice, the
    /// endless mark.
    var label: String {
        switch self {
        case .times(let n): return String(n)
        case .endless: return Self.endlessMark
        case .skip: return "0"
        }
    }

    /// As the play-count field of a cue without slices shows it: an endless cue's field is off and
    /// shows the count it would play with the infinite-loop choice off (`kept`, else 1).
    func fieldText(kept: Int?) -> String { self == .endless ? String(kept ?? 1) : label }
}

@MainActor
final class TimeLoopsPanel: NSObject, NSTextFieldDelegate {
    enum Change: Equatable {
        case start(Double)
        /// nil: the end of the file.
        case end(Double?)
        /// How the cue plays; with slices, how the last slice does.
        case playCount(SlicePlay)
        /// A new marker; the slice before it plays once.
        case addSlice(Double)
        /// New markers, one edit (a section's two edges); each fits as `addSlice` does.
        case addSlices([Double])
        /// The marker at `from` moved to `to`.
        case moveSlice(from: Double, to: Double)
        /// The marker at this time deleted.
        case removeSlice(Double)
        case clearSlices
        /// The play count of the slice the marker at this time ends.
        case sliceCount(Double, SlicePlay)
        /// Built-in fade lengths (0: none) and the one curve of both; nil keeps what the cue has.
        case fades(fadeIn: Double?, fadeOut: Double?, curve: String?)
        /// The fade in's (`rising`) or the fade out's control points; `gesture` names the drag the
        /// edit belongs to (nil: a change in one go). A cue with no shape of its own gets a
        /// straight, locked one.
        case fadePoints(rising: Bool, points: [FadeCurveSpec.Point], gesture: Int?)
        /// Both fades' shape kind (linear or custom); their points are kept.
        case fadeKind(FadeCurveSpec.Kind)
        /// The fades kept to the trims (on) or to the file's start and end.
        case fadeLock(Bool)
        /// A Video cue's last frame stays up (and the cue active) until it is stopped.
        case holdAtEnd(Bool)
        /// How fast the file plays (`PlaybackRate`); `gesture` names the drag on the field it belongs
        /// to (nil: typed).
        case rate(Double, gesture: Int?)
        /// The pitch kept at a rate other than 1, or moving with it.
        case preservePitch(Bool)
    }

    /// A slice marker: where it is in the file, and how the slice it ends plays.
    struct SliceMark: Equatable {
        var time: Double
        var playCount: SlicePlay
    }

    /// `kind` with `change` made to it. The inspector applies it to the cue as the model has it
    /// plus any edit not yet answered, never to a copy the tab kept: a drag or a quick second edit
    /// changes only what it touched, and an edit made meanwhile elsewhere (another client, OSC,
    /// undo) stays. A marker that is no longer there, or a place too near another, changes
    /// nothing.
    static func apply(_ change: Change, to kind: JSONValue) -> JSONValue {
        var kind = kind
        var marks = marks(of: kind)
        let start = kind["start_time"]?.doubleValue ?? 0
        let end = kind["end_time"]?.doubleValue ?? .infinity
        let index = { (t: Double) in marks.firstIndex { abs($0.time - t) < 1e-9 } }
        /// Whether `t` may hold a marker given the others in `others`.
        func fits(_ t: Double, among others: [SliceMark]) -> Bool {
            let near = WaveformView.minLength - 1e-9
            return t - start >= near && end - t >= near && others.allSatisfy { abs($0.time - t) >= near }
        }
        switch change {
        case .start(let t):
            kind.set("start_time", .double(t))
            return kind
        case .end(let e):
            kind.set("end_time", e.map { .double($0) } ?? .null)
            return kind
        case .playCount(let n):
            kind.set("last_slice_play_count", n.json)
            return kind
        case .holdAtEnd(let on):
            kind.set("hold_at_end", .bool(on))
            return kind
        case .rate(let r, _):
            kind.set("rate", .double(PlaybackRate.held(r)))
            return kind
        case .preservePitch(let on):
            kind.set("preserve_pitch", .bool(on))
            return kind
        case .addSlice(let t): return apply(.addSlices([t]), to: kind)
        case .addSlices(let times):
            let before = marks
            for t in times where marks.count < maxSliceMarks && fits(t, among: marks) {
                marks.insert(SliceMark(time: t, playCount: 1), at: marks.firstIndex { $0.time > t } ?? marks.count)
            }
            if marks == before { return kind }
        case .moveSlice(let from, let to):
            guard let i = index(from) else { return kind }
            var others = marks
            others.remove(at: i)
            // Only between the same neighbours: a move never reorders the slices' counts.
            let before = i > 0 ? marks[i - 1].time : -Double.infinity
            let after = i + 1 < marks.count ? marks[i + 1].time : Double.infinity
            guard to > before, to < after, fits(to, among: others) else { return kind }
            marks[i].time = to
        case .removeSlice(let t):
            guard let i = index(t) else { return kind }
            marks.remove(at: i)
        case .clearSlices: marks = []
        case .sliceCount(let t, let n):
            guard let i = index(t) else { return kind }
            marks[i].playCount = n
        case .fades(let fadeIn, let fadeOut, let curve):
            for (key, length) in [("fade_in", fadeIn), ("fade_out", fadeOut)] {
                var spec = kind[key] ?? .object(["duration": .double(0), "curve": .string("linear")])
                if let length { spec.set("duration", .double(length)) }
                if let curve { spec.set("curve", .string(curve)) }
                kind.set(key, spec)
            }
            return kind
        case .fadePoints(let rising, let points, _):
            var shape = BuiltInFadeShape(json: kind["fade_shape"]) ?? BuiltInFadeShape()
            if rising { shape.rising.points = points } else { shape.falling.points = points }
            kind.set("fade_shape", shape.json)
            return kind
        case .fadeKind(let k):
            var shape = BuiltInFadeShape(json: kind["fade_shape"]) ?? BuiltInFadeShape()
            shape.rising.kind = k
            shape.falling.kind = k
            kind.set("fade_shape", shape.json)
            return kind
        case .fadeLock(let on):
            var shape = BuiltInFadeShape(json: kind["fade_shape"]) ?? BuiltInFadeShape()
            shape.lock = on
            kind.set("fade_shape", shape.json)
            return kind
        }
        kind.set(
            "slices",
            .array(marks.map { .object(["time": .double($0.time), "play_count": $0.playCount.json]) }))
        return kind
    }

    static func marks(of kind: JSONValue) -> [SliceMark] {
        (kind["slices"]?.arrayValue ?? []).compactMap { m in
            guard let t = m["time"]?.doubleValue, let n = SlicePlay(json: m["play_count"]) else { return nil }
            return SliceMark(time: t, playCount: n)
        }
    }

    /// Peaks asked for: one file, one stretch of it, at one width.
    struct PeaksKey: Hashable {
        let cue: ModelID
        let media: String
        let start: Double
        let end: Double
        let buckets: Int
    }

    static let cacheLimit = 16
    /// The audio engine plays at most 256 slices, one more when a start part way in splits a loop
    /// (`MAX_SLICES`): more markers would leave a cue that cannot play.
    static let maxSliceMarks = 254
    /// The fade each way that switching the built-in fades on gives, at most a quarter of the cue.
    static let defaultFade = 1.0
    let view = NSStackView()
    let startField = NSTextField()
    let endField = NSTextField()
    let countField = NSTextField()
    let playRadio = NSButton(radioButtonWithTitle: loc("timeLoops.play"), target: nil, action: nil)
    let loopRadio = NSButton(radioButtonWithTitle: loc("timeLoops.loop"), target: nil, action: nil)
    /// The infinity mark in the count column beside the infinite-loop choice (it has no field).
    let loopMark = NSTextField(labelWithString: SlicePlay.endlessMark)
    private var playRow = NSStackView()
    private var loopRow = NSStackView()
    /// The column beside the timeline: the trims, the play count and a Video cue's keep-last-frame box.
    private let left = NSStackView()
    /// The count each cue last played a fixed number of times, which its greyed field keeps while
    /// the infinite choice is on (the show stores one number: 0 is infinite).
    var keptCounts: [ModelID: Int] = [:]
    let slicesNote = NSTextField(wrappingLabelWithString: loc("timeLoops.slicesNote"))
    let waveform = WaveformView()
    let zoomOutButton = NSButton()
    let zoomInButton = NSButton()
    /// Stops the cue's preview and puts the playhead line back at the start (the timeline's rewind).
    let resetButton = NSButton()
    /// Previews the cue from the start; while it previews, stops it.
    let previewButton = NSButton()
    let deleteSlicesButton = NSButton(title: loc("timeLoops.deleteSlices"), target: nil, action: nil)
    let addSliceButton = NSButton(title: loc("timeLoops.addSlice"), target: nil, action: nil)
    let fadeCheck = NSButton(checkboxWithTitle: loc("timeLoops.fades"), target: nil, action: nil)
    /// A Video cue's hold at end; hidden for an Audio cue.
    let holdCheck = NSButton(checkboxWithTitle: loc("timeLoops.holdAtEnd"), target: nil, action: nil)
    let fadeCurvePopup = NSPopUpButton()
    /// The rate the file plays at, typed or dragged up and down (QLab 5 manual p. 179), and whether
    /// the pitch is kept at it; beside the built-in fades, as QLab's row has them.
    let rateField = GeometryField()
    let pitchCheck = NSButton(checkboxWithTitle: loc("timeLoops.preservePitch"), target: nil, action: nil)
    let rateLabel = NSTextField(labelWithString: loc("timeLoops.rate"))
    /// The drag on the rate field under way, whose edits share an undo step.
    private(set) var rateGesture: Int?
    /// A still's fade lengths, typed (it has no timeline to drag them on); shown only for a still.
    let fadeInField = NSTextField()
    let fadeOutField = NSTextField()
    private var stillFadeRow = NSStackView()
    /// What a still has no use for: the trim, play and slice column and the timeline's buttons.
    private var timelineViews: [NSView] = []
    /// Edits one slice's play count in place, over its number on the waveform.
    let sliceCountField = NSTextField()
    /// The slice whose count `sliceCountField` edits (its index when the edit began) and the
    /// marker that ends it (nil: the last slice).
    private(set) var editingSlice: Int?
    private var editingMark: Double?
    /// The drag of a fade point under way, whose edits share an undo step.
    private(set) var fadeGesture: Int?
    private static var fadeGestures = 0

    var onChange: ((Change) -> Void)?
    /// The preview button asked to start or stop the shown cue's preview, the reset button to end it.
    var onPreview: (() -> Void)?
    var onReset: (() -> Void)?
    /// A click in the waveform asks the shown cue to play from this file time (seconds, 0 or more).
    var onSeek: ((ModelID, Double) -> Void)?
    /// The points clicks have asked the engine to stand at that it has not yet reported, oldest
    /// first: a report of an earlier one, arriving after a later click, is stale, not a move away.
    private var sentSeeks: [Double] = []
    /// A drag on the waveform starts or ends: its commit must reach the cue it started on.
    var onHold: ((Bool) -> Void)?
    /// A typed value was refused here (its `Localizable.strings` key); the field shows the model's again.
    var onInvalid: ((String) -> Void)?
    /// Fetches peaks (the store's `waveform`); the last argument is given the start of the drawing
    /// while the file is still being read.
    var loadPeaks:
        (
            (ModelID, Double, Double, Int, @escaping @MainActor (WaveformPeaks) -> Void) async
                -> Result<WaveformPeaks, EngineError>
        )?
    var isLocked = false {
        didSet {
            applyLock()
            if !isLocked, oldValue { reload() }
        }
    }
    /// Locked, but for the waves: what View alone shows of another computer's show.
    var readsLocked = false {
        didSet { if readsLocked, !oldValue { reload() } }
    }
    /// The tab is the one on screen. Peaks are fetched only then.
    var isActive = false {
        didSet { if isActive, !oldValue { reload() } }
    }

    private(set) var cache: [PeaksKey: WaveformPeaks] = [:]
    private var cacheOrder: [PeaksKey] = []
    /// The file shown: its cue, reference (with the audio track played, for a movie) and length.
    private var file: (cue: ModelID, media: String, duration: Double)?
    private var shownCue: ModelID?
    /// The shown cue's file is missing or cannot be read.
    private var missing = false
    /// The shown cue's file has no sound to draw: its time ruler alone, no peaks asked for.
    private(set) var silent = false
    /// The shown cue is a Video cue showing a still: it has no time line.
    private var still = false
    private var kind: JSONValue = .null
    private var generation = 0
    /// The fetch under way (tests wait on it).
    private(set) var loading: Task<Void, Never>?
    /// The generation of the read out; one at a time for the panel.
    private var inFlight: Int?
    /// A zoom or pan asked for other peaks while a read was out.
    private(set) var reloadPending = false

    override init() {
        super.init()
        startField.setAX(AX.timeLoopsStart)
        endField.setAX(AX.timeLoopsEnd)
        countField.setAX(AX.timeLoopsCount)
        playRadio.setAX(AX.timeLoopsPlay)
        loopRadio.setAX(AX.timeLoopsLoop)
        // A plain view is not an accessibility element: without these VoiceOver and UI tests do not see it.
        waveform.setAccessibilityElement(true)
        waveform.setAccessibilityRole(.image)
        waveform.setAX(AX.timeLoopsWaveform, label: loc("timeLoops.waveform"))
        zoomOutButton.setAX(AX.timeLoopsZoomOut)
        zoomInButton.setAX(AX.timeLoopsZoomIn)
        resetButton.setAX(AX.timeLoopsReset)
        previewButton.setAX(AX.timeLoopsPreview)
        deleteSlicesButton.setAX(AX.timeLoopsDeleteSlices)
        addSliceButton.setAX(AX.timeLoopsAddSlice)
        fadeCheck.setAX(AX.timeLoopsFades)
        holdCheck.setAX(AX.timeLoopsHoldAtEnd)
        holdCheck.isHidden = true
        fadeCurvePopup.setAX(AX.timeLoopsFadeCurve)
        fadeInField.setAX(AX.timeLoopsFadeIn)
        fadeOutField.setAX(AX.timeLoopsFadeOut)
        sliceCountField.setAX(AX.timeLoopsSliceCount)
        rateField.setAX(AX.timeLoopsRate, label: loc("timeLoops.rate.label"))
        pitchCheck.setAX(AX.timeLoopsPreservePitch)
        pitchCheck.toolTip = loc("timeLoops.preservePitch.tip")
        for f in [startField, endField, countField, sliceCountField, fadeInField, fadeOutField, rateField] {
            f.delegate = self
            f.usesSingleLineMode = true
            f.alignment = .right
        }
        startField.widthAnchor.constraint(equalToConstant: 100).isActive = true
        endField.widthAnchor.constraint(equalToConstant: 100).isActive = true
        countField.widthAnchor.constraint(equalToConstant: 50).isActive = true
        fadeInField.widthAnchor.constraint(equalToConstant: 80).isActive = true
        fadeOutField.widthAnchor.constraint(equalToConstant: 80).isActive = true
        rateField.widthAnchor.constraint(equalToConstant: 50).isActive = true
        rateField.alignment = .center
        rateField.scrub = GeometryField.Scrub(
            step: Self.rateStep, range: PlaybackRate.range, whole: false,
            start: { [weak self] in
                guard let self, !isLocked, !still, shownCue != nil else { return nil }
                return PlaybackRate.of(kind["rate"])
            },
            moved: { [weak self] v in self?.rateDragged(to: v) },
            ended: { [weak self] in
                guard let self, rateGesture != nil else { return }
                rateGesture = nil
                onHold?(false)
            },
            began: { [weak self] in
                guard let self else { return }
                Self.fadeGestures += 1
                rateGesture = Self.fadeGestures
                onHold?(true)
            })
        for r in [playRadio, loopRadio] {
            r.target = self
            r.action = #selector(radioChanged(_:))
        }
        for (b, action) in [
            (deleteSlicesButton, #selector(deleteSlices)), (addSliceButton, #selector(addSlice)),
            (fadeCheck, #selector(fadeToggled)), (holdCheck, #selector(holdToggled)),
            (pitchCheck, #selector(pitchToggled)),
        ] {
            b.target = self
            b.action = action
        }
        for b in [deleteSlicesButton, addSliceButton] { b.bezelStyle = .texturedRounded }
        fillFadeCurveMenu()
        fadeCurvePopup.target = self
        fadeCurvePopup.action = #selector(fadeCurveChanged)
        sliceCountField.isHidden = true
        sliceCountField.alignment = .center
        waveform.addSubview(sliceCountField)
        for (b, symbol, key, action) in [
            (zoomOutButton, "minus.magnifyingglass", "timeLoops.zoomOut", #selector(zoomOut)),
            (zoomInButton, "plus.magnifyingglass", "timeLoops.zoomIn", #selector(zoomIn)),
            (resetButton, "backward.end.fill", "timeLoops.reset", #selector(resetClicked)),
            (previewButton, "play.fill", "timeLoops.preview", #selector(previewClicked)),
        ] {
            b.bezelStyle = .texturedRounded
            b.image = NSImage(systemSymbolName: symbol, accessibilityDescription: loc(key))
            b.toolTip = loc(key)
            b.target = self
            b.action = action
        }
        slicesNote.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        slicesNote.textColor = .secondaryLabelColor
        slicesNote.preferredMaxLayoutWidth = 170
        waveform.onTrimChanging = { [weak self] handle, t in
            guard let self else { return }
            (handle == .start ? startField : endField).stringValue = CueTime.precise(t)
        }
        waveform.onTrimCommit = { [weak self] handle, t in self?.commitDrag(handle, t) }
        waveform.onSliceCommit = { [weak self] from, to in
            guard let self, !isLocked else { return }
            onChange?(to.map { .moveSlice(from: from, to: $0) } ?? .removeSlice(from))
        }
        waveform.onFadesCommit = { [weak self] fadeIn, fadeOut in
            guard let self, !isLocked else { return }
            onChange?(.fades(fadeIn: fadeIn, fadeOut: fadeOut, curve: nil))
        }
        waveform.onFadePoints = { [weak self] rising, points, phase in
            guard let self, !isLocked else { return }
            if phase == .began {
                Self.fadeGestures += 1
                fadeGesture = Self.fadeGestures
            }
            // Every step of one drag shares the drag's name, so the drag is one undo step.
            onChange?(.fadePoints(rising: rising, points: points, gesture: phase == .once ? nil : fadeGesture))
            if phase == .ended || phase == .once { fadeGesture = nil }
        }
        waveform.onDragBegan = { [weak self] in self?.onHold?(true) }
        waveform.onDragEnded = { [weak self] in
            self?.syncWaveform()
            self?.onHold?(false)
        }
        waveform.onInsertion = { [weak self] in self?.applyLock() }
        waveform.onSeek = { [weak self] t in
            // Only once the file's length is known: before that the engine has nothing to place it in.
            guard let self, !isLocked, let file, t.isFinite else { return }
            sentSeeks.append(max(0, t))
            if sentSeeks.count > 16 { sentSeeks.removeFirst() }
            onSeek?(file.cue, max(0, t))
        }
        waveform.onEditKey = { [weak self] key in
            guard let self else { return }
            switch key {
            case .setStart: setStartHere()
            case .setEnd: setEndHere()
            case .addSlice: addSlice()
            }
        }
        waveform.onEditCount = { [weak self] i in self?.editSliceCount(i) }
        waveform.onResize = { [weak self] in self?.reload() }
        waveform.onZoom = { [weak self] factor, anchor in self?.zoom(by: factor, anchor: anchor) }
        waveform.onPan = { [weak self] fraction in
            guard let self else { return }
            self.pan(bySeconds: -fraction * (self.visible.end - self.visible.start))
        }
        layout()
    }

    private func layout() {
        func row(_ title: String, _ control: NSView) -> NSView {
            let label = NSTextField(labelWithString: title)
            label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            label.textColor = .secondaryLabelColor
            label.alignment = .right
            label.widthAnchor.constraint(equalToConstant: 60).isActive = true
            let s = NSStackView(views: [label, control])
            s.spacing = 6
            return s
        }
        // Two choices in a column, as QLab 5's tab: the count field beside the first, the infinity mark
        // (no field) beside the second.
        playRadio.widthAnchor.constraint(equalToConstant: 105).isActive = true
        loopRadio.widthAnchor.constraint(equalToConstant: 105).isActive = true
        loopMark.alignment = .center
        loopMark.textColor = .secondaryLabelColor
        loopMark.widthAnchor.constraint(equalToConstant: 50).isActive = true
        playRow = NSStackView(views: [playRadio, countField])
        playRow.spacing = 6
        loopRow = NSStackView(views: [loopRadio, loopMark])
        loopRow.spacing = 6
        // The slice buttons stand at the foot of the left column, level with the zoom and preview buttons
        // under the timeline (QLab's Delete All and Add Slice).
        let sliceButtons = NSStackView(views: [deleteSlicesButton, addSliceButton])
        sliceButtons.spacing = 6
        sliceButtons.distribution = .fillEqually
        sliceButtons.widthAnchor.constraint(equalToConstant: Self.leftWidth).isActive = true
        for b in [deleteSlicesButton, addSliceButton] {
            b.controlSize = .small
            b.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        for v in [
            row(loc("timeLoops.start"), startField), row(loc("timeLoops.end"), endField), playRow, loopRow,
            holdCheck, slicesNote,
        ] { left.addArrangedSubview(v) }
        left.orientation = .vertical
        left.alignment = .leading
        left.widthAnchor.constraint(equalToConstant: Self.leftWidth).isActive = true
        // The column holds its rows at the top and takes the height the timeline has, so the slice buttons
        // under it stay level with the timeline's own buttons.
        left.setHuggingPriority(.defaultHigh, for: .vertical)
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        // A Video cue's keep-last-frame box is with the play count on the left. Two rows under the
        // timeline, each narrow enough that the tab fits the least window with the sidebar open: the
        // slice and zoom buttons, then the built-in fades.
        let strip = NSStackView(views: [spacer, zoomOutButton, zoomInButton, resetButton, previewButton])
        strip.spacing = 4
        rateLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        rateLabel.textColor = .secondaryLabelColor
        // The rate and its pitch box lead the row, then the built-in fades (QLab's order).
        let fadeStrip = NSStackView(views: [rateLabel, rateField, pitchCheck, fadeCheck, fadeCurvePopup])
        fadeStrip.spacing = 6
        fadeStrip.setCustomSpacing(4, after: rateLabel)
        fadeStrip.setCustomSpacing(14, after: pitchCheck)
        waveform.translatesAutoresizingMaskIntoConstraints = false
        waveform.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        waveform.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        waveform.heightAnchor.constraint(greaterThanOrEqualToConstant: 80).isActive = true
        func small(_ key: String) -> NSTextField {
            let l = NSTextField(labelWithString: loc(key))
            l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            l.textColor = .secondaryLabelColor
            return l
        }
        stillFadeRow = NSStackView(views: [
            small("timeLoops.fadeIn"), fadeInField, small("timeLoops.fadeOut"), fadeOutField,
        ])
        stillFadeRow.spacing = 6
        stillFadeRow.isHidden = true
        let leftSpace = NSView()
        leftSpace.widthAnchor.constraint(equalToConstant: Self.leftWidth).isActive = true
        timelineViews = [left, sliceButtons, strip, leftSpace]

        let top = NSStackView(views: [left, waveform])
        top.orientation = .horizontal
        top.alignment = .top
        top.distribution = .fill
        top.spacing = 12
        left.topAnchor.constraint(equalTo: top.topAnchor).isActive = true
        waveform.topAnchor.constraint(equalTo: top.topAnchor).isActive = true
        waveform.bottomAnchor.constraint(equalTo: top.bottomAnchor).isActive = true
        let buttons = NSStackView(views: [sliceButtons, strip])
        buttons.orientation = .horizontal
        buttons.alignment = .centerY
        buttons.spacing = 12
        // The fades sit under the timeline, in its column, as the Rate and fade row does in QLab.
        let fadeRows = NSStackView(views: [fadeStrip, stillFadeRow])
        fadeRows.orientation = .vertical
        fadeRows.alignment = .leading
        fadeRows.spacing = 4
        let fades = NSStackView(views: [leftSpace, fadeRows])
        fades.orientation = .horizontal
        fades.alignment = .top
        fades.spacing = 12
        view.orientation = .vertical
        view.alignment = .leading
        view.distribution = .fill
        view.spacing = 4
        for v in [top, buttons, fades] {
            view.addArrangedSubview(v)
            v.widthAnchor.constraint(equalTo: view.widthAnchor).isActive = true
        }
        // The timeline takes the height the two rows under it leave, whatever they need. A stack view has no
        // size of its own: its hugging priority, not its content's, says which of the three gives way.
        // With all three alike any of them could take the height, and the timeline ran up over the tabs.
        // Below required: a row's own centring comes first.
        top.setHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        for v in [buttons, fades] { v.setHuggingPriority(.defaultHigh, for: .vertical) }
    }

    /// The left column's width: the fields and radios above, the slice buttons below.
    static let leftWidth: CGFloat = 180

    @objc private func previewClicked() { onPreview?() }
    @objc private func resetClicked() { onReset?() }

    /// The preview button shows Stop while the cue previews; Reset is for a preview or a started cue.
    func showPreview(active: Bool, canPreview: Bool) {
        previewButton.image = NSImage(
            systemSymbolName: active ? "stop.fill" : "play.fill",
            accessibilityDescription: loc(active ? "timeLoops.stopPreview" : "timeLoops.preview"))
        previewButton.toolTip = loc(active ? "timeLoops.stopPreview" : "timeLoops.preview")
        previewButton.isEnabled = canPreview
        resetButton.isEnabled = canPreview && active
        // A symbol button draws in the accent colour whatever its state in dark appearance: grey it while off.
        resetButton.contentTintColor = resetButton.isEnabled ? nil : .disabledControlTextColor
    }

    // MARK: Showing

    var startTime: Double { kind["start_time"]?.doubleValue ?? 0 }
    var endTime: Double? { kind["end_time"]?.doubleValue }
    var playCount: SlicePlay { SlicePlay(json: kind["last_slice_play_count"]) ?? 1 }
    var hasSlices: Bool { !sliceMarks.isEmpty }
    var sliceMarks: [SliceMark] { Self.marks(of: kind) }
    var fadeIn: Double { kind["fade_in"]?["duration"]?.doubleValue ?? 0 }
    var fadeOut: Double { kind["fade_out"]?["duration"]?.doubleValue ?? 0 }
    /// The built-in fades' curve: the fade-in's, which the tab sets for both.
    var fadeCurve: String { kind["fade_in"]?["curve"]?.stringValue ?? "linear" }
    /// The built-in fades' own shape and lock, or nil (they follow `fadeCurve`, kept to the trims).
    var fadeShape: BuiltInFadeShape? { BuiltInFadeShape(json: kind["fade_shape"]) }
    /// The built-in fades are on while either has a length.
    var hasFades: Bool { fadeIn > 0 || fadeOut > 0 }
    var holdsAtEnd: Bool { kind["hold_at_end"] == .bool(true) }
    /// The cue's playback rate (absent: 1) and whether it keeps its pitch at it.
    var rate: Double { PlaybackRate.of(kind["rate"]) }
    var preservesPitch: Bool { kind["preserve_pitch"] == .bool(true) }
    /// How much a point of drag up the rate field raises the rate.
    static let rateStep = 0.01

    /// What the shown cue's file is, for its timeline: a sound file (a waveform), a movie (the
    /// hold-at-end box; the waveform of the audio track it plays, or with no sound the ruler alone),
    /// or a still (no time line at all).
    enum Media: Equatable {
        case sound
        /// `track`: the audio track the cue plays, nil for a movie with no sound.
        case movie(track: Int?)
        case still
    }

    /// Shows an Audio or Video cue's `kind`; `duration` is its file's length, nil while not known;
    /// `missing`: the file is missing or cannot be read, so no length or waveform will come. A field
    /// being typed in keeps its text.
    func show(cue: ModelID, kind: JSONValue, duration: Double?, missing: Bool = false, media: Media = .sound) {
        self.kind = kind
        self.missing = missing
        var track: Int?
        if case .movie(let played) = media { track = played }
        silent = media == .still || media == .movie(track: nil)
        still = media == .still
        holdCheck.isHidden = media == .sound
        left.spacing = holdCheck.isHidden ? 8 : 4  // the box's row fits the least window's inspector
        // Only an Audio cue's built-in fades have a shape of their own (and its lock).
        shapesOffered = media == .sound
        waveform.fadePointsEditable = shapesOffered
        // A still's tab is its fades alone, typed: nothing else on it applies to a picture with no length.
        for v in timelineViews { v.isHidden = still }
        // A still keeps the built-in fades box with its curve pop-up, as a movie has; its lengths are typed below.
        stillFadeRow.isHidden = !still
        holdCheck.state = holdsAtEnd ? .on : .off
        // A field typed in or dragged keeps what it shows until the edit ends.
        if rateField.currentEditor() == nil, !rateField.isScrubbing { rateField.stringValue = PlaybackRate.text(rate) }
        pitchCheck.state = preservesPitch ? .on : .off
        waveform.silent = silent
        // A movie's waveform is its audio track's: another track is another drawing.
        let media = (kind["media"]?.stringValue ?? "") + (track.map { "\u{0}\($0)" } ?? "")
        let newFile = duration.flatMap { d in
            (kind["media"]?.stringValue ?? "").isEmpty || d <= 0 ? nil : (cue, media, d)
        }
        // Another cue is shown afresh even when neither file is known yet, so its first drawing says
        // that its file is being read.
        let fileChanged =
            cue != shownCue || newFile?.0 != file?.cue || newFile?.1 != file?.media
            || newFile?.2 != file?.duration
        file = newFile
        // A position line, section or count edit belongs to the cue it was made on.
        if cue != shownCue {
            shownCue = cue
            sentSeeks.removeAll()
            waveform.insertion = nil
            waveform.selection = nil
            // A press held on the cue shown before must not, let go, move this one.
            waveform.endPress()
            waveform.forgetFadePoint()
            endSliceCountEdit()
        }
        if startField.currentEditor() == nil { startField.stringValue = CueTime.precise(startTime) }
        if endField.currentEditor() == nil {
            endField.stringValue = (endTime ?? duration).map(CueTime.precise) ?? ""
        }
        let looping = playCount == .endless
        if case .times(let n) = playCount { keptCounts[cue] = n }
        if countField.currentEditor() == nil { countField.stringValue = playCount.fieldText(kept: keptCounts[cue]) }
        playRadio.state = looping ? .off : .on
        loopRadio.state = looping ? .on : .off
        slicesNote.isHidden = !hasSlices
        if waveform.dragging == nil { syncWaveform() }
        fadeCheck.state = hasFades ? .on : .off
        if fadeInField.currentEditor() == nil { fadeInField.stringValue = CueTime.precise(fadeIn) }
        if fadeOutField.currentEditor() == nil { fadeOutField.stringValue = CueTime.precise(fadeOut) }
        fillFadeCurveMenu()
        if fileChanged {
            waveform.duration = file?.duration
            waveform.peaks = nil
            waveform.partialPeaks = nil
            waveform.playhead = nil
            waveform.insertion = nil
            waveform.selection = nil
            waveform.readFailed = false
            endSliceCountEdit()
            setVisible(start: 0, end: file?.duration ?? 1)
            reload()
        }
        showMessage()
        applyLock()
    }

    /// What the waveform says while it draws no peaks: no file, the file missing, the read failed,
    /// (the file being read has none).
    private func showMessage() {
        let key: String
        if (kind["media"]?.stringValue ?? "").isEmpty {
            key = "timeLoops.noFile"
        } else if still {
            key = "timeLoops.still"
        } else if missing {
            key = "timeLoops.missing"
        } else if waveform.readFailed {
            key = "timeLoops.unavailable"
        } else {
            // The file being read: the area stands empty, with no words (QLab 5 draws the waves in).
            waveform.message = nil
            return
        }
        waveform.message = loc(key)
    }

    /// The waveform shows the cue as last shown here. While a drag is under way the view keeps its
    /// own handle; when the drag ends it is shown afresh (`onDragEnded`), so nothing the drag
    /// kept outlives it.
    private func syncWaveform() {
        waveform.trimStart = startTime
        waveform.trimEnd = endTime
        let marks = sliceMarks
        waveform.sliceMarks = marks.map(\.time)
        waveform.sliceCounts = marks.map(\.playCount) + [playCount]
        waveform.fadesShown = hasFades
        waveform.fadeIn = fadeIn
        waveform.fadeOut = fadeOut
        waveform.fadeCurve = fadeCurve
        waveform.fadeShape = fadeShape
    }

    /// Draws the playhead line at `position`, where the engine says the cue is in the file while
    /// playing or paused (slices, loop passes and devamps already applied), or at `loadedAt`, where
    /// it stands loaded; none draws no line. The timeline shows one position: a click's line is
    /// kept while the cue stands at it (paused there: the play line drawn over it; loaded there:
    /// that line alone) and goes once the cue is anywhere else (playing on, loaded elsewhere by a
    /// Load cue, a click it ignored).
    func showProgress(position: Double?, loadedAt: Double? = nil) {
        let at = position ?? loadedAt
        var shown = at
        if let at, let clicked = waveform.insertion {
            let reported = sentSeeks.lastIndex { abs($0 - at) < 0.05 }
            if let reported { sentSeeks.removeSubrange(...reported) } else { sentSeeks.removeAll() }
            if abs(clicked - at) >= 0.05 {
                // A report of a point clicked earlier is late, not the cue moved on: the click's own
                // line and its keys stay until the engine reports the click's point or another.
                let late = reported != nil && !sentSeeks.isEmpty
                if late {
                    shown = nil
                } else {
                    waveform.insertion = nil
                    applyLock()
                }
            } else if position == nil {
                shown = nil
            }
        }
        waveform.playhead = file == nil ? nil : shown
    }

    private func applyLock() {
        let sliced = hasSlices
        // A still has no time line: only its fades apply to it.
        let off = isLocked || still
        for f in [fadeInField, fadeOutField] { f.isEnabled = !isLocked }
        for c in [startField, endField] as [NSControl] { c.isEnabled = !off }
        // With slices the choices and the count give way to the note: each slice has its own count.
        playRow.isHidden = sliced
        loopRow.isHidden = sliced
        for c in [playRadio, loopRadio] as [NSControl] { c.isEnabled = !off && !sliced }
        loopMark.textColor = off ? .disabledControlTextColor : .secondaryLabelColor
        countField.isEnabled = !off && !sliced && playCount != .endless
        deleteSlicesButton.isEnabled = !off && sliced
        addSliceButton.isEnabled = !off && (waveform.insertion != nil || waveform.selection != nil)
        // A selected section puts a marker on each edge: the button says so.
        addSliceButton.title = loc(waveform.selection != nil ? "timeLoops.addSlices" : "timeLoops.addSlice")
        fadeCheck.isEnabled = !isLocked
        fadeCurvePopup.isEnabled = !isLocked && hasFades
        holdCheck.isEnabled = !off
        // A still has no rate (docs/file-format.md); Show Mode locks both as it does the trims.
        rateField.isEnabled = !off
        pitchCheck.isEnabled = !off
        rateLabel.textColor = off ? .disabledControlTextColor : .secondaryLabelColor
        if isLocked {
            rateField.endScrub()
            endSliceCountEdit()
            waveform.forgetFadePoint()
        }
        waveform.isLocked = isLocked
        waveform.window?.invalidateCursorRects(for: waveform)
    }

    // MARK: Zoom and peaks

    var visible: (start: Double, end: Double) { (waveform.scale.start, waveform.scale.end) }

    private func setVisible(start: Double, end: Double) {
        waveform.scale = WaveformScale(start: start, end: end, width: waveform.bounds.width)
    }

    @objc func zoomIn() { zoom(by: 0.5) }
    @objc func zoomOut() { zoom(by: 2) }

    /// Narrows or widens the visible stretch, within the file, keeping the time at `anchor` (a
    /// fraction of the view's width; the middle by default) where it is.
    func zoom(by factor: Double, anchor: Double = 0.5) {
        guard let viewport = viewport?.zoomed(by: factor, anchor: anchor) else { return }
        show(viewport)
    }

    /// Moves the visible stretch along the file by `seconds`, stopping at its start and end.
    func pan(bySeconds seconds: Double) {
        guard let viewport = viewport?.panned(by: seconds) else { return }
        show(viewport)
    }

    private var viewport: WaveformViewport? {
        file.map { WaveformViewport(start: visible.start, end: visible.end, duration: $0.duration) }
    }

    private func show(_ viewport: WaveformViewport) {
        guard viewport.start != visible.start || viewport.end != visible.end else { return }
        setVisible(start: viewport.start, end: viewport.end)
        reload()
    }

    /// The peaks for what is visible at the view's width: from the cache, or fetched. Only while
    /// the tab is on screen and not in Show Mode: reading a waveform decodes the whole file, which
    /// a show in progress must not pay for a click in the cue list.
    func reload() { ask(busyRetries: 0) }

    /// How many times a refusal for too many waveforms waiting is asked again before giving up.
    static let busyRetryLimit = 3

    private func ask(busyRetries: Int) {
        // Whatever read is out is for something no longer asked for, even when nothing is asked now.
        generation += 1
        // A file with no sound has no peaks to ask for: its ruler is drawn as it is.
        guard let file, isActive, !isLocked || readsLocked, !silent else { return }
        let (a, b) = visible
        let scaleFactor = waveform.window?.backingScaleFactor ?? 2
        let width = Int(waveform.bounds.width * scaleFactor)
        let key = PeaksKey(
            cue: file.cue, media: file.media, start: a, end: b, buckets: min(8192, max(1, width > 0 ? width : 1024)))
        if let hit = cache[key] {
            reloadPending = false
            waveform.peaks = hit
            return
        }
        guard let loadPeaks else { return }
        // Each read decodes a whole file and the engine queues only a few: one is out for the whole
        // panel, and of the asks made meanwhile (a pinch, arrowing through cues) only the latest is
        // kept and made when it comes back. The result of a read nobody asks for now is dropped.
        if inFlight != nil {
            reloadPending = true
            return
        }
        reloadPending = false
        let gen = generation
        inFlight = gen
        loading = Task { [weak self] in
            let result = await loadPeaks(key.cue, key.start, key.end, key.buckets) { [weak self] partial in
                // The waves so far, while the file is read: only for what is still asked for, and
                // only until the first whole drawing (the finished answer replaces them whole).
                guard let self, gen == self.generation, partial.cue == key.cue, self.waveform.peaks == nil
                else { return }
                self.waveform.partialPeaks = partial
            }
            guard let self else { return }
            self.inFlight = nil
            if self.reloadPending {
                self.reloadPending = false
                self.ask(busyRetries: 0)
                return
            }
            guard gen == self.generation else { return }
            switch result {
            case .success(let peaks):
                self.remember(key, peaks)
                self.waveform.partialPeaks = nil
                self.waveform.peaks = peaks
            case .failure(.engine(.commandRefused, _)) where busyRetries < Self.busyRetryLimit:
                // The engine's queue was full of reads that nobody waits for now; it drains.
                self.ask(busyRetries: busyRetries + 1)
            case .failure:
                // Clicks still move the cue and place the line without a drawing.
                self.waveform.peaks = nil
                self.waveform.partialPeaks = nil
                self.waveform.readFailed = true
                self.showMessage()
            }
        }
    }

    private func remember(_ key: PeaksKey, _ peaks: WaveformPeaks) {
        if cache[key] == nil { cacheOrder.append(key) }
        cache[key] = peaks
        while cacheOrder.count > Self.cacheLimit { cache[cacheOrder.removeFirst()] = nil }
    }

    // MARK: Edits

    /// A handle let go somewhere new (the view compares with where it was taken, so a second drag
    /// before the engine answered the first still counts).
    private func commitDrag(_ handle: WaveformView.Handle, _ t: Double?) {
        guard !isLocked else { return }
        switch handle {
        case .start: if let t { onChange?(.start(t)) }
        case .end: onChange?(.end(t))
        case .slice, .fadeIn, .fadeOut, .fadePoint: break
        }
    }

    /// A new marker at the position line, or one on each edge of the selected section (an edge
    /// outside the trims or within `minLength` of a trim or a marker gets none; the section then
    /// plays once). The slice before a new marker plays once and the one after keeps the count the
    /// split slice had, as QLab does.
    @objc func addSlice() {
        guard !isLocked else { return }
        let wanted: [Double]
        if let section = waveform.selection {
            wanted = [section.lowerBound, section.upperBound]
        } else if let t = waveform.insertion {
            wanted = [t]
        } else {
            return
        }
        let marks = sliceMarks
        guard marks.count < Self.maxSliceMarks else { return refuseSlice("timeLoops.invalid.tooManySlices") }
        let end = endTime ?? file?.duration ?? .infinity
        let bounds = [startTime, end] + marks.map(\.time)
        let times = wanted.filter { t in
            bounds.allSatisfy({ abs($0 - t) >= WaveformView.minLength - 1e-9 }) && t > startTime && t < end
        }
        guard !times.isEmpty else { return refuseSlice("timeLoops.invalid.slice") }
        guard marks.count + times.count <= Self.maxSliceMarks else {
            return refuseSlice("timeLoops.invalid.tooManySlices")
        }
        onChange?(times.count == 1 ? .addSlice(times[0]) : .addSlices(times))
    }

    /// Shift-I: the start time goes to the section's left edge, else to the position line.
    func setStartHere() {
        guard !isLocked, let t = waveform.selection?.lowerBound ?? waveform.insertion else { return }
        if let key = startRefusal(t) { return refuseSlice(key) }
        if t != startTime { onChange?(.start(t)) }
    }

    /// Shift-O: the end time goes to the section's right edge, else to the position line; at the
    /// file's end it is no trim at all.
    func setEndHere() {
        guard !isLocked, let t = waveform.selection?.upperBound ?? waveform.insertion else { return }
        if let key = endRefusal(t) { return refuseSlice(key) }
        let value = endValue(t)
        if value != endTime { onChange?(.end(value)) }
    }

    /// Why the start cannot be `t` (a `Localizable.strings` key), or nil.
    private func startRefusal(_ t: Double) -> String? {
        // Until the file's length is known there is nothing to check a start against: the engine
        // would take one past the end and the cue would play nothing.
        guard let end = endTime ?? file?.duration else { return "timeLoops.invalid.unknownLength" }
        if t > end - WaveformView.minLength { return "timeLoops.invalid.trim" }
        if let first = sliceMarks.first, t > first.time - WaveformView.minLength {
            return "timeLoops.invalid.trimSlices"
        }
        return nil
    }

    /// Why the end cannot be `t`, or nil.
    private func endRefusal(_ t: Double) -> String? {
        if t < startTime + WaveformView.minLength { return "timeLoops.invalid.trim" }
        if let last = sliceMarks.last, t < last.time + WaveformView.minLength {
            return "timeLoops.invalid.trimSlices"
        }
        return nil
    }

    /// An end at or past the file's end is the end of the file.
    private func endValue(_ t: Double) -> Double? { file.map { t >= $0.duration } == true ? nil : t }

    @objc func deleteSlices() {
        guard !isLocked, hasSlices else { return }
        // The section was a way to make slices; with them gone it has nothing to act on.
        waveform.selection = nil
        onChange?(.clearSlices)
    }

    private func refuseSlice(_ key: String) { onInvalid?(key) }

    /// The built-in fades on (each way `defaultFade`, at most a quarter of the cue) or off (no
    /// length; the curve is kept).
    @objc private func fadeToggled() {
        guard !isLocked else { return }
        if fadeCheck.state == .on, !hasFades {
            let length = (endTime ?? file?.duration).map { $0 - startTime } ?? 4 * Self.defaultFade
            let d = WaveformView.clampRounded(min(Self.defaultFade, length / 4), 0, Self.defaultFade)
            onChange?(.fades(fadeIn: d, fadeOut: d, curve: nil))
        } else if fadeCheck.state == .off, hasFades {
            onChange?(.fades(fadeIn: 0, fadeOut: 0, curve: nil))
        }
        // The cue as shown (the inspector shows it again with the edit).
        fadeCheck.state = hasFades ? .on : .off
    }

    /// Preserve pitch, on or off.
    @objc private func pitchToggled() {
        guard !isLocked, !still else { return }
        let on = pitchCheck.state == .on
        if on != preservesPitch { onChange?(.preservePitch(on)) }
        pitchCheck.state = preservesPitch ? .on : .off
    }

    /// A drag on the rate field moved it to `value` (already held in range): shown and sent at once,
    /// every step of the drag one undo step.
    private func rateDragged(to value: Double) {
        guard !isLocked, !still else { return }
        rateField.stringValue = PlaybackRate.text(value)
        if value != rate { onChange?(.rate(value, gesture: rateGesture)) }
    }

    /// A Video cue's hold at end, on or off.
    @objc private func holdToggled() {
        guard !isLocked else { return }
        let on = holdCheck.state == .on
        if on != holdsAtEnd { onChange?(.holdAtEnd(on)) }
        // The cue as shown (the inspector shows it again with the edit).
        holdCheck.state = holdsAtEnd ? .on : .off
    }

    /// The menu's items, by tag: the two shapes, a standard curve an older show holds, the lock.
    enum FadeMenuItem: Int {
        case linear = 0
        case custom, stored
        case lock = 10
    }

    @objc private func fadeCurveChanged() {
        guard !isLocked else { return }
        let picked = fadeCurvePopup.selectedItem.flatMap { FadeMenuItem(rawValue: $0.tag) }
        // The pop-up shows the shape, never the lock: put the shown choice back at once (the edit
        // shows itself when the inspector shows the cue again).
        selectFadeMenuItem()
        let shape = fadeShape
        switch picked {
        case .linear:
            if let shape {
                if shape.rising.kind != .linear || shape.falling.kind != .linear { onChange?(.fadeKind(.linear)) }
            } else {
                // With no shape of its own a cue follows its fades' curves: a standard one an older
                // show holds is put straight.
                let out = kind["fade_out"]?["curve"]?.stringValue ?? Self.linearShape
                if fadeCurve != Self.linearShape || out != Self.linearShape {
                    onChange?(.fades(fadeIn: nil, fadeOut: nil, curve: Self.linearShape))
                }
            }
        case .custom:
            if shape?.rising.kind != .custom || shape?.falling.kind != .custom { onChange?(.fadeKind(.custom)) }
        case .lock:
            onChange?(.fadeLock(!(shape?.lock ?? true)))
        case .stored, nil:
            // The shape the cue already has: picking it changes nothing.
            break
        }
    }

    /// The shape the built-in fades take with no shape of their own, which the menu's first item
    /// names. QLab's menu has a linear and a custom shape; a cue stored with another standard curve
    /// (an older show) shows it as a third item until a shape is picked.
    static let linearShape = "linear"

    private var shownOtherShape: String?
    /// The shown cue's fades take a shape of their own (an Audio cue's), and the menu offers it.
    private var shapesOffered = true
    private var menuOffersShapes: Bool?

    /// The menu: Linear, Custom, the standard curve the cue holds when that is another and it has
    /// no shape of its own, then the lock, ticked while on (a cue with no shape is locked). A Video
    /// cue's fades have no shape of their own: Linear and a stored curve only.
    private func fillFadeCurveMenu() {
        let other = fadeShape == nil && fadeCurve != Self.linearShape ? fadeCurve : nil
        if fadeCurvePopup.numberOfItems == 0 || other != shownOtherShape || menuOffersShapes != shapesOffered {
            shownOtherShape = other
            menuOffersShapes = shapesOffered
            fadeCurvePopup.removeAllItems()
            func add(_ title: String, _ tag: FadeMenuItem) {
                let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
                item.tag = tag.rawValue
                fadeCurvePopup.menu?.addItem(item)
            }
            add(loc("fade.curve.\(Self.linearShape)"), .linear)
            if shapesOffered { add(loc("fade.shape.custom"), .custom) }
            if let other { add(loc("fade.curve.\(other)"), .stored) }
            if shapesOffered {
                fadeCurvePopup.menu?.addItem(.separator())
                add(loc("timeLoops.fadeLock"), .lock)
            }
        }
        fadeCurvePopup.menu?.item(withTag: FadeMenuItem.lock.rawValue)?.state = fadeShape?.lock == false ? .off : .on
        selectFadeMenuItem()
    }

    /// Shows the cue's shape as the pop-up's choice.
    private func selectFadeMenuItem() {
        let shown: FadeMenuItem
        if let shape = fadeShape {
            shown = shape.kind == .custom ? .custom : .linear
        } else {
            shown = shownOtherShape == nil ? .linear : .stored
        }
        fadeCurvePopup.selectItem(withTag: shown.rawValue)
    }

    /// Opens the in-place editor on slice `index`'s play count (the last slice's is the cue's
    /// `last_slice_play_count`).
    func editSliceCount(_ index: Int) {
        let marks = sliceMarks
        guard !isLocked, !marks.isEmpty, index >= 0, index <= marks.count else { return }
        // One edit at a time: a field editor still open is closed without its text.
        endSliceCountEdit()
        editingSlice = index
        editingMark = index < marks.count ? marks[index].time : nil
        let count = index < marks.count ? marks[index].playCount : playCount
        sliceCountField.stringValue = count.label
        sliceCountField.frame = waveform.countRect(index)
        sliceCountField.isHidden = false
        waveform.window?.makeFirstResponder(sliceCountField)
    }

    private func endSliceCountEdit() {
        editingSlice = nil
        editingMark = nil
        sliceCountField.abortEditing()
        sliceCountField.isHidden = true
    }

    /// A slice's typed play count, as QLab takes one: a whole number of plays, 0 to skip the
    /// slice, or a letter (or ∞) to loop until devamped. The slice is the one the marker found
    /// when the edit began ends, wherever it is now.
    private func commitSliceCount(_ text: String) {
        guard editingSlice != nil else { return }
        let mark = editingMark
        endSliceCountEdit()
        guard let n = SlicePlay(typed: text) else { return refuseSlice("timeLoops.invalid.sliceCount") }
        if let mark {
            onChange?(.sliceCount(mark, n))
        } else if n != playCount {
            onChange?(.playCount(n))
        }
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard control.endTyping(by: selector) else { return false }
        // Esc reports no end of editing, and that is what puts this field away.
        if control === sliceCountField, !sliceCountField.isHidden { endSliceCountEdit() }
        return true
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        guard !isLocked, let field = obj.object as? NSTextField else { return }
        let text = field.stringValue.trimmingCharacters(in: .whitespaces)
        if field === sliceCountField { return commitSliceCount(text) }
        if field === fadeInField || field === fadeOutField {
            guard let t = CueTime.parse(text) else {
                onInvalid?("inspector.invalid.time")
                field.stringValue = CueTime.precise(field === fadeInField ? fadeIn : fadeOut)
                return
            }
            let isIn = field === fadeInField
            if t != (isIn ? fadeIn : fadeOut) {
                onChange?(.fades(fadeIn: isIn ? t : nil, fadeOut: isIn ? nil : t, curve: nil))
            }
            field.stringValue = CueTime.precise(t)
            return
        }
        if field === rateField {
            guard !still else { return }
            // Above 0 is held in range, as the engine holds it; 0, a negative or no number is refused.
            guard let r = PlaybackRate.typed(text) else {
                onInvalid?("timeLoops.invalid.rate")
                field.stringValue = PlaybackRate.text(rate)
                return
            }
            if r != rate { onChange?(.rate(r, gesture: nil)) }
            field.stringValue = PlaybackRate.text(r)
            return
        }
        if field === countField {
            guard let n = Int(text), (1...SlicePlay.most).contains(n) else {
                return refuse(field, "timeLoops.invalid.count")
            }
            if .times(n) != playCount { onChange?(.playCount(.times(n))) }
            return
        }
        if field === endField, text.isEmpty {
            if endTime != nil { onChange?(.end(nil)) }
            return
        }
        guard let t = CueTime.parse(text) else { return refuse(field, "inspector.invalid.time") }
        if field === startField {
            if let key = startRefusal(t) { return refuse(field, key) }
            if t != startTime { onChange?(.start(t)) }
            field.stringValue = CueTime.precise(t)
        } else if field === endField {
            if let key = endRefusal(t) { return refuse(field, key) }
            let value = endValue(t)
            if value != endTime { onChange?(.end(value)) }
            field.stringValue = CueTime.precise(value ?? t)
        }
    }

    private func refuse(_ field: NSTextField, _ key: String) {
        onInvalid?(key)
        if field === startField {
            field.stringValue = CueTime.precise(startTime)
        } else if field === endField {
            field.stringValue = (endTime ?? file?.duration).map(CueTime.precise) ?? ""
        } else {
            field.stringValue = playCount.fieldText(kept: shownCue.flatMap { keptCounts[$0] })
        }
    }

    @objc private func radioChanged(_ sender: NSButton) {
        guard !isLocked, !hasSlices else { return }
        if sender === loopRadio {
            if playCount != .endless { onChange?(.playCount(.endless)) }
        } else if playCount == .endless {
            onChange?(.playCount(.times(max(1, shownCue.flatMap { keptCounts[$0] } ?? 1))))
        }
    }
}
