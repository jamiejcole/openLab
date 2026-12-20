// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// What the Timecode tab offers as a list's source: this Mac's MIDI inputs (nil until the engine has
/// listed them) for MTC, the workspace's audio input patches for LTC, each with the inputs its device
/// has here (nil: not known).
struct TimecodeSources: Equatable {
    struct Patch: Equatable {
        let id: ModelID
        let title: String
        let channels: Int?
    }

    var midiInputs: [String]?
    var inputPatches: [Patch] = []
}

/// A cue list's Timecode tab (TRG-04; QLab 5 manual p. 134, UI map `inspector.cue-list.timecode`): the box
/// that has the list follow incoming timecode, its kind (MTC or LTC) and source (a MIDI input, or an input
/// patch and a channel of its device), the SMPTE format with a button to the status window and the list's
/// state, what happens to cues before the first frame and when the code stops, and the freewheel time. A
/// stream whose format is not the list's is warned of under the format. Every change sends the whole
/// settings; Show Mode locks the controls, the state line still runs.
@MainActor
final class CueListTimecodePane: NSView, NSTextFieldDelegate {
    let syncCheck = NSButton(checkboxWithTitle: loc("timecode.sync"), target: nil, action: nil)
    let syncNote = NSTextField(labelWithString: loc("timecode.sync.note"))
    let kindPopup = NSPopUpButton()
    let sourcePopup = NSPopUpButton()
    let channelPopup = NSPopUpButton()
    let formatPopup = NSPopUpButton()
    let statusButton = NSButton(title: loc("timecode.showStatus"), target: nil, action: nil)
    let stateLabel = NSTextField(labelWithString: "")
    let mismatchLabel = NSTextField(labelWithString: "")
    let onStartPopup = NSPopUpButton()
    let lookbackField = NSTextField()
    let lookbackUnit = NSTextField(labelWithString: loc("timecode.seconds"))
    let onStopPopup = NSPopUpButton()
    let freewheelLabel = NSTextField(labelWithString: loc("timecode.freewheel"))
    let freewheelField = NSTextField()
    let freewheelUnit = NSTextField(labelWithString: loc("timecode.seconds"))

    /// The user changed a setting: the list's whole settings as they now are.
    var onChange: ((TimecodeSyncSettings) -> Void)?
    /// The status button: open the Timecode Status window.
    var onShowStatus: (() -> Void)?
    /// A typed value was refused: the inspector says why.
    var onRefuse: ((String) -> Void)?

    private(set) var settings = TimecodeSyncSettings()
    private(set) var sources = TimecodeSources()
    private(set) var status: TimecodeInputStatus?
    private var locked = false

    /// The source menu's item for no source, and for a source the list names that is not here.
    static let noneItem = "none"
    static let goneItem = "gone"

    override init(frame: NSRect) {
        super.init(frame: frame)
        build()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Draws the list's settings, the sources there are and what the list reads now.
    func show(settings: TimecodeSyncSettings, sources: TimecodeSources, status: TimecodeInputStatus?, locked: Bool) {
        self.settings = settings
        self.sources = sources
        self.locked = locked
        syncCheck.state = settings.sync ? .on : .off
        kindPopup.selectItem(at: TimecodeSyncSettings.Kind.allCases.firstIndex(of: settings.kind) ?? 0)
        fillSources()
        fillChannels()
        formatPopup.selectItem(at: TimecodeSyncSettings.Format.allCases.firstIndex(of: settings.format) ?? 0)
        onStartPopup.selectItem(at: TimecodeSyncSettings.OnStart.allCases.firstIndex(of: settings.onStart) ?? 0)
        onStopPopup.selectItem(at: TimecodeSyncSettings.OnStop.allCases.firstIndex(of: settings.onStop) ?? 0)
        let lookbackShown = settings.onStart == .lookback
        lookbackField.isHidden = !lookbackShown
        lookbackUnit.isHidden = !lookbackShown
        if lookbackField.currentEditor() == nil {
            lookbackField.stringValue = TimecodeSyncSettings.secondsText(settings.lookback)
        }
        if freewheelField.currentEditor() == nil {
            freewheelField.stringValue = TimecodeSyncSettings.secondsText(settings.freewheel)
        }
        for c in [
            syncCheck, kindPopup, sourcePopup, channelPopup, formatPopup, onStartPopup, lookbackField, onStopPopup,
            freewheelField,
        ] as [NSControl] {
            c.isEnabled = !locked
        }
        showStatus(status)
    }

    /// The state line and the format warning, from what the list reads now.
    func showStatus(_ status: TimecodeInputStatus?) {
        self.status = status
        var line = TimecodeInputText.state(status, settings: settings)
        if settings.follows, status?.problem == nil, status?.state == .running || status?.state == .freewheel {
            line += "  " + TimecodeInputText.frame(status, format: settings.format)
        }
        stateLabel.stringValue = line
        // A problem reads in the Warnings rows' caution colour, as in the status window.
        stateLabel.textColor = status?.problem == nil ? .secondaryLabelColor : MarkColour.caution
        if settings.follows, let seen = TimecodeInputText.mismatch(status, format: settings.format) {
            mismatchLabel.stringValue = "⚠︎ " + TimecodeInputText.mismatchLine(seen: seen, list: settings.format)
            mismatchLabel.isHidden = false
        } else {
            mismatchLabel.stringValue = ""
            mismatchLabel.isHidden = true
        }
        // Its whole line goes, so the rows below keep their spacing.
        mismatchLabel.superview?.isHidden = mismatchLabel.isHidden
    }

    // MARK: Menus

    /// The source menu: none, then the kind's sources; a source the list names that is not here stays,
    /// named as missing, never replaced by another.
    private func fillSources() {
        var items: [(String, String)] = [(Self.noneItem, loc("inspector.io.patchNone"))]
        var chosen = Self.noneItem
        switch settings.kind {
        case .mtc:
            let inputs = sources.midiInputs ?? []
            items += inputs.map { ("midi:\($0)", $0) }
            if let name = settings.midiDevice {
                chosen = "midi:\(name)"
                // Before the engine has listed the inputs a stored name is not called missing.
                if !inputs.contains(name) {
                    let title =
                        sources.midiInputs == nil ? name : String(format: loc("inputs.device.notConnected"), name)
                    items.append((chosen, title))
                }
            }
        case .ltc:
            items += sources.inputPatches.map { ("patch:\($0.id.raw)", $0.title) }
            if let id = settings.inputPatch {
                chosen = "patch:\(id.raw)"
                if !sources.inputPatches.contains(where: { $0.id == id }) {
                    chosen = Self.goneItem
                    items.append((Self.goneItem, loc("inspector.io.mic.patchGone")))
                }
            }
        }
        let titles = items.map(\.1)
        let keys = items.map(\.0)
        if sourcePopup.itemArray.map({ $0.representedObject as? String ?? "" }) != keys
            || sourcePopup.itemTitles != titles
        {
            sourcePopup.removeAllItems()
            for (key, title) in items {
                let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
                item.representedObject = key
                sourcePopup.menu?.addItem(item)
            }
        }
        sourcePopup.selectItem(at: keys.firstIndex(of: chosen) ?? 0)
    }

    /// The channel menu (LTC only): the inputs the patch's device has here, or 64 while that is not known;
    /// the list's own channel is always offered.
    private func fillChannels() {
        channelPopup.isHidden = settings.kind != .ltc
        let device = settings.inputPatch.flatMap { id in sources.inputPatches.first { $0.id == id }?.channels }
        let count = max(
            min(device ?? TimecodeSyncSettings.maxChannel, TimecodeSyncSettings.maxChannel), settings.channel)
        let titles = (1...max(count, 1)).map { String(format: loc("timecode.channelN"), $0) }
        if channelPopup.itemTitles != titles {
            channelPopup.removeAllItems()
            channelPopup.addItems(withTitles: titles)
        }
        channelPopup.selectItem(at: settings.channel - 1)
    }

    // MARK: Edits

    private func send(_ change: (inout TimecodeSyncSettings) -> Void) {
        guard !locked else { return }
        var new = settings
        change(&new)
        guard new != settings else { return }
        settings = new
        onChange?(new)
    }

    @objc private func syncClicked() { send { $0.sync = self.syncCheck.state == .on } }

    @objc private func kindChosen() {
        let i = kindPopup.indexOfSelectedItem
        guard TimecodeSyncSettings.Kind.allCases.indices.contains(i) else { return }
        send { $0.kind = TimecodeSyncSettings.Kind.allCases[i] }
    }

    @objc private func sourceChosen() {
        guard let key = sourcePopup.selectedItem?.representedObject as? String, key != Self.goneItem else { return }
        send { s in
            switch s.kind {
            case .mtc: s.midiDevice = key.hasPrefix("midi:") ? String(key.dropFirst(5)) : nil
            case .ltc:
                s.inputPatch = key.hasPrefix("patch:") ? ModelID(String(key.dropFirst(6))) : nil
            }
        }
    }

    @objc private func channelChosen() {
        let n = channelPopup.indexOfSelectedItem + 1
        guard n >= 1 else { return }
        send { $0.channel = n }
    }

    @objc private func formatChosen() {
        let i = formatPopup.indexOfSelectedItem
        guard TimecodeSyncSettings.Format.allCases.indices.contains(i) else { return }
        send { $0.format = TimecodeSyncSettings.Format.allCases[i] }
    }

    @objc private func onStartChosen() {
        let i = onStartPopup.indexOfSelectedItem
        guard TimecodeSyncSettings.OnStart.allCases.indices.contains(i) else { return }
        send { $0.onStart = TimecodeSyncSettings.OnStart.allCases[i] }
    }

    @objc private func onStopChosen() {
        let i = onStopPopup.indexOfSelectedItem
        guard TimecodeSyncSettings.OnStop.allCases.indices.contains(i) else { return }
        send { $0.onStop = TimecodeSyncSettings.OnStop.allCases[i] }
    }

    @objc private func statusClicked() { onShowStatus?() }

    @objc private func fieldCommitted(_ sender: NSTextField) { commit(sender) }

    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? NSTextField,
            (notification.userInfo?["NSTextMovement"] as? Int) != NSReturnTextMovement
        else { return }
        commit(field)
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.cancelOperation(_:)) else { return false }
        lookbackField.stringValue = TimecodeSyncSettings.secondsText(settings.lookback)
        freewheelField.stringValue = TimecodeSyncSettings.secondsText(settings.freewheel)
        window?.makeFirstResponder(nil)
        return true
    }

    /// A typed time: taken when it is a number of seconds in range, else refused and the list's put back.
    private func commit(_ field: NSTextField) {
        guard !locked else { return }
        let freewheel = field === freewheelField
        let max = freewheel ? TimecodeSyncSettings.maxFreewheel : TimecodeSyncSettings.maxLookback
        guard let v = TimecodeSyncSettings.seconds(field.stringValue, max: max) else {
            field.stringValue = TimecodeSyncSettings.secondsText(freewheel ? settings.freewheel : settings.lookback)
            onRefuse?(
                String(
                    format: loc(freewheel ? "timecode.freewheel.refused" : "timecode.lookback.refused"),
                    TimecodeSyncSettings.secondsText(max)))
            return
        }
        field.stringValue = TimecodeSyncSettings.secondsText(v)
        send { if freewheel { $0.freewheel = v } else { $0.lookback = v } }
    }

    // MARK: Layout

    private func build() {
        syncCheck.setAX("cue-list-timecode-sync", label: loc("timecode.sync"))
        syncCheck.target = self
        syncCheck.action = #selector(syncClicked)
        kindPopup.setAX("cue-list-timecode-kind", label: loc("timecode.kind"))
        for k in TimecodeSyncSettings.Kind.allCases { kindPopup.addItem(withTitle: loc("timecode.kind.\(k.rawValue)")) }
        sourcePopup.setAX("cue-list-timecode-source", label: loc("timecode.source"))
        channelPopup.setAX("cue-list-timecode-channel", label: loc("timecode.channel"))
        formatPopup.setAX("cue-list-timecode-format", label: loc("timecode.format"))
        for f in TimecodeSyncSettings.Format.allCases { formatPopup.addItem(withTitle: loc(f.titleKey)) }
        onStartPopup.setAX("cue-list-timecode-on-start", label: loc("timecode.onStart"))
        for o in TimecodeSyncSettings.OnStart.allCases {
            onStartPopup.addItem(withTitle: loc("timecode.onStart.\(o.rawValue)"))
        }
        onStopPopup.setAX("cue-list-timecode-on-stop", label: loc("timecode.onStop"))
        for o in TimecodeSyncSettings.OnStop.allCases {
            onStopPopup.addItem(withTitle: loc("timecode.onStop.\(o.rawValue)"))
        }
        let actions: [(NSPopUpButton, Selector)] = [
            (kindPopup, #selector(kindChosen)), (sourcePopup, #selector(sourceChosen)),
            (channelPopup, #selector(channelChosen)), (formatPopup, #selector(formatChosen)),
            (onStartPopup, #selector(onStartChosen)), (onStopPopup, #selector(onStopChosen)),
        ]
        for (p, action) in actions {
            p.target = self
            p.action = action
            VideoIOControls.makeSmall(p)
        }
        statusButton.setAX("cue-list-timecode-status", label: loc("timecode.showStatus"))
        statusButton.bezelStyle = .roundRect
        VideoIOControls.makeSmall(statusButton)
        statusButton.target = self
        statusButton.action = #selector(statusClicked)
        lookbackField.setAX("cue-list-timecode-lookback", label: loc("timecode.lookback"))
        freewheelField.setAX("cue-list-timecode-freewheel", label: loc("timecode.freewheel"))
        for f in [lookbackField, freewheelField] {
            f.delegate = self
            f.target = self
            f.action = #selector(fieldCommitted(_:))
            f.alignment = .center
            VideoIOControls.makeSmall(f)
            f.widthAnchor.constraint(equalToConstant: 60).isActive = true
        }
        for l in [syncNote, lookbackUnit, freewheelLabel, freewheelUnit, stateLabel, mismatchLabel] {
            l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            l.textColor = .secondaryLabelColor
        }
        syncCheck.controlSize = .small
        syncCheck.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        stateLabel.setAX("cue-list-timecode-state")
        mismatchLabel.setAX("cue-list-timecode-mismatch")
        mismatchLabel.textColor = MarkColour.caution
        // Long words give way before the window grows: the note, the state and the warning truncate.
        for l in [syncNote, stateLabel, mismatchLabel] {
            l.lineBreakMode = .byTruncatingTail
            l.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        for p in [sourcePopup, formatPopup] { p.widthAnchor.constraint(equalToConstant: 230).isActive = true }
        // As wide for a device of two inputs as for 64 while it is not known, so nothing beside it moves.
        channelPopup.widthAnchor.constraint(equalToConstant: 104).isActive = true
        for p in [onStartPopup, onStopPopup] { p.widthAnchor.constraint(equalToConstant: 330).isActive = true }
        for p in [sourcePopup, onStartPopup, onStopPopup, formatPopup] {
            (p.cell as? NSPopUpButtonCell)?.lineBreakMode = .byTruncatingTail
            p.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }

        func label(_ key: String) -> NSTextField {
            let l = NSTextField(labelWithString: loc(key))
            l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            l.textColor = .secondaryLabelColor
            l.alignment = .right
            return l
        }
        let labels = [
            label("timecode.source"), label("timecode.format"), label("timecode.onStart"), label("timecode.onStop"),
        ]
        let width = labels.map(\.fittingSize.width).max() ?? 0
        for l in labels { l.widthAnchor.constraint(equalToConstant: ceil(width)).isActive = true }
        func line(_ views: [NSView]) -> NSStackView {
            let s = NSStackView(views: views)
            s.orientation = .horizontal
            s.alignment = .firstBaseline
            s.spacing = 6
            return s
        }
        let mismatchRow = line([mismatchLabel])
        mismatchRow.edgeInsets = NSEdgeInsets(top: 0, left: ceil(width) + 6, bottom: 0, right: 0)
        let rows = NSStackView(views: [
            line([syncCheck, syncNote]),
            line([labels[0], kindPopup, sourcePopup, channelPopup]),
            line([labels[1], formatPopup, statusButton, stateLabel]),
            mismatchRow,
            line([labels[2], onStartPopup, lookbackField, lookbackUnit]),
            line([labels[3], onStopPopup, freewheelLabel, freewheelField, freewheelUnit]),
            InspectorViewController.columnFiller(),
        ])
        rows.orientation = .vertical
        rows.alignment = .leading
        rows.spacing = 10
        rows.setCustomSpacing(14, after: rows.arrangedSubviews[0])
        rows.edgeInsets = NSEdgeInsets(top: 12, left: 12, bottom: 8, right: 12)
        InspectorViewController.clipsAtTheBottom(rows)
        rows.translatesAutoresizingMaskIntoConstraints = false
        addSubview(rows)
        NSLayoutConstraint.activate([
            rows.topAnchor.constraint(equalTo: topAnchor),
            rows.leadingAnchor.constraint(equalTo: leadingAnchor),
            rows.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor),
            rows.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
        mismatchLabel.isHidden = true
        mismatchRow.isHidden = true
        channelPopup.isHidden = true
        lookbackField.isHidden = true
        lookbackUnit.isHidden = true
    }
}
