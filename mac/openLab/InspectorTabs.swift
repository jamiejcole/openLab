// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import UniformTypeIdentifiers

/// Which inspector tabs a cue kind has, in order. Basics and Triggers come first for every kind, then
/// the kind's own tabs as QLab orders them; a tab view only ever holds this list for the shown cue.
enum InspectorTabs {
    static func ids(forKind kind: String) -> [String] {
        let common = ["basics", "triggers"]
        switch kind {
        case "audio": return common + ["io", "timeLoops", "levels", "trim", "audioFx"]
        // QLab's Objects (spatial audio) tab is left out, as for an Audio cue.
        case "mic": return common + ["io", "levels", "trim", "audioFx"]
        case "fade": return common + ["curve", "fadeLevels"]
        case "group": return common + ["mode"]
        case "load": return common + ["loadTime"]
        case "target": return common + ["newTarget"]
        case "devamp": return common + ["devamp"]
        case "network": return common + ["network"]
        case "video": return common + ["io", "geometry", "timeLoops"]
        case "timecode": return common + ["timecode"]
        case "midi": return common + ["midi"]
        // A Video cue's Video FX tab comes after those its sound gives it (`ids(for:)`).
        case "text": return common + ["io", "geometry", "text", "videoFx"]
        default: return common
        }
    }

    /// The tabs of the Fade `cue` that have something to tick, by name.
    /// `find`: as in `ids(for:)`.
    static func ticking(
        _ cue: Cue, model: WorkspaceModel, media: [ModelID: CueMediaDuration], find: ((ModelID) -> Cue?)? = nil
    ) -> [String] {
        let titles = [
            "fadeLevels": "levels", "fadeGeometry": "geometry", "fadeAudioFx": "audioFx", "fadeVideoFx": "videoFx",
        ]
        let tabs = ids(for: cue, model: model, media: media, find: find)
        return tabs.compactMap { titles[$0] }.map { loc("inspector.tab.\($0)") }
    }

    /// The tabs of `cue` as it is now. A Video cue has Levels, Trim and effects tabs, where an Audio cue has
    /// them, only while its probed movie has sound (QLab 5 manual p. 214); a Fade aimed at a Video cue has its
    /// Levels tab only while that cue has sound (p. 242), and a Geometry tab after it (p. 242). A Group has a
    /// Playlist tab only in that mode (p. 142).
    /// `find`: how its target is found, for a caller that asks for many cues (nil: searched for in the show).
    static func ids(
        for cue: Cue, model: WorkspaceModel, media: [ModelID: CueMediaDuration], find: ((ModelID) -> Cue?)? = nil
    ) -> [String] {
        var ids = ids(forKind: cue.kindType)
        switch cue.kindType {
        case "group":
            if cue.isPlaylist { ids.append("playlist") }
        case "video":
            if cue.sounds(media[cue.id]) { ids += ["levels", "trim", "audioFx"] }
            ids.append("videoFx")
        case "fade":
            // Aimed at a patch: its Curve and its patch's levels only (p. 199).
            if PatchTarget.isPatch(cue) { break }
            let find = find ?? { model.targetCue($0) }
            let target = cue.raw["kind"]?["target"]?.stringValue.flatMap({ find(ModelID($0)) })
            if let target, target.hasPicture, !target.sounds(media[target.id]) {
                ids.removeAll { $0 == "fadeLevels" }
            }
            // A picture's values for a Video target, or for none yet: QLab shows a Fade every tab it
            // can have until it has a target, then only the target's (p. 241).
            if target == nil || target?.hasPicture == true { ids.append("fadeGeometry") }
            // The effects tab, with its rate fade, for a target that can hold effects or none yet (QLab 5
            // p. 203, as `fadeGeometry`); after Geometry, as QLab orders them.
            if target == nil || target?.kindType == "mic" || FadeRatePanel.fadesRate(of: target) {
                ids.append("fadeAudioFx")
            }
            if target == nil || target?.hasPicture == true { ids.append("fadeVideoFx") }
        default: break
        }
        return ids
    }
}

extension InspectorViewController {
    /// Brings the tab view to `wanted` in order, showing the tab last chosen on a cue of `kind` (the
    /// choice is remembered per cue type, for the session) when `wanted` has it, else the first. A
    /// fallback does not change the choice, so the next cue that has the tab shows it again.
    /// Idempotent, so a model change that keeps the tabs does not touch them (and a typed field
    /// keeps its focus).
    func syncTabs(_ wanted: [String], kind: String, cue: ModelID? = nil) {
        // The same cue turned into another kind keeps the tab the operator is on when the new kind has
        // it; that becomes the new kind's choice. Another cue shows its own kind's choice.
        if let cue, cue == shownTabCue, kind != shownKind,
            let current = tabView.selectedTabViewItem?.identifier as? String, wanted.contains(current)
        {
            chosenTabs[kind] = current
        }
        shownTabCue = cue
        shownKind = kind
        guard tabView.tabViewItems.compactMap({ $0.identifier as? String }) != wanted else {
            selectChosen(wanted)
            return
        }
        endGestures()  // a drag's view may be about to go; this may render, and so may do what follows
        let byID = Dictionary(
            tabView.tabViewItems.compactMap { i in (i.identifier as? String).map { ($0, i) } },
            uniquingKeysWith: { a, _ in a })
        // Only the final selection may count as shown, so the delegate hears none of the steps.
        let delegate = tabView.delegate
        tabView.delegate = nil
        defer {
            tabView.delegate = delegate
            syncTabBar()
            updateTimeLoopsActive()
        }
        // Every switch of the shown tab swaps its view into the window, lays the inspector out and
        // rebuilds the key loop, and removing the shown tab switches to another: so the tab it ends on is
        // shown first, once, and the others are taken out and put back around it, never shown.
        if let shown = Self.shownTab(chosen: chosenTabs[shownKind], wanted: wanted),
            let item = byID[shown] ?? tabItems[shown]
        {
            if item.tabView !== tabView { tabView.addTabViewItem(item) }
            if tabView.selectedTabViewItem !== item {
                // A switch away from a tab holding the focus would hand it to the new tab's first field;
                // the keys go back to the list instead, as when that tab was taken out.
                if let window = tabView.window, let focused = window.firstResponder as? NSView,
                    focused.isDescendant(of: tabView)
                {
                    window.makeFirstResponder(nil)
                }
                tabView.selectTabViewItem(item)
            }
        }
        let kept = tabView.selectedTabViewItem.flatMap { ($0.identifier as? String).map(wanted.contains) } == true
        for item in tabView.tabViewItems where !(kept && item === tabView.selectedTabViewItem) {
            tabView.removeTabViewItem(item)
        }
        var position = 0
        for id in wanted {
            guard let item = byID[id] ?? tabItems[id] else { continue }
            if item.tabView !== tabView { tabView.insertTabViewItem(item, at: position) }
            position += 1
        }
        selectChosen(wanted)
    }

    /// Selects the tab `kind` remembers (or the first) when the tab view is not already on it. A
    /// selection made by the user is never moved by a model change on the same cue.
    private func selectChosen(_ wanted: [String]) {
        guard let shown = Self.shownTab(chosen: chosenTabs[shownKind], wanted: wanted),
            tabView.selectedTabViewItem?.identifier as? String != shown,
            let item = tabView.tabViewItems.first(where: { ($0.identifier as? String) == shown })
        else { return }
        let delegate = tabView.delegate
        tabView.delegate = nil
        tabView.selectTabViewItem(item)
        tabView.delegate = delegate
        syncTabBar()
        updateTimeLoopsActive()
    }

    /// The tab a tab list shows: the last choice on this cue type when the list has it, else its first tab.
    static func shownTab(chosen: String?, wanted: [String]) -> String? {
        if let chosen, wanted.contains(chosen) { return chosen }
        // One cue's Time & Loops tab and the one several cues share are the same place for the operator.
        let pair = ["timeLoops": "timeLoopsBatch", "timeLoopsBatch": "timeLoops"]
        if let chosen, let other = pair[chosen], wanted.contains(other) { return other }
        return wanted.first
    }

    /// Draws the tab bar for the tab view's tabs: every title whole, the chosen one marked.
    func syncTabBar() {
        tabBar.show(
            tabView.tabViewItems.compactMap { i in (i.identifier as? String).map { ($0, i.label) } },
            selected: tabView.selectedTabViewItem?.identifier as? String,
            marked: routedTabs())
    }

    /// The Levels tab of an Audio or Video cue is marked while any crosspoint sends a file channel to a cue
    /// output above silence, the default routing included; the main level does not count (QLab 5 manual
    /// p. 182: a cue faded in from silence is still routed).
    private func routedTabs() -> Set<String> {
        guard let cue, ["audio", "mic", "video"].contains(cue.kindType),
            let set = LevelSet(kind: cue.raw["kind"] ?? .null)
        else { return [] }
        return Self.isRouted(set) ? ["levels"] : []
    }

    static func isRouted(_ set: LevelSet) -> Bool {
        set.crosspoints.values.contains { !$0.mute && $0.db > LevelText.silence }
    }

    /// The Devamp cue's Settings tab (QLab's Devamp Settings): start the next cue, stop the target
    /// when the slice ends, and which loop is left.
    func devampTab(
        row: (String, NSView) -> NSView, column: ([NSView], CGFloat?) -> NSStackView
    ) -> NSTabViewItem {
        devampStartNextCheck.setAX("inspector-devamp-start-next")
        devampStopCheck.setAX("inspector-devamp-stop-target")
        devampModePopup.setAX("inspector-devamp-mode")
        for key in Self.devampModes {
            devampModePopup.menu?.addItem(
                NSMenuItem(title: loc("inspector.devampMode.\(key)"), action: nil, keyEquivalent: ""))
        }
        for c in [devampStartNextCheck, devampStopCheck, devampModePopup as NSControl] { c.target = self }
        devampStartNextCheck.action = #selector(devampChanged(_:))
        devampStopCheck.action = #selector(devampChanged(_:))
        devampModePopup.action = #selector(devampChanged(_:))
        let content = column(
            [row(loc("inspector.devampMode"), devampModePopup), devampStartNextCheck, devampStopCheck], nil)
        Self.fillsThePage(content)
        let item = NSTabViewItem(identifier: "devamp")
        item.label = loc("inspector.tab.devamp")
        item.view = content
        return item
    }

    func renderDevamp(_ cue: Cue) {
        guard cue.kindType == "devamp" else { return }
        let kind = cue.raw["kind"] ?? .null
        devampStartNextCheck.state = kind["start_next_cue"] == .bool(true) ? .on : .off
        devampStopCheck.state = kind["stop_target_when_slice_ends"] == .bool(true) ? .on : .off
        devampModePopup.selectItem(at: Self.devampModes.firstIndex(of: kind["devamp_mode"]?.stringValue ?? "") ?? 0)
    }

    /// Sets only the field of the control that changed, so with several cues selected the others keep
    /// their own (a mixed box or pop-up is not written back).
    @objc func devampChanged(_ sender: NSControl) {
        let field: String
        let value: JSONValue
        if sender === devampModePopup {
            let i = devampModePopup.indexOfSelectedItem
            guard Self.devampModes.indices.contains(i) else { return }
            (field, value) = ("devamp_mode", .string(Self.devampModes[i]))
        } else if let check = sender as? NSButton {
            let on = check.state != .off
            check.allowsMixedState = false
            check.state = on ? .on : .off
            field = check === devampStartNextCheck ? "start_next_cue" : "stop_target_when_slice_ends"
            value = .bool(on)
        } else {
            return
        }
        sendKindEach(
            { cue, kind in
                guard cue.kindType == "devamp" else { return kind }
                var kind = kind
                kind.set(field, value)
                return kind
            }, key: "devamp")
        render()
    }

    /// The Target row (QLab 5, manual pp. 126-127). A file cue: the file's path, chosen with a double-click
    /// or Choose, and cleared. A cue that acts on a cue: a number to type, the target's name beside it, a
    /// button to clear it and one to go to it. Any other cue: a disabled field and a not-applicable note.
    func renderTarget(_ cue: Cue, model: WorkspaceModel) {
        let kind = cue.kindType
        let isFile = cue.takesFile
        let onPatch = PatchTarget.isPatch(cue)
        renderTargetType(cue, model: model)
        let isCueTarget = InspectorEdit.targetKinds.contains(kind) && !onPatch
        let media = cue.raw["kind"]?["media"]?.stringValue ?? ""
        let targetID = isCueTarget ? cue.raw["kind"]?["target"]?.stringValue.map { ModelID($0) } : nil
        let target = targetID.flatMap { store.targetByID($0) }
        targetField.placeholderString = isFile && media.isEmpty ? loc("inspector.target.noFile") : nil
        // A file cue's field is not typed in, and a field that can be selected would swallow the double-click.
        if targetField.isEditable != isCueTarget {
            targetField.isEditable = isCueTarget
            targetField.isSelectable = isCueTarget
        }
        targetField.isEnabled = isFile || isCueTarget
        targetFieldWidth.isActive = !isFile
        if isFile {
            // The whole path (manual p. 126); the show file holds one relative to its folder.
            targetField.stringValue =
                CueRowMenu.mediaURL(media, showPath: store.document?.path)?.path ?? RemoteText.fileName(media)
        } else if !isCueTarget {
            targetField.stringValue = ""
        }
        targetField.toolTip = targetField.stringValue.isEmpty ? nil : targetField.stringValue
        // A file is drawn as its folders and name with their icons, from the home folder down
        // (QLab 5's Target row); the plain field stays for a cue with no file, and for cue targets.
        let fileURL = isFile && !media.isEmpty ? CueRowMenu.mediaURL(media, showPath: store.document?.path) : nil
        targetPath.show(url: fileURL)
        // A cue that takes no target shows only the note, not an empty box; one aimed at a patch
        // shows the patch pop-up in its place.
        targetField.isHidden = fileURL != nil || (!isFile && !isCueTarget)
        revealTargetButton.isHidden = !isFile
        revealTargetButton.isEnabled = fileURL != nil
        chooseButton.isHidden = !isFile
        clearTargetButton.isHidden = !isFile && !isCueTarget
        clearTargetButton.isEnabled = targetID != nil && !isLocked
        clearTargetButton.toolTip = loc("inspector.target.clear")
        if isFile { syncFileButtons(of: cue) }
        jumpTargetButton.isHidden = !isCueTarget
        jumpTargetButton.isEnabled = target != nil
        // A file cue whose file cannot be used says why, beside the file (the full words are its tip).
        let fileProblem =
            isFile
            ? (store.problems[cue.id] ?? []).first { $0.type == "media_missing" || $0.type == "media_unsupported" }
            : nil
        targetNote.isHidden = isFile && fileProblem == nil
        targetNote.toolTip = nil
        targetNote.textColor = fileProblem == nil ? .secondaryLabelColor : .systemOrange
        targetNote.setContentHuggingPriority(isFile ? .required : NSLayoutConstraint.Priority(1), for: .horizontal)
        targetNote.setContentCompressionResistancePriority(
            isFile ? .defaultHigh : .defaultLow, for: .horizontal)
        if let fileProblem {
            targetNote.stringValue = fileNote(fileProblem)
            targetNote.toolTip = fileTip(fileProblem, model: model)
        } else if onPatch {
            // A patch the workspace no longer has is named by the pop-up; the note says what to do.
            let gone = PatchTarget.patchID(of: cue) != nil && PatchTarget.patch(of: cue, model: model) == nil
            targetNote.stringValue = gone ? loc("inspector.target.patchMissing") : ""
            targetNote.textColor = gone ? .systemOrange : .secondaryLabelColor
        } else if isCueTarget {
            // A target that is gone leaves the field empty and the note says so.
            targetNote.stringValue =
                target.map { $0.listName(lookup: store.targetByID) }
                ?? loc(targetID == nil ? "inspector.target.none" : "inspector.target.missing")
        } else {
            targetNote.stringValue = loc("inspector.target.notApplicable")
        }
    }

    /// The Choose and clear buttons of a file cue (nil: the one shown, if it is alone), the I/O tab's too, on or
    /// off and why. Another computer's file is chosen from its show's folder, if there is one and this Mac may.
    func syncFileButtons(of shown: Cue? = nil) {
        guard let cue = shown ?? (selection.count == 1 ? self.cue : nil), cue.takesFile else { return }
        let media = cue.raw["kind"]?["media"]?.stringValue ?? ""
        let (refusal, kept) = (store.filesRefusal, store.clearRefusal(media))
        chooseButton.isEnabled = !isLocked && refusal == nil
        chooseButton.toolTip = refusal
        for button in [clearTargetButton, videoIO.clearButton] {
            button.isEnabled = !isLocked && !media.isEmpty && kept == nil
            button.toolTip = kept ?? loc("inspector.target.clear")
        }
    }

    /// What stands beside a file that cannot be used.
    func fileNote(_ problem: WireProblem) -> String {
        let missing = problem.type == "media_missing"
        if store.isRemote { return loc(missing ? "collab.file.missing" : "collab.file.unsupported") }
        return loc(missing ? "inspector.target.fileMissing" : "inspector.target.fileUnsupported")
    }

    /// Its tooltip: the engine's problem in full.
    func fileTip(_ problem: WireProblem, model: WorkspaceModel) -> String {
        store.isRemote
            ? fileNote(problem)
            : ProblemText.problem(problem, label: WarningRows.labeler(model, find: store.targetByID))
    }

    /// The target-type pop-up (Fade and Reset cues only: QLab 5 has it on no other cue) and, while
    /// the cue is aimed at a patch, the patch pop-up: every patch of the workspace, and a patch the
    /// cue names that is gone as a last item, chosen, which sends nothing.
    func renderTargetType(_ cue: Cue, model: WorkspaceModel) {
        let takes = PatchTarget.takesPatch(cue)
        let onPatch = PatchTarget.isPatch(cue)
        targetTypePopup.isHidden = !takes
        targetPatchPopup.isHidden = !onPatch
        guard takes else { return }
        targetTypePopup.selectItem(at: onPatch ? 1 : 0)
        targetTypePopup.isEnabled = !isLocked
        guard onPatch else { return }
        let menu = targetPatchPopup.menu ?? NSMenu()
        menu.removeAllItems()
        for patch in model.patches {
            let item = NSMenuItem(title: PatchTarget.name(patch), action: nil, keyEquivalent: "")
            item.representedObject = patch.id.raw
            menu.addItem(item)
        }
        let named = PatchTarget.patchID(of: cue)
        if let shown = PatchTarget.patch(of: cue, model: model) {
            targetPatchPopup.selectItem(at: model.patches.firstIndex { $0.id == shown.id } ?? 0)
        } else {
            let item = NSMenuItem(
                title: loc(named == nil ? "inspector.target.noPatch" : "inspector.io.patchGone"), action: nil,
                keyEquivalent: "")
            menu.addItem(item)
            targetPatchPopup.select(item)
        }
        targetPatchPopup.isEnabled = !isLocked && !model.patches.isEmpty
    }

    /// Clears the Target: an Audio or Video cue loses its file, a control cue its target cue.
    @objc func clearTargetClicked() {
        guard !isLocked, let cue = cueForEdit else { return }
        if cue.takesFile {
            if let why = store.clearRefusal(cue.raw["kind"]?["media"]?.stringValue ?? "") {
                store.refused.send(RemoteRefusal(text: why))
                return
            }
            // `media` has its own property: `kind_fields` cannot name it.
            messageLabel.stringValue = ""
            send(.setProperty(cue.id, .media(nil)), cue: cue.id, key: "media", revert: [])
            render()
        } else if InspectorEdit.targetKinds.contains(cue.kindType) {
            // A number typed and not committed goes too, or ending the typing would set it again.
            cancel(.target)
            if targetField.currentEditor() != nil { view.window?.makeFirstResponder(nil) }
            messageLabel.stringValue = ""
            send(.setProperty(cue.id, .target(nil)), cue: cue.id, key: "target", revert: [.target])
        }
    }

    /// Gives a file row's reveal button its glyph, name and action (the Target row's and the I/O tab's).
    func configureRevealButton(_ button: NSButton, id: String) {
        button.setAX(id, label: loc("inspector.target.reveal"))
        button.isBordered = false
        button.image = Icon.fieldReveal.image(loc("inspector.target.reveal"), compact: true)
        button.imagePosition = .imageOnly
        button.toolTip = loc("inspector.target.reveal")
        button.target = self
        button.action = #selector(revealClicked)
        button.setContentHuggingPriority(.required, for: .horizontal)
        button.setContentCompressionResistancePriority(.required, for: .horizontal)
    }

    /// The reveal button: the shown cue's file selected in Finder; a file that is gone shows its folder.
    @objc func revealClicked() {
        guard let cue = cueForEdit, cue.takesFile, let media = cue.raw["kind"]?["media"]?.stringValue,
            let url = CueRowMenu.mediaURL(media, showPath: store.document?.path)
        else { return }
        let folder = url.deletingLastPathComponent()
        fileReach.look(for: [url, folder]) { [weak self] outcome in
            guard let self else { return }
            switch outcome {
            case .found(let found): revealFile(found)
            case .missing: showRefusal(String(format: loc("showInFinder.missing"), url.lastPathComponent))
            case .unreachable: showRefusal(String(format: loc("showInFinder.unreachable"), url.lastPathComponent))
            }
        }
    }

    /// Selects the target cue, or chooses the target list, as a click on its row would.
    @objc func jumpToTargetClicked() {
        guard let id = cue?.raw["kind"]?["target"]?.stringValue.map({ ModelID($0) }), store.targetByID(id) != nil
        else { return }
        onJumpToTarget?(id)
    }
}

/// The Target field. A file cue's is not typed in: a double-click on it chooses the file.
extension InspectorViewController {
    /// The path items a file's Target row shows: a file in the user's home folder starts at that
    /// folder (the volume and the folders above it say nothing); any other path is shown whole.
    static func shownPathItems(_ items: [NSPathControlItem], of url: URL) -> [NSPathControlItem] {
        let all = url.standardizedFileURL.pathComponents.filter { $0 != "/" }
        let home = FileManager.default.homeDirectoryForCurrentUser.standardizedFileURL.pathComponents.filter {
            $0 != "/"
        }
        guard !home.isEmpty, all.count > home.count, Array(all.prefix(home.count)) == home else { return items }
        // The control's items end at the file; the home folder is `all.count - home.count` before it.
        let keep = all.count - home.count + 1
        return items.count >= keep ? Array(items.suffix(keep)) : items
    }
}

/// A file cue's Target drawn as a path; a double-click chooses another file. When the path does not fit,
/// the middle folders give way to one ellipsis item (the home folder and the file stay), then every folder
/// does, and the file's own name is cut with an ellipsis; the tooltip holds the whole path.
final class TargetPathControl: NSPathControl {
    var onDoubleClick: (() -> Void)?
    /// The bordered field the path sits in: rows hold this, not the control, and it hides with it.
    let box = PathFieldBox()
    override var isHidden: Bool { didSet { box.isHidden = isHidden } }

    /// The path as the Target row and the I/O tab's file row draw it: small, read-only, in a field box,
    /// giving up its middle folders before it holds the inspector wider.
    func configure(id: String, label: String, onDoubleClick: @escaping () -> Void) {
        setAX(id, label: label)
        self.onDoubleClick = onDoubleClick
        pathStyle = .standard
        isEditable = false
        controlSize = .small
        font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        isHidden = true
        setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        box.hold(self)
        InspectorViewController.prefersWidth(box)
    }

    /// Shows `text` (no file, several files) in the path's own box and place, in the secondary colour,
    /// so the field looks the same with or without a file.
    func showNote(_ text: String) {
        isHidden = false
        url = nil
        let item = NSPathControlItem()
        item.title = text
        item.attributedTitle = NSAttributedString(
            string: text,
            attributes: [
                .foregroundColor: NSColor.secondaryLabelColor,
                .font: font ?? NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
            ])
        setFullItems([item])
        toolTip = nil
    }

    /// Shows a file's folders and name (the control hides for none); the tooltip holds the whole path.
    func show(url: URL?) {
        isHidden = url == nil
        if self.url != url { self.url = url }
        toolTip = url?.path
    }

    private var shownURL: URL?

    /// The file shown. Setting it builds the items from the path's own components and generic icons:
    /// `NSPathControl.url` reads every component's icon from disk on the main thread, which stalls the
    /// inspector on a volume that has stopped answering.
    override var url: URL? {
        get { shownURL }
        set {
            shownURL = newValue
            guard let newValue else {
                setFullItems([])
                return
            }
            var names = newValue.standardizedFileURL.pathComponents.filter { $0 != "/" }
            // A file on another drive starts at the drive, with a drive's icon, as the system's own path does.
            let onDrive = names.count > 2 && names[0] == "Volumes"
            if onDrive { names.removeFirst() }
            let items = names.enumerated().map { (index, name) -> NSPathControlItem in
                let item = NSPathControlItem()
                item.title = name
                if index == names.count - 1 {
                    item.image = Self.icon(.file((name as NSString).pathExtension))
                } else {
                    item.image = Self.icon(index == 0 && onDrive ? .drive : .folder)
                }
                return item
            }
            setFullItems(InspectorViewController.shownPathItems(items, of: newValue))
        }
    }

    private static var iconCache: [String: NSImage] = [:]

    private enum IconKind {
        case folder, drive
        case file(String)
    }

    /// The generic icon of a folder, a drive or a file type; cached, and read from no file.
    private static func icon(_ kind: IconKind) -> NSImage {
        let key: String
        let type: UTType
        switch kind {
        case .folder: (key, type) = ("\u{0}folder", .folder)
        case .drive: (key, type) = ("\u{0}drive", .volume)
        case .file(let ext):
            key = ext.lowercased()
            type = UTType(filenameExtension: ext) ?? .data
        }
        if let cached = iconCache[key] { return cached }
        let image = NSWorkspace.shared.icon(for: type)
        image.size = NSSize(width: 16, height: 16)
        iconCache[key] = image
        return image
    }

    /// The file's path is the value VoiceOver reads and a test finds the file by.
    override func accessibilityValue() -> Any? { url?.path }
    private var fullItems: [NSPathControlItem] = []
    /// What `fitItems` last drew: the folders kept and, with the file alone, its name as cut.
    private var shownFit: String?

    /// The width one item takes: its icon, gaps and separator around the title.
    static func itemWidth(_ title: String, font: NSFont) -> CGFloat {
        ceil((title as NSString).size(withAttributes: [.font: font]).width) + 40
    }

    /// Longest title an item shows, in characters: a longer name is cut in the middle with an ellipsis
    /// (the file's extension stays), so one long folder never fills the box and runs under the next
    /// separator. The tooltip holds the whole path.
    /// 20, not more: the path control caps an item's width and fades the last letters of a title past
    /// it, so a longer cut still lost its end.
    static let longestTitle = 20

    static func shortened(_ title: String) -> String {
        guard title.count > longestTitle else { return title }
        let ext = (title as NSString).pathExtension
        guard !ext.isEmpty, ext.count <= 8 else { return WorkspaceSettingsModel.middleCut(title, limit: longestTitle) }
        let base = (title as NSString).deletingPathExtension
        return WorkspaceSettingsModel.middleCut(base, limit: longestTitle - ext.count - 1) + "." + ext
    }

    /// How many of the folders just before the file are kept (the first item and the file always are,
    /// unless nothing fits), for `titles` in `width`. `nil` when everything fits.
    static func keptTail(titles: [String], width: CGFloat, font: NSFont) -> (head: Bool, tail: Int)? {
        let widths = titles.map { itemWidth($0, font: font) }
        if widths.reduce(0, +) <= width { return nil }
        guard titles.count > 2 else { return nil }
        let ellipsis = itemWidth("\u{2026}", font: font)
        var head = true
        var used = widths[0] + widths[widths.count - 1] + ellipsis
        if used > width {
            head = false
            used -= widths[0]
        }
        var tail = 0
        var index = widths.count - 2
        while index >= 1, used + widths[index] <= width {
            used += widths[index]
            tail += 1
            index -= 1
        }
        return (head, tail)
    }

    func setFullItems(_ items: [NSPathControlItem]) {
        // Only a cut title is set again: setting `title` drops an item's attributed title (a dimmed note).
        for item in items {
            let short = Self.shortened(item.title)
            if short != item.title { item.title = short }
        }
        fullItems = items
        shownFit = nil
        pathItems = items
        needsLayout = true
    }

    override func layout() {
        super.layout()
        fitItems()
    }

    /// The file's name as drawn with no folder before it, cut to the room there is: when even the ellipsis
    /// for its folders leaves it too little. `nil` when it is drawn after its folders.
    private func fileAlone(_ titles: [String], font: NSFont) -> String? {
        guard shownURL != nil, let name = titles.last else { return nil }
        let widths = titles.map { Self.itemWidth($0, font: font) }
        let folders = titles.count > 2 ? Self.itemWidth("\u{2026}", font: font) : widths.dropLast().reduce(0, +)
        guard widths.reduce(0, +) > bounds.width, widths[widths.count - 1] + folders > bounds.width else { return nil }
        let room = bounds.width - Self.itemWidth("", font: font)
        return LevelMatrixView.middleCut(name, width: room, font: font)
    }

    /// The font the items draw in: the path control gives its components the system size whatever its
    /// own `font` says, and a fit measured smaller leaves too many items, each squeezed mid-letter.
    var drawnFont: NSFont {
        (cell as? NSPathCell)?.pathComponentCells.first?.font ?? .systemFont(ofSize: NSFont.systemFontSize)
    }

    private func fitItems() {
        let font = drawnFont
        let titles = fullItems.map(\.title)
        guard !titles.isEmpty, bounds.width > 0 else { return }
        if let name = fileAlone(titles, font: font), let file = fullItems.last {
            guard shownFit != "file \(name)" else { return }
            shownFit = "file \(name)"
            let item = NSPathControlItem()
            item.title = name
            item.image = file.image
            pathItems = [item]
            return
        }
        let kept = Self.keptTail(titles: titles, width: bounds.width, font: font)
        let key = kept.map { "\($0.head) \($0.tail)" } ?? "all"
        guard key != shownFit else { return }
        shownFit = key
        guard let kept else {
            pathItems = fullItems
            return
        }
        let dots = NSPathControlItem()
        dots.title = "\u{2026}"
        var items: [NSPathControlItem] = kept.head ? [fullItems[0]] : []
        items.append(dots)
        items.append(contentsOf: fullItems[(fullItems.count - 1 - kept.tail)...])
        pathItems = items
    }

    override func mouseDown(with event: NSEvent) {
        if isEnabled, event.clickCount == 2 { onDoubleClick?() }
    }
}

/// A path control's field box: a thin rounded border round the control, as a text field has. Its
/// first baseline is the path text's, so a row label lines up with the text and not the box.
final class PathFieldBox: NSBox {
    private weak var path: NSControl?

    func hold(_ control: NSControl) {
        path = control
        boxType = .custom
        borderType = .lineBorder
        borderWidth = 1
        cornerRadius = 3
        borderColor = .tertiaryLabelColor
        // A text field's white in light mode; in dark mode a step lighter than the tab, as the reference's.
        fillColor = NSColor(name: nil) { appearance in
            appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
                ? NSColor(white: 1, alpha: 0.08) : .textBackgroundColor
        }
        titlePosition = .noTitle
        contentViewMargins = NSSize(width: 2, height: 1)
        contentView = control
        heightAnchor.constraint(equalToConstant: 20).isActive = true
    }

    override var firstBaselineOffsetFromTop: CGFloat {
        guard let path, let parent = path.superview else { return super.firstBaselineOffsetFromTop }
        let top = bounds.height - parent.convert(NSPoint(x: 0, y: path.frame.maxY), to: self).y
        return top + path.firstBaselineOffsetFromTop
    }
}

final class TargetField: NSTextField {
    var onDoubleClick: (() -> Void)?

    override func mouseDown(with event: NSEvent) {
        if !isEditable, isEnabled, event.clickCount == 2 {
            onDoubleClick?()
        } else {
            super.mouseDown(with: event)
        }
    }
}
