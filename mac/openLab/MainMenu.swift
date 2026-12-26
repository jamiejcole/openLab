// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The main menu bar, built in code (no storyboards or XIBs).
@MainActor
enum MainMenu {
    struct Menus {
        let bar: NSMenu
        let edit: NSMenu
        let openRecent: NSMenu
        let cues: NSMenu
        let tools: NSMenu
        let view: NSMenu
        let windows: NSMenu
        let help: NSMenu
        /// The app menu's Services submenu, which the system fills (`NSApp.servicesMenu`).
        let services: NSMenu
    }

    static func make() -> Menus {
        let edit = editMenu()
        let (file, openRecent) = fileMenu()
        let cues = cuesMenu()
        let tools = toolsMenu()
        let view = viewMenu()
        let windows = menu(
            "menu.window",
            [
                item("menu.window.minimize", #selector(NSWindow.performMiniaturize(_:)), "m"),
                item("menu.window.zoom", #selector(NSWindow.performZoom(_:))),
                .separator(),
                launcherItem(),
                .separator(),
                statusItem(),
                item("menu.window.overrides", #selector(AppDelegate.showOverrideControls(_:)), "O"),
                .separator(),
                timecodeStatusItem(),
                .separator(),
                item("menu.window.bringAllToFront", #selector(NSApplication.arrangeInFront(_:))),
            ]
        )
        let help = menu(
            "menu.help",
            [
                item("menu.help.openLabHelp", #selector(NSApplication.showHelp(_:)), "?"),
                .separator(),
                item("menu.help.crashReports", #selector(AppDelegate.revealCrashReports(_:))),
                .separator(),
                item("menu.help.licences", #selector(AppDelegate.showLicences(_:))),
            ])
        let bar = NSMenu()
        let services = NSMenu(title: localized("menu.app.services"))
        for submenu in [appMenu(services), file, edit, cues, tools, view, windows, help] {
            let holder = NSMenuItem()
            holder.submenu = submenu
            bar.addItem(holder)
        }
        return Menus(
            bar: bar, edit: edit, openRecent: openRecent, cues: cues, tools: tools, view: view,
            windows: windows, help: help, services: services
        )
    }

    private static func appMenu(_ services: NSMenu) -> NSMenu {
        let hideOthers = item(
            "menu.app.hideOthers", #selector(NSApplication.hideOtherApplications(_:)), "h")
        hideOthers.keyEquivalentModifierMask = [.command, .option]
        let servicesItem = NSMenuItem(title: services.title, action: nil, keyEquivalent: "")
        servicesItem.submenu = services
        return menu(
            "menu.app",
            [
                item("menu.app.about", #selector(AppDelegate.showAbout(_:))),
                item("menu.app.lookForUpdate", #selector(AppDelegate.lookForUpdate(_:))),
                .separator(),
                item("menu.app.preferences", #selector(AppDelegate.showPreferences(_:))),
                .separator(),
                servicesItem,
                .separator(),
                item("menu.app.hide", #selector(AppDelegate.hideApp(_:)), "h"),
                hideOthers,
                item("menu.app.showAll", #selector(NSApplication.unhideAllApplications(_:))),
                .separator(),
                item("menu.app.quit", #selector(NSApplication.terminate(_:)), "q"),
            ]
        )
    }

    /// QLab's File menu order: New, Open, Open Recent, Close, Save, Save As, then the workspace's
    /// files and settings. The Open Recent
    /// submenu is filled when it opens (`AppDelegate.menuNeedsUpdate`).
    private static func fileMenu() -> (file: NSMenu, openRecent: NSMenu) {
        let recent = NSMenu(title: localized("menu.file.openRecent"))
        let recentItem = NSMenuItem(title: recent.title, action: nil, keyEquivalent: "")
        recentItem.submenu = recent
        let file = menu(
            "menu.file",
            [
                item("menu.file.new", #selector(AppDelegate.newWorkspace(_:)), "n"),
                item("menu.file.newFromTemplate", #selector(AppDelegate.newWorkspaceFromTemplate(_:)), "N"),
                item("menu.file.newFromQlab", #selector(AppDelegate.newWorkspaceFromQlab(_:))),
                item("menu.file.open", #selector(AppDelegate.openWorkspace(_:)), "o"),
                recentItem,
                item("menu.file.connect", #selector(AppDelegate.connectToWorkspace(_:)), "K"),
                item("menu.file.recover", #selector(AppDelegate.recoverAutosaves(_:))),
                .separator(),
                item("menu.file.close", #selector(NSWindow.performClose(_:)), "w"),
                closeAllItem(),
                item("menu.file.save", #selector(AppDelegate.saveWorkspace(_:)), "s"),
                item("menu.file.saveAs", #selector(AppDelegate.saveWorkspaceAs(_:)), "S"),
                item("menu.file.saveAsTemplate", #selector(AppDelegate.saveAsTemplate(_:))),
                .separator(),
                showFilesItem(),
                templatesItem(),
                workspaceSettingsItem(),
            ]
        )
        return (file, recent)
    }

    /// File > Show Files, where QLab 5 keeps its workspace-files commands (manual p. 101): copy the
    /// media the cues target into the show folder (WS-04), then show the show file in Finder.
    private static func showFilesItem() -> NSMenuItem {
        let submenu = NSMenu(title: localized("menu.file.showFiles"))
        submenu.addItem(item("menu.file.copyMedia", #selector(AppDelegate.copyMediaIntoShowFolder(_:))))
        submenu.addItem(.separator())
        submenu.addItem(item("menu.file.showInFinder", #selector(AppDelegate.showWorkspaceInFinder(_:))))
        let top = NSMenuItem(title: submenu.title, action: nil, keyEquivalent: "")
        top.submenu = submenu
        return top
    }

    /// The File menu's workspace templates: a new workspace from one, and the window that manages them.
    /// The list is filled when it opens (`AppDelegate.menuNeedsUpdate`).
    private static func templatesItem() -> NSMenuItem {
        let submenu = NSMenu(title: localized("menu.file.templates"))
        let list = NSMenu(title: localized("menu.file.templates.new"))
        list.identifier = templateListID
        let new = NSMenuItem(title: list.title, action: nil, keyEquivalent: "")
        new.submenu = list
        submenu.addItem(new)
        submenu.addItem(.separator())
        submenu.addItem(item("menu.file.templates.manage", #selector(AppDelegate.manageTemplates(_:))))
        let top = NSMenuItem(title: submenu.title, action: nil, keyEquivalent: "")
        top.submenu = submenu
        return top
    }

    /// Marks the submenu `fillTemplates` fills.
    static let templateListID = NSUserInterfaceItemIdentifier("menu-template-list")

    /// Blank, then the templates, the default marked; a file that cannot be used is greyed.
    static func fillTemplates(_ menu: NSMenu, _ listing: TemplateListing, available: Bool) {
        menu.removeAllItems()
        menu.autoenablesItems = false
        for (index, template) in TemplateItem.all(listing).enumerated() {
            if index == 1 { menu.addItem(.separator()) }
            let entry = NSMenuItem(
                title: template.marked, action: #selector(AppDelegate.newFromListedTemplate(_:)), keyEquivalent: "")
            entry.representedObject = template.choice.name
            entry.isEnabled = available && template.valid
            menu.addItem(entry)
        }
    }

    /// File > Workspace Settings: the settings window (Command-comma), then each category with its
    /// pages, which open the window on that page.
    private static func workspaceSettingsItem() -> NSMenuItem {
        let submenu = NSMenu(title: localized("menu.file.workspaceSettings"))
        submenu.addItem(
            item("menu.file.workspaceSettings.window", #selector(AppDelegate.showWorkspaceSettings(_:)), ","))
        submenu.addItem(.separator())
        func page(_ page: SettingsPage) -> NSMenuItem {
            let entry = NSMenuItem(
                title: localized(page.titleKey), action: #selector(AppDelegate.showWorkspaceSettingsPage(_:)),
                keyEquivalent: "")
            entry.representedObject = page.rawValue
            return entry
        }
        for category in SettingsCategory.allCases {
            let entry = NSMenuItem(title: localized(category.titleKey), action: nil, keyEquivalent: "")
            let pages = NSMenu(title: entry.title)
            for p in category.pages { pages.addItem(page(p)) }
            entry.submenu = pages
            submenu.addItem(entry)
        }
        let top = NSMenuItem(title: submenu.title, action: nil, keyEquivalent: "")
        top.submenu = submenu
        return top
    }

    /// The items of the Open Recent submenu for `urls`: one per workspace, then Clear Recent Workspaces.
    static func fillRecent(_ menu: NSMenu, _ urls: [URL]) {
        menu.removeAllItems()
        for url in urls.prefix(10) {
            let entry = NSMenuItem(
                title: url.deletingPathExtension().lastPathComponent,
                action: #selector(AppDelegate.openRecent(_:)), keyEquivalent: "")
            entry.representedObject = url
            entry.toolTip = url.path
            menu.addItem(entry)
        }
        if urls.isEmpty {
            let none = NSMenuItem(title: localized("menu.file.openRecent.none"), action: nil, keyEquivalent: "")
            none.isEnabled = false
            menu.addItem(none)
        }
        menu.addItem(.separator())
        let clear = item("menu.file.openRecent.clear", #selector(AppDelegate.clearRecents(_:)))
        clear.isEnabled = !urls.isEmpty
        menu.addItem(clear)
    }

    /// Edit > Undo or Redo, named after the step it would apply when the engine names it
    /// (`step`, a code of docs/protocol.md `document`); a step without a name, or one this app
    /// has no words for, is Undo or Redo alone.
    static func undoTitle(redo: Bool, step: String?) -> String {
        let plain = loc(redo ? "menu.edit.redo" : "menu.edit.undo")
        guard let step else { return plain }
        let key = "undo.step.\(step)"
        let words = loc(key)
        guard words != key else { return plain }
        return String(format: loc(redo ? "menu.edit.redoNamed" : "menu.edit.undoNamed"), words)
    }

    private static func editMenu() -> NSMenu {
        menu(
            "menu.edit",
            [
                item("menu.edit.undo", #selector(AppDelegate.undoEdit(_:)), "z"),
                item("menu.edit.redo", #selector(AppDelegate.redoEdit(_:)), "Z"),
                .separator(),
                item("menu.edit.cut", #selector(AppDelegate.cutCues(_:)), "x"),
                item("menu.edit.copy", #selector(AppDelegate.copyCues(_:)), "c"),
                item("menu.edit.paste", #selector(AppDelegate.pasteCues(_:)), "v"),
                item("menu.edit.pasteProperties", #selector(AppDelegate.pasteCueProperties(_:)), "V"),
                pasteMatchStyleItem(),
                deleteItem(),
                item("menu.edit.selectAll", #selector(NSText.selectAll(_:)), "a"),
                .separator(),
                findItem(),
                formatItem(),
            ]
        )
    }

    /// Edit > Paste and Match Style (Option-Shift-Cmd-V): the text on the pasteboard goes in as plain text.
    private static func pasteMatchStyleItem() -> NSMenuItem {
        let entry = item("menu.edit.pasteMatchStyle", #selector(AppDelegate.pasteMatchingStyle(_:)), "v")
        entry.keyEquivalentModifierMask = [.command, .option, .shift]
        return entry
    }

    /// Edit > Format (QLab 5's: Font and Text submenus): the Text cue's own style items. Kern, Ligatures and
    /// Baseline are left out.
    private static func formatItem() -> NSMenuItem {
        func entry(_ format: TextFormat, _ key: String = "", _ mods: NSEvent.ModifierFlags = []) -> NSMenuItem {
            let e = item(format.titleKey, #selector(AppDelegate.formatText(_:)), key)
            e.keyEquivalentModifierMask = mods
            e.representedObject = format.rawValue
            return e
        }
        func holder(_ sub: NSMenu) -> NSMenuItem {
            let top = NSMenuItem(title: sub.title, action: nil, keyEquivalent: "")
            top.submenu = sub
            return top
        }
        let font = menu(
            "menu.edit.format.font",
            [
                entry(.showFonts, "t", [.command, .option, .shift]), entry(.bold), entry(.italic), entry(.underline),
                .separator(), entry(.bigger, "+", [.command]), entry(.smaller, "-", [.command]), .separator(),
                entry(.showColours, "c", [.command, .option, .shift]), .separator(),
                entry(.copyStyle, "c", [.command, .option]), entry(.pasteStyle, "v", [.command, .option]),
            ])
        let text = menu(
            "menu.edit.format.text", [entry(.alignLeft), entry(.alignCentre), entry(.alignRight)])
        return holder(menu("menu.edit.format", [holder(font), holder(text)]))
    }

    /// Edit > Find (ED-09): Find (Cmd-F), Find Next (Cmd-G), Find Previous (Shift-Cmd-G).
    private static func findItem() -> NSMenuItem {
        let sub = menu(
            "menu.edit.find",
            [
                item("menu.edit.find.find", #selector(AppDelegate.showFind(_:)), "f"),
                item("menu.edit.find.next", #selector(AppDelegate.findNextCue(_:)), "g"),
                item("menu.edit.find.previous", #selector(AppDelegate.findPreviousCue(_:)), "G"),
            ])
        let holder = NSMenuItem(title: sub.title, action: nil, keyEquivalent: "")
        holder.submenu = sub
        return holder
    }

    /// QLab: Delete is Cmd-Delete (Edit menu).
    private static func deleteItem() -> NSMenuItem {
        let delete = item("menu.edit.delete", #selector(AppDelegate.deleteCues(_:)), "\u{8}")
        delete.keyEquivalentModifierMask = [.command]
        return delete
    }

    /// New cues of each kind, in the front workspace's Toolbox order (`arrangeCuesMenu`; QLab's own keys
    /// by default: Cmd-0 Group, Cmd-1 Audio, Cmd-2 Mic, Cmd-3 Video, Cmd-5 Text, Cmd-7 Fade, Cmd-8 Network). The
    /// other types have none. `representedObject` carries the kind.
    private static func cuesMenu() -> NSMenu {
        let items = ToolboxOrder.defaultOrder.map { kind -> NSMenuItem in
            let entry = NSMenuItem(
                title: String(format: localized("menu.cues.new"), localized(kind.titleKey)),
                action: #selector(AppDelegate.newCue(_:)), keyEquivalent: "")
            entry.representedObject = kind.rawValue
            return entry
        }
        let cues = menu("menu.cues", items)
        arrangeCuesMenu(cues, order: ToolboxOrder.defaultOrder)
        return cues
    }

    /// Puts the Cues menu's new-cue items in the Toolbox's `order` (a separator where the default
    /// groups change) and gives the number keys to the first rows, as the Toolbox shows them.
    static func arrangeCuesMenu(_ cues: NSMenu, order: [NewCueKind]) {
        var byKind: [NewCueKind: NSMenuItem] = [:]
        for entry in cues.items {
            if let kind = (entry.representedObject as? String).flatMap(NewCueKind.init(rawValue:)) {
                byKind[kind] = entry
            }
        }
        let arranged = order.compactMap { kind in byKind[kind].map { (kind, $0) } }
        // The menu is asked about on every key press: leave it alone when it is already so.
        var layout: [(NewCueKind?, String)] = []
        for (row, (kind, _)) in arranged.enumerated() {
            if let last = layout.last?.0, ToolboxOrder.group(of: last) != ToolboxOrder.group(of: kind) {
                layout.append((nil, ""))
            }
            layout.append((kind, ToolboxOrder.numberKey(row: row) ?? ""))
        }
        let now = cues.items.map { entry in
            ((entry.representedObject as? String).flatMap(NewCueKind.init(rawValue:)), entry.keyEquivalent)
        }
        guard now.count != layout.count || !zip(now, layout).allSatisfy({ $0.0 == $1.0 && $0.1 == $1.1 }) else {
            return
        }
        cues.removeAllItems()
        var previous: NewCueKind?
        for (row, (kind, entry)) in arranged.enumerated() {
            if let previous, ToolboxOrder.group(of: previous) != ToolboxOrder.group(of: kind) {
                cues.addItem(.separator())
            }
            entry.keyEquivalent = ToolboxOrder.numberKey(row: row) ?? ""
            entry.keyEquivalentModifierMask = [.command]
            cues.addItem(entry)
            previous = kind
        }
    }

    /// QLab's Tools menu, the parts openLab has: Load to Time (Cmd-T), Renumber (Cmd-R), Delete
    /// Numbers (Cmd-D), Jump to Targets (Opt-Cmd-J), Shuffle (a Playlist group only), Open Target File
    /// in External Editor, Show Cue’s File in Finder, Find Missing Files (after it, as QLab places
    /// its file search), the Fade tools (take
    /// from target, revert a Fade's changes: Shift-Cmd-R), then Live Fade Preview with Highlight
    /// Related Cues under it, and the audition items (PB-09), whose keys are the workspace key map's
    /// (put on the items as they are validated), and this Mac's desktops black and back.
    private static func toolsMenu() -> NSMenu {
        menu(
            "menu.tools",
            [
                item("menu.tools.loadToTime", #selector(AppDelegate.loadToTime(_:)), "t"),
                item("menu.cues.renumber", #selector(AppDelegate.renumberCues(_:)), "r"),
                item("menu.cues.deleteNumbers", #selector(AppDelegate.deleteNumbers(_:)), "d"),
                jumpToTargetsItem(),
                item("menu.tools.shuffleGroup", #selector(AppDelegate.shuffleGroupOrder(_:))),
                .separator(),
                item("menu.tools.openTargetExternally", #selector(AppDelegate.openTargetFileExternally(_:))),
                item("menu.tools.revealTarget", #selector(AppDelegate.revealTargetFile(_:))),
                item("menu.tools.findMissingFiles", #selector(AppDelegate.findMissingFiles(_:))),
                item("menu.tools.editTemplate.none", #selector(AppDelegate.editCueTemplate(_:))),
                item("menu.tools.pasteLevels", #selector(AppDelegate.pasteLevels(_:))),
                item("menu.tools.pasteFadeShape", #selector(AppDelegate.pasteFadeShape(_:))),
                .separator(),
                takeFromTargetItem(
                    "menu.tools.takeLevels", #selector(AppDelegate.takeLevelsFromTarget(_:)), "t", [.command, .shift]),
                takeFromTargetItem(
                    "menu.tools.takeGeometry", #selector(AppDelegate.takeGeometryFromTarget(_:)), "v",
                    [.command, .option, .control]),
                takeFromTargetItem(
                    "menu.tools.revertFade", #selector(AppDelegate.revertFade(_:)), "r", [.command, .shift]),
                .separator(),
                liveFadePreviewItem(),
                item("menu.tools.highlightRelated", #selector(AppDelegate.toggleHighlightRelatedCues(_:))),
                .separator(),
                item("menu.transport.auditionGo", #selector(AppDelegate.auditionGo(_:))),
                item("menu.transport.auditionPreview", #selector(AppDelegate.auditionPreview(_:))),
                item("menu.tools.alwaysAudition", #selector(AppDelegate.toggleAlwaysAudition(_:))),
                .separator(),
                item("menu.tools.blackOutDesktops", #selector(AppDelegate.blackOutDesktops(_:))),
                item("menu.tools.restoreDesktops", #selector(AppDelegate.restoreDesktops(_:))),
            ])
    }

    private static func takeFromTargetItem(
        _ key: String, _ action: Selector, _ keyEquivalent: String, _ mask: NSEvent.ModifierFlags
    ) -> NSMenuItem {
        let entry = item(key, action, keyEquivalent)
        entry.keyEquivalentModifierMask = mask
        return entry
    }

    /// Live Fade Preview (Shift-Cmd-P): a check mark says whether this workspace has it on.
    private static func liveFadePreviewItem() -> NSMenuItem {
        let live = item("menu.tools.liveFadePreview", #selector(AppDelegate.toggleLiveFadePreview(_:)), "p")
        live.keyEquivalentModifierMask = [.command, .shift]
        return live
    }

    /// The layout area a View menu toggle stands for (its tag; the footer buttons do the same).
    static func layoutArea(of item: NSMenuItem) -> LayoutArea? {
        LayoutArea.allCases.indices.contains(item.tag) ? LayoutArea.allCases[item.tag] : nil
    }

    /// QLab's View menu, the parts openLab has: the layout toggles (Cmd-I Inspector, Cmd-L Sidebar),
    /// selection and playhead movement, Move Selected Cues, Edit / Show Mode.
    private static func viewMenu() -> NSMenu {
        func area(_ key: String, _ area: LayoutArea, _ keyEquivalent: String = "") -> NSMenuItem {
            let entry = item(key, #selector(AppDelegate.toggleLayoutArea(_:)), keyEquivalent)
            entry.tag = LayoutArea.allCases.firstIndex(of: area) ?? -1
            return entry
        }
        func chord(_ e: NSMenuItem, _ mods: NSEvent.ModifierFlags) -> NSMenuItem {
            e.keyEquivalentModifierMask = mods
            return e
        }
        let (down, up, left, right) = (KeyChord.down, KeyChord.up, KeyChord.left, KeyChord.right)
        let cmd: NSEvent.ModifierFlags = [.command]
        let shiftCmd: NSEvent.ModifierFlags = [.command, .shift]
        // Select Next / Previous are fixed, not in the key map (QLab): the selection moves, and the
        // playhead follows it.
        return menu(
            "menu.view",
            [
                chord(
                    item("menu.view.enterFullScreen", #selector(AppDelegate.toggleWorkspaceFullScreen(_:)), "f"),
                    shiftCmd),
                .separator(),
                chord(area("menu.view.inspector", .inspector, "i"), cmd),
                area("menu.view.toolbar", .toolbar),
                area("menu.view.masthead", .masthead),
                chord(area("menu.view.toolbox", .toolbox, "k"), cmd),
                area("menu.view.sidebar", .sidebar, "l"),
                chord(item("menu.view.sidebarTab", #selector(AppDelegate.toggleSidebarTab(_:)), "l"), shiftCmd),
                item("menu.view.warnings", #selector(AppDelegate.showWorkspaceStatus(_:)), "b"),
                .separator(),
                chord(item("menu.view.selectCue", #selector(AppDelegate.selectCue(_:)), "j"), cmd),
                chord(item("menu.view.selectNext", #selector(AppDelegate.selectNextCue(_:)), down), cmd),
                chord(item("menu.view.selectPrevious", #selector(AppDelegate.selectPreviousCue(_:)), up), cmd),
                chord(item("menu.view.nextTab", #selector(AppDelegate.selectNextInspectorTab(_:)), right), cmd),
                chord(item("menu.view.previousTab", #selector(AppDelegate.selectPreviousInspectorTab(_:)), left), cmd),
                .separator(),
                chord(item("menu.view.movePlayheadToCue", #selector(AppDelegate.movePlayheadToCue(_:)), "j"), shiftCmd),
                chord(item("menu.view.playheadNext", #selector(AppDelegate.movePlayheadNext(_:)), down), shiftCmd),
                chord(
                    item("menu.view.playheadPrevious", #selector(AppDelegate.movePlayheadPrevious(_:)), up), shiftCmd),
                item("menu.view.followSelection", #selector(AppDelegate.toggleFollowSelection(_:))),
                // Their keys, = and -, show here as in QLab; with the list focused the workspace takes them
                // first (`AppController.handleKeyDown`), and the items are off while text is edited.
                chord(item("menu.view.nextSequence", #selector(AppDelegate.movePlayheadNextSequence(_:)), "="), []),
                chord(
                    item("menu.view.previousSequence", #selector(AppDelegate.movePlayheadPreviousSequence(_:)), "-"), []
                ),
                .separator(),
                chord(item("menu.view.moveDown", #selector(AppDelegate.moveCuesDown(_:)), down), [.command, .option]),
                chord(item("menu.view.moveUp", #selector(AppDelegate.moveCuesUp(_:)), up), [.command, .option]),
                .separator(),
                chord(item("menu.view.editMode", #selector(AppDelegate.enterEditMode(_:)), "["), shiftCmd),
                chord(item("menu.view.showMode", #selector(AppDelegate.enterShowMode(_:)), "]"), shiftCmd),
            ]
        )
    }

    /// The editing commands Show Mode (SM-01) locks: the one list both the Edit menu and the cue
    /// row menu read. (The editor refuses them too, `CueEditor.begin`.)
    enum LockedEdit: CaseIterable {
        case undo, redo, delete, cut, copy, paste, pasteProperties, pasteMatchStyle, deleteNumbers, renumber, moveUp
        case moveDown

        /// The locked edit a menu action stands for (nil: not an edit).
        init?(action: Selector?) {
            guard let action, let lock = Self.allCases.first(where: { $0.selector == action }) else { return nil }
            self = lock
        }

        var selector: Selector {
            switch self {
            case .undo: return #selector(AppDelegate.undoEdit(_:))
            case .redo: return #selector(AppDelegate.redoEdit(_:))
            case .delete: return #selector(AppDelegate.deleteCues(_:))
            case .cut: return #selector(AppDelegate.cutCues(_:))
            case .copy: return #selector(AppDelegate.copyCues(_:))
            case .paste: return #selector(AppDelegate.pasteCues(_:))
            case .pasteProperties: return #selector(AppDelegate.pasteCueProperties(_:))
            case .pasteMatchStyle: return #selector(AppDelegate.pasteMatchingStyle(_:))
            case .deleteNumbers: return #selector(AppDelegate.deleteNumbers(_:))
            case .renumber: return #selector(AppDelegate.renumberCues(_:))
            case .moveUp: return #selector(AppDelegate.moveCuesUp(_:))
            case .moveDown: return #selector(AppDelegate.moveCuesDown(_:))
            }
        }
    }

    /// Show Mode (SM-01) turns the editing items off by hand; Select All changes nothing.
    static func lockEditItems(in edit: NSMenu, locked: Bool) {
        edit.autoenablesItems = !locked
        let editing = LockedEdit.allCases.map(\.selector)
        for entry in edit.items {
            guard let action = entry.action else { continue }
            entry.isEnabled = !(locked && editing.contains(action))
        }
    }

    private static func jumpToTargetsItem() -> NSMenuItem {
        let jump = item("menu.tools.jumpToTargets", #selector(AppDelegate.jumpToTargets(_:)), "j")
        jump.keyEquivalentModifierMask = [.command, .option]
        return jump
    }

    /// Makes the menu bar the app's. Automatic window tabbing is off first: with it on, macOS adds its
    /// own tab items to View and Window (and an empty section), which the menu does not have.
    static func install(on app: NSApplication, delegate: NSMenuDelegate) {
        NSWindow.allowsAutomaticWindowTabbing = false
        let menu = make()
        menu.edit.delegate = delegate
        menu.cues.delegate = delegate
        menu.openRecent.delegate = delegate
        submenu(templateListID, in: menu.bar)?.delegate = delegate
        app.mainMenu = menu.bar
        app.windowsMenu = menu.windows
        app.servicesMenu = menu.services
        app.helpMenu = menu.help
    }

    static func submenu(_ id: NSUserInterfaceItemIdentifier, in menu: NSMenu) -> NSMenu? {
        for item in menu.items {
            guard let sub = item.submenu else { continue }
            if sub.identifier == id { return sub }
            if let found = submenu(id, in: sub) { return found }
        }
        return nil
    }

    private static func closeAllItem() -> NSMenuItem {
        let all = item("menu.file.closeAll", #selector(AppDelegate.closeAllWorkspaces(_:)), "w")
        all.keyEquivalentModifierMask = [.command, .option]
        return all
    }

    private static func launcherItem() -> NSMenuItem {
        let launcher = item("menu.window.launcher", #selector(AppDelegate.showLauncherWindow(_:)), "1")
        launcher.keyEquivalentModifierMask = [.command, .shift]
        return launcher
    }

    /// QLab's workspace status window (Window menu, shift-cmd-W): Warnings, Logs and Info.
    private static func statusItem() -> NSMenuItem {
        item("menu.window.status", #selector(AppDelegate.showWorkspaceStatus(_:)), "W")
    }

    /// QLab's Timecode Status window (Window menu, shift-cmd-E): incoming and outgoing timecode.
    private static func timecodeStatusItem() -> NSMenuItem {
        item("menu.window.timecodeStatus", #selector(AppDelegate.showTimecodeStatus(_:)), "E")
    }

    private static func menu(_ key: String, _ items: [NSMenuItem]) -> NSMenu {
        let menu = NSMenu(title: localized(key))
        items.forEach(menu.addItem)
        return menu
    }

    private static func item(_ key: String, _ action: Selector, _ keyEquivalent: String = "") -> NSMenuItem {
        NSMenuItem(title: localized(key), action: action, keyEquivalent: keyEquivalent)
    }

    private static func localized(_ key: String) -> String {
        NSLocalizedString(key, comment: "")
    }
}
