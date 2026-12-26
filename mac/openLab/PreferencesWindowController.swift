// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The app-wide preferences (the app menu's Preferences; Workspace Settings are per workspace).
/// General tab: what happens at launch and how long a workspace is left alone before it is autosaved. Audio tab (QLab 5's hardware
/// tab, manual p. 87): the clock device, and each output device with the buffer size it is asked for.
/// Both tabs share one layout: a label column to the right edge of its text, controls beside it, help
/// text in the small grey type under the control it explains.
@MainActor
final class PreferencesWindowController: NSWindowController, NSTabViewDelegate, NSWindowDelegate {
    /// The one set of measures both tabs use.
    enum Layout {
        static let inset: CGFloat = 20
        static let rowGap: CGFloat = 14
        static let labelGap: CGFloat = 10
        /// Both tabs' label columns are this wide, so their controls start at the same place.
        static let labelColumn: CGFloat = 110
        /// Where help text wraps; the window's least width leaves room for it beside the label column.
        static let helpWidth: CGFloat = 310
        /// The least size the Audio tab's list needs. The window's least height is this or the General
        /// tab's form, whichever is taller (`fitGeneralPage`).
        static let leastSize = NSSize(width: 500, height: 330)
    }

    let launchPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    /// Seconds a workspace is left alone before it is autosaved, a machine setting (kept by the engine).
    let autosaveField = NSTextField()
    /// How much the show log records: 0 (the usual) to 3.
    let logLevelPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    /// Milliseconds within which a repeated OSC message is dropped.
    let duplicateField = NSTextField()
    let duplicateLabel = NSTextField(labelWithString: loc("prefs.general.duplicate"))
    /// Look for a newer openLab by itself (`UpdateCheck`).
    let tellOfUpdatesCheck = NSButton(checkboxWithTitle: loc("prefs.general.updates"), target: nil, action: nil)
    /// Ask before a workspace's open cue runs (QLab 5 keeps it in its General preferences).
    let askOpenCueCheck = NSButton(checkboxWithTitle: loc("prefs.general.askOpenCue"), target: nil, action: nil)
    /// Keep the keyboard with openLab in Show Mode, and who acts on a change of it.
    let holdKeysCheck = NSButton(checkboxWithTitle: loc("prefs.general.holdKeys"), target: nil, action: nil)
    var onHoldKeysChanged: (() -> Void)?
    let generalMessage = PreferencesWindowController.help("")
    /// Sized before its tabs are added: a zero-sized tab view lays its tab strip out at a negative width.
    let tabs = NSTabView(frame: NSRect(x: 0, y: 0, width: 320, height: 240))
    let clockPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    let clockNote = PreferencesWindowController.help("")
    let deviceGrid = NSGridView()
    /// Said in the list when it has no rows: the engine is starting, or no output device is present.
    let deviceListNote = PreferencesWindowController.help("")
    let audioMessage = PreferencesWindowController.help("")
    /// One buffer-size pop-up per listed device, in list order.
    private(set) var bufferPopups: [NSPopUpButton] = []
    let audio: AudioPreferencesModel?
    private let preferences: LaunchPreferences
    private let scheduler: Scheduler
    /// The last refresh, so tests can wait for it.
    private(set) var refreshing: Task<Void, Never>?
    private var connectionSub: AnyCancellable?

    init(preferences: LaunchPreferences, audio: AudioPreferencesModel? = nil, scheduler: Scheduler = SystemScheduler())
    {
        self.preferences = preferences
        self.scheduler = scheduler
        self.audio = audio
        let window = PanicKeyWindow(
            contentRect: NSRect(origin: .zero, size: Layout.leastSize),
            styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        window.title = loc("prefs.title")
        window.identifier = NSUserInterfaceItemIdentifier(AX.preferencesWindow)
        window.isReleasedWhenClosed = false
        window.contentMinSize = Layout.leastSize
        super.init(window: window)

        let general = NSTabViewItem(identifier: "general")
        general.label = loc("prefs.general")
        general.view = buildGeneralTab()
        tabs.addTabViewItem(general)
        let audioTab = NSTabViewItem(identifier: "audio")
        audioTab.label = loc("prefs.audio")
        audioTab.view = buildAudioTab()
        tabs.addTabViewItem(audioTab)
        tabs.delegate = self
        tabs.setAX(AX.preferencesTabs)
        window.contentView = tabs
        fitGeneralPage(general)
        window.center()
        reload()
        window.delegate = self
        // An engine that was still starting when the window opened fills the controls in once it is up,
        // and one that restarted under the open window (a new run, its devices read again) does too.
        connectionSub = audio?.connectionStates.removeDuplicates().dropFirst().sink { [weak self] state in
            guard state == .connected else { return }
            self?.reload()
        }
    }

    /// While the window is open the device list is read again every `followSeconds`: nothing tells an
    /// unbound connection that a device was unplugged (or came back), and a clock device chosen for the
    /// next start that was never opened produces no notice at all. Only a changed list is drawn again, so
    /// a pop-up held open is left alone.
    static let followSeconds = 2.0
    private var following: Task<Void, Never>?

    func startFollowing() {
        guard audio != nil, following == nil else { return }
        let scheduler = scheduler
        following = Task { [weak self] in
            while !Task.isCancelled {
                try? await scheduler.sleep(seconds: Self.followSeconds)
                guard !Task.isCancelled, let self else { return }
                await self.followOnce()
            }
        }
    }

    func stopFollowing() {
        following?.cancel()
        following = nil
    }

    /// One read of the device list, drawn only when it differs; tests wait on `refreshing`.
    private func followOnce() async {
        guard let audio else { return }
        let before = (audio.devices, audio.chosenDevice, audio.loaded)
        await audio.refresh()
        if (audio.devices, audio.chosenDevice, audio.loaded) != before { renderAudio() }
        pollsDone += 1
    }

    /// Polls finished, for tests.
    private(set) var pollsDone = 0

    override func showWindow(_ sender: Any?) {
        super.showWindow(sender)
        startFollowing()
    }

    func windowWillClose(_ notification: Notification) { stopFollowing() }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// A line of help or status in the small type under a control.
    static func help(_ text: String) -> NSTextField {
        let label = NSTextField(wrappingLabelWithString: text)
        label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        label.textColor = .secondaryLabelColor
        label.preferredMaxLayoutWidth = Layout.helpWidth
        label.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        return label
    }

    /// A control with its help lines under it, in one cell of a form.
    private static func cell(_ control: NSView, _ notes: [NSView]) -> NSStackView {
        // A wrapping label is as wide as the cell, so its height is worked out for that width.
        for note in notes { note.widthAnchor.constraint(equalToConstant: Layout.helpWidth).isActive = true }
        if control is NSPopUpButton {
            let width = control.widthAnchor.constraint(equalToConstant: Layout.helpWidth)
            width.priority = NSLayoutConstraint.Priority(750)
            width.isActive = true
        }
        let stack = NSStackView(views: [control] + notes)
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 4
        return stack
    }

    /// A form's label column: text at the right edge, the first line level with the control's.
    private static func formGrid(_ rows: [(String, NSView)]) -> NSGridView {
        let grid = NSGridView(views: rows.map { [NSTextField(labelWithString: $0.0), $0.1] })
        grid.rowSpacing = Layout.rowGap
        grid.columnSpacing = Layout.labelGap
        grid.column(at: 0).xPlacement = .trailing
        grid.column(at: 0).width = Layout.labelColumn
        grid.column(at: 1).xPlacement = .leading
        grid.rowAlignment = .firstBaseline
        grid.translatesAutoresizingMaskIntoConstraints = false
        return grid
    }

    private func buildGeneralTab() -> NSView {
        for behavior in LaunchBehavior.allCases {
            launchPopup.addItem(withTitle: loc(behavior.titleKey))
            launchPopup.lastItem?.representedObject = behavior.rawValue
        }
        launchPopup.target = self
        launchPopup.action = #selector(launchChanged)
        launchPopup.setAX(AX.preferencesLaunchPopup, label: loc("prefs.launch.label"))
        let launchHelp = Self.help(loc("prefs.launch.help"))

        autosaveField.alignment = .right
        autosaveField.setAX(AX.preferencesAutosaveField, label: loc("prefs.general.autosave.ax"))
        autosaveField.target = self
        autosaveField.action = #selector(autosaveCommitted)
        autosaveField.widthAnchor.constraint(equalToConstant: 60).isActive = true
        let unit = NSTextField(labelWithString: loc("settings.seconds"))
        let autosaveRow = NSStackView(views: [autosaveField, unit])
        autosaveRow.orientation = .horizontal
        autosaveRow.spacing = 8
        autosaveRow.alignment = .firstBaseline
        for level in AudioPreferencesModel.logLevels {
            logLevelPopup.addItem(withTitle: loc("prefs.general.logLevel.\(level)"))
            logLevelPopup.lastItem?.tag = Int(level)
        }
        logLevelPopup.target = self
        logLevelPopup.action = #selector(logLevelChanged)
        logLevelPopup.setAX(AX.preferencesLogLevel, label: loc("prefs.general.logLevel"))
        duplicateField.alignment = .right
        duplicateField.setAX(AX.preferencesDuplicateField, label: loc("prefs.general.duplicate.ax"))
        duplicateField.target = self
        duplicateField.action = #selector(duplicateCommitted)
        duplicateField.widthAnchor.constraint(equalToConstant: 60).isActive = true
        // The label leads its field in the control column, as QLab's does: the label column is too narrow for it.
        let duplicateRow = NSStackView(views: [
            duplicateLabel, duplicateField, NSTextField(labelWithString: loc("settings.milliseconds")),
        ])
        duplicateRow.orientation = .horizontal
        duplicateRow.spacing = 8
        duplicateRow.alignment = .firstBaseline
        generalMessage.textColor = .systemRed
        generalMessage.setAX(AX.preferencesGeneralMessage)
        generalMessage.isHidden = true

        tellOfUpdatesCheck.target = self
        tellOfUpdatesCheck.action = #selector(tellOfUpdatesChanged)
        tellOfUpdatesCheck.setAX(AX.preferencesTellOfUpdates)
        askOpenCueCheck.target = self
        askOpenCueCheck.action = #selector(askOpenCueChanged)
        askOpenCueCheck.setAX(AX.preferencesAskOpenCue)
        holdKeysCheck.target = self
        holdKeysCheck.action = #selector(holdKeysChanged)
        holdKeysCheck.setAX(AX.preferencesHoldKeys)
        let grid = Self.formGrid([
            (loc("prefs.launch.label"), Self.cell(launchPopup, [launchHelp])),
            ("", Self.cell(tellOfUpdatesCheck, [Self.help(loc("prefs.general.updates.note"))])),
            ("", Self.cell(holdKeysCheck, [Self.help(loc("prefs.general.holdKeys.note"))])),
            ("", Self.cell(askOpenCueCheck, [Self.help(loc("prefs.general.askOpenCue.note"))])),
            (
                loc("prefs.general.autosave"),
                Self.cell(autosaveRow, [Self.help(loc("prefs.general.autosave.note")), generalMessage])
            ),
            ("", Self.cell(duplicateRow, [Self.help(loc("prefs.general.duplicate.note"))])),
            (
                loc("prefs.general.logLevel"),
                Self.cell(logLevelPopup, [Self.help(loc("prefs.general.logLevel.note"))])
            ),
        ])
        return Self.page(holding: grid)
    }

    /// Raises the window's least height until the General tab's form, with a line of refusal under the
    /// autosave field, fits above the bottom margin: help text wraps at a fixed width, so the form's
    /// height does not depend on the window's width. Without this a longer form is cut off at the
    /// least size.
    private func fitGeneralPage(_ item: NSTabViewItem) {
        guard let window, let form = item.view?.subviews.first else { return }
        let hidden = generalMessage.isHidden
        let text = generalMessage.stringValue
        generalMessage.stringValue = " "
        generalMessage.isHidden = false
        let formHeight = form.fittingSize.height
        generalMessage.stringValue = text
        generalMessage.isHidden = hidden
        let chrome = tabs.frame.height - tabs.contentRect.height
        let height = max(Layout.leastSize.height, (chrome + formHeight + 2 * Layout.inset).rounded(.up))
        let least = NSSize(width: Layout.leastSize.width, height: height)
        window.contentMinSize = least
        window.setContentSize(least)
    }

    /// A tab's page with `content` pinned at the top left, inside the common margin.
    private static func page(holding content: NSView) -> NSView {
        let page = NSView()
        page.addSubview(content)
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: page.leadingAnchor, constant: Layout.inset),
            content.topAnchor.constraint(equalTo: page.topAnchor, constant: Layout.inset),
            content.trailingAnchor.constraint(lessThanOrEqualTo: page.trailingAnchor, constant: -Layout.inset),
        ])
        return page
    }

    private func buildAudioTab() -> NSView {
        clockPopup.setAX(AX.preferencesClockPopup, label: loc("prefs.audio.clock.ax"))
        clockPopup.target = self
        clockPopup.action = #selector(clockChosen)
        // A long device name is cut, never widening the window.
        clockPopup.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        clockNote.textColor = .systemOrange
        clockNote.setAX(AX.preferencesClockNote)
        let clockForm = Self.formGrid([
            (loc("prefs.audio.clock"), Self.cell(clockPopup, [Self.help(loc("prefs.audio.clock.help")), clockNote]))
        ])

        let deviceHeader = NSTextField(labelWithString: loc("prefs.audio.header.device"))
        let bufferHeader = NSTextField(labelWithString: loc("prefs.audio.header.buffer"))
        for label in [deviceHeader, bufferHeader] {
            label.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
            label.textColor = .secondaryLabelColor
        }
        bufferHeader.alignment = .right
        bufferHeader.setContentHuggingPriority(.required, for: .horizontal)
        let header = NSStackView(views: [deviceHeader, bufferHeader])
        header.orientation = .horizontal
        header.distribution = .fill
        deviceHeader.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)

        deviceGrid.rowSpacing = 8
        deviceGrid.columnSpacing = 12
        deviceGrid.translatesAutoresizingMaskIntoConstraints = false
        deviceListNote.translatesAutoresizingMaskIntoConstraints = false
        let holder = FlippedView()
        holder.addSubview(deviceGrid)
        holder.addSubview(deviceListNote)
        NSLayoutConstraint.activate([
            deviceGrid.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: 8),
            deviceGrid.topAnchor.constraint(equalTo: holder.topAnchor, constant: 8),
            // The grid fills the list, so the name column takes what the pop-ups leave and a name is cut
            // at its end only when that is not enough.
            deviceGrid.trailingAnchor.constraint(equalTo: holder.trailingAnchor, constant: -8),
            deviceListNote.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: 8),
            deviceListNote.trailingAnchor.constraint(lessThanOrEqualTo: holder.trailingAnchor, constant: -8),
            deviceListNote.topAnchor.constraint(equalTo: deviceGrid.bottomAnchor),
            holder.bottomAnchor.constraint(equalTo: deviceListNote.bottomAnchor, constant: 8),
        ])
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .bezelBorder
        scroll.drawsBackground = false
        holder.translatesAutoresizingMaskIntoConstraints = false
        scroll.documentView = holder
        holder.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor).isActive = true
        scroll.setAX(AX.preferencesDeviceList, label: loc("prefs.audio.devices"))
        audioMessage.textColor = .systemRed
        audioMessage.setAX(AX.preferencesAudioMessage)
        let bufferHelp = Self.help(loc("prefs.audio.buffer.help"))
        // Under the list, whose least width is 460: wider than the form's help.
        bufferHelp.preferredMaxLayoutWidth = 440
        audioMessage.preferredMaxLayoutWidth = 440

        let stack = NSStackView(views: [clockForm, header, scroll, bufferHelp, audioMessage])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 8
        stack.setCustomSpacing(Layout.rowGap + 6, after: clockForm)
        stack.edgeInsets = NSEdgeInsets(
            top: Layout.inset, left: Layout.inset, bottom: Layout.inset, right: Layout.inset)
        stack.setHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        let edges = Layout.inset * 2
        for v in [header, scroll] {
            v.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -edges).isActive = true
        }
        for v in [bufferHelp, audioMessage] {
            v.widthAnchor.constraint(lessThanOrEqualTo: stack.widthAnchor, constant: -edges).isActive = true
        }
        clockForm.trailingAnchor.constraint(lessThanOrEqualTo: stack.trailingAnchor, constant: -Layout.inset)
            .isActive = true
        // The same left edge as the General tab's form.
        clockForm.leadingAnchor.constraint(equalTo: stack.leadingAnchor, constant: Layout.inset).isActive = true
        scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 80).isActive = true
        // The page fills the tab: the device list takes the width and the height left.
        let page = NSView()
        stack.translatesAutoresizingMaskIntoConstraints = false
        page.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: page.topAnchor),
            stack.leadingAnchor.constraint(equalTo: page.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: page.trailingAnchor),
            stack.bottomAnchor.constraint(equalTo: page.bottomAnchor),
        ])
        stack.distribution = .fill
        return page
    }

    /// Shows the stored choices (the window is reused between openings) and reads the devices.
    func reload() {
        launchPopup.selectItem(at: LaunchBehavior.allCases.firstIndex(of: preferences.behavior) ?? 0)
        tellOfUpdatesCheck.state = preferences.tellOfUpdates ? .on : .off
        askOpenCueCheck.state = preferences.askBeforeOpenCue ? .on : .off
        holdKeysCheck.state = preferences.holdKeysInShowMode ? .on : .off
        renderAudio()
        guard let audio else { return }
        refreshing = Task {
            await audio.refresh()
            await audio.refreshPreferences()
            renderAudio()
        }
    }

    func tabView(_ tabView: NSTabView, didSelect tabViewItem: NSTabViewItem?) {
        if tabViewItem?.identifier as? String == "audio" { reload() }
    }

    /// Draws what the engine listed at the last refresh. The engine's controls wait, greyed, while it
    /// starts and are drawn again with its answer; the launch choice is always live.
    func renderAudio() {
        let devices = audio?.devices ?? []
        let loaded = audio?.loaded == true
        let starting = audio?.isStarting == true
        let waiting = loc("prefs.engine.waiting")
        clockPopup.removeAllItems()
        if loaded {
            clockPopup.addItem(withTitle: loc("settings.audio.systemDefault"))
            clockPopup.lastItem?.representedObject = nil
            for d in devices {
                clockPopup.addItem(withTitle: d.name)
                clockPopup.lastItem?.representedObject = d.name
            }
            if let chosen = audio?.chosenDevice, !devices.contains(where: { $0.name == chosen }) {
                clockPopup.addItem(withTitle: String(format: loc("settings.audio.notAvailable"), chosen))
                clockPopup.lastItem?.representedObject = chosen
            }
            let chosen = audio?.chosenDevice
            clockPopup.selectItem(
                at: clockPopup.itemArray.firstIndex { ($0.representedObject as? String) == chosen } ?? 0)
        } else {
            clockPopup.addItem(withTitle: starting ? waiting : loc("prefs.engine.unavailable"))
        }
        clockPopup.isEnabled = loaded

        var notes: [String] = []
        if audio?.chosenDeviceMissing == true, let chosen = audio?.chosenDevice {
            notes.append(String(format: loc("settings.audio.chosenMissing"), chosen))
        } else if audio?.needsRestart == true {
            notes.append(loc("settings.audio.restartNeeded"))
        }
        clockNote.stringValue = notes.joined(separator: "\n")
        clockNote.isHidden = notes.isEmpty

        renderDeviceRows(devices: devices, loaded: loaded)
        deviceListNote.stringValue =
            loaded ? (devices.isEmpty ? loc("prefs.audio.none") : "") : (starting ? loc("prefs.engine.starting") : "")
        deviceListNote.isHidden = deviceListNote.stringValue.isEmpty

        // A refusal is red; an engine that has not answered yet is only said to be starting.
        let failure = starting ? nil : audio?.message
        audioMessage.stringValue = failure ?? ""
        audioMessage.isHidden = failure == nil
        if !loaded && !starting && failure == nil {
            audioMessage.stringValue = loc("prefs.engine.unavailable.detail")
            audioMessage.isHidden = false
        }

        autosaveField.isEnabled = audio?.autosaveInterval != nil
        autosaveField.placeholderString = audio?.autosaveInterval == nil ? waiting : nil
        if autosaveField.currentEditor() == nil {
            autosaveField.stringValue = audio?.autosaveInterval.map(String.init) ?? ""
        }
        logLevelPopup.isEnabled = audio?.logLevel != nil
        if let level = audio?.logLevel { logLevelPopup.selectItem(withTag: Int(level)) }
        duplicateField.isEnabled = audio?.duplicateOscMs != nil
        duplicateField.placeholderString = audio?.duplicateOscMs == nil ? waiting : nil
        if duplicateField.currentEditor() == nil {
            duplicateField.stringValue = audio?.duplicateOscMs.map(String.init) ?? ""
        }
        generalMessage.stringValue = audio?.preferencesMessage ?? ""
        generalMessage.isHidden = generalMessage.stringValue.isEmpty
    }

    /// One row per listed device: name, channels and whether it is the clock, then its buffer-size
    /// pop-up. A clock device set earlier and not connected now is a last row that says so, its
    /// pop-up greyed.
    private func renderDeviceRows(devices: [DeviceEntry], loaded: Bool) {
        // Removing a row leaves its views in the grid: each goes first.
        while deviceGrid.numberOfRows > 0 {
            let row = deviceGrid.row(at: deviceGrid.numberOfRows - 1)
            for c in 0..<row.numberOfCells { row.cell(at: c).contentView?.removeFromSuperview() }
            deviceGrid.removeRow(at: deviceGrid.numberOfRows - 1)
        }
        bufferPopups = []
        for (i, d) in devices.enumerated() {
            var details = String(format: loc("prefs.audio.outputs"), d.outputChannels)
            if d.primary {
                details += " · " + loc("prefs.audio.clockNow")
            } else if audio?.needsRestart == true, d.name == audio?.nextStartDevice {
                details += " · " + loc("prefs.audio.clockNext")
            }
            let popup = NSPopUpButton(frame: .zero, pullsDown: false)
            for size in AudioPreferencesModel.bufferSizes {
                popup.addItem(withTitle: String(size))
                popup.lastItem?.tag = size
            }
            if popup.itemArray.first(where: { $0.tag == d.bufferFrames }) == nil {
                popup.addItem(withTitle: String(d.bufferFrames))
                popup.lastItem?.tag = d.bufferFrames
            }
            popup.selectItem(withTag: d.bufferFrames)
            popup.setAX(
                "\(AX.preferencesBufferPopup)-\(i + 1)", label: String(format: loc("prefs.audio.buffer"), d.name))
            popup.target = self
            popup.action = #selector(bufferChosen(_:))
            popup.tag = i
            // The device it was drawn for: the list may be read again before the rows are drawn again.
            popup.identifier = NSUserInterfaceItemIdentifier(d.name)
            popup.isEnabled = loaded
            bufferPopups.append(popup)
            deviceGrid.addRow(with: [deviceLabel(d.name, details), popup])
        }
        if loaded, let chosen = audio?.chosenDevice, !devices.contains(where: { $0.name == chosen }) {
            let popup = NSPopUpButton(frame: .zero, pullsDown: false)
            popup.addItem(withTitle: "—")
            popup.isEnabled = false
            popup.setAX(
                "\(AX.preferencesBufferPopup)-missing", label: String(format: loc("prefs.audio.buffer"), chosen))
            deviceGrid.addRow(with: [deviceLabel(chosen, loc("prefs.audio.missing"), warn: true), popup])
        }
        if deviceGrid.numberOfColumns > 1 { deviceGrid.column(at: 1).xPlacement = .trailing }
    }

    /// A device's name over its detail line, the name cut at its end when the list is narrow.
    private func deviceLabel(_ name: String, _ detail: String, warn: Bool = false) -> NSStackView {
        let title = NSTextField(labelWithString: name)
        title.lineBreakMode = .byTruncatingTail
        title.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        title.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let sub = NSTextField(labelWithString: detail)
        sub.textColor = warn ? .systemOrange : .secondaryLabelColor
        sub.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        sub.lineBreakMode = .byTruncatingTail
        sub.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let column = NSStackView(views: [title, sub])
        column.orientation = .vertical
        column.alignment = .leading
        column.spacing = 1
        column.setHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        column.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return column
    }

    @objc private func autosaveCommitted() {
        guard let audio else { return }
        let text = autosaveField.stringValue
        refreshing = Task {
            await audio.setAutosaveInterval(text)
            autosaveField.stringValue = audio.autosaveInterval.map(String.init) ?? ""
            renderAudio()
        }
    }

    @objc private func logLevelChanged() {
        guard let audio, let level = UInt8(exactly: logLevelPopup.selectedTag()) else { return }
        refreshing = Task {
            await audio.setLogLevel(level)
            renderAudio()
        }
    }

    @objc private func duplicateCommitted() {
        guard let audio else { return }
        let text = duplicateField.stringValue
        refreshing = Task {
            await audio.setDuplicateOscMs(text)
            duplicateField.stringValue = audio.duplicateOscMs.map(String.init) ?? ""
            renderAudio()
        }
    }

    @objc private func askOpenCueChanged() {
        preferences.askBeforeOpenCue = askOpenCueCheck.state == .on
    }

    @objc private func tellOfUpdatesChanged() {
        preferences.tellOfUpdates = tellOfUpdatesCheck.state == .on
    }

    @objc private func holdKeysChanged() {
        preferences.holdKeysInShowMode = holdKeysCheck.state == .on
        onHoldKeysChanged?()
    }

    @objc private func launchChanged() {
        guard let raw = launchPopup.selectedItem?.representedObject as? String,
            let behavior = LaunchBehavior(rawValue: raw)
        else { return }
        preferences.behavior = behavior
    }

    @objc private func clockChosen() {
        guard let audio else { return }
        let name = clockPopup.selectedItem?.representedObject as? String
        refreshing = Task {
            await audio.chooseDevice(name)
            renderAudio()
        }
    }

    @objc private func bufferChosen(_ sender: NSPopUpButton) {
        guard let audio, let device = sender.identifier?.rawValue, let frames = sender.selectedItem?.tag else { return }
        refreshing = Task {
            await audio.setBufferSize(device, frames: frames)
            renderAudio()
        }
    }
}

/// A plain view whose origin is at the top, for content laid out from the top in a scroll view.
final class FlippedView: NSView {
    nonisolated override var isFlipped: Bool { true }
}
