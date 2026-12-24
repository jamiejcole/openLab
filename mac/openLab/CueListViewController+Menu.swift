// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The cue row's context menu (QLab 5 surface `context.cue-row`), cut down to what openLab does.
/// Commands go through the same actions as the menu bar (`AppDelegate`'s Transport and Edit items,
/// found along the responder chain), so there is one path for each; only Move Playhead and Reveal
/// are the list's own. Show Mode locks the editing items exactly as the Edit menu does.
enum CueRowMenu {
    enum Item: CaseIterable {
        case preview, load, panic, movePlayhead, revealTarget, openExternal, findFile, cut, copy, paste,
            pasteProperties, delete

        var titleKey: String {
            switch self {
            case .preview: return "cuelist.menu.preview"
            case .load: return "cuelist.menu.load"
            case .panic: return "cuelist.menu.panic"
            case .movePlayhead: return "cuelist.menu.movePlayhead"
            case .revealTarget: return "cuelist.menu.revealTarget"
            case .openExternal: return "cuelist.menu.openExternal"
            case .findFile: return "cuelist.menu.findFile"
            case .cut: return "menu.edit.cut"
            case .copy: return "menu.edit.copy"
            case .paste: return "menu.edit.paste"
            case .pasteProperties: return "menu.edit.pasteProperties"
            case .delete: return "menu.edit.delete"
            }
        }
    }

    /// What the rules need to know; the view controller fills it from the store.
    struct Context {
        var selectedCount: Int
        var anyPreviewable: Bool
        var clickedIsPlayhead: Bool
        var clickedHasMedia: Bool
        /// The clicked cue's file is missing (the engine reports `media_missing`).
        var clickedMediaMissing = false
        var anyActive: Bool
        var canPaste: Bool
        /// The pasteboard holds a cue whose properties can be pasted.
        var canPasteProperties: Bool
        var showMode: Bool
    }

    /// Show Mode locks the same four editing items as the Edit menu does (SM-01).
    static func isEnabled(_ item: Item, _ c: Context) -> Bool {
        switch item {
        case .preview: return c.anyPreviewable
        case .load: return c.selectedCount > 0
        case .cut, .copy, .delete: return c.selectedCount > 0 && !locked(item, c)
        case .panic: return c.anyActive  // greyed unless something plays
        case .movePlayhead: return !c.clickedIsPlayhead
        // A missing file has nothing to show or open; Find Missing File is the way on.
        case .revealTarget, .openExternal: return c.clickedHasMedia && !c.clickedMediaMissing
        // The same tool as Tools > Find Missing Files, so Edit Mode only.
        case .findFile: return c.clickedMediaMissing && !c.showMode
        case .paste: return c.canPaste && !locked(item, c)
        case .pasteProperties: return c.canPasteProperties && c.selectedCount > 0 && !locked(item, c)
        }
    }

    /// The Edit-menu command an item stands for (nil: not an edit).
    static func lockedEdit(_ item: Item) -> MainMenu.LockedEdit? {
        switch item {
        case .cut: return .cut
        case .copy: return .copy
        case .paste: return .paste
        case .pasteProperties: return .pasteProperties
        case .delete: return .delete
        default: return nil
        }
    }

    private static func locked(_ item: Item, _ c: Context) -> Bool {
        c.showMode && lockedEdit(item) != nil
    }

    /// The file a media path names: absolute as given, relative to the folder of the saved show.
    @MainActor static func mediaURL(_ media: String?, showPath: String?) -> URL? {
        guard let media, !media.isEmpty else { return nil }
        // Said to be a file and a folder: otherwise the URL asks the disk, which can stall on a dead volume.
        if media.hasPrefix("/") { return URL(fileURLWithPath: media, isDirectory: false) }
        guard let dir = CueEditor.sourceDir(showPath: showPath) else { return nil }
        return URL(fileURLWithPath: dir, isDirectory: true).appendingPathComponent(media, isDirectory: false)
    }
}

/// What an item of the row menu's Edit submenu sets on the selection.
enum RowEdit: Equatable {
    case continueMode(String)
    case flagged(Bool)
    case armed(Bool)
    case colour(String)
    case secondColour(String)
}

extension CueListViewController: NSMenuDelegate {
    func menuNeedsUpdate(_ menu: NSMenu) {
        prepareRowMenu(menu, row: outlineView.clickedRow)
    }

    /// Fills `menu` for the cue at `row` (no cue under the pointer: an empty menu, which does not
    /// show). A right-click on a cue outside the selection selects it, as a click would.
    func prepareRowMenu(_ menu: NSMenu, row: Int) {
        menu.removeAllItems()
        guard row >= 0, let node = outlineView.item(atRow: row) as? CueNode else { return }
        if !selectedIDs().contains(node.id) { selectAsUser([node.id]) }
        rowMenuCues = selectedIDs()
        let selected = selectedIDs().compactMap { self.node($0) }
        let context = CueRowMenu.Context(
            selectedCount: selected.count,
            anyPreviewable: anyPreviewableSelected,
            clickedIsPlayhead: isPlayheadRow(node.id),
            clickedHasMedia: revealURL(node) != nil,
            clickedMediaMissing: (store.problems[node.id] ?? []).contains { $0.type == "media_missing" },
            anyActive: store.anyActive(),
            canPaste: pasteboard.data(forType: CueEditor.pasteType) != nil,
            canPasteProperties: editor?.clipboardCue != nil, showMode: isEditLocked)
        func entry(_ item: CueRowMenu.Item, _ action: Selector, command: String? = nil) -> NSMenuItem {
            let e = NSMenuItem(title: loc(item.titleKey), action: action, keyEquivalent: "")
            e.target = self
            e.representedObject = command ?? node.id.raw
            e.tag = CueRowMenu.Item.allCases.firstIndex(of: item) ?? -1
            return e
        }
        let transport = #selector(rowCommand(_:))
        // QLab's order: the cue's own title (greyed), then Edit, then the commands.
        let shown = node.cue.shownName(lookup: { [store] in store.model?.cue($0) })
        let title = menu.addItem(
            withTitle: [node.cue.number ?? "", shown].filter { !$0.isEmpty }.joined(separator: " \u{00B7} "),
            action: nil,
            keyEquivalent: "")
        title.isEnabled = false
        title.tag = -1
        let edit = editSubmenu(for: selected, locked: isEditLocked, flagLocked: areNotesLocked)
        // Not one of the rule-driven items: tag 0 would be Preview's and take its enabled state.
        edit.tag = -1
        menu.addItem(edit)
        menu.addItem(.separator())
        let items: [NSMenuItem?] = [
            entry(.preview, transport, command: TransportCommand.previewSelected.rawValue),
            entry(.load, transport, command: TransportCommand.loadSelected.rawValue),
            // QLab's row Panic is the cue's own: the selection fades, the rest plays on.
            entry(.panic, transport, command: TransportCommand.panicSelected.rawValue),
            .separator(),
            // A cart has no playhead (CL-04).
            showsCart ? nil : entry(.movePlayhead, #selector(rowMovePlayhead(_:))),
            entry(.revealTarget, #selector(revealTargetInFinder(_:))),
            entry(.openExternal, #selector(openTargetInExternalEditor(_:))),
            entry(.findFile, #selector(findMissingFileFromRow(_:))),
            .separator(),
            entry(.cut, #selector(rowCut(_:))),
            entry(.copy, #selector(rowCopy(_:))),
            entry(.paste, #selector(rowPaste(_:))),
            entry(.pasteProperties, #selector(rowPasteProperties(_:))),
            entry(.delete, #selector(rowDelete(_:))),
        ]
        items.compactMap { $0 }.forEach(menu.addItem)
        // Separators keep AppKit's tag 0, which is Preview's: only the rule-driven items carry an index.
        for item in menu.items where item.isSeparatorItem { item.tag = -1 }
        // The rules decide; AppKit's own validation pass must not overwrite them.
        menu.autoenablesItems = false
        for item in menu.items where CueRowMenu.Item.allCases.indices.contains(item.tag) && !item.isSeparatorItem {
            item.isEnabled = CueRowMenu.isEnabled(CueRowMenu.Item.allCases[item.tag], context)
        }
    }

    /// The row menu's Edit submenu (QLab 5's has the same four): continue mode, flagged, armed and
    /// colour, set on every selected cue in one undo step. A mark shows what the whole selection
    /// has; a dash where the cues differ. Greyed in Show Mode.
    /// `flagLocked`: the flag is, which another computer's show leaves open to one that only watches (nil: as
    /// `locked`).
    func editSubmenu(for selected: [CueNode], locked: Bool, flagLocked: Bool? = nil) -> NSMenuItem {
        let parent = NSMenuItem(title: loc("cuelist.menu.edit"), action: nil, keyEquivalent: "")
        let sub = NSMenu()
        sub.autoenablesItems = false
        func state(_ matches: (Cue) -> Bool) -> NSControl.StateValue {
            let n = selected.filter { matches($0.cue) }.count
            return n == 0 ? .off : n == selected.count ? .on : .mixed
        }
        func add(_ title: String, _ edit: RowEdit, _ mark: NSControl.StateValue, to menu: NSMenu) {
            let item = menu.addItem(withTitle: title, action: #selector(rowEdit(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = edit
            item.state = mark
            item.isEnabled = !locked
        }
        // A cart's cues never continue (CL-04), so a tile's menu has no continue modes.
        if !showsCart {
            for mode in InspectorViewController.continueModes {
                add(
                    loc("inspector.continue.\(mode)"), .continueMode(mode),
                    state { ($0.raw["continue_mode"]?.stringValue ?? "do_not_continue") == mode }, to: sub)
            }
            sub.addItem(.separator())
        }
        let flagged = state { $0.raw["flagged"] == .bool(true) }
        add(loc("inspector.flagged"), .flagged(flagged != .on), flagged, to: sub)
        sub.items.last?.isEnabled = !(flagLocked ?? locked)
        let armed = state { $0.raw["armed"] != .bool(false) }
        add(loc("inspector.armed"), .armed(armed != .on), armed, to: sub)
        sub.addItem(.separator())
        let colours = NSMenuItem(title: loc("inspector.colour"), action: nil, keyEquivalent: "")
        let colourMenu = NSMenu()
        colourMenu.autoenablesItems = false
        // The second colour, as the inspector has it: the switch is on while a second colour is
        // set (choosing it clears the colour; a colour picked below turns it on).
        let second = state { ($0.raw["second_color"]?.stringValue ?? "none") != "none" }
        let switchItem = colourMenu.addItem(
            withTitle: loc("cuelist.menu.secondColourSwitch"), action: #selector(rowEdit(_:)), keyEquivalent: "")
        switchItem.target = self
        switchItem.representedObject = RowEdit.secondColour("none")
        switchItem.state = second
        switchItem.isEnabled = !locked && second != .off
        let secondItem = NSMenuItem(title: loc("cuelist.menu.secondColour"), action: nil, keyEquivalent: "")
        let secondMenu = NSMenu()
        secondMenu.autoenablesItems = false
        for item in InspectorViewController.colourItems {
            guard let colour = item else {
                secondMenu.addItem(.separator())
                continue
            }
            add(
                loc("cue.colour.\(colour)"), .secondColour(colour),
                state { ($0.raw["second_color"]?.stringValue ?? "none") == colour }, to: secondMenu)
        }
        secondItem.submenu = secondMenu
        secondItem.isEnabled = !locked
        colourMenu.addItem(secondItem)
        colourMenu.addItem(.separator())
        for item in InspectorViewController.colourItems {
            guard let colour = item else {
                colourMenu.addItem(.separator())
                continue
            }
            add(
                loc("cue.colour.\(colour)"), .colour(colour),
                state { ($0.raw["color"]?.stringValue ?? "none") == colour }, to: colourMenu)
        }
        colours.submenu = colourMenu
        colours.isEnabled = !locked
        sub.addItem(colours)
        parent.submenu = sub
        parent.tag = -1  // not one of `CueRowMenu.Item`
        parent.isEnabled = !selected.isEmpty
        return parent
    }

    @objc func rowEdit(_ sender: NSMenuItem) {
        guard let edit = sender.representedObject as? RowEdit, let cues = rowMenuCues else { return }
        let property: CueProperty
        switch edit {
        case .continueMode(let mode): property = .continueMode(mode)
        case .flagged(let on): property = .flagged(on)
        case .armed(let on): property = .armed(on)
        case .colour(let colour): property = .color(colour)
        case .secondColour(let colour): property = .secondColor(colour)
        }
        Task { await editor?.setProperty(property, of: cues) }
    }

    func revealURL(_ node: CueNode) -> URL? {
        guard node.cue.takesFile else { return nil }
        return CueRowMenu.mediaURL(node.cue.raw["kind"]?["media"]?.stringValue, showPath: store.document?.path)
    }

    /// Preview, Load and Panic: the same command the Transport menu runs, on this window.
    @objc func rowCommand(_ sender: NSMenuItem) {
        guard let raw = sender.representedObject as? String, let command = TransportCommand(rawValue: raw) else {
            return
        }
        onCommand?(command, rowMenuCues ?? selectedIDs())
    }

    // The editor's own methods, as the Edit menu calls them, but never the text field in focus.
    @objc func rowCut(_ sender: Any?) { Task { [rowMenuCues] in await editor?.cutSelection(of: rowMenuCues) } }
    @objc func rowCopy(_ sender: Any?) { Task { [rowMenuCues] in await editor?.copySelection(of: rowMenuCues) } }
    @objc func rowPaste(_ sender: Any?) {
        Task { [rowMenuCues, listID] in await editor?.paste(after: rowMenuCues, in: listID) }
    }
    @objc func rowPasteProperties(_ sender: Any?) { onPasteProperties?(rowMenuCues ?? selectedIDs()) }
    @objc func rowDelete(_ sender: Any?) { Task { [rowMenuCues] in await editor?.deleteSelection(of: rowMenuCues) } }

    @objc func rowMovePlayhead(_ sender: NSMenuItem) {
        guard let raw = sender.representedObject as? String else { return }
        setPlayhead(ModelID(raw))
    }

    @objc func revealTargetInFinder(_ sender: NSMenuItem) {
        guard let raw = sender.representedObject as? String else { return }
        revealFile(of: ModelID(raw))
    }

    /// Opens the clicked cue's file in the app macOS has for it (the same file Show Cue’s File shows);
    /// a file that cannot be opened beeps.
    @objc func openTargetInExternalEditor(_ sender: NSMenuItem) {
        guard let raw = sender.representedObject as? String else { return }
        openFileExternally(of: ModelID(raw))
    }

    @discardableResult
    func openFileExternally(of id: ModelID) -> Bool {
        guard let node = node(id), let url = revealURL(node) else { return false }
        opener(url)
        return true
    }

    /// The same tool as Tools > Find Missing Files.
    @objc func findMissingFileFromRow(_ sender: NSMenuItem) { onFindMissingFiles?() }

    /// Shows cue `id`'s file in Finder; false when it has none.
    @discardableResult
    func revealFile(of id: ModelID) -> Bool {
        guard let node = node(id), let url = revealURL(node) else { return false }
        NSWorkspace.shared.activateFileViewerSelecting([url])
        return true
    }

    // MARK: View and Tools menu actions (the same commands the row menu and the keys run)

    /// The first cue in row order whose number is `number` (surrounding blanks ignored), through
    /// groups, collapsed or not. Nil: none, or `number` is empty.
    func cue(numbered number: String) -> ModelID? {
        let wanted = number.trimmingCharacters(in: .whitespaces)
        guard !wanted.isEmpty else { return nil }
        func find(_ nodes: [CueNode]) -> ModelID? {
            for node in nodes {
                if node.cue.number == wanted { return node.id }
                if let hit = find(node.children) { return hit }
            }
            return nil
        }
        return find(roots)
    }

    /// The cue the playhead of the list shown stands by on.
    var playheadCue: ModelID? { listID.flatMap { store.playheads[$0] } }

    /// The engine's `set_playhead` for the current list: the one place the menus, the row menu and
    /// the cue-number dialog send it from.
    func setPlayhead(_ id: ModelID) {
        guard let list = listID, !store.refuses(store.controlRefusal) else { return }
        store.goTo(list: list)
        let answer = store.press(.setPlayhead(list: list, cue: id))
        guard store.isRemote else { return }
        Task { [store] in
            if case .failure(let e)? = await answer.value { store.tellRefusal(e) }
        }
    }

    /// Move Playhead to Next / Previous Cue: the visible row `delta` from the playhead's. A
    /// playhead inside a collapsed group steps from the group's row (it has none of its own), so
    /// it never jumps to an end of the list. With no playhead it starts from the edge. At either
    /// end nothing changes.
    /// False: nobody knows from where, and nothing is done.
    @discardableResult
    func movePlayhead(by delta: Int) -> Bool {
        guard let list = listID, outlineView.numberOfRows > 0 else { return true }
        guard case .known(let head) = stepStart(list) else { return false }
        let count = outlineView.numberOfRows
        var anchor = head.flatMap { node($0) }
        while let a = anchor, outlineView.row(forItem: a) < 0 { anchor = a.parent }
        let current = anchor.map { outlineView.row(forItem: $0) } ?? -1
        let from = current >= 0 ? current : (delta > 0 ? -1 : count)
        let row = min(max(from + delta, 0), count - 1)
        guard row != from, let target = outlineView.item(atRow: row) as? CueNode else { return true }
        setPlayhead(target.id)
        return true
    }

    /// View > Move Playhead to Next / Previous Sequence: the playhead goes to the top of the next (previous)
    /// run of top-level cues joined by auto-continue or auto-follow (QLab 5, manual p. 70: `=` and `-`).
    /// False as `movePlayhead(by:)`.
    @discardableResult
    func movePlayheadBySequence(_ delta: Int) -> Bool {
        guard let list = listID, !roots.isEmpty else { return true }
        guard case .known(let head) = stepStart(list) else { return false }
        var anchor = head.flatMap { node($0) }
        while let a = anchor?.parent { anchor = a }
        let at = anchor.flatMap { top in roots.firstIndex { $0 === top } } ?? (delta > 0 ? -1 : roots.count)
        let tops = roots.indices.filter { $0 == 0 || !Self.continues(roots[$0 - 1].cue) }
        let target: Int?
        if delta > 0 {
            target = tops.first { $0 > at }
        } else {
            let own = tops.last { $0 <= at } ?? roots.count
            target = tops.last { $0 < own }
        }
        guard let target else {
            NSSound.beep()
            return true
        }
        setPlayhead(roots[target].id)
        return true
    }

    /// The cue a step of the playhead goes from; unknown: beside other people nobody knows it, and what the
    /// operator presses next for it is not done either.
    private func stepStart(_ list: ModelID) -> HeadLeaves {
        let from = store.stepFrom(list)
        guard from == .unknown else { return from }
        // Alone, where it shows; what others do since would be missed.
        guard store.othersHere else { return .known(store.playheads[list]) }
        store.loseHead(list)
        return .unknown
    }

    /// The next cue starts with this one (it auto-continues or auto-follows).
    private static func continues(_ cue: Cue) -> Bool {
        ["auto_continue", "auto_follow"].contains(cue.raw["continue_mode"]?.stringValue ?? "")
    }

    /// Tools > Show Cue’s File in Finder: the file of the one selected cue, as the row menu does.
    @discardableResult
    func revealSelectedTarget() -> Bool {
        guard selectedIDs().count == 1, let id = selectedIDs().last else { return false }
        return revealFile(of: id)
    }

    /// A selected cue has a preview: the row menu's Preview and the Transport menu's Preview Selected.
    var anyPreviewableSelected: Bool {
        selectedIDs().compactMap { node($0) }.contains {
            ["audio", "video", "group", "network"].contains($0.cue.kindType)
        }
    }

    /// Whether Show Cue’s File has a file to show (for the menu item).
    var canRevealSelectedTarget: Bool {
        // One file at a time: with several cues selected there is no one file to show.
        selectedIDs().count == 1 && selectedIDs().last.flatMap { node($0) }.flatMap { revealURL($0) } != nil
    }

    /// Tools > Open Target File in External Editor: the one selected cue's file, as the row menu opens it.
    @discardableResult
    func openSelectedTargetExternally() -> Bool {
        guard canOpenSelectedTargetExternally, let id = selectedIDs().last else { return false }
        return openFileExternally(of: id)
    }

    /// One Audio or Video cue is selected (the Tools item shows for it; other cues have no file to open).
    var selectedTakesFile: Bool {
        selectedIDs().count == 1 && selectedIDs().last.flatMap { node($0) }?.cue.takesFile == true
    }

    /// Its file is there to open: not a missing one.
    var canOpenSelectedTargetExternally: Bool {
        guard selectedTakesFile, let id = selectedIDs().last, let node = node(id) else { return false }
        return revealURL(node) != nil && !(store.problems[id] ?? []).contains { $0.type == "media_missing" }
    }

    /// The selected cues' cue targets, in row order (an Audio cue's file is not one).
    var selectedTargets: [ModelID] { selectedIDs().compactMap { node($0)?.targetID } }
}
