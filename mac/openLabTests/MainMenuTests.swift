// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

@MainActor
final class MainMenuTests: XCTestCase {
    func testMainMenuHasStandardTopLevelMenus() {
        let titles = MainMenu.make().bar.items.compactMap {
            $0.submenu?.title
        }
        XCTAssertEqual(titles, ["openLab", "File", "Edit", "Cues", "Tools", "View", "Window", "Help"])
    }

    /// Flow: the menu bar has no Transport menu (QLab has none); View has the inspector on Command-I, and
    /// the next and previous sequence items show their keys, = and -.
    func testThereIsNoTransportMenuTheInspectorIsCommandIAndTheSequenceItemsShowTheirKeys() throws {
        let menus = MainMenu.make()
        XCTAssertNil(menus.bar.items.first { $0.submenu?.title == "Transport" })
        let items = allItems(menus.bar)
        XCTAssertNil(items.first { $0.action == nil && $0.title == "Transport" })
        for command in TransportCommand.allCases {
            XCTAssertNil(items.first { $0.representedObject as? String == command.rawValue }, "\(command)")
        }
        let inspector = try XCTUnwrap(
            menus.view.items.first { $0.action == #selector(AppDelegate.toggleLayoutArea(_:)) })
        XCTAssertEqual(inspector.title, loc("menu.view.inspector"))
        XCTAssertEqual(inspector.keyEquivalent, "i")
        XCTAssertEqual(inspector.keyEquivalentModifierMask, [.command])
        let next = try XCTUnwrap(
            menus.view.items.first { $0.action == #selector(AppDelegate.movePlayheadNextSequence(_:)) })
        let previous = try XCTUnwrap(
            menus.view.items.first { $0.action == #selector(AppDelegate.movePlayheadPreviousSequence(_:)) })
        XCTAssertEqual(next.keyEquivalent, "=")
        XCTAssertEqual(previous.keyEquivalent, "-")
        XCTAssertTrue(next.keyEquivalentModifierMask.isEmpty)
        // The plain keys are not menu chords: a cue hotkey on them still fires.
        let chords = HotkeyRules.menuChords(in: menus.bar)
        XCTAssertFalse(chords.contains(KeyChord("=")))
        XCTAssertFalse(chords.contains(KeyChord("-")))
        XCTAssertTrue(chords.contains(KeyChord("i", [.command])))
    }

    /// QLab's order: the workspace's files and settings after Save As; Jump to Targets with the
    /// numbering tools; Highlight Related Cues under Live Fade Preview; the system's Services in the app menu.
    func testFileAndToolsFollowQLabsOrderAndTheAppMenuHasServices() throws {
        let menus = MainMenu.make()
        let file = try XCTUnwrap(menus.bar.items[1].submenu).items.map { $0.isSeparatorItem ? "-" : $0.title }
        // A new copy of a template (Shift-Command-N) and New Workspace from QLab File sit under New Workspace.
        let fileNew = try XCTUnwrap(file.firstIndex(of: loc("menu.file.new")))
        XCTAssertEqual(
            Array(file[(fileNew + 1)...(fileNew + 2)]),
            [loc("menu.file.newFromTemplate"), loc("menu.file.newFromQlab")])
        XCTAssertTrue(HotkeyRules.menuChords(in: menus.bar).contains(KeyChord("n", [.command, .shift])))
        XCTAssertEqual(
            Array(file.suffix(6)),
            [
                loc("menu.file.saveAs"), loc("menu.file.saveAsTemplate"), "-", loc("menu.file.showFiles"),
                loc("menu.file.templates"), loc("menu.file.workspaceSettings"),
            ])
        XCTAssertEqual(
            menus.tools.items.prefix(6).map { $0.isSeparatorItem ? "-" : $0.title },
            [
                loc("menu.tools.loadToTime"), loc("menu.cues.renumber"), loc("menu.cues.deleteNumbers"),
                loc("menu.tools.jumpToTargets"), loc("menu.tools.shuffleGroup"), "-",
            ])
        // Highlight Related Cues sits right under Live Fade Preview.
        let tools = menus.tools.items.map(\.title)
        // The file tools: open externally, show in Finder, then the missing-file search.
        let external = try XCTUnwrap(tools.firstIndex(of: loc("menu.tools.openTargetExternally")))
        XCTAssertEqual(
            Array(tools[external...].prefix(3)),
            [
                loc("menu.tools.openTargetExternally"), loc("menu.tools.revealTarget"),
                loc("menu.tools.findMissingFiles"),
            ])
        let live = try XCTUnwrap(tools.firstIndex(of: loc("menu.tools.liveFadePreview")))
        XCTAssertEqual(tools[live + 1], loc("menu.tools.highlightRelated"))
        XCTAssertEqual(
            menus.tools.items.suffix(4).map { $0.isSeparatorItem ? "-" : $0.title },
            [
                loc("menu.tools.alwaysAudition"), "-", loc("menu.tools.blackOutDesktops"),
                loc("menu.tools.restoreDesktops"),
            ])
        let app = try XCTUnwrap(menus.bar.items[0].submenu)
        XCTAssertTrue(app.items.contains { $0.submenu === menus.services })
    }

    private func allItems(_ menu: NSMenu) -> [NSMenuItem] {
        menu.items.flatMap { [$0] + ($0.submenu.map(allItems) ?? []) }
    }

    /// The chord an item answers to: an upper-case letter means Shift, as AppKit reads it.
    private func chord(_ item: NSMenuItem) -> KeyChord {
        var mods = item.keyEquivalentModifierMask
        if item.keyEquivalent.lowercased() != item.keyEquivalent { mods.insert(.shift) }
        return KeyChord(item.keyEquivalent, mods)
    }

    /// Two items on one chord: the first would silently win. Transport items count at their defaults.
    func testNoTwoMenuItemsShareAKeyChord() {
        var seen: [KeyChord: String] = [:]
        for item in allItems(MainMenu.make().bar) where !item.keyEquivalent.isEmpty {
            let c = chord(item)
            XCTAssertNil(seen[c], "\(item.title) and \(seen[c] ?? "") share \(c.display)")
            seen[c] = item.title
        }
    }

    /// The menu bar has no window-tab items (macOS adds them only with automatic tabbing on) and no two
    /// separators in a row, in any menu.
    func testInstallingTheMenuTurnsOffWindowTabsAndNoMenuHasAdjacentSeparators() throws {
        NSWindow.allowsAutomaticWindowTabbing = true
        MainMenu.install(on: NSApp, delegate: NSApp.delegate as? NSMenuDelegate ?? MenuDelegateStub())
        XCTAssertFalse(NSWindow.allowsAutomaticWindowTabbing, "no Show Tab Bar / Show All Tabs from macOS")
        let tabActions = ["toggleTabBar:", "toggleTabOverview:", "mergeAllWindows:", "moveTabToNewWindow:"]
        let bar = try XCTUnwrap(NSApp.mainMenu)
        for item in allItems(bar) {
            XCTAssertFalse(item.action.map { tabActions.contains(NSStringFromSelector($0)) } ?? false, item.title)
        }
        for top in bar.items {
            let items = top.submenu?.items ?? []
            for pair in zip(items, items.dropFirst()) {
                XCTAssertFalse(pair.0.isSeparatorItem && pair.1.isSeparatorItem, "\(top.title)")
            }
            XCTAssertFalse(items.first?.isSeparatorItem ?? false, "\(top.title) starts with a separator")
        }
    }

    func testCuesMenuListsEveryToolbarKindInQLabsOrder() {
        let kinds = MainMenu.make().cues.items.compactMap { $0.representedObject as? String }
        XCTAssertEqual(
            kinds,
            [
                "group", "audio", "mic", "video", "text", "fade", "network", "midi", "timecode", "start", "stop",
                "pause",
                "load",
                "reset",
            ]
                + ["devamp", "goto", "target", "arm", "disarm", "wait", "memo"])
        let toolbar = CueToolbarView.kinds.flatMap { $0 }.compactMap { $0 }
        XCTAssertEqual(Set(kinds), Set(toolbar.map(\.rawValue)), "every toolbar button has a menu item")
        let separators = MainMenu.make().cues.items.enumerated().filter { $0.element.isSeparatorItem }.map(\.offset)
        XCTAssertEqual(separators, [5, 7, 21])
    }

    func testRenumberAndDeleteNumbersAreInTheToolsMenu() {
        let menus = MainMenu.make()
        XCTAssertFalse(allItems(menus.cues).contains { $0.action == #selector(AppDelegate.renumberCues(_:)) })
        let keys = Dictionary(
            uniqueKeysWithValues: menus.tools.items.compactMap { i in i.action.map { (NSStringFromSelector($0), i) } })
        func key(_ s: Selector) -> String? { keys[NSStringFromSelector(s)]?.keyEquivalent }
        XCTAssertEqual(key(#selector(AppDelegate.loadToTime(_:))), "t")
        XCTAssertEqual(key(#selector(AppDelegate.renumberCues(_:))), "r")
        XCTAssertEqual(key(#selector(AppDelegate.deleteNumbers(_:))), "d")
        XCTAssertEqual(key(#selector(AppDelegate.revealTargetFile(_:))), "")
    }

    func testViewMenuHasQLabsItemsAndKeys() {
        let view = MainMenu.make().view
        func item(_ s: Selector) -> NSMenuItem? { view.items.first { $0.action == s } }
        let cmd: NSEvent.ModifierFlags = [.command]
        let shiftCmd: NSEvent.ModifierFlags = [.command, .shift]
        let expected: [(Selector, String, NSEvent.ModifierFlags)] = [
            (#selector(AppDelegate.selectCue(_:)), "j", cmd),
            (#selector(AppDelegate.selectNextCue(_:)), KeyChord.down, cmd),
            (#selector(AppDelegate.selectPreviousCue(_:)), KeyChord.up, cmd),
            (#selector(AppDelegate.selectNextInspectorTab(_:)), KeyChord.right, cmd),
            (#selector(AppDelegate.selectPreviousInspectorTab(_:)), KeyChord.left, cmd),
            (#selector(AppDelegate.movePlayheadToCue(_:)), "j", shiftCmd),
            (#selector(AppDelegate.movePlayheadNext(_:)), KeyChord.down, shiftCmd),
            (#selector(AppDelegate.movePlayheadPrevious(_:)), KeyChord.up, shiftCmd),
            (#selector(AppDelegate.moveCuesDown(_:)), KeyChord.down, [.command, .option]),
            (#selector(AppDelegate.moveCuesUp(_:)), KeyChord.up, [.command, .option]),
            (#selector(AppDelegate.enterEditMode(_:)), "[", shiftCmd),
            (#selector(AppDelegate.enterShowMode(_:)), "]", shiftCmd),
        ]
        for (selector, key, mods) in expected {
            XCTAssertEqual(item(selector)?.keyEquivalent, key, NSStringFromSelector(selector))
            XCTAssertEqual(item(selector)?.keyEquivalentModifierMask, mods, NSStringFromSelector(selector))
        }
        // The layout toggles: one item per footer toggle, Inspector Cmd-I, Toolbox Cmd-K and Sidebar Cmd-L.
        let toggles = view.items.filter { $0.action == #selector(AppDelegate.toggleLayoutArea(_:)) }
        XCTAssertEqual(
            toggles.compactMap { MainMenu.layoutArea(of: $0) }, [.inspector, .toolbar, .masthead, .toolbox, .sidebar])
        XCTAssertEqual(toggles.map(\.keyEquivalent), ["i", "", "", "k", "l"])
    }

    /// The Window menu holds Timecode Status after Override Controls, on Shift-Cmd-E, in a group of its own.
    func testTimecodeStatusFollowsOverrideControlsInTheWindowMenu() throws {
        let items = MainMenu.make().windows.items
        let overrides = try XCTUnwrap(items.firstIndex { $0.action == #selector(AppDelegate.showOverrideControls(_:)) })
        let timecode = try XCTUnwrap(items.firstIndex { $0.action == #selector(AppDelegate.showTimecodeStatus(_:)) })
        XCTAssertEqual(timecode, overrides + 2)
        XCTAssertTrue(items[timecode - 1].isSeparatorItem && items[timecode + 1].isSeparatorItem)
        XCTAssertEqual(items[timecode].keyEquivalent, "E")
    }

    func testFileAndWindowMenusHaveCloseAllAndTheLauncher() throws {
        let menus = MainMenu.make()
        let file = try XCTUnwrap(menus.bar.items[1].submenu)
        let close = try XCTUnwrap(file.items.first { $0.action == #selector(NSWindow.performClose(_:)) })
        XCTAssertEqual(close.title, "Close")
        let all = try XCTUnwrap(file.items.first { $0.action == #selector(AppDelegate.closeAllWorkspaces(_:)) })
        XCTAssertEqual(all.keyEquivalent, "w")
        XCTAssertEqual(all.keyEquivalentModifierMask, [.command, .option])
        let launcher = try XCTUnwrap(
            menus.windows.items.first { $0.action == #selector(AppDelegate.showLauncherWindow(_:)) })
        XCTAssertEqual(launcher.keyEquivalent, "1")
        XCTAssertEqual(launcher.keyEquivalentModifierMask, [.command, .shift])
    }

    /// Flow: every menu title uses the vocabulary of the toolbar, row menu and alerts; no placeholder
    /// or repeated item. The cue kinds are named as the toolbar names them, an ellipsis is the one
    /// character, the row menu's Reveal reads as the Tools item, and Undo and Redo are named in the
    /// words of the steps.
    func testMenuTitlesShareTheVocabularyOfTheToolbarAndRowMenuWithNoPlaceholders() {
        let bar = MainMenu.make().bar
        let titles = allItems(bar).filter { !$0.isSeparatorItem }
        for item in titles {
            XCTAssertFalse(item.title.isEmpty, "an item with no title")
            XCTAssertFalse(item.title.contains("..."), "\(item.title): an ellipsis is one character")
            XCTAssertFalse(item.title.lowercased().contains("todo"), item.title)
        }
        func walk(_ menu: NSMenu) {
            var seen = Set<String>()
            for item in menu.items where !item.isSeparatorItem && item.submenu == nil {
                let id = "\(item.title)|\(item.action.map(NSStringFromSelector) ?? "")|\(item.representedObject ?? "")"
                XCTAssertTrue(seen.insert(id).inserted, "\(item.title) is listed twice in \(menu.title)")
            }
            for item in menu.items { item.submenu.map(walk) }
        }
        walk(bar)
        let cues = MainMenu.make().cues.items.filter { $0.representedObject is String }
        let toolbar = CueToolbarView.groups.flatMap { $0 }.map { loc($0.key) }
        for name in toolbar {
            XCTAssertTrue(
                cues.contains { $0.title == String(format: loc("menu.cues.new"), name) },
                "\(name) is in Cues and the toolbar")
        }
        XCTAssertEqual(
            loc("cuelist.menu.revealTarget"), loc("menu.tools.revealTarget"), "one name for the one action")
        XCTAssertEqual(loc("cuelist.menu.edit"), loc("menu.edit"))
        XCTAssertEqual(MainMenu.undoTitle(redo: false, step: nil), loc("menu.edit.undo"))
        for code in ["add_cue", "remove_cue", "move_cue", "paste_cues", "renumber_cues", "rename_cue", "edit_cue"] {
            XCTAssertNotEqual(loc("undo.step.\(code)"), "undo.step.\(code)", "\(code) has words")
            XCTAssertEqual(
                MainMenu.undoTitle(redo: true, step: code),
                String(format: loc("menu.edit.redoNamed"), loc("undo.step.\(code)")))
        }
        XCTAssertEqual(MainMenu.undoTitle(redo: false, step: "a_step_from_a_newer_engine"), loc("menu.edit.undo"))
    }

    /// The one list of locked edits names real items: each is on some menu, so Show Mode cannot
    /// miss a new edit item added to the list.
    func testEveryLockedEditHasAMenuItem() {
        let actions = Set(allItems(MainMenu.make().bar).compactMap(\.action))
        for lock in MainMenu.LockedEdit.allCases {
            XCTAssertTrue(actions.contains(lock.selector), "\(lock)")
        }
    }
}

@MainActor private final class MenuDelegateStub: NSObject, NSMenuDelegate {}
