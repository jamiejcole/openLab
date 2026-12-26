// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

enum LayoutArea: CaseIterable {
    case toolbar, masthead, inspector, sidebar, toolbox

    /// Whether the area is shown in a window that has never been told: the sidebar and the toolbox
    /// start closed.
    var shownByDefault: Bool { self != .sidebar && self != .toolbox }
}

/// Bottom bar: Edit/Show switch (Show Mode), area toggles, status text, settings.
final class FooterBar: NSView {
    var onToggle: ((LayoutArea, Bool) -> Void)?
    /// The gear was used: open the workspace settings.
    var onSettings: (() -> Void)?
    /// The switch was used (true: Show Mode).
    var onModeChange: ((Bool) -> Void)?

    let modeSwitch = NSSegmentedControl(
        labels: [loc("footer.mode.edit"), loc("footer.mode.show")],
        trackingMode: .selectOne, target: nil, action: nil)
    /// The alarm for an audio device the engine lost or gave up on (a show-safety alarm, drawn in words
    /// and a symbol, not by colour alone). Present only while a device is in that state: with all well
    /// the footer says nothing about the audio. Pressing it opens Status > Warnings, where the same
    /// fault is a row.
    let alarmButton = NSButton()
    /// The footer's own entry to the Warnings page: shown only while there is something to see, with
    /// the count. Part of the footer in Show Mode too. Never takes the keys from the cue list.
    let warningsButton = NSButton()
    /// The warnings button or the alarm was used: open the Status window on its Warnings page.
    var onWarnings: (() -> Void)?
    /// A note that needs no answer (an edit refused, a crash note); clears after a while
    /// (`noticeLifetime`) unless replaced.
    let noticeLabel = NSTextField(labelWithString: "")
    /// "12 cues in 2 lists", from the model (QLab's footer centre).
    let countLabel = NSTextField(labelWithString: "")
    /// Red words while an output override (network or timecode) is on, so nobody runs a show with
    /// output silently held back. Hidden otherwise.
    let overrideLabel = NSTextField(labelWithString: loc("footer.override"))
    /// Beside those words while the engine holds OSC back: remotes do nothing. It is never cut away, however
    /// narrow the window, and says the whole when pointed at.
    let inputOffMark = NSImageView()
    /// Blue words while always audition is on (PB-09): GO is not heard in the house, and where its sound goes.
    /// They take the cue count's place, so both words stand whole in a narrow window.
    let auditionLabel = NSTextField(labelWithString: "")
    /// What may be done in another computer's show, as its rights and link are now; hidden over a show of ours.
    let rightsLabel = NSTextField(labelWithString: "")
    /// Names the list GO fires while the window shows another and the GO area, which says it, is put away.
    let goListLabel = NSTextField(labelWithString: "")
    let settingsButton = NSButton()
    private(set) var toggles: [LayoutArea: NSButton] = [:]

    private static let specs: [(area: LayoutArea, id: String, icon: Icon, key: String)] = [
        (.toolbox, AX.toggleToolbox, .layoutToolbox, "footer.toggle.toolbox"),
        (.masthead, AX.toggleMasthead, .layoutMasthead, "footer.toggle.masthead"),
        (.inspector, AX.toggleInspector, .layoutInspector, "footer.toggle.inspector"),
        (.sidebar, AX.toggleSidebar, .layoutSidebar, "footer.toggle.sidebar"),
    ]

    static var icons: [Icon] { specs.map { $0.icon } + [.settings] }

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAX(AX.footer)
        modeSwitch.selectedSegment = 0
        modeSwitch.setAX(AX.modeSwitch, label: loc("footer.mode.label"))
        modeSwitch.target = self
        modeSwitch.action = #selector(modeChanged)
        warningsButton.isBordered = false
        warningsButton.imagePosition = .imageLeading
        warningsButton.refusesFirstResponder = true
        // The notice has no minimum width (it truncates): its old 120 pt minimum is what made a new
        // footer control widen the window. At the minimum width the button does not widen it, in Edit
        // and Show Mode.
        warningsButton.setAX(AX.warningsButton)
        warningsButton.toolTip = loc("footer.warnings.tooltip")
        warningsButton.target = self
        warningsButton.action = #selector(warningsClicked)
        showWarnings(count: 0)
        alarmButton.isBordered = false
        alarmButton.imagePosition = .imageLeading
        alarmButton.refusesFirstResponder = true
        // A long device name is cut in the middle: the alarm gives way to the other controls, never
        // pushes them out of the footer.
        alarmButton.lineBreakMode = .byTruncatingMiddle
        alarmButton.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        alarmButton.setAX(AX.deviceAlarm)
        alarmButton.toolTip = loc("footer.alarm.tooltip")
        alarmButton.target = self
        alarmButton.action = #selector(warningsClicked)
        alarmButton.isHidden = true
        countLabel.setAX(AX.footerCount)
        countLabel.textColor = .secondaryLabelColor
        countLabel.font = .systemFont(ofSize: 12)
        showCount(cues: 0, lists: 0)
        overrideLabel.setAX(AX.footerOverride)
        overrideLabel.textColor = .systemRed
        overrideLabel.font = .systemFont(ofSize: 12, weight: .semibold)
        overrideLabel.isHidden = true
        overrideLabel.lineBreakMode = .byTruncatingTail
        inputOffMark.setAX(AX.footerInputOff)
        inputOffMark.contentTintColor = .systemRed
        inputOffMark.setContentCompressionResistancePriority(.required, for: .horizontal)
        inputOffMark.setContentHuggingPriority(.required, for: .horizontal)
        inputOffMark.isHidden = true
        overrideLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(2), for: .horizontal)
        auditionLabel.setAX(AX.footerAudition)
        auditionLabel.textColor = MarkColour.audition
        auditionLabel.font = .systemFont(ofSize: 12, weight: .semibold)
        auditionLabel.lineBreakMode = .byTruncatingTail
        auditionLabel.isHidden = true
        // Whole before the alarm's device name, the override's words and a notice are; never wider than the room.
        auditionLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(3), for: .horizontal)
        rightsLabel.setAX("footer-rights")
        rightsLabel.font = .systemFont(ofSize: 12, weight: .semibold)
        rightsLabel.lineBreakMode = .byTruncatingTail
        rightsLabel.isHidden = true
        goListLabel.setAX("footer-go-list")
        goListLabel.textColor = MarkColour.caution
        goListLabel.font = .systemFont(ofSize: 12, weight: .semibold)
        goListLabel.lineBreakMode = .byTruncatingTail
        goListLabel.isHidden = true
        goListLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(2), for: .horizontal)
        noticeLabel.setAX(AX.footerNotice)
        noticeLabel.textColor = .secondaryLabelColor
        noticeLabel.lineBreakMode = .byTruncatingTail
        noticeLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)

        for spec in Self.specs {
            let name = loc(spec.key)
            let b = FooterToggle()
            b.setButtonType(.pushOnPushOff)
            b.bezelStyle = .texturedRounded
            b.image = spec.icon.image(name)
            b.toolTip = name
            b.setAX(spec.id, label: name)
            b.target = self
            b.action = #selector(toggled(_:))
            b.state = spec.area.shownByDefault ? .on : .off
            b.tag = LayoutArea.allCases.firstIndex(of: spec.area) ?? 0
            toggles[spec.area] = b
        }
        settingsButton.image = Icon.settings.image(loc("footer.settings"))
        settingsButton.setAX(AX.settingsButton, label: loc("footer.settings"))
        settingsButton.toolTip = loc("footer.settings.open")
        settingsButton.target = self
        settingsButton.action = #selector(settingsClicked)
        settingsButton.bezelStyle = .texturedRounded

        // QLab's footer: the mode switch and the one GO area toggle on the left; the count in the middle;
        // the warnings mark with the inspector, sidebar and settings buttons on the right.
        let left = NSStackView(views: [modeSwitch] + [.toolbox, .masthead].compactMap { toggles[$0] })
        let right = NSStackView(
            views: [warningsButton] + [.inspector, .sidebar].compactMap { toggles[$0] } + [settingsButton])
        let centre = NSStackView(views: [
            countLabel, auditionLabel, rightsLabel, alarmButton, inputOffMark, overrideLabel, goListLabel, noticeLabel,
        ])
        let bar = NSStackView(views: [left, centre, right])
        bar.distribution = .equalCentering
        bar.translatesAutoresizingMaskIntoConstraints = false
        addSubview(bar)
        NSLayoutConstraint.activate([
            bar.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            bar.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            bar.topAnchor.constraint(equalTo: topAnchor, constant: 6),
            bar.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -6),
        ])
    }

    /// The footer of a window on another computer's show: `rights` in words, and the mode switch off,
    /// which is that computer's.
    func showRemote(_ rights: String) {
        rightsLabel.stringValue = rights
        rightsLabel.toolTip = rights
        rightsLabel.isHidden = false
        modeSwitch.isEnabled = false
        modeSwitch.toolTip = loc("collab.refused.host_only")
    }

    /// The cue count text; the plural forms are separate strings (the app has no stringsdict).
    /// "3 cues in 1 list", and with carts "in 1 list and 1 cart" (CL-04).
    static func countText(cues: Int, lists: Int, carts: Int = 0) -> String {
        let cuesText = cues == 1 ? loc("footer.count.cue.one") : String(format: loc("footer.count.cue.many"), cues)
        var listsText = lists == 1 ? loc("footer.count.list.one") : String(format: loc("footer.count.list.many"), lists)
        if carts > 0 {
            let cartsText =
                carts == 1 ? loc("footer.count.cart.one") : String(format: loc("footer.count.cart.many"), carts)
            listsText = String(format: loc("footer.count.listsAndCarts"), listsText, cartsText)
        }
        return String(format: loc("footer.count"), cuesText, listsText)
    }

    func showCount(cues: Int, lists: Int, carts: Int = 0) {
        countLabel.stringValue = Self.countText(cues: cues, lists: lists, carts: carts)
    }

    /// Always audition's words, `nil` while it is off.
    func showAudition(_ text: String?) {
        auditionLabel.stringValue = text ?? ""
        auditionLabel.toolTip = text.map { $0 + "\n" + loc("footer.audition.tooltip") }
        auditionLabel.isHidden = text == nil
        countLabel.isHidden = text != nil
    }

    /// The most of a patch's name the words show, alone and beside the kinds that go out in the show: at the
    /// least window they stand whole.
    static let auditionNameLength = 24
    static let auditionNameLengthBesideKinds = 12

    /// The footer's words while always audition is on in `model`'s workspace: that it is, which kinds of cue go
    /// out in the show all the same, and where the sound of an audition goes, with what the engine says of that
    /// patch (`warnings`).
    static func auditionText(_ model: WorkspaceModel?, warnings: [WireWarning]) -> String {
        let outputs = model?.audition ?? AuditionOutputs(json: nil)
        let kinds = outputs.inShow
        let inShow = kinds.map { loc("footer.audition.kind.\($0.rawValue)") }.joined(separator: ", ")
        // Sound alone in the show is the first choice of a new workspace: said as where it goes.
        let others = kinds.contains { $0 != .audio }
        let place: String
        switch outputs[.audio] {
        case .patch(let id):
            let name = model?.patches.first { $0.id == id }?.raw["name"]?.stringValue ?? ""
            let cut = WorkspaceSettingsModel.middleCut(
                name.isEmpty ? loc("settings.audio.untitledPatch") : name,
                limit: others ? auditionNameLengthBesideKinds : auditionNameLength)
            let away = warnings.contains {
                $0.type == "notice" && $0.json["code"]?.stringValue == "audition_output_missing"
                    && $0.json["patch"]?.stringValue == id.raw
            }
            place = away ? String(format: loc("footer.audition.unavailable"), cut) : cut
        case .none: place = loc("footer.audition.noOutput")
        case .unchanged, .window, .stage:
            if others { return String(format: loc("footer.audition.allInShow"), inShow) }
            place = loc("footer.audition.showOutputs")
        }
        return others
            ? String(format: loc("footer.audition.inShow"), inShow, place)
            : String(format: loc("footer.audition"), place)
    }

    /// Says GO is on the list `name`; nil: nothing to say.
    func showGoList(_ name: String?) {
        goListLabel.stringValue = name.map { String(format: loc("go.elsewhere"), $0) } ?? ""
        goListLabel.toolTip = name
        goListLabel.isHidden = name == nil
    }

    /// Shows the warnings button with `count` (a broken cue or a warning each count once), or hides it at 0.
    func showWarnings(count: Int) {
        warningsButton.isHidden = count == 0
        let text = String(format: loc(count == 1 ? "warnings.one" : "warnings.many"), count)
        // Icon and number only: the footer is nearly full at the minimum window width. The icon is
        // not the only signal (the number is text), and VoiceOver reads the full words.
        warningsButton.title = String(count)
        warningsButton.image = Icon.statusWarning.image(text, compact: true)
        warningsButton.contentTintColor = MarkColour.caution
        warningsButton.font = .systemFont(ofSize: 12, weight: .semibold)
        warningsButton.setAccessibilityLabel(text)
    }

    @objc private func warningsClicked() { onWarnings?() }

    /// Redraws the status line. The alarm state differs in symbol and wording as well as colour.
    func showNotice(_ text: String, error: Bool = false, tooltip: String? = nil) {
        noticeLabel.stringValue = text
        noticeLabel.toolTip = tooltip
        noticeLabel.textColor = error ? .systemRed : .secondaryLabelColor
        // An old notice must not stay up for the whole show. Each notice has its own generation, so
        // an earlier timer never clears a later notice, even one with the same text.
        noticeGeneration += 1
        let mine = noticeGeneration
        scheduleClear(noticeLifetime) { [weak self] in
            guard let self, self.noticeGeneration == mine else { return }
            self.clearNotice()
        }
    }

    private func clearNotice() {
        noticeLabel.stringValue = ""
        noticeLabel.toolTip = nil
        noticeLabel.textColor = .secondaryLabelColor
    }

    /// Said on entering Show Mode; it goes as soon as it is no longer so.
    func showInputOffNotice(_ sentence: String) {
        showNotice(sentence, error: true, tooltip: sentence)
        inputOffNotice = sentence
    }
    private var inputOffNotice: String?

    /// Seconds a notice stays up.
    let noticeLifetime: TimeInterval = 60
    private var noticeGeneration = 0
    /// Runs `work` after `delay` seconds on the main queue (a seam: tests fire it by hand).
    var scheduleClear: (TimeInterval, @escaping @MainActor () -> Void) -> Void = { delay, work in
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { MainActor.assumeIsolated { work() } }
    }

    /// The alarm text for the engine's `status`: the audio device, or an output device patches use, that
    /// was lost or failed; nil while all is well (or with no status: an engine that is away has its own
    /// alarm). The primary device comes first.
    static func alarmText(_ status: SystemStatus?) -> String? {
        guard let s = status else { return nil }
        var named: String?
        switch s.device.state {
        case .lost: named = loc("footer.alarm.deviceLost")
        case .failed: named = loc("footer.alarm.deviceFailed")
        default: break
        }
        if named == nil {
            // A secondary device the engine lost or gave up on stops the cues patched to it: name it.
            for o in s.outputs where !o.primary {
                if o.state == .lost { named = String(format: loc("footer.alarm.outputLost"), o.name) }
                if o.state == .failed { named = String(format: loc("footer.alarm.outputFailed"), o.name) }
                if named != nil { break }
            }
        }
        return named.map { loc("footer.alarm") + " " + $0 }
    }

    /// Shows or clears the device alarm. Without a connection the last status is stale: nothing is
    /// shown (the engine alarm window speaks for a missing engine).
    func show(status: SystemStatus?, connected: Bool) {
        let midi = status?.midiOverrides ?? MidiOverrides()
        let output =
            status?.networkOutputDisabled == true || status?.timecodeOutputDisabled == true || midi.anyOutputDisabled
        // An input override has its own words: the show's MIDI or timecode does nothing.
        let timecodeInput = status?.timecodeInputDisabled == true
        let input = status.map { NetworkInputOverrides($0) } ?? NetworkInputOverrides()
        let inputOff = connected ? input.sentence : nil
        inputOffMark.isHidden = inputOff == nil
        if let inputOff {
            inputOffMark.image = Icon.outputOverridden.image(inputOff, compact: true)
            inputOffMark.setAccessibilityLabel(inputOff)
        }
        inputOffMark.toolTip = inputOff
        if let said = inputOffNotice, said != inputOff {
            if noticeLabel.stringValue == said { clearNotice() }
            inputOffNotice = nil
        }
        overrideLabel.toolTip = inputOff
        overrideLabel.isHidden = !(connected && (output || midi.anyInputDisabled || timecodeInput || inputOff != nil))
        // The remotes' first: a narrow window cuts the end.
        let words: [String?] =
            input.phrases + [
                output ? loc("footer.override") : nil, midi.anyInputDisabled ? loc("footer.overrideInput") : nil,
                timecodeInput ? loc("footer.overrideTimecodeInput") : nil,
            ]
        overrideLabel.stringValue = words.compactMap { $0 }.joined(separator: " · ")
        let text = connected ? Self.alarmText(status) : nil
        alarmButton.isHidden = text == nil
        guard let text else { return }
        alarmButton.title = text
        alarmButton.toolTip = text + "\n" + loc("footer.alarm.tooltip")
        alarmButton.image = Icon.statusAlarm.image(text, compact: true)
        alarmButton.contentTintColor = .systemRed
        alarmButton.font = .systemFont(ofSize: 12, weight: .semibold)
        alarmButton.setAccessibilityLabel(text)
    }

    /// Reflects the window's mode in the switch and the indicator (also when set from the menu).
    func setShowMode(_ on: Bool) {
        isShowMode = on
        modeSwitch.selectedSegment = on ? 1 : 0
    }
    /// The window's mode, which the switch goes back to when a press on it is not taken.
    private var isShowMode = false

    @objc private func settingsClicked() { onSettings?() }

    @objc private func modeChanged() {
        guard !isUnderQuestion else { return setShowMode(isShowMode) }
        onModeChange?(modeSwitch.selectedSegment == 1)
    }

    @objc private func toggled(_ sender: NSButton) {
        // A click changes the state through the cell, past `FooterToggle.state`'s setter.
        (sender as? FooterToggle)?.tint()
        guard LayoutArea.allCases.indices.contains(sender.tag) else { return }
        onToggle?(LayoutArea.allCases[sender.tag], sender.state == .on)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }
}

/// A footer button that shows or hides an area: its picture is drawn in the accent colour only while the area
/// is shown, and in the secondary label colour while it is hidden. AppKit draws a textured button's template
/// picture in the accent colour in either state and ignores `contentTintColor`, so the cell draws it tinted.
final class FooterToggle: NSButton {
    override class var cellClass: AnyClass? {
        get { FooterToggleCell.self }
        set {}
    }

    override var state: NSControl.StateValue {
        didSet { tint() }
    }

    func tint() {
        contentTintColor = state == .on ? .controlAccentColor : .secondaryLabelColor
        needsDisplay = true
    }
}

final class FooterToggleCell: NSButtonCell {
    override func drawImage(_ image: NSImage, withFrame frame: NSRect, in controlView: NSView) {
        let tint = (controlView as? NSButton)?.contentTintColor ?? .secondaryLabelColor
        super.drawImage(TimeHeaderCell.tinted(image, tint, size: frame.size), withFrame: frame, in: controlView)
    }
}
