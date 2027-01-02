// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import XCTest

@testable import openLab

/// Drives the real workspace window on the real engine (stepped virtual clock) through a JSON
/// scenario and saves pictures of the window, so an agent can look at the app without the user's
/// screen, keyboard or pointer. `make ui-shots SCENARIO=<file.json> [OUT=<dir>]` runs it; the
/// format and the step vocabulary are in `ScenarioRunner.Step`.
///
/// The window is never ordered on screen and never made key: presses go to the view under the
/// point (as the window's own dispatch would send them), keys through the app's key handling to
/// the window, and shots draw the window's view tree offscreen. Nothing here is in the app target.
@MainActor
final class ScenarioRunner {
    nonisolated static let desktopTools = [
        "black_out_desktops", "restore_desktops", "desktop_by_hand_and_one_lost", "desktop_other_space",
        "desktop_black_with_no_note",
    ]

    struct Failure: Error, CustomStringConvertible {
        let description: String
        init(_ text: String) { description = text }
    }

    /// One step of a scenario: one JSON object whose single action key names the step.
    /// A part of a control a step aims at instead of the whole control: a table's header or row, or
    /// a segment (named by its tooltip, else its label) of a segmented control inside it.
    enum Part: Equatable {
        case header(String)
        case row(String)
        case segment(String)
    }

    enum Step {
        /// `{"select": "1"}`: the cue with that number (else that name) selected as a click on its row;
        /// `{"select": ["1", "2"]}`: those cues selected together.
        case select([String])
        /// `{"paste_properties": "1", "tick": ["colour"]}`: cue 1 copied, then the Paste Properties sheet
        /// opened for the selection with those properties ticked. Shots show the sheet over the window.
        case pasteProperties(String, tick: [String])
        /// `{"cue_prompt": "select"}` or `"move"`: View > Select Cue or Move Playhead to Cue opened and drawn
        /// as its own window; the next steps and shots act on it until it closes. `type` into
        /// `cue-prompt-field` (Return answers it) and `click` on `cue-prompt-ok`, `cue-prompt-playhead` or
        /// `cue-prompt-close` act as in the app, and stop the run if the prompt does not close.
        case cuePrompt(movePlayhead: Bool)
        /// `{"click": id, "at": [fx, fy], "modifiers": [...]}`: a press and release at a fraction of
        /// the control's bounds from its top-left (default its middle).
        case click(id: String, at: CGPoint, modifiers: NSEvent.ModifierFlags, clicks: Int)
        /// `{"drag": id, "from": [fx, fy], "to": [fx, fy]}`. With `"header": "Name"` on a table, the
        /// fractions are of that column header (and may lie outside 0 to 1, to drag past it). With
        /// `"row": "2", "to_row": "4"` the cue's row is dragged onto another's: AppKit's drag session
        /// needs real input, so the outline is fed the calls a session makes, with the drag ending at
        /// `to` (fractions of the target row), and proposes the drop itself. A refused drop is logged.
        /// `"modifiers": ["option"]` copies the cues; `"held": "name"` takes a shot before the drop.
        case drag(
            id: String, from: CGPoint, to: CGPoint, modifiers: NSEvent.ModifierFlags, part: Part?, onto: String?,
            held: String? = nil)
        /// `{"hover": id, "at": [fx, fy]}` (or `"header"`/`"row"` as `drag`, or `"segment": "Wait"`,
        /// fractions of that segment as AppKit lays it out): the pointer rests on the
        /// control. The next shots draw the tooltip text AppKit would show there, as a bubble under the
        /// pointer; a point with no tooltip stops the run.
        case hover(id: String, at: CGPoint, part: Part?)
        /// `{"open_menu": id}`: a pop-up button's menu shown open in the next shots, its items as
        /// listed (a tick for the chosen one, grey for those that are off) and in `steps.log`. Any
        /// step but a shot closes it, a `choose` after it picks from it. `submenu`: the title of an item
        /// whose sub-menu is drawn open beside it.
        case openMenu(id: String, submenu: String?)
        /// `{"menu_command": "undo"}`: a menu-bar Edit command (undo, redo, delete, cut, copy, paste)
        /// sent as the menu sends it, along the responder chain from the window's first responder to
        /// the app's menu actions. A command the menu would grey out stops the run.
        case menuCommand(String)
        /// `{"tool": "load_to_time"}`: Tools > Load to Time, which cycles the bar open, to its field, closed.
        /// `{"tool": "find"}`: Edit > Find, the find bar open and its field focused.
        /// `{"tool": "always_audition"}`: Tools > Always Audition, on or off again.
        /// `{"tool": "black_out_desktops"}`: Tools > Turn Desktops Black, on a stand-in for this Mac's; the others
        /// of `desktopTools` put back, or change what the stand-in shows.
        case tool(String)
        /// `{"list": "Main"}`: the sidebar's Lists row of that name chosen, as a click on it (its label takes
        /// a scripted press without passing it on).
        case list(String)
        /// `{"list_menu": "Main", "path": ["Edit"]}` (or `"row_menu": "1"` for a cue row): the right-click menu of
        /// that sidebar list (cue row) shown open in the next shots, built as a right-click builds it, with
        /// the submenus named by `path` open beside it, its items in `steps.log`. `"tile_menu": "2,3"`: the menu of
        /// the shown cart's tile at row 2, column 3 (a cue's or an empty tile's), the same way.
        case contextMenu(row: Bool, name: String, path: [String])
        /// `{"menu_bar": "Tools"}`: that menu of the menu bar shown open in the next shots, each item on or off as
        /// the app has it now, its items in `steps.log`. This Mac's desktops are a stand-in's. `path`: the
        /// submenus open beside it, as in `list_menu`.
        case menuBar(String, path: [String])
        /// `{"delete_list": "Main", "answer": "show"}`: the sidebar's Delete for that list. `show`: its
        /// confirmation drawn over the window in the next shots and nothing deleted; `delete` or `cancel`:
        /// the question answered so.
        case deleteList(name: String, answer: String)
        /// `{"confirm": "close_show_mode"}`: the confirmation asked before a workspace in Show Mode with
        /// nothing else to ask is closed (`quit_show_mode`: before the app quits, `final_delete`: before
        /// two cues are deleted while another computer can edit the show, `forget_host`: before a computer
        /// whose show is open here is forgotten, over Connect to Show), drawn over the window
        /// in the next shots; nothing is closed. `delete_template` and `replace_template` (`name`: the
        /// template's): the question before one is deleted, or replaced by the save sheet.
        case confirm(String, name: String)
        /// `{"remove_stage": "Stage 1", "answer": "show"}`: the Video Outputs page's remove button of that
        /// stage (the settings window focused). `show`: the confirmation a stage cues use asks for, drawn
        /// over the window in the next shots and nothing removed; `delete` or `cancel`: answered so.
        case removeStage(name: String, answer: String)
        /// `{"type": id, "text": "...", "enter": true}`: the control focused, its text replaced, Return.
        case type(id: String, text: String, enter: Bool)
        /// `{"key": "space", "modifiers": ["command"]}`: a key press as the app's key handling takes it.
        case key(String, modifiers: NSEvent.ModifierFlags)
        /// `{"scroll": id, "dx": 0, "dy": 3, "precise": true, "modifiers": [...], "at": [...]}`.
        case scroll(id: String, dx: CGFloat, dy: CGFloat, precise: Bool, modifiers: NSEvent.ModifierFlags, at: CGPoint)
        /// `{"magnify": id, "by": 0.5, "at": [...]}`: a pinch (positive spreads: zooms in).
        case magnify(id: String, by: CGFloat, at: CGPoint)
        /// `{"active_row": "1", "mouse": "hover", "at": 0.5}`: the pointer on that cue's row of the sidebar's Active
        /// Cues tab (shown first), `at` across the row. `mouse`: `hover`, `press`, `drag` or `release`, given to the
        /// row as the window would; a press stays held, and shots show it, until a `release`.
        case activeRow(String, mouse: String, at: Double)
        /// `{"sidebar_width": 250}`: the sidebar dragged to that width in points.
        case sidebarWidth(Double)
        /// `{"advance": 1.5}`: seconds of the engine's device time.
        case advance(Double)
        /// `{"device": "lose", "output": 2}`: a virtual output device unplugged as an interface would
        /// be; `"restore"`: plugged in (again), opened at the engine's next list read; `"default"`:
        /// made the system's output. `output` is 1 (the default: the one listed from the start) or 2
        /// (the second, listed only once restored).
        case device(DeviceChange, output: Int)
        /// `{"midi": "plug", "name": "Desk", "output": true}`: a virtual MIDI device plugged in (`output` false, the
        /// default: an input); `"unplug"`: every device of the name taken away; `"play"` with `bytes`: the input
        /// device of the name sends them.
        case midi(String, name: String, output: Bool, bytes: [UInt8])
        /// `{"input": "plug", "name": "Desk", "channels": 2}`: a virtual audio input device plugged in, every
        /// channel reading a steady level; `"unplug"`: taken away; `{"input": "access", "access": "denied"}`
        /// (`granted`, `undetermined`): the microphone access the engine reports.
        case input(String, name: String, channels: Int, access: MicrophoneAccess)
        /// `{"mtc": "Desk", "from": "0:59:58:00", "seconds": 3, "rate": "fps_30_nd", "full": true}`: MIDI
        /// timecode from the open MIDI input of the name for that much device time from the label (`rate` a
        /// Timecode cue's rate, default 30 non-drop; `full`, default true: a full-frame message first).
        case mtc(String, from: String, seconds: Double, rate: TimecodeRate, full: Bool)
        /// `{"resize": [width, height]}`: the window's content size in points.
        case resize(CGSize)
        /// `{"tab": "timeLoops"}`: the inspector tab with that identifier.
        case tab(String)
        /// `{"focus": "settings"}`: the workspace settings window (opened without taking focus) is
        /// the one the next steps and shots use, its `tab` the settings tab (general, audio, osc);
        /// `"workspace"` goes back to the workspace window. `"patch-editor"`: the patch editor last
        /// opened (a click on a row's Edit or the inspector's patch buttons), its `tab` the editor's.
        /// `"stage-editor"`: the stage editor last opened (a click on a `settings-video-edit-N` of
        /// Video Outputs). `"route-editor"`: the output route editor a route row's Edit opened,
        /// drawn as its own window. `"resize-stage"`: the stage editor's resize dialog (a click on
        /// `stage-editor-resize`), drawn as its own window.
        case focus(String, launcher: LauncherLook?)
        /// `{"shot": "name"}`: `<OUT>/<n>-<name>.png`, the whole window at 2x. With `"display": "V1"`
        /// (or a list) each named virtual display's composite is shot beside it as
        /// `<n>-<name>-display-<id>.png`: what the stage host draws there, every stage stacked, read
        /// back as a grid of sample colours (`displayGridPoints`) and drawn as blocks. With
        /// `"monitor": "Stage 1"` (a stage's name) that stage's monitor window is shot beside it as
        /// `<n>-<name>-monitor.png`, read back the same way at `"monitor_size": [w, h]` pixels
        /// (default: the size the window opens at, the stage's shape); a monitor not open stops the
        /// run.
        case shot(String, displays: [String], monitor: MonitorShot?)
        /// `{"inside": id, "of": id}`: the run stops unless the first control lies wholly inside the
        /// second (a tab view: inside its content, below its tabs), as laid out now.
        case inside(id: String, of: String)
        /// `{"set_media": "2.1", "file": "media/gone.wav"}`: the cue's file reference set as an edit
        /// (a file that is not there leaves the cue missing it).
        case setMedia(String, file: String)
        /// `{"choose": id, "item": "Main PA"}`: that item of a pop-up button chosen, as a pick from its
        /// menu does (the menu itself, which needs real input, is not opened).
        case choose(id: String, item: String)
        /// `{"find_missing_files": ["gone.wav", "x/o.wav"], "folder": "Show Media"}`: a folder (named
        /// `folder`, default `found`) holding a test tone at each path, searched with Tools > Find
        /// Missing Files. The next steps and shots act on the tool's window (`focus` `sheet`: its
        /// question, shown over it); `focus` `workspace` goes back.
        case findMissingFiles([String], folder: String)
        /// `{"drop_folder": ["1.wav", "Act 2/a.wav"], "folder": "Sounds", "before": "2"}`: a folder (named
        /// `folder`, default `found`) holding those files, dropped from Finder between the list's rows, above
        /// cue `before`. A `.wav` is a test tone, any other file holds a few words.
        case dropFolder([String], folder: String, before: String)
        /// `{"receive": {"type": "remote_show", "state": {...}}}`: a message as the engine would send it, given
        /// to the window's store: what another computer's link brings (`remote_show`, `collaboration`), which a
        /// run on one engine cannot.
        case receive(String)
        /// `{"update": "notice"}`: the line that a newer openLab is out, in the workspace's window and at the foot
        /// of a launcher already in focus; else what the window of the menu item says, drawn
        /// over the workspace's window.
        case update(UpdateLook)
        /// `{"find_state": "nothing_found"}`: Connect to Show finds no show any more, and its search is in that
        /// state (`looking`, `nothing_found`, `no_network`, `unavailable`).
        case findState(ShowFindState)
    }

    enum DeviceChange: String {
        case lose, restore
        case makeDefault = "default"
    }

    /// A `shot`'s monitor window: the stage's name and the window's content size in pixels (nil:
    /// the size it opens at).
    struct MonitorShot: Equatable {
        var stage: String
        var size: (Int, Int)?

        static func == (a: MonitorShot, b: MonitorShot) -> Bool {
            a.stage == b.stage && a.size?.0 == b.size?.0 && a.size?.1 == b.size?.1
        }

        /// The pixels a monitor window opens at: the stage's shape, its longer side 640 (as the
        /// stage host opens it, at one pixel a point).
        static func opening(width: Int, height: Int) -> (Int, Int) {
            let (w, h) = (Double(max(width, 1)), Double(max(height, 1)))
            let scale = 640 / max(w, h)
            return (max(90, Int((w * scale).rounded())), max(90, Int((h * scale).rounded())))
        }
    }

    struct Scenario {
        /// A test show's name (`mac/TestShows`), or a path to a `.openlab` file (relative: to the
        /// scenario file), whose copy is opened (`copyOfShow`).
        /// `"new"`: a new untitled workspace, as File > New makes it.
        var show: String
        /// `{"media/a.wav": 60}`: media of that many seconds written into the test show's copy first,
        /// by extension: a test tone, a movie (`.mov`, `.mp4`) or a still (`.png`, `.jpg`, `.tiff`).
        /// `{"media/a.mov": {"seconds": 4, "sound": "pcm:2:48000"}}`: a movie with audio tracks (one
        /// per `+`-joined part: `pcm` or `aac`, channels, sample rate).
        var media: [(path: String, seconds: Double, sound: String?)] = []
        var size = CGSize(width: 1200, height: 800)
        var dark = true
        /// `"V1:1920x1080,V2:1280x720"`: the engine's stage host on these virtual displays,
        /// drawn offscreen (no stage host without it).
        var displays: String?
        /// This machine's settings (`settings.json`) as the engine finds them at start.
        var settings: Data?
        /// A `.qlab5` file (relative: to the scenario file) that `{"focus": "qlab-import"}` reads.
        var qlabFile: String?
        var steps: [Step] = []
    }

    /// `{"focus": "launcher", ...}`: the launcher window, drawn off screen with its own recents (a
    /// show in a folder on a volume under /Volumes, `"Name@/Volumes/X"`, is on a disk that is not
    /// answering), `"state"` (ready, starting, failed), a `"size"` for its content and
    /// `"notice": true` for the notice an unreachable recent show raises.
    enum UpdateLook: String { case notice, looking, newer, newest, unknown }

    struct LauncherLook {
        var recents: [String] = []
        var state = "ready"
        var size: CGSize?
        var notice = false
        /// The templates listed ("Name!": a file that cannot be used), the default one, and for the
        /// launcher its tab ("templates").
        var templates: [String] = []
        var defaultTemplate: String?
        var tab = "recent"
    }

    static let templateFocus = ["template-new", "template-manage", "template-save", "template-rename"]

    private static func listing(_ look: LauncherLook) -> TemplateListing {
        TemplateListing(
            entries: look.templates.map {
                TemplateEntry(name: $0.hasSuffix("!") ? String($0.dropLast()) : $0, valid: !$0.hasSuffix("!"))
            }, defaultName: look.defaultTemplate, known: look.state != "starting")
    }

    static let stepKinds = [
        "select", "click", "double_click", "drag", "type", "key", "scroll", "magnify", "advance", "resize", "tab",
        "focus", "paste_properties", "cue_prompt", "shot", "inside", "device", "set_media", "find_missing_files",
        "drop_folder",
        "choose", "hover", "open_menu", "menu_command", "tool", "list", "list_menu", "row_menu", "delete_list",
        "remove_stage", "midi", "input", "mtc", "confirm", "tile_menu", "receive",
        "find_state", "menu_bar", "update", "active_row",
        "sidebar_width",
    ]

    /// The Edit menu's commands a `menu_command` step sends, by name.
    static let menuCommands: [String: MainMenu.LockedEdit] = [
        "undo": .undo, "redo": .redo, "delete": .delete, "cut": .cut, "copy": .copy, "paste": .paste,
    ]

    // MARK: Parsing

    /// The scenario in `data`; `base` is the folder relative show paths start from.
    static func parse(_ data: Data, base: URL) throws -> Scenario {
        let root: Any
        do { root = try JSONSerialization.jsonObject(with: data) } catch {
            let detail = (error as NSError).userInfo[NSDebugDescriptionErrorKey] as? String ?? "\(error)"
            throw Failure("the scenario is not valid JSON: \(detail)")
        }
        guard let top = root as? [String: Any] else { throw Failure("the scenario must be a JSON object") }
        let known: Set = [
            "show", "media", "window", "appearance", "displays", "settings", "steps", "about", "qlab_file",
        ]
        if let extra = top.keys.first(where: { !known.contains($0) }) {
            throw Failure("unknown scenario key \"\(extra)\"; known: \(known.sorted().joined(separator: ", "))")
        }
        guard let show = top["show"] as? String, !show.isEmpty else {
            throw Failure("\"show\" is missing: a test show's name (Demo, Second, Three) or a path to a .openlab file")
        }
        var s = Scenario(show: show)
        if let q = top["qlab_file"] as? String {
            s.qlabFile = URL(fileURLWithPath: q, relativeTo: base).standardizedFileURL.path
        }
        if !isTestShow(show) {
            s.show = URL(fileURLWithPath: show, relativeTo: base).standardizedFileURL.path
        }
        if let media = top["media"] {
            guard let m = media as? [String: Any] else { throw Failure("\"media\" must be {\"media/a.wav\": seconds}") }
            guard isTestShow(show) else { throw Failure("\"media\" is only for a test show (it writes into its copy)") }
            for (path, value) in m.sorted(by: { $0.key < $1.key }) {
                let made = value as? [String: Any]
                let sound = made?["sound"] as? String
                if let made, made.keys.contains(where: { $0 != "seconds" && $0 != "sound" }) || sound?.isEmpty == true {
                    throw Failure("media \"\(path)\": takes {\"seconds\": n, \"sound\": \"pcm:2:48000\"}")
                }
                guard let seconds = (made?["seconds"] ?? value) as? Double, seconds > 0, seconds <= 600 else {
                    throw Failure("media \"\(path)\": seconds must be a number from 0 to 600")
                }
                guard !path.hasPrefix("/"), !path.split(separator: "/").contains("..") else {
                    throw Failure("media \"\(path)\": must be a path inside the show's folder")
                }
                s.media.append((path, seconds, sound))
            }
        }
        if let window = top["window"] {
            guard let w = window as? [String: Any], let width = w["width"] as? Double,
                let height = w["height"] as? Double
            else { throw Failure("\"window\" must be {\"width\": points, \"height\": points}") }
            s.size = try size(width, height, "window")
        }
        if let appearance = top["appearance"] {
            guard let a = appearance as? String, ["dark", "light"].contains(a) else {
                throw Failure("\"appearance\" must be \"dark\" or \"light\"")
            }
            s.dark = a == "dark"
        }
        if let displays = top["displays"] {
            guard let d = displays as? String, !d.isEmpty else {
                throw Failure("\"displays\" must be \"ID:WxH,...\" (virtual displays)")
            }
            s.displays = d
        }
        if let settings = top["settings"] {
            guard JSONSerialization.isValidJSONObject(settings) else {
                throw Failure("\"settings\" must be a settings.json object")
            }
            s.settings = try JSONSerialization.data(withJSONObject: settings)
        }
        guard let steps = top["steps"] as? [Any] else { throw Failure("\"steps\" must be an array of steps") }
        for (i, raw) in steps.enumerated() {
            do { s.steps.append(try step(raw)) } catch let f as Failure {
                throw Failure("step \(i + 1): \(f.description)")
            }
        }
        let ids = (s.displays ?? "").split(separator: ",").map { String($0.split(separator: ":").first ?? "") }
        for (i, step) in s.steps.enumerated() {
            guard case .shot(_, let wanted, _) = step, let missing = wanted.first(where: { !ids.contains($0) }) else {
                continue
            }
            throw Failure(
                "step \(i + 1): display \"\(missing)\" is not one of the scenario's \"displays\" ("
                    + (ids.isEmpty ? "none" : ids.joined(separator: ", ")) + ")")
        }
        return s
    }

    static func isTestShow(_ name: String) -> Bool {
        !name.contains("/") && !name.hasSuffix(".openlab")
    }

    private static func size(_ width: Double, _ height: Double, _ what: String) throws -> CGSize {
        guard (100...4000).contains(width), (100...4000).contains(height) else {
            throw Failure("\(what) size must be 100 to 4000 points each way")
        }
        return CGSize(width: width, height: height)
    }

    private static func step(_ raw: Any) throws -> Step {
        guard let o = raw as? [String: Any] else { throw Failure("a step must be a JSON object") }
        let kinds = o.keys.filter { stepKinds.contains($0) }
        guard kinds.count == 1, let kind = kinds.first else {
            throw Failure(
                "a step needs exactly one of \(stepKinds.joined(separator: ", ")); this one has "
                    + (o.keys.isEmpty ? "none" : o.keys.sorted().joined(separator: ", ")))
        }
        let options: [String: Set<String>] = [
            "click": ["at", "modifiers"], "double_click": ["at", "modifiers"],
            "drag": ["from", "to", "modifiers", "header", "row", "to_row", "held"],
            "hover": ["at", "header", "row", "segment"], "active_row": ["mouse", "at"],
            "shot": ["display", "monitor", "monitor_size"],
            "type": ["text", "enter"], "key": ["modifiers"], "scroll": ["dx", "dy", "precise", "modifiers", "at"],
            "magnify": ["by", "at"], "paste_properties": ["tick"], "inside": ["of"], "set_media": ["file"],
            "choose": ["item"], "device": ["output"], "midi": ["name", "output", "bytes"],
            "input": ["name", "channels", "access"], "mtc": ["from", "seconds", "rate", "full"],
            "open_menu": ["submenu"],
            "find_missing_files": ["folder"], "drop_folder": ["folder", "before"],
            "list_menu": ["path"], "row_menu": ["path"], "menu_bar": ["path"], "tile_menu": ["path"],
            "delete_list": ["answer"], "remove_stage": ["answer"], "confirm": ["name"],
            "focus": ["recents", "state", "size", "notice", "templates", "default", "list_tab"],
        ]
        let allowed = options[kind, default: []].union([kind])
        if let extra = o.keys.first(where: { !allowed.contains($0) }) {
            throw Failure(
                "\"\(kind)\" does not take \"\(extra)\"; it takes \(allowed.sorted().joined(separator: ", "))")
        }
        func string(_ key: String) throws -> String {
            guard let v = o[key] as? String, !v.isEmpty else { throw Failure("\"\(key)\" must be a non-empty string") }
            return v
        }
        func number(_ key: String, default d: Double? = nil) throws -> Double {
            if o[key] == nil, let d { return d }
            guard let v = o[key] as? Double, v.isFinite else { throw Failure("\"\(key)\" must be a number") }
            return v
        }
        func point(_ key: String, beyond: Bool = false) throws -> CGPoint {
            guard let v = o[key] else { return CGPoint(x: 0.5, y: 0.5) }
            let range = beyond ? -20.0...20.0 : 0.0...1.0
            guard let a = v as? [Double], a.count == 2, a.allSatisfy({ range.contains($0) }) else {
                throw Failure(
                    "\"\(key)\" must be [x, y], fractions \(beyond ? "-20 to 20" : "0 to 1") of the "
                        + (beyond ? "header or row" : "control") + " from its top-left")
            }
            return CGPoint(x: a[0], y: a[1])
        }
        func part() throws -> Part? {
            let named = ["header", "row", "segment"].filter { o[$0] != nil }
            guard named.count <= 1 else {
                throw Failure(
                    "a step aims at one \"header\", \"row\" or \"segment\", not \(named.joined(separator: " and "))")
            }
            switch named.first {
            case "header": return .header(try string("header"))
            case "row": return .row(try string("row"))
            case "segment": return .segment(try string("segment"))
            default: return nil
            }
        }
        let mods = try modifiers(o["modifiers"])
        switch kind {
        case "select":
            if let many = o["select"] as? [String], !many.isEmpty, many.allSatisfy({ !$0.isEmpty }) {
                return .select(many)
            }
            return .select([try string("select")])
        case "cue_prompt":
            let which = try string("cue_prompt")
            guard ["select", "move"].contains(which) else { throw Failure("cue_prompt is \"select\" or \"move\"") }
            return .cuePrompt(movePlayhead: which == "move")
        case "paste_properties":
            let tick = o["tick"] as? [String] ?? []
            if let bad = tick.first(where: { PasteProperty(rawValue: $0) == nil }) {
                throw Failure(
                    "unknown property \"\(bad)\"; known: \(PasteProperty.allCases.map(\.rawValue).joined(separator: ", "))"
                )
            }
            return .pasteProperties(try string("paste_properties"), tick: tick)
        case "click": return .click(id: try string("click"), at: try point("at"), modifiers: mods, clicks: 1)
        case "double_click":
            return .click(id: try string("double_click"), at: try point("at"), modifiers: mods, clicks: 2)
        case "drag":
            let aimed = try part()
            var onto: String?
            if o["to_row"] != nil {
                guard case .row? = aimed else { throw Failure("\"to_row\" needs \"row\": the cue to drag") }
                onto = try string("to_row")
            }
            if case .row? = aimed, onto == nil { throw Failure("a row drag needs \"to_row\": the cue to drop it on") }
            if case .header? = aimed, o["to_row"] != nil {
                throw Failure("\"to_row\" goes with \"row\", not \"header\"")
            }
            if o["held"] != nil, onto == nil { throw Failure("\"held\" goes with \"to_row\"") }
            return .drag(
                id: try string("drag"), from: try point("from", beyond: true),
                to: try point("to", beyond: true), modifiers: mods, part: aimed, onto: onto,
                held: o["held"] == nil ? nil : try string("held"))
        case "hover":
            let aimed = try part()
            return .hover(id: try string("hover"), at: try point("at", beyond: aimed != nil), part: aimed)
        case "open_menu":
            let submenu = o["submenu"] == nil ? nil : try string("submenu")
            return .openMenu(id: try string("open_menu"), submenu: submenu)
        case "menu_command":
            let name = try string("menu_command")
            guard menuCommands[name] != nil else {
                throw Failure(
                    "unknown command \"\(name)\"; known: \(menuCommands.keys.sorted().joined(separator: ", "))")
            }
            return .menuCommand(name)
        case "tool":
            let name = try string("tool")
            let known = ["load_to_time", "find", "always_audition"] + ScenarioRunner.desktopTools
            guard known.contains(name) else {
                throw Failure("unknown tool \"\(name)\"; known: \(known.joined(separator: ", "))")
            }
            return .tool(name)
        case "list": return .list(try string("list"))
        case "menu_bar": return .menuBar(try string("menu_bar"), path: o["path"] as? [String] ?? [])
        case "list_menu", "row_menu":
            let path = o["path"] as? [String] ?? []
            return .contextMenu(row: kind == "row_menu", name: try string(kind), path: path)
        case "tile_menu":
            return .contextMenu(row: true, name: "tile " + (try string(kind)), path: o["path"] as? [String] ?? [])
        case "confirm":
            let name = try string("confirm")
            let known = [
                "close_show_mode", "quit_show_mode", "final_delete", "forget_host", "delete_template",
                "replace_template",
            ]
            guard known.contains(name) else {
                throw Failure("unknown confirmation \"\(name)\"; known: \(known.joined(separator: ", "))")
            }
            return .confirm(name, name: name.hasSuffix("_template") ? try string("name") : "")
        case "delete_list":
            let answer = o["answer"] as? String ?? "show"
            guard ["show", "delete", "cancel"].contains(answer) else {
                throw Failure("\"answer\" must be \"show\", \"delete\" or \"cancel\"")
            }
            return .deleteList(name: try string("delete_list"), answer: answer)
        case "remove_stage":
            let answer = o["answer"] as? String ?? "show"
            guard ["show", "delete", "cancel"].contains(answer) else {
                throw Failure("\"answer\" must be \"show\", \"delete\" or \"cancel\"")
            }
            return .removeStage(name: try string("remove_stage"), answer: answer)
        case "type":
            guard let text = o["text"] as? String else { throw Failure("\"text\" must be a string") }
            return .type(id: try string("type"), text: text, enter: o["enter"] as? Bool ?? true)
        case "key":
            let name = try string("key")
            guard Self.key(name) != nil else {
                throw Failure(
                    "unknown key \"\(name)\"; one character, or \(keyCodes.keys.sorted().joined(separator: ", "))")
            }
            return .key(name, modifiers: mods)
        case "scroll":
            return .scroll(
                id: try string("scroll"), dx: CGFloat(try number("dx", default: 0)),
                dy: CGFloat(try number("dy", default: 0)), precise: o["precise"] as? Bool ?? true, modifiers: mods,
                at: try point("at"))
        case "magnify": return .magnify(id: try string("magnify"), by: CGFloat(try number("by")), at: try point("at"))
        case "active_row":
            let mouse = try string("mouse")
            guard ["hover", "press", "drag", "release"].contains(mouse) else {
                throw Failure("\"mouse\" must be \"hover\", \"press\", \"drag\" or \"release\"")
            }
            let at = try number("at", default: 0.5)
            guard (-1...2).contains(at) else { throw Failure("\"at\" must be -1 to 2 of the row's width") }
            return .activeRow(try string("active_row"), mouse: mouse, at: at)
        case "sidebar_width":
            let width = try number("sidebar_width")
            guard (250...600).contains(width) else { throw Failure("\"sidebar_width\" must be 250 to 600 points") }
            return .sidebarWidth(width)
        case "advance":
            let s = try number("advance")
            guard s >= 0, s <= 600 else { throw Failure("\"advance\" must be 0 to 600 seconds") }
            return .advance(s)
        case "device":
            guard let change = DeviceChange(rawValue: try string("device")) else {
                throw Failure("\"device\" must be \"lose\", \"restore\" or \"default\"")
            }
            let output = o["output"] == nil ? 1 : try number("output")
            guard output == 1 || output == 2 else { throw Failure("\"output\" must be 1 or 2") }
            return .device(change, output: Int(output))
        case "midi":
            let what = try string("midi")
            guard ["plug", "unplug", "play"].contains(what) else {
                throw Failure("\"midi\" must be \"plug\", \"unplug\" or \"play\"")
            }
            let bytes = (o["bytes"] as? [Int]) ?? []
            guard bytes.allSatisfy({ (0...255).contains($0) }), what != "play" || !bytes.isEmpty else {
                throw Failure("\"bytes\" must be numbers from 0 to 255, at least one to play")
            }
            return .midi(
                what, name: try string("name"), output: (o["output"] as? Bool) ?? false, bytes: bytes.map(UInt8.init))
        case "input":
            let what = try string("input")
            guard ["plug", "unplug", "access"].contains(what) else {
                throw Failure("\"input\" must be \"plug\", \"unplug\" or \"access\"")
            }
            let channels = o["channels"] == nil ? 2 : try number("channels")
            guard channels >= 1, channels <= 64, channels == channels.rounded() else {
                throw Failure("\"channels\" must be a whole number from 1 to 64")
            }
            var access = MicrophoneAccess.granted
            if what == "access" {
                guard let a = MicrophoneAccess(rawValue: try string("access")) else {
                    throw Failure("\"access\" must be \"granted\", \"denied\" or \"undetermined\"")
                }
                access = a
            }
            let name = what == "access" ? "" : try string("name")
            return .input(what, name: name, channels: Int(channels), access: access)
        case "mtc":
            let rate =
                try (o["rate"] as? String).map { r in
                    guard let rate = TimecodeRate(rawValue: r) else {
                        throw Failure("\"rate\" must be a Timecode cue rate")
                    }
                    return rate
                } ?? .fps30nd
            let from = try string("from")
            guard rate.index(of: from) != nil else { throw Failure("\"from\" must be a label at the rate") }
            let seconds = try number("seconds")
            guard seconds > 0, seconds <= 60 else { throw Failure("\"seconds\" must be above 0 and at most 60") }
            return .mtc(try string("mtc"), from: from, seconds: seconds, rate: rate, full: (o["full"] as? Bool) ?? true)
        case "resize":
            guard let a = o["resize"] as? [Double], a.count == 2 else {
                throw Failure("\"resize\" must be [width, height]")
            }
            return .resize(try size(a[0], a[1], "resize"))
        case "tab": return .tab(try string("tab"))
        case "inside": return .inside(id: try string("inside"), of: try string("of"))
        case "receive":
            guard let message = o["receive"] as? [String: Any], message["type"] is String else {
                throw Failure("\"receive\" must be a message of the engine's, an object with its \"type\"")
            }
            let data = try JSONSerialization.data(withJSONObject: message, options: .sortedKeys)
            return .receive(String(decoding: data, as: UTF8.self))
        case "update":
            guard let look = UpdateLook(rawValue: try string("update")) else {
                throw Failure("\"update\" must be \"notice\", \"looking\", \"newer\", \"newest\" or \"unknown\"")
            }
            return .update(look)
        case "find_state":
            guard let state = ShowFindState(rawValue: try string("find_state")) else {
                throw Failure(
                    "\"find_state\" must be \"looking\", \"nothing_found\", \"no_network\" or \"unavailable\"")
            }
            return .findState(state)
        case "set_media": return .setMedia(try string("set_media"), file: try string("file"))
        case "choose": return .choose(id: try string("choose"), item: try string("item"))
        case "find_missing_files", "drop_folder":
            guard let files = o[kind] as? [String],
                files.allSatisfy({ !$0.isEmpty && !$0.hasPrefix("/") && !$0.split(separator: "/").contains("..") })
            else { throw Failure("\"\(kind)\" must be an array of paths inside the folder") }
            let folder = o["folder"] == nil ? "found" : try string("folder")
            guard !folder.contains("/"), folder != "..", folder != "." else {
                throw Failure("\"folder\" must be one folder name")
            }
            if kind == "drop_folder" { return .dropFolder(files, folder: folder, before: try string("before")) }
            return .findMissingFiles(files, folder: folder)
        case "focus":
            let which = try string("focus")
            let known =
                [
                    "workspace", "settings", "sheet", "patch-editor", "stage-editor", "route-editor", "resize-stage",
                    "preferences", "status", "about", "launcher", "qlab-import", "qlab-notes", "list-window",
                    "inspector-window", "effect-window", "timecode-status", "connect", "remote-ended", "overrides",
                ] + Self.templateFocus
            guard known.contains(which) else {
                throw Failure(
                    "\"focus\" must be \"workspace\", \"settings\", \"patch-editor\", \"stage-editor\", \"route-editor\", \"resize-stage\", \"preferences\", \"status\", \"about\", \"launcher\", \"qlab-import\", \"qlab-notes\", \"list-window\", \"inspector-window\", \"effect-window\", \"timecode-status\", \"connect\", \"remote-ended\", \"overrides\" or \"sheet\""
                )
            }
            guard which == "launcher" || Self.templateFocus.contains(which) else {
                if let extra = ["recents", "state", "size", "notice", "templates", "default", "list_tab"].first(where: {
                    o[$0] != nil
                }) {
                    throw Failure("\"\(extra)\" is for {\"focus\": \"launcher\"}")
                }
                return .focus(which, launcher: nil)
            }
            var look = LauncherLook()
            if let r = o["recents"] {
                guard let names = r as? [String], names.count <= 10, names.allSatisfy({ !$0.isEmpty }) else {
                    throw Failure("\"recents\" must be up to 10 names")
                }
                look.recents = names
            }
            if let st = o["state"] {
                guard let st = st as? String, ["ready", "starting", "failed"].contains(st) else {
                    throw Failure("\"state\" must be \"ready\", \"starting\" or \"failed\"")
                }
                look.state = st
            }
            if let z = o["size"] {
                guard let a = z as? [Double], a.count == 2 else { throw Failure("\"size\" must be [width, height]") }
                look.size = try size(a[0], a[1], "the launcher's")
            }
            look.notice = o["notice"] as? Bool ?? false
            look.templates = o["templates"] as? [String] ?? []
            look.defaultTemplate = o["default"] as? String
            look.tab = o["list_tab"] as? String ?? "recent"
            return .focus(which, launcher: look)
        default:
            let name = try string("shot")
            guard name.range(of: #"^[A-Za-z0-9_-]{1,60}$"#, options: .regularExpression) != nil else {
                throw Failure("a shot's name must be 1 to 60 letters, digits, '-' or '_'")
            }
            let displays: [String]
            switch o["display"] {
            case nil: displays = []
            case let one as String where !one.isEmpty: displays = [one]
            case let many as [String] where !many.isEmpty && many.allSatisfy({ !$0.isEmpty }): displays = many
            default: throw Failure("\"display\" must be a display id or a list of them (the scenario's \"displays\")")
            }
            var monitor: MonitorShot?
            switch (o["monitor"], o["monitor_size"]) {
            case (nil, nil): break
            case (let stage as String, nil) where !stage.isEmpty: monitor = MonitorShot(stage: stage, size: nil)
            case (let stage as String, let size as [Int])
            where !stage.isEmpty && size.count == 2 && size.allSatisfy({ (1...4096).contains($0) }):
                monitor = MonitorShot(stage: stage, size: (size[0], size[1]))
            default:
                throw Failure(
                    "\"monitor\" must be a stage's name, and \"monitor_size\" with it [width, height] pixels, 1 to 4096"
                )
            }
            return .shot(name, displays: displays, monitor: monitor)
        }
    }

    private static func modifiers(_ raw: Any?) throws -> NSEvent.ModifierFlags {
        guard let raw else { return [] }
        let names: [String: NSEvent.ModifierFlags] = [
            "shift": .shift, "control": .control, "option": .option, "command": .command,
        ]
        guard let list = raw as? [String] else { throw Failure("\"modifiers\" must be an array of names") }
        var flags: NSEvent.ModifierFlags = []
        for name in list {
            guard let f = names[name] else {
                throw Failure("unknown modifier \"\(name)\"; known: \(names.keys.sorted().joined(separator: ", "))")
            }
            flags.insert(f)
        }
        return flags
    }

    /// Named keys: their characters (AppKit's function-key characters for arrows) and key codes.
    static let keyCodes: [String: (chars: String, code: UInt16)] = [
        "space": (" ", 49), "escape": ("\u{1B}", 53), "return": ("\r", 36), "tab": ("\t", 48),
        "delete": ("\u{7F}", 51),
        "left": (String(UnicodeScalar(UInt32(NSLeftArrowFunctionKey))!), 123),
        "right": (String(UnicodeScalar(UInt32(NSRightArrowFunctionKey))!), 124),
        "down": (String(UnicodeScalar(UInt32(NSDownArrowFunctionKey))!), 125),
        "up": (String(UnicodeScalar(UInt32(NSUpArrowFunctionKey))!), 126),
    ]

    static func key(_ name: String) -> (chars: String, code: UInt16)? {
        if let k = keyCodes[name] { return k }
        return name.count == 1 ? (name, 0) : nil
    }

    // MARK: Running

    let scenario: Scenario
    let out: URL
    private var log: [String] = []
    private var shots = 0
    private(set) var written: [URL] = []
    private var engine: TestEngine?
    private var rig: Rig!
    private var wc: WorkspaceWindowController!
    private var app: AppController!
    private let desktops = DesktopStandIn(DesktopStandIn.two)
    /// The settings window while a step has focused it (the steps then act on it).
    private var focused: NSWindow?
    private var window: NSWindow {
        // The sheet, once it has closed, gives the steps back to the workspace window.
        if let f = focused, f is PasteSheetWindow, wc.pasteSheet?.window !== f { return wc.window! }
        // The cue prompt, once closed, gives the steps back to the workspace.
        if let f = focused, f is CuePromptWindow, wc.cuePrompt?.window !== f { return wc.window! }
        // The route editor, once done, gives the steps back to the settings window.
        if let f = focused, f.identifier?.rawValue == "route-editor",
            wc.existingSettingsWindow?.routeEditor?.window !== f,
            let settings = wc.existingSettingsWindow?.window
        {
            return settings
        }
        // The resize dialog, once done, gives the steps back to its stage editor.
        if let f = focused, f.identifier?.rawValue == ResizeStageDialog.id,
            let editor = wc.existingSettingsWindow?.stageEditor, editor.resizeDialog?.window !== f,
            let editorWindow = editor.window
        {
            return editorWindow
        }
        // The tool's question, once answered, gives the steps back to the tool.
        if let f = focused, let tool = wc.existingMissingFiles, f.sheetParent == nil, isChoiceSheet(f),
            tool.choiceSheet?.window !== f
        {
            return tool.window!
        }
        // An effect's window goes with the effect: the steps are back on the workspace.
        if let f = focused, f.identifier?.rawValue == AX.effectWindow, !wc.inspector.effectWindows.owns(f) {
            return wc.window!
        }
        return focused ?? wc.window!
    }

    private func buttonTitles(_ view: NSView) -> [String] {
        (view as? NSButton).map { [$0.title] } ?? view.subviews.flatMap(buttonTitles)
    }

    private func isChoiceSheet(_ w: NSWindow) -> Bool {
        w.accessibilityIdentifier() == "missing-file-choice-sheet"
    }

    /// The window a sheet shown in `w` belongs over, and that sheet (nil: `w` is no sheet's).
    private func sheetOver(_ w: NSWindow) -> (base: NSWindow, sheet: NSWindow?) {
        if w is PasteSheetWindow { return (wc.window!, wc.pasteSheet?.window) }
        if let tool = wc.existingMissingFiles, let toolWindow = tool.window {
            if isChoiceSheet(w) || w === toolWindow { return (toolWindow, tool.choiceSheet?.window) }
        }
        return (w, w === wc.window ? wc.pasteSheet?.window : nil)
    }

    init(scenario: Scenario, out: URL) {
        self.scenario = scenario
        self.out = out
    }

    /// The engine this run started, while it runs (a test checks it is gone after a failure).
    var enginePid: Int32? { engine?.pid }

    /// Runs every step, writing the shots and `steps.log` into `out`; the engine is stopped and the
    /// window closed whatever happens. A failed step throws with the reason, also the log's last line.
    func run() async throws {
        try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        defer { finish() }
        do {
            try await start()
            for (i, step) in scenario.steps.enumerated() {
                do {
                    answerQuestions()
                    try await perform(step)
                    if let question {
                        throw Failure("the app asked \"\(question)\": use delete_list or remove_stage to answer it")
                    }
                } catch let f as Failure {
                    throw Failure("step \(i + 1) (\(Self.describe(step))): \(f.description)")
                }
            }
            let broken = rig.store.cueStates.filter { $0.value.state == .broken }.keys
                .compactMap { rig.store.model?.cue($0) }.map { $0.number ?? $0.name }.sorted()
            note("broken cues at the end: \(broken.isEmpty ? "none" : broken.joined(separator: ", "))")
            note("done: \(shots) shot(s) in \(out.path)")
        } catch {
            note("FAILED: \(error)")
            throw error
        }
    }

    private func finish() {
        prefs?.window?.close()
        connectWindow?.window?.close()
        app?.endedAlert = nil
        MeterView.countsWindowsOffScreen = false
        if let shippedCovered { MeterView.defaultWindowIsCovered = shippedCovered }
        if let shippedClickWait { LevelMatrixView.clickWait = shippedClickWait }
        wc?.window?.close()
        // The window's buttons hold the app controller, which holds the window: let both go.
        app?.controllers = [:]
        (wc, app) = (nil, nil)
        engine?.stop()
        try? (log.joined(separator: "\n") + "\n").write(
            to: out.appendingPathComponent("steps.log"), atomically: true, encoding: .utf8)
    }

    private func note(_ line: String) { log.append(line) }

    /// The question a step's press raised with no step to answer it: it was cancelled.
    private var question: String?

    /// A question no step answers is cancelled and stops the run: nobody is there to press its buttons,
    /// and waiting for one would last until the test's time limit.
    private func answerQuestions() {
        let cancel: @MainActor (NSAlert) async -> NSApplication.ModalResponse = { [weak self] alert in
            self?.question = alert.messageText
            return .cancel
        }
        wc.sidebar.presentAlert = cancel
        wc.presentAlert = cancel
        wc.existingSettingsWindow?.videoPane.presentAlert = cancel
    }

    /// The launcher, once a step focused it.
    private var launcherWindow: LauncherWindowController?
    private var templateWindow: NSWindowController?
    /// The About window, once a step focused it.
    private var aboutWindow: AboutWindowController?
    /// The QLab import steps and their report, once a step focused them.
    private var qlabImport: (QlabImportController, QlabReport)?
    private var qlabNotes: QlabNotesController?
    /// The Connect to Show window, once a step focused it, and what its computers answer.
    private var connectWindow: ConnectWindowController?
    private var overridesFollow: AnyCancellable?
    private static let hosts = [
        CollabHost(key: String(repeating: "a", count: 64), name: "Booth", address: "192.168.1.20:53100"),
        CollabHost(
            key: String(repeating: "b", count: 64), name: "The rehearsal room's old computer beside the piano",
            address: "rehearsal-room.local:53100"),
    ]

    /// What it finds on the network.
    private var findAnswer = FoundShows(shows: ScenarioRunner.foundShows)
    private static let foundShows = [
        FoundShow(
            tag: "1", name: "Hamlet", computer: "Booth", address: "192.168.1.20", known: true, otherVersion: false),
        FoundShow(
            tag: "2", name: "Hamlet (2)", computer: "Booth", address: "192.168.1.20", known: true, otherVersion: false),
        FoundShow(
            tag: "3", name: "Midsummer Night's Dream, second cast",
            computer: "The rehearsal room's old computer beside the piano", address: "192.168.1.31", known: false,
            otherVersion: true),
        FoundShow(
            tag: "4", name: "Winter Concert", computer: "Stage left", address: "192.168.1.44", known: false,
            otherVersion: false),
    ]

    private static func joinAnswer(address: String, code: String?) -> Result<JoinAnswer, EngineError> {
        switch address {
        case "several": return .success(.choose([SharedShow(workspaceId: "1", name: "Hamlet")]))
        case "other-version": return .failure(.otherVersion("0.2.0"))
        case "nobody": return .failure(.engine(code: .hostUnreachable, message: ""))
        default: return .failure(.engine(code: code == nil ? .codeNeeded : .wrongCode, message: ""))
        }
    }

    /// The application preferences, once a step focused them.
    private var prefs: PreferencesWindowController?
    /// What new meter views asked before the run (restored when it ends).
    private var shippedCovered: ((NSWindow, Bool) -> Bool)?
    /// How long a click on a level box waited before the run (restored when it ends).
    private var shippedClickWait: (() -> TimeInterval)?

    private func start() async throws {
        // The windows are never on screen: their meters count as shown, so they move in shots.
        MeterView.countsWindowsOffScreen = true
        shippedCovered = MeterView.defaultWindowIsCovered
        MeterView.defaultWindowIsCovered = { _, _ in false }
        // Device time moves faster than the clock: a click on a Fade's level box acts at once, not
        // after the double-click time.
        shippedClickWait = LevelMatrixView.clickWait
        LevelMatrixView.clickWait = { 0 }
        let isNew = scenario.show == "new"
        let showPath = isNew ? nil : try showToOpen()
        let engine = try await TestEngine.start(displays: scenario.displays, settings: scenario.settings)
        self.engine = engine
        if scenario.displays != nil {
            // A new workspace gets a stage on the main display: wait until the stage host has listed them.
            guard
                await eventually({
                    guard case .success(let ok) = await engine.request(.listDisplays),
                        case .displays(let list, _)? = ok.data
                    else { return false }
                    return !list.isEmpty
                })
            else { throw Failure("the stage host listed no displays") }
        }
        let doc: ModelID
        do {
            if isNew {
                guard case .success(let ok) = await engine.app.send({ .request(id: $0, .new) }),
                    case .opened(let made)? = ok.data
                else { throw Failure("the engine refused a new workspace") }
                doc = made
            } else if let showPath {
                doc = try await engine.open(path: try copyOfShow(showPath, in: engine.folder))
            } else {
                let media = scenario.media
                doc = try await engine.open(scenario.show) { copy in
                    for m in media {
                        try writeTestMedia(copy.appendingPathComponent(m.path), seconds: m.seconds, sound: m.sound)
                    }
                }
            }
        } catch {
            throw Failure("the engine did not open the show \(scenario.show): \(error)")
        }
        rig = Rig(engine: engine, workspace: doc)
        guard await rig.connect() else { throw Failure("the workspace connection did not come up") }
        guard await eventually({ self.rig.store.model != nil }) else { throw Failure("the workspace never loaded") }
        wc = WorkspaceWindowController(store: rig.store)
        // The sheet is never put on screen, and copies stay off the user's pasteboard and settings.
        wc.presentSheet = { _ in }
        wc.settingsWindow.presentsEditors = false
        // A question's buttons are on in the next shot, not some time after it.
        for strip in [wc.askStrip, wc.settingsWindow.collaborationPane.askStrip] {
            strip.scheduleSettled = { _, work in work() }
        }
        wc.inspector.effectWindows.presents = false
        let board = NSPasteboard.withUniqueName()
        wc.cuePasteboard = board
        wc.pasteDefaults = UserDefaults(suiteName: "openlab-scenario-\(UUID().uuidString)") ?? .standard
        wireApp()
        window.appearance = NSAppearance(named: scenario.dark ? .darkAqua : .aqua)
        window.setContentSize(scenario.size)
        // The window is never ordered on screen: the run takes no focus.
        window.makeFirstResponder(wc.cueList.outlineView)
        guard await eventually({ self.wc.cueList.listID != nil }) else { throw Failure("the cue list never showed") }
        // The footer's device alarm follows the engine's status report (one a second of device
        // time), which does not come with the snapshot: device time moves on, with nothing playing, until one comes.
        var waited = 0.0
        while rig.store.status == nil {
            guard waited < 3 else { throw Failure("the engine sent no status in 3 s of device time") }
            try await rig.advance(0.1)
            waited += 0.1
        }
        await settle()
        note("opened \(scenario.show) in a \(Int(scenario.size.width))x\(Int(scenario.size.height)) window")
    }

    /// A copy of the show file at `path` in a folder of its own under `folder`, with the files beside it
    /// that it names (in the same places): the engine writes backups beside a show it opens. A file
    /// that is missing stays missing.
    private func copyOfShow(_ path: String, in folder: URL) throws -> String {
        let show = URL(fileURLWithPath: path)
        let (from, to) = (
            show.deletingLastPathComponent(),
            folder.appendingPathComponent("shows-\(UUID().uuidString)", isDirectory: true)
        )
        let data = try Data(contentsOf: show)
        let files = FileManager.default
        try files.createDirectory(at: to, withIntermediateDirectories: true)
        let copy = to.appendingPathComponent(show.lastPathComponent)
        try data.write(to: copy)
        for name in Self.strings(in: try? JSONSerialization.jsonObject(with: data))
        where !name.isEmpty && !name.hasPrefix("/") && !name.split(separator: "/").contains("..") {
            let file = from.appendingPathComponent(name)
            var isFolder: ObjCBool = false
            guard files.fileExists(atPath: file.path, isDirectory: &isFolder), !isFolder.boolValue else { continue }
            let place = to.appendingPathComponent(name)
            guard !files.fileExists(atPath: place.path) else { continue }
            try files.createDirectory(at: place.deletingLastPathComponent(), withIntermediateDirectories: true)
            try files.copyItem(at: file, to: place)
        }
        return copy.path
    }

    /// Every text value in a parsed JSON value, once each.
    private static func strings(in value: Any?) -> Set<String> {
        switch value {
        case let text as String: return [text]
        case let list as [Any]: return list.reduce(into: []) { $0.formUnion(strings(in: $1)) }
        case let map as [String: Any]: return map.values.reduce(into: []) { $0.formUnion(strings(in: $1)) }
        default: return []
        }
    }

    /// The show's path, or nil for a test show; fails for a show that is not there.
    private func showToOpen() throws -> String? {
        let shows = TestEngine.testShows
        if Self.isTestShow(scenario.show) {
            let names =
                (try? FileManager.default.contentsOfDirectory(atPath: shows?.path ?? "")).map {
                    $0.filter { !$0.hasPrefix(".") }.sorted()
                } ?? []
            guard names.contains(scenario.show) else {
                throw Failure(
                    "show \"\(scenario.show)\" not found: test shows are \(names.joined(separator: ", ")); "
                        + "or give a path to a .openlab file")
            }
            return nil
        }
        guard FileManager.default.fileExists(atPath: scenario.show) else {
            throw Failure("show not found: no file at \(scenario.show)")
        }
        return scenario.show
    }

    /// Tools > Turn Desktops Black and Put Desktop Pictures Back, and what happens to the desktops between them.
    private func useDesktops(_ name: String) async throws {
        note("tool \(name) (the stand-in's desktops)")
        switch name {
        case "black_out_desktops", "restore_desktops":
            let black = name == "black_out_desktops"
            let action =
                black
                ? #selector(AppDelegate.blackOutDesktops(_:)) : #selector(AppDelegate.restoreDesktops(_:))
            guard await app.chooseDesktops(action) else { throw Failure("the item is off") }
        case "desktop_by_hand_and_one_lost":
            desktops.gone = Set([DesktopStandIn.two[1].picture?.path].compactMap { $0 })
            desktops.connected[0] = DesktopStandIn.display("D1", "Main", "/Pictures/chosen.png")
        case "desktop_other_space":
            desktops.go(toSpace: 2, BlackBackstopTests.secondSpace)
        default:
            // Space 1 again, with a display there that is black and has no note.
            desktops.go(toSpace: 1)
            desktops.connected.append(
                DesktopDisplay(id: "D3", name: "Side", picture: desktops.connected[0].picture))
        }
    }

    /// The app's own key handling and transport, for this window only: the controller the app makes
    /// for each workspace window, wired as `AppController` wires it, with no session of its own (Esc's
    /// panic goes to the engine here, as the app's session sends it).
    private func wireApp() {
        let store = rig.store
        let session = EngineSession(transport: WebSocketTransport(), infoProvider: { .failure(.missing) })
        let app = AppController(session: session, scheduler: ManualScheduler())
        app.launching = true  // never the launcher
        app.controllers[ObjectIdentifier(store)] = wc
        // The real app titles the window with the workspace's shown name as the engine lists it.
        if let model = store.model {
            wc.workspaceName = WorkspaceInfo.shownName(stored: model.name, path: store.document?.path)
        }
        app.keyWindow = { [unowned self] in self.window }
        app.isTextEditing = { [unowned self] in (self.window.firstResponder as? NSText)?.isEditable == true }
        app.isRecordingKey = { [unowned self] in self.window.firstResponder is HotkeyRecorder }
        app.beep = { [unowned self] in self.note("  the app beeped") }
        if let folder = engine?.folder {
            app.desktop = desktops.blackout(in: folder, defaults: nil)
        }
        self.app = app
        wc.onGo = { app.go(store) }
        wc.onPauseAll = { app.run(.pauseAll, on: store) }
        wc.onResumeAll = { app.run(.resumeAll, on: store) }
        wc.onPanic = { [unowned self] in Task { await self.panic() } }
        wc.onResetAll = { app.run(.resetAll, on: store) }
        wc.onCommand = { [unowned self] command, cues in
            app.perform(command, on: self.wc, cues: cues)
        }
        wc.onCueAction = { action in app.run(action, on: store) }
        wc.inspector.onSend = { action, text in app.run(action, on: store, after: text) }
        wc.onShowTimecodeStatus = { [unowned self] in self.note("  the Timecode Status window was asked for") }
    }

    private func panic() async {
        guard let engine else { return }
        // As the app's Esc does: ticked Guides go off with the panic.
        let hide = AppController.hideGuides(on: rig.store)
        if case .failure(let e) = await engine.app.send({ .panic(id: $0) }) { note("  panic failed: \(e)") }
        guard let hide else { return }
        await hide.value
        // The reply can overtake the video-outputs push that drops the ticks: wait for it, bounded.
        _ = await eventually { self.rig.store.videoOutputs.routes.allSatisfy { !$0.guides } }
        let left = rig.store.videoOutputs.routes.filter(\.guides).count
        note("  Esc took the guides off (\(left) still showing)")
    }

    /// Lets what a step started reach the engine and come back, then lays the window out.
    private func catchUp() async {
        await settle()
        // The Video pages' and their editors' edits run as tasks of their own.
        if let sc = wc.existingSettingsWindow {
            await sc.videoPane.pending?.value
            await sc.videoRoutingPane.pending?.value
            await sc.stageEditor?.editing?.value
            await sc.routeEditor?.saving?.value
        }
        await rig.sync()
        await settle()
        if let sc = wc.existingSettingsWindow {
            await sc.videoPane.refresh()
            sc.stageEditor?.render()
        }
        window.contentView?.layoutSubtreeIfNeeded()
    }

    /// What a shot draws over the window: a pop-up's open menu, a hovered control's tooltip. Any
    /// step that is not a shot or a wait ends them, as a click or a key does.
    private var openMenu: NSPopUpButton?
    /// The item of the open menu whose sub-menu is drawn beside it, and that menu.
    private var openSubmenu: (title: String, menu: NSMenu)?
    /// A context menu's open levels (each a menu's items, with the row of the one opened in the next) and
    /// where the first was clicked; a confirmation alert shown as a sheet.
    private var contextLevels: [[NSMenuItem]] = []
    private var contextAnchor = NSPoint.zero
    private var alertWindow: NSWindow?
    private var tip: (text: String, at: NSPoint)?
    private var menuBar: AppDelegate?

    private func perform(_ step: Step) async throws {
        switch step {
        case .shot, .advance, .inside, .openMenu, .hover, .activeRow: break
        default: (openMenu, openSubmenu, tip) = (nil, nil, nil)
        }
        switch step {
        case .shot, .advance, .inside, .contextMenu, .menuBar, .deleteList, .confirm: break
        default: (contextLevels, alertWindow) = ([], nil)
        }
        switch step {
        case .select(let what):
            let nodes = try what.map(cue)
            wc.cueList.selectAsUser(nodes.map(\.id))
            for node in nodes { note("select \(what): cue \(node.cue.number ?? "-") \"\(node.cue.displayName)\"") }
        case .cuePrompt(let move):
            wc.cuePrompt?.onDone = nil
            wc.promptCue(movePlayhead: move)
            guard let prompt = wc.cuePrompt else { throw Failure("the prompt did not open") }
            prompt.window.appearance = wc.window?.appearance
            focused = prompt.window
            note("cue_prompt \(move ? "move" : "select"): buttons \(prompt.window.contentView.map(buttonTitles) ?? [])")
        case .pasteProperties(let from, let tick):
            let node = try cue(from)
            if let open = wc.pasteSheet {
                open.cancel()
                note("  the open sheet was cancelled first")
            }
            guard await wc.editor.copySelection(of: [node.id]) else { throw Failure("cue \(from) was not copied") }
            wc.promptPasteProperties(onto: wc.cueList.selectedIDs())
            guard let sheet = wc.pasteSheet else { throw Failure("the sheet did not open") }
            for name in tick {
                guard let p = PasteProperty(rawValue: name), let box = sheet.propertyChecks[p] else {
                    throw Failure("\(name) is not listed for these cues")
                }
                if box.state != .on { box.performClick(nil) }
            }
            note("paste_properties from \(from): \(sheet.categoryChecks.count) categories, ticked \(tick)")
        case .click(let id, let at, let mods, let clicks):
            let view = try control(id)
            let p = try windowPoint(at, in: view)
            var events: [NSEvent] = []
            for n in 1...clicks {
                events.append(try mouse(.leftMouseDown, at: p, mods, clicks: n))
                events.append(try mouse(.leftMouseUp, at: p, mods, clicks: n))
            }
            let hit: String
            if let prompt = view.window as? CuePromptWindow {
                // The prompt is never put on screen, so AppKit's own press tracking would not run its
                // buttons: the click presses the button as a click on screen would.
                guard let button = view as? NSButton else { throw Failure("\"\(id)\" in the prompt is not a button") }
                button.performClick(nil)
                guard wc.cuePrompt?.window !== prompt else {
                    throw Failure("\"\(id)\" did not act: the prompt is still up")
                }
                await settle()
                hit = "the prompt answered and closed; selected \(promptSelection())"
            } else {
                hit = try press(events, on: view)
            }
            await settle()
            note("\(clicks == 2 ? "double_click" : "click") \(id) at \(Self.text(p)): \(hit)")
        case .drag(let id, _, let to, let mods, .row(let what)?, let onto?, let held):
            try await dragRow(id, what, onto: onto, at: to, copying: mods.contains(.option), held: held)
        case .drag(let id, let from, let to, let mods, let part, _, _):
            let (view, rect) = try aim(id, part)
            let column = columnOf(id, part)
            let widthBefore = column?.width
            let a = try windowPoint(from, in: view, rect: rect)
            let b = try windowPoint(to, in: view, rect: rect)
            var events = [try mouse(.leftMouseDown, at: a, mods, clicks: 1)]
            for k in 1...8 {
                let f = CGFloat(k) / 8
                let p = NSPoint(x: a.x + (b.x - a.x) * f, y: a.y + (b.y - a.y) * f)
                events.append(try mouse(.leftMouseDragged, at: p, mods, clicks: 1))
            }
            events.append(try mouse(.leftMouseUp, at: b, mods, clicks: 1))
            let hit = try press(events, on: view)
            let widthNote = widthBefore.flatMap { w in column.map { ", width \(Int(w)) -> \(Int($0.width))" } } ?? ""
            note("drag \(id)\(Self.partText(part)) \(Self.text(a)) -> \(Self.text(b)): \(hit)\(widthNote)")
        case .hover(let id, let at, let part):
            let (view, rect) = try aim(id, part)
            let p = try windowPoint(at, in: view, rect: rect)
            let target = try hitView(at: p, inside: view)
            guard let text = tooltip(of: target, at: p) else {
                throw Failure("no tooltip at \(Self.text(p)) (\(target.className))")
            }
            tip = (text, p)
            note(
                "hover \(id)\(Self.partText(part)) at \(Self.text(p)): tooltip \"\(text)\" "
                    + "(the bubble in shots is drawn by the runner, not AppKit)")
        case .openMenu(let id, let submenu):
            await catchUp()
            guard let popup = try control(id) as? NSPopUpButton else {
                throw Failure("\"\(id)\" is not a pop-up button")
            }
            // A pull-down's first item is the button's own title, not a choice.
            let items = Self.shownItems(of: popup)
            guard !items.isEmpty else { throw Failure("\"\(id)\" has no items to show") }
            openMenu = popup
            openSubmenu = nil
            note("open_menu \(id): \(items.map(Self.menuLine).joined(separator: " | "))")
            if let submenu {
                guard let opened = items.first(where: { $0.title == submenu })?.submenu else {
                    throw Failure("\"\(id)\" has no item \"\(submenu)\" with a sub-menu")
                }
                openSubmenu = (submenu, opened)
                note("  \(submenu): \(opened.items.map(Self.menuLine).joined(separator: " | "))")
            }
        case .menuCommand(let name):
            await catchUp()
            guard let edit = Self.menuCommands[name] else { throw Failure("unknown command \(name)") }
            let item = NSMenuItem(title: name, action: edit.selector, keyEquivalent: "")
            let bar = menuBar ?? AppDelegate()
            bar.appController = app
            menuBar = bar
            if window.firstResponder is NSText {
                throw Failure("text is being edited: the menu's action would go to the text, not the cues")
            }
            guard bar.validateMenuItem(item) else { throw Failure("Edit > \(name) is off (greyed out) now") }
            // As a menu item with no target is sent: each responder from the first one up, then the
            // app's menu actions.
            var chain: [NSResponder] = []
            var next = window.firstResponder
            while let r = next {
                chain.append(r)
                next = r.nextResponder
            }
            let handler: NSObject = chain.first { $0.responds(to: edit.selector) } ?? bar
            _ = handler.perform(edit.selector, with: item)
            note("menu_command \(name): \(Swift.type(of: handler))")
        case .tool(let name):
            await catchUp()
            if name == "find" {
                wc.openFind()
                note("tool find")
            } else if name == "always_audition" {
                _ = await wc.store.setAlwaysAudition(!wc.store.alwaysAudition).value
                note("tool always_audition: \(wc.store.alwaysAudition ? "on" : "off")")
            } else if Self.desktopTools.contains(name) {
                try await useDesktops(name)
            } else {
                wc.toggleLoadToTime()
                note("tool load_to_time")
            }
        case .contextMenu(let onRow, let name, let path):
            await catchUp()
            let menu = NSMenu()
            var anchor: NSPoint
            if onRow, name.hasPrefix("tile ") {
                let parts = name.dropFirst(5).split(separator: ",").compactMap {
                    Int($0.trimmingCharacters(in: .whitespaces))
                }
                guard parts.count == 2,
                    let tile = wc.cueList.cartGrid.tile(at: CartPosition(row: parts[0], column: parts[1])),
                    let built = wc.cueList.cartMenu(CartPosition(row: parts[0], column: parts[1]))
                else { throw Failure("no tile \(name.dropFirst(5)) with a menu in the shown cart") }
                for item in built.items {
                    built.removeItem(item)
                    menu.addItem(item)
                }
                anchor = tile.convert(NSPoint(x: tile.bounds.midX, y: tile.bounds.midY), to: nil)
            } else if onRow {
                let node = try cue(name)
                let row = wc.cueList.outlineView.row(forItem: node)
                guard row >= 0 else { throw Failure("cue \"\(name)\" has no row (a closed group?)") }
                wc.cueList.prepareRowMenu(menu, row: row)
                let rect = wc.cueList.outlineView.rect(ofRow: row)
                anchor = wc.cueList.outlineView.convert(NSPoint(x: rect.midX, y: rect.midY), to: nil)
            } else {
                let sidebar = wc.sidebar
                guard
                    let row = sidebar.listRows.firstIndex(where: {
                        if case .list(let i) = $0 {
                            return sidebar.lists.indices.contains(i) && sidebar.lists[i].name == name
                        }
                        return false
                    })
                else { throw Failure("no list named \"\(name)\" in the sidebar") }
                sidebar.prepareListMenu(menu, row: row)
                let rect = sidebar.listTable.rect(ofRow: row)
                anchor = sidebar.listTable.convert(NSPoint(x: rect.minX + 30, y: rect.midY), to: nil)
            }
            guard !menu.items.isEmpty else { throw Failure("\"\(name)\" has no menu") }
            var levels = [menu.items]
            note(
                "\(onRow ? "row_menu" : "list_menu") \(name): \(menu.items.map(Self.menuLine).joined(separator: " | "))"
            )
            var current = menu
            for title in path {
                guard let item = current.items.first(where: { $0.title == title }), let sub = item.submenu else {
                    throw Failure("no submenu \"\(title)\" in the menu")
                }
                levels.append(sub.items)
                note("  \(title): \(sub.items.map(Self.menuLine).joined(separator: " | "))")
                current = sub
            }
            (contextLevels, contextAnchor, alertWindow) = (levels, anchor, nil)
        case .menuBar(let title, let path):
            await catchUp()
            let bar = menuBar ?? AppDelegate()
            bar.appController = app
            menuBar = bar
            guard let menu = MainMenu.make().bar.items.compactMap(\.submenu).first(where: { $0.title == title }) else {
                throw Failure("the menu bar has no \"\(title)\"")
            }
            func shown(_ menu: NSMenu) -> [NSMenuItem] {
                menu.autoenablesItems = false
                for item in menu.items where item.action != nil && item.submenu == nil {
                    item.isEnabled = bar.validateMenuItem(item)
                }
                return menu.items.filter { !$0.isHidden }
            }
            var levels = [shown(menu)]
            note("menu_bar \(title): \(levels[0].map(Self.menuLine).joined(separator: " | "))")
            for name in path {
                guard let sub = levels[levels.count - 1].first(where: { $0.title == name })?.submenu else {
                    throw Failure("no submenu \"\(name)\" in the menu")
                }
                levels.append(shown(sub))
                note("  \(name): \(levels[levels.count - 1].map(Self.menuLine).joined(separator: " | "))")
            }
            let top = window.contentView?.frame ?? .zero
            (contextLevels, contextAnchor, alertWindow) = (levels, NSPoint(x: top.minX + 40, y: top.maxY - 4), nil)
        case .confirm(let name, let template):
            contextLevels = []
            let alert: NSAlert
            switch name {
            case "delete_template": alert = TemplateCenter.deleteQuestion(template) { _ in }.alert
            case "replace_template": alert = TemplateCenter.replaceQuestion(template)
            case "close_show_mode": alert = AppKitAlerts.alert(.closeShowMode(workspace: wc.workspaceName))
            case "final_delete": alert = AppKitAlerts.alert(.finalDelete(cues: 2))
            case "forget_host": alert = ConnectWindowController.forgetAlert("Booth", open: 1)
            default: alert = AppKitAlerts.alert(.quitShowMode)
            }
            alert.layout()
            alertWindow = alert.window
            note("confirm \(name): \"\(alert.messageText)\" [\(alert.buttons.map(\.title).joined(separator: ", "))]")
        case .deleteList(let name, let answer):
            contextLevels = []
            await catchUp()
            let sidebar = wc.sidebar
            guard let list = sidebar.lists.first(where: { $0.name == name }) else {
                throw Failure("no list named \"\(name)\" in the sidebar")
            }
            switch answer {
            case "show":
                let alert = SidebarViewController.deleteAlert(
                    name: list.name, cues: SidebarViewController.cueCount(list))
                alert.layout()
                alertWindow = alert.window
                note(
                    "delete_list \(name): \"\(alert.messageText)\" / \"\(alert.informativeText)\" [\(alert.buttons.map(\.title).joined(separator: ", "))]"
                )
            default:
                alertWindow = nil
                let kept = sidebar.presentAlert
                sidebar.presentAlert = { alert in
                    let title = loc(answer == "delete" ? "sidebar.list.delete.ok" : "edit.cancel")
                    return alert.buttons.first?.title == title ? .alertFirstButtonReturn : .alertSecondButtonReturn
                }
                await sidebar.confirmAndDelete(list: list.id)
                sidebar.presentAlert = kept
                note("delete_list \(name): \(answer)")
            }
        case .removeStage(let name, let answer):
            contextLevels = []
            await catchUp()
            guard let sc = wc.existingSettingsWindow else { throw Failure("the settings window is not open") }
            let pane = sc.videoPane
            guard let at = pane.shown?.firstIndex(where: { $0.name == name }), let row = pane.shown?[at] else {
                throw Failure("no stage named \"\(name)\" on the Video Outputs page")
            }
            let users = VideoSettingsPane.labels(
                of: VideoSettingsPane.cues(onStage: row.id, in: rig.store.model), in: rig.store.model)
            if answer == "show" && users.isEmpty {
                // The app asks nothing for a stage no cue is on.
                alertWindow = nil
                note("remove_stage \(name): no confirmation (no cue is on it)")
            } else {
                // The app's own button and question: a stage in use by a playing cue is refused, unasked.
                guard at < pane.removeButtons.count else { throw Failure("the stage's remove button is not there") }
                alertWindow = nil
                var asked: NSAlert?
                let kept = pane.presentAlert
                pane.presentAlert = { alert in
                    asked = alert
                    return answer == "delete" ? .alertSecondButtonReturn : .alertFirstButtonReturn
                }
                pane.removeButtons[at].performClick(nil)
                await pane.pending?.value
                pane.presentAlert = kept
                guard let alert = asked else {
                    note("remove_stage \(name): not asked: \"\(pane.messageLabel.stringValue)\"")
                    break
                }
                if answer == "show" {
                    alert.layout()
                    alertWindow = alert.window
                }
                note(
                    "remove_stage \(name): \"\(alert.messageText)\" / \"\(alert.informativeText)\" [\(alert.buttons.map(\.title).joined(separator: ", "))] \(answer) (\(users.count) cue(s) on it)"
                )
            }
        case .list(let name):
            let sidebar = wc.sidebar
            guard
                let row = sidebar.listRows.firstIndex(where: {
                    if case .list(let i) = $0 {
                        return sidebar.lists.indices.contains(i) && sidebar.lists[i].name == name
                    }
                    return false
                }), case .list(let i) = sidebar.listRows[row]
            else { throw Failure("no list named \"\(name)\" in the sidebar") }
            sidebar.listTable.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
            sidebar.onChooseList?(sidebar.lists[i].id)
            note("list \(name)")
        case .type(let id, let text, let enter):
            let inPrompt = wc.cuePrompt != nil && id == AX.cuePromptField
            try type(text, into: try control(id), enter: enter)
            if enter, inPrompt {
                await settle()
                note("  Return answered the prompt; selected \(promptSelection())")
            }
            note("type \"\(text)\" into \(id)\(enter ? " + return" : "")")
        case .key(let name, let mods):
            try key(name, mods)
            note("key \(Self.modifierText(mods))\(name)")
        case .scroll(let id, let dx, let dy, let precise, let mods, let at):
            let view = try control(id)
            let e = GestureEvent()
            e.delta = (dx, dy)
            e.precise = precise
            e.flags = mods
            // A scroll view's own `scrollWheel` runs an event-tracking loop that lets queued main-actor
            // work run inside this async step, which aborts the process (out-of-order task
            // deallocation). Its clip view is moved instead, by the wheel's distance as it would be.
            // A view that does not handle the wheel itself (a scroll view's document, such as the patch
            // editor's matrix) passes it to its scroll view: that one is moved the same way. So does a
            // table, the cue list: its handler is AppKit's, which only hands the wheel to its scroll view.
            let wheel = #selector(NSResponder.scrollWheel(with:))
            var handler: AnyClass = Swift.type(of: view)
            while let up = class_getSuperclass(handler),
                class_getMethodImplementation(up, wheel) == class_getMethodImplementation(handler, wheel)
            {
                handler = up
            }
            let ownWheel = Bundle(for: handler) != Bundle(for: NSView.self)
            if let scroll = (view as? NSScrollView) ?? (ownWheel ? nil : view.enclosingScrollView) {
                let clip = scroll.contentView
                let factor: CGFloat = precise ? 1 : 10
                var origin = clip.bounds.origin
                origin.y -= dy * factor * (clip.isFlipped ? 1 : -1)
                origin.x -= dx * factor
                origin = clip.constrainBoundsRect(NSRect(origin: origin, size: clip.bounds.size)).origin
                // Through the scroll view, as the wheel goes: it moves a table's header with the rows.
                // Moving the clip view alone left the header where it was.
                scroll.scroll(clip, to: origin)
                scroll.reflectScrolledClipView(clip)
                if let header = (scroll.documentView as? NSTableView)?.headerView,
                    let held = header.superview as? NSClipView, abs(held.bounds.minX - clip.bounds.minX) > 0.5
                {
                    throw Failure(
                        "the table's header stayed at x \(held.bounds.minX), its rows went to x \(clip.bounds.minX)")
                }
                note("scrolled \(id) to y \(Int(origin.y.rounded()))")
                if dx != 0 { note("  sideways to x \(Int(origin.x.rounded())), its header with it") }
                break
            }
            e.point = try windowPoint(at, in: view)
            let target = try hitView(at: e.point, inside: view)
            target.scrollWheel(with: e)
            note(
                "scroll \(id) dx \(dx) dy \(dy)\(precise ? "" : " (wheel)") \(Self.modifierText(mods)): \(target.className)"
            )
        case .magnify(let id, let by, let at):
            let view = try control(id)
            let e = GestureEvent()
            e.point = try windowPoint(at, in: view)
            e.mag = by
            let target = try hitView(at: e.point, inside: view)
            target.magnify(with: e)
            note("magnify \(id) by \(by): \(target.className)")
        case .sidebarWidth(let width):
            wc.sidebarWidthConstraint?.constant = width
            window.layoutIfNeeded()
            note("sidebar_width \(width): the sidebar is \(wc.sidebar.view.frame.width)")
        case .activeRow(let what, let mouse, let at):
            try activeRow(try cue(what), mouse, at)
        case .advance(let seconds):
            // In tenths, as a show plays: the app sees each progress report on the way.
            var left = seconds
            while left > 1e-9 {
                let step = min(0.1, left)
                try await rig.advance(step)
                // The meters' display tick, at the pace device time moves.
                rig.store.meters.tick(step)
                left -= step
            }
            note("advance \(seconds) s")
        case .device(let change, let output):
            guard let engine else { throw Failure("no engine") }
            let id = TestEngine.deviceIDs[output - 1]
            let request: Request
            switch change {
            case .lose: request = .loseDevice(device: id)
            case .restore: request = .restoreDevice(device: id)
            case .makeDefault: request = .setDefaultDevice(device: id)
            }
            guard case .success = await engine.request(request) else {
                throw Failure("the engine refused \(change.rawValue) for output \(output)")
            }
            try await rig.advance(0)
            note("device \(change.rawValue): \(TestEngine.deviceNames[output - 1])")
        case .midi(let what, let name, let output, let bytes):
            guard let engine else { throw Failure("no engine") }
            let request: Request
            switch what {
            case "plug": request = .midiPlug(name: name, output: output)
            case "unplug": request = .midiUnplug(name: name)
            default: request = .midiPlay(device: name, bytes: bytes)
            }
            guard case .success = await engine.request(request) else {
                throw Failure("the engine refused midi \(what) \(name)")
            }
            // The device list reaches the app as a push; MIDI input runs off the control thread's tick.
            try await rig.advance(0.1)
            note("midi \(what): \(name)")
        case .mtc(let device, let from, let seconds, let rate, let full):
            guard let engine else { throw Failure("no engine") }
            guard try await engine.playMtc(from: from, rate: rate, seconds: seconds, device: device, full: full) else {
                throw Failure("the engine refused MTC from \(device) (is it plugged in as an input?)")
            }
            try await rig.advance(0)
            note("mtc from \(device): \(from) for \(seconds) s")
        case .input(let what, let name, let channels, let access):
            guard let engine else { throw Failure("no engine") }
            let request: Request
            switch what {
            case "plug": request = .inputPlug(name: name, channels: channels)
            case "unplug": request = .inputUnplug(name: name)
            default: request = .inputAccess(access)
            }
            guard case .success = await engine.request(request) else {
                throw Failure("the engine refused input \(what) \(name)")
            }
            // The inputs are surveyed on the control thread's tick, once a device poll has gone by.
            try await rig.advance(1.5)
            await wc.store.refreshInputDevices()
            note("input \(what): \(what == "access" ? access.rawValue : name)")
        case .resize(let size):
            // Held at the window's least size, as a drag of its corner is: a shot of a size the operator cannot
            // reach shows faults no one meets.
            let least = window.contentMinSize
            let held = NSSize(width: max(size.width, least.width), height: max(size.height, least.height))
            window.setContentSize(held)
            note(
                "resize \(Int(held.width))x\(Int(held.height))"
                    + (held == size ? "" : " (asked \(Int(size.width))x\(Int(size.height)); the window's least)"))
        case .focus(let which, let look):
            if which == "launcher", let look {
                // The launcher, drawn off screen with recents of its own.
                let launcher = LauncherWindowController()
                let w = try XCTUnwrap(launcher.window)
                w.appearance = wc.window?.appearance
                let urls = look.recents.map { name -> URL in
                    // "Name@/some/folder": a show in that folder.
                    if let at = name.firstIndex(of: "@") {
                        return URL(fileURLWithPath: String(name[name.index(after: at)...]))
                            .appendingPathComponent("\(name[..<at]).openlab")
                    }
                    return URL(fileURLWithPath: "/Shows/Season/\(name).openlab")
                }
                launcher.reload(recents: urls, unreachable: Set(urls.filter { $0.path.hasPrefix("/Volumes/") }))
                switch look.state {
                case "starting": launcher.apply(state: .starting)
                case "failed":
                    launcher.apply(
                        state: .failed(EngineSupervisor.spawnFailedText(ENOENT)))
                default: break
                }
                if look.notice, let gone = urls.first(where: { $0.path.hasPrefix("/Volumes/") }) {
                    launcher.showUnreachable(gone)
                }
                launcher.reload(templates: Self.listing(look))
                if look.tab == "templates" { launcher.show(tab: 1) }
                if let size = look.size { w.setContentSize(size) }
                launcher.window?.contentView?.layoutSubtreeIfNeeded()
                launcherWindow = launcher
                focused = w
            } else if Self.templateFocus.contains(which), let look {
                // A template window drawn off screen with a listing of the scenario's own.
                let w: NSWindow
                if which == "template-rename" {
                    let box = TemplateRenameController(name: look.templates.first ?? "Name")
                    templateWindow = box
                    w = try XCTUnwrap(box.window)
                } else {
                    let mode: TemplateWindowController.Mode =
                        which == "template-new" ? .new : which == "template-manage" ? .manage : .save
                    let controller = TemplateWindowController(mode: mode)
                    templateWindow = controller
                    w = try XCTUnwrap(controller.window)
                    if let size = look.size {
                        w.setContentSize(size)
                    }
                    controller.show(Self.listing(look), available: true, busy: false)
                }
                w.appearance = wc.window?.appearance
                w.contentView?.layoutSubtreeIfNeeded()
                focused = w
            } else if which == "preferences" {
                // The application preferences on this run's engine, their launch choice kept
                // apart from the user's.
                let defaults = UserDefaults(suiteName: "openlab-scenario-prefs-\(UUID().uuidString)")
                let p =
                    prefs
                    ?? PreferencesWindowController(
                        preferences: LaunchPreferences(defaults: defaults),
                        audio: AudioPreferencesModel(client: engine!.app))
                prefs = p
                let w = try XCTUnwrap(p.window)
                w.appearance = wc.window?.appearance
                p.reload()
                await p.refreshing?.value
                focused = w
            } else if which == "settings" {
                let sc = wc.settingsWindow
                let w = try XCTUnwrap(sc.window)
                w.title = String(format: loc("settings.title.workspace"), wc.workspaceName)
                w.appearance = wc.window?.appearance
                await sc.model.refresh()
                sc.render()
                sc.show(templates: TemplateListing(known: true))
                focused = w
            } else if which == "list-window" {
                // The list the workspace window shows, in a window of its own, drawn off screen.
                guard let id = wc.cueList.listID, let opened = wc.openListWindow(id, present: false),
                    let w = opened.window
                else { throw Failure("the workspace has no list to open in a window") }
                w.appearance = wc.window?.appearance
                focused = w
            } else if which == "inspector-window" {
                // The main inspector popped out into its own window, drawn off screen.
                if wc.inspectorWindow == nil { wc.popOutInspector(present: false) }
                guard let w = wc.inspectorWindow?.window else { throw Failure("the inspector could not be popped out") }
                w.appearance = wc.window?.appearance
                w.contentView?.layoutSubtreeIfNeeded()
                focused = w
            } else if which == "effect-window" {
                // The window of the effect opened last (by an add or a row's button), drawn off screen.
                guard let w = wc.inspector.effectWindows.open.last?.window else {
                    throw Failure("no effect window is open")
                }
                w.appearance = wc.window?.appearance
                w.contentView?.layoutSubtreeIfNeeded()
                focused = w
            } else if which == "about" {
                // The About window, drawn off screen
                let about = AboutWindowController()
                let w = try XCTUnwrap(about.window)
                w.appearance = wc.window?.appearance
                aboutWindow = about
                focused = w
            } else if which == "qlab-import" {
                // New Workspace from QLab File: its steps, drawn off screen over this run's engine.
                guard let engine, let file = scenario.qlabFile else { throw Failure("\"qlab_file\" is missing") }
                guard case .success(let ok) = await engine.app.send({ .request(id: $0, .inspectQlab(path: file)) }),
                    case .qlabReport(let report)? = ok.data
                else { throw Failure("the engine could not read \(file)") }
                var devices: [DeviceEntry] = []
                if case .success(let ok) = await engine.request(.listDevices), case .devices(let list, _)? = ok.data {
                    devices = list
                }
                var displays: [StageDisplay] = []
                if case .success(let ok) = await engine.request(.listDisplays), case .displays(let list, _)? = ok.data {
                    displays = list
                }
                let c = QlabImportController(report: report, devices: devices, displays: displays)
                c.window.appearance = wc.window?.appearance
                qlabImport = (c, report)
                focused = c.window
            } else if which == "qlab-notes" {
                // What Create Workspace asked for, opened as the app opens it; the new workspace
                // becomes the run's, and its notes sheet is drawn off screen.
                guard let engine, let (c, report) = qlabImport, let choice = c.result, let file = scenario.qlabFile
                else {
                    throw Failure("click qlab-create on the import steps first")
                }
                guard
                    case .success(let ok) = await engine.app.send({
                        .request(
                            id: $0,
                            .importQlab(
                                path: file, cues: choice.cues, otherCues: choice.otherCues,
                                audioPatches: choice.audioPatches, videoOutputs: choice.videoOutputs))
                    }), case .opened(let doc)? = ok.data
                else { throw Failure("the engine refused the import") }
                rig = Rig(engine: engine, workspace: doc)
                guard await rig.connect() else { throw Failure("the new workspace's connection did not come up") }
                guard await eventually({ self.rig.store.model != nil }) else {
                    throw Failure("the new workspace never loaded")
                }
                let appearance = wc.window?.appearance
                wc = WorkspaceWindowController(store: rig.store)
                wc.presentSheet = { _ in }
                wc.settingsWindow.presentsEditors = false
                wc.inspector.effectWindows.presents = false
                wireApp()
                wc.window?.appearance = appearance
                wc.window?.setContentSize(scenario.size)
                guard await eventually({ self.wc.cueList.listID != nil }) else {
                    throw Failure("the cue list never showed")
                }
                await settle()
                let notes = QlabNotesController(
                    info: QlabNotesInfo(
                        fileName: URL(fileURLWithPath: file).lastPathComponent, report: report,
                        converted: choice.converted, placeholders: choice.placeholders, deleted: choice.deleted))
                notes.window.appearance = appearance
                qlabNotes = notes
                focused = notes.window
            } else if which == "connect" {
                // Connect to Show, drawn off screen, with answers of its own: by the address typed, a computer that
                // asks for a code, shares several shows, has another version or does not answer.
                let connect =
                    connectWindow
                    ?? ConnectWindowController(
                        join: { address, code, _, _ in Self.joinAnswer(address: address, code: code) },
                        findShows: { [unowned self] _ in .success(findAnswer) },
                        listHosts: { [hosts = Self.hosts] in .success(hosts) }, forgetHost: { _ in .success(()) })
                connectWindow = connect
                let w = try XCTUnwrap(connect.window)
                w.appearance = wc.window?.appearance
                await connect.readHosts()
                await connect.lookOnce()
                focused = w
            } else if which == "remote-ended" {
                // The alert saying why another computer's show closed here, drawn off screen.
                app.presentEnded = { _ in }
                app.remoteShowEnded("0", show: wc.workspaceName, host: "Booth", reason: .showClosed)
                guard let w = app.endedAlert?.window else { throw Failure("no alert was raised") }
                w.appearance = wc.window?.appearance
                focused = w
            } else if which == "overrides" {
                // Override Controls, drawn off screen and kept up to date as if shown. Its switches work.
                let w = app.overrides.drawOffscreen()
                w.appearance = wc.window?.appearance
                app.overrides.onNetworkInputChange = { [unowned self] input in
                    Task {
                        await self.engine?.request(
                            .setNetworkInputOverrides(
                                externalDisabled: input.externalDisabled, localDisabled: input.localDisabled))
                    }
                }
                app.overrides.onChange = { [unowned self] network, timecode, midi in
                    Task {
                        await self.engine?.request(
                            .setOutputOverrides(
                                networkDisabled: network.sendsNothing, network: network, timecodeDisabled: timecode,
                                midi: midi))
                    }
                }
                app.overrides.onTimecodeInputChange = { [unowned self] disabled in
                    Task { await self.engine?.request(.setTimecodeInputOverride(disabled: disabled)) }
                }
                overridesFollow = rig.store.$status.receive(on: DispatchQueue.main).sink { [unowned self] status in
                    guard let status else { return }
                    MainActor.assumeIsolated {
                        self.app.overrides.sync(
                            networkOutput: status.networkOutput,
                            timecodeDisabled: status.timecodeOutputDisabled, midi: status.midiOverrides,
                            timecodeInputDisabled: status.timecodeInputDisabled,
                            networkInput: NetworkInputOverrides(status))
                    }
                }
                w.setContentSize(w.contentView?.fittingSize ?? w.frame.size)
                w.contentView?.layoutSubtreeIfNeeded()
                focused = w
            } else if which == "timecode-status" {
                // The app's Timecode Status window, drawn off screen and kept up to date as if shown.
                let w = app.timecodeStatus.drawOffscreen()
                w.appearance = wc.window?.appearance
                app.watchTimecode(of: rig.store)
                app.syncTimecodeStatus()
                focused = w
            } else if which == "status" {
                // The workspace status window, drawn off screen on its Warnings page (live: it already has the rows).
                let status = wc.statusWindow
                let w = try XCTUnwrap(status.window)
                w.appearance = wc.window?.appearance
                status.tabs.selectTabViewItem(withIdentifier: StatusWindowController.Page.warnings.rawValue)
                await status.logs.refresh()
                focused = w
            } else if which == "sheet" {
                guard
                    let sheet = wc.existingMissingFiles?.choiceSheet?.window ?? wc.pasteSheet?.window
                else {
                    throw Failure("no sheet is up")
                }
                focused = sheet
            } else if which == "route-editor" {
                guard let w = wc.existingSettingsWindow?.routeEditor?.window else {
                    throw Failure("no route editor is up (click a settings-video-edit-N on Output Routing first)")
                }
                w.appearance = wc.window?.appearance
                focused = w
            } else if which == "resize-stage" {
                guard let w = wc.existingSettingsWindow?.stageEditor?.resizeDialog?.window else {
                    throw Failure("no resize dialog is up (click stage-editor-resize first)")
                }
                w.appearance = wc.window?.appearance
                focused = w
            } else if which == "stage-editor" {
                guard let editor = wc.settingsWindow.stageEditor, let w = editor.window else {
                    throw Failure("no stage editor was opened (click a settings-video-edit-N first)")
                }
                w.appearance = wc.window?.appearance
                await editor.editing?.value
                editor.render()
                focused = w
            } else if which == "patch-editor" {
                guard let editor = wc.settingsWindow.patchEditor, let w = editor.window else {
                    throw Failure("no patch editor was opened (click a settings-patch-edit-N first)")
                }
                w.appearance = wc.window?.appearance
                await editor.editing?.value
                focused = w
            } else {
                focused = nil
            }
            note("focus \(which)")
        case .tab(let id):
            let tabs =
                focused != nil && focused === wc.existingStatusWindow?.window
                ? wc.existingStatusWindow!.tabs
                : focused != nil && focused === prefs?.window
                    ? prefs!.tabs
                    : focused === wc.settingsWindow.patchEditor?.window && focused != nil
                        ? wc.settingsWindow.patchEditor!.tabs
                        : focused != nil && !(focused is PasteSheetWindow)
                            ? wc.settingsWindow.tabs : wc.inspector.tabView
            let ids = tabs.tabViewItems.compactMap { $0.identifier as? String }
            guard ids.contains(id) else {
                throw Failure("no tab \"\(id)\" for this selection; tabs: \(ids.joined(separator: ", "))")
            }
            tabs.selectTabViewItem(withIdentifier: id)
            note("tab \(id)")
        case .inside(let id, let container):
            await catchUp()
            let view = try control(id)
            let box = try control(container)
            view.window?.layoutIfNeeded()
            let frame = view.convert(view.bounds, to: box)
            // A tab view's own tabs sit above its content: inside means inside the content.
            let room = (box as? NSTabView)?.contentRect ?? box.bounds
            guard room.contains(frame) else {
                throw Failure("\"\(id)\" at \(frame) is not inside \"\(container)\" \(room)")
            }
            note("inside \(id) of \(container)")
        case .receive(let text):
            let message: ServerMessage
            do { message = try ServerMessage.decode(text) } catch { throw Failure("not a message: \(error)") }
            guard rig.store.receive(message) == .applied else { throw Failure("the store did not take the message") }
            note("receive \(text)")
        case .update(let look):
            let updates = app.updates
            updates.scheduler = ManualScheduler()
            updates.own = "0.1.0"
            app.presentUpdate = { _ in }
            switch look {
            case .notice:
                let version = AppVersion("0.2.0")
                for strip in [wc.updateStrip, launcherWindow?.updateStrip] {
                    strip?.scheduleSettled = { _, work in work() }
                }
                wc.show(update: version)
                launcherWindow?.show(update: version)
            case .looking: updates.source = ReleasesStandIn(.late)
            case .newer: updates.source = ReleasesStandIn(ReleasesStandIn.list("v0.2.0"))
            case .newest: updates.source = ReleasesStandIn(ReleasesStandIn.list("v0.1.0"))
            case .unknown: updates.source = ReleasesStandIn(.offline)
            }
            if look != .notice {
                updates.closeWindow()
                updates.ask()
                _ = await eventually { look == .looking || updates.says != .looking }
                guard let w = app.updateAlert?.window else { throw Failure("no window came up") }
                alertWindow = w
            }
            note("update \(look.rawValue)")
        case .findState(let state):
            guard let connect = connectWindow else { throw Failure("Connect to Show is not up: focus it first") }
            findAnswer = FoundShows(shows: [], state: state)
            await connect.lookOnce()
            note("find_state \(state.rawValue)")
        case .setMedia(let what, let file):
            let node = try cue(what)
            guard case .success = await rig.store.send(command: .setProperty(node.id, .media(file))) else {
                throw Failure("the engine refused the file")
            }
            // Its probe answers as device time moves.
            for _ in 0..<5 { try await rig.advance(0.1) }
            note("set_media \(what): \(file)")
        case .choose(let id, let title):
            await catchUp()
            guard let popup = try control(id) as? NSPopUpButton else {
                throw Failure("\"\(id)\" is not a pop-up button")
            }
            guard !popup.isHiddenOrHasHiddenAncestor else { throw Failure("\"\(id)\" is hidden") }
            guard let item = popup.itemArray.first(where: { $0.title == title && !$0.isHidden && $0.isEnabled }) else {
                throw Failure("\"\(id)\" has no item \"\(title)\"; it has \(popup.itemTitles.filter { !$0.isEmpty })")
            }
            popup.select(item)
            guard popup.sendAction(popup.action, to: popup.target) else {
                throw Failure("\"\(id)\" has no action to send")
            }
            note("choose \(id): \(title)")
        case .findMissingFiles(let files, let name):
            guard wc.canFindMissingFiles else { throw Failure("the menu item is off: no cue is missing its file") }
            let dir = try folder(name, holding: files)
            let tool = wc.missingFiles
            // Never on screen: its question is drawn over it in shots.
            tool.presentSheet = { _ in }
            tool.window?.appearance = wc.window?.appearance
            tool.pickFolder = { dir }
            await tool.chooseFolderAndSearch()
            focused = tool.window
            note("find_missing_files in \(name): \(tool.rows.count) row(s); \(tool.summaryLabel.stringValue)")
        case .dropFolder(let files, let name, let before):
            let (list, next) = (wc.cueList, try cue(before))
            let info = ToolbarDrag(files: [try folder(name, holding: files)])
            let parent = list.outlineView.parent(forItem: next)
            let index = list.outlineView.childIndex(forItem: next)
            let shown = list.outlineView(
                list.outlineView, validateDrop: info, proposedItem: parent, proposedChildIndex: index)
            guard shown != [], list.outlineView(list.outlineView, acceptDrop: info, item: parent, childIndex: index)
            else { throw Failure("the list refused the folder") }
            // It is read on another thread, and its files' lengths come as device time moves.
            await assertEventually("the folder is read") { self.wc.editor.dropReader.reading == 0 }
            for _ in 0..<5 { try await rig.advance(0.1) }
            await catchUp()
            note("drop_folder \(name) before \(before): order \(describe(list.roots))")
        case .shot(let name, let displays, let monitor):
            // The settings window reads devices and resolutions again on an output's change only
            // while it is visible, and the runner draws it offscreen: it reads them here, as a
            // visible window would have by now.
            var rows = ""
            if let sc = wc.existingSettingsWindow, focused != nil, focused === sc.window {
                await sc.model.refresh()
                sc.render()
                let problems = sc.patchProblemLabels.map { "\"\($0.stringValue)\"" }
                rows = " (patch rows: " + problems.joined(separator: ", ") + ")"
            }
            await catchUp()
            await wc.inspector.timeLoops.loading?.value
            await catchUp()
            shots += 1
            let url = out.appendingPathComponent(String(format: "%02d-%@.png", shots, name))
            try shot(to: url)
            written.append(url)
            let alarm = wc.footer.alarmButton.isHidden ? "none" : wc.footer.alarmButton.title
            note("shot \(url.lastPathComponent) (alarm: \(alarm))\(rows)")
            for display in displays {
                let beside = out.appendingPathComponent(String(format: "%02d-%@-display-%@.png", shots, name, display))
                try await displayShot(display, to: beside)
                written.append(beside)
                note("shot \(beside.lastPathComponent)")
            }
            if let monitor {
                let beside = out.appendingPathComponent(String(format: "%02d-%@-monitor.png", shots, name))
                try await monitorShot(monitor, to: beside)
                written.append(beside)
                note("shot \(beside.lastPathComponent)")
            }
        }
        await catchUp()
    }

    /// The row of the pressed cue, and where it stood at the press: the pointer does not move with it.
    private var heldRow: (cell: ActiveCueCell, frame: NSRect)?

    private func activeRow(_ node: CueNode, _ mouse: String, _ at: Double) throws {
        let sidebar = wc.sidebar
        let cell: ActiveCueCell
        let frame: NSRect
        if let heldRow {
            (cell, frame) = heldRow
        } else {
            sidebar.showTab(1)
            window.layoutIfNeeded()
            guard let row = sidebar.activeCues.firstIndex(of: node.id),
                let found = sidebar.activeTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? ActiveCueCell
            else { throw Failure("cue \(node.cue.displayName) has no Active Cues row") }
            found.layoutSubtreeIfNeeded()
            (cell, frame) = (found, found.convert(found.bounds, to: nil))
        }
        let point = NSPoint(x: frame.minX + frame.width * at, y: frame.midY)
        let types: [String: NSEvent.EventType] = [
            "hover": .mouseMoved, "press": .leftMouseDown, "drag": .leftMouseDragged, "release": .leftMouseUp,
        ]
        let event = try self.mouse(types[mouse] ?? .mouseMoved, at: point, [], clicks: 1)
        switch mouse {
        case "press":
            heldRow = (cell, frame)
            cell.mouseDown(with: event)
        case "drag": sidebar.activeTable.enclosingScrollView?.mouseDragged(with: event)
        case "release":
            heldRow = nil
            sidebar.activeTable.enclosingScrollView?.mouseUp(with: event)
        default: cell.mouseMoved(with: event)
        }
        note("active_row \(node.cue.displayName) \(mouse) at \(at): line \(cell.line.isHidden ? "hidden" : "shown")")
    }

    // MARK: Finding things

    private func cue(_ what: String) throws -> CueNode {
        var all: [CueNode] = []
        func walk(_ nodes: [CueNode]) {
            for n in nodes {
                all.append(n)
                walk(n.children)
            }
        }
        walk(wc.cueList.roots)
        if let n = all.first(where: { $0.cue.number == what }) ?? all.first(where: { $0.cue.displayName == what })
            ?? all.first(where: { wc.cueList.shownName($0.cue) == what })
        {
            return n
        }
        let names = all.map { "\($0.cue.number ?? "-") \"\($0.cue.displayName)\"" }
        throw Failure("no cue numbered or named \"\(what)\"; cues: \(names.joined(separator: ", "))")
    }

    /// Every view in the window with an accessibility identifier, in drawing order.
    private func identified() -> [(id: String, view: NSView)] {
        var found: [(String, NSView)] = []
        func walk(_ v: NSView) {
            let id = v.accessibilityIdentifier()
            if !id.isEmpty { found.append((id, v)) }
            v.subviews.forEach(walk)
        }
        if let content = window.contentView { walk(content) }
        return found
    }

    /// The one view shown with identifier `id`.
    private func control(_ id: String) throws -> NSView {
        let all = identified()
        let shown = all.filter { $0.id == id && !$0.view.isHiddenOrHasHiddenAncestor && $0.view.window != nil }
        guard let first = shown.first else {
            let hidden = all.contains { $0.id == id } ? " (there is one, but it is hidden)" : ""
            let ids = Set(all.filter { !$0.view.isHiddenOrHasHiddenAncestor }.map(\.id)).sorted()
            throw Failure("no control with identifier \"\(id)\"\(hidden); shown: \(ids.joined(separator: ", "))")
        }
        guard shown.count == 1 else {
            throw Failure("\(shown.count) controls have identifier \"\(id)\" (rows repeat theirs); pick one by its cue")
        }
        if let c = first.view as? NSControl, !c.isEnabled { throw Failure("\"\(id)\" is disabled") }
        return first.view
    }

    /// The window point at fraction `at` of `view`, from its top-left; it must be in the window.
    private func windowPoint(_ at: CGPoint, in view: NSView, rect: NSRect? = nil) throws -> NSPoint {
        let b = rect ?? view.bounds
        let y = view.isFlipped ? b.minY + at.y * b.height : b.maxY - at.y * b.height
        let local = NSPoint(x: b.minX + at.x * b.width, y: y)
        let p = view.convert(local, to: nil)
        guard let content = window.contentView, content.frame.contains(p) else {
            throw Failure("that point (\(Self.text(p))) is outside the window's content: resize the window")
        }
        if view.visibleRect.isEmpty { throw Failure("the control is scrolled out of view or has no size") }
        if rect != nil, !view.visibleRect.contains(local) {
            throw Failure(
                "that point (\(Self.text(p))) is outside the header or row's view or scrolled out of it: "
                    + "fractions may go past the header cell but must stay inside the table's header")
        }
        return p
    }

    /// A folder named `name` outside the show, holding a test tone at each `.wav` path and a few words at the
    /// others.
    private func folder(_ name: String, holding files: [String]) throws -> URL {
        let dir = try XCTUnwrap(engine).folder.appendingPathComponent("scenario-\(UUID().uuidString)")
            .appendingPathComponent(name, isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        for f in files {
            let url = dir.appendingPathComponent(f)
            try FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            if f.hasSuffix(".wav") {
                try writeWAV(url, seconds: 1)
            } else {
                try Data("no sound".utf8).write(to: url)
            }
        }
        return dir
    }

    /// A drag of cue `what`'s row onto cue `onto`'s row, ending over `at` of the target row. AppKit's
    /// drag session needs real input, so the outline is fed the same calls a session makes (entered,
    /// updated, perform) with a stand-in for the dragging info: the drop AppKit proposes goes through
    /// the list's validateDrop and acceptDrop. Pressing the row selects it unless it is selected, and
    /// the dragged cues are the selection's top-level ones. A drop the list refuses is logged, not a
    /// failure.
    private func dragRow(
        _ id: String, _ what: String, onto: String, at: CGPoint, copying: Bool, held: String?
    ) async throws {
        let (view, _) = try aim(id, .row(what))
        let list = wc.cueList
        guard let table = view as? NSOutlineView, table === list.outlineView else {
            throw Failure("\"\(id)\" is not the cue list: only its rows can be dragged")
        }
        let grabbed = try cue(what)
        let (_, targetRect) = try aim(id, .row(onto))
        guard let rect = targetRect else { throw Failure("cue \(onto) has no row") }
        if !list.selectedIDs().contains(grabbed.id) { list.selectAsUser([grabbed.id]) }
        list.dragged = CueEditor.topLevel(list.selectedIDs().compactMap(list.node))
        defer {
            list.dragged = []
            list.showTargetOutline(nil)
        }
        let local = NSPoint(x: rect.minX + at.x * rect.width, y: rect.minY + at.y * rect.height)
        let info = StandInDraggingInfo(at: table.convert(local, to: nil), window: window)
        // Option leaves the copy alone of what a drag allows.
        if copying { info.draggingSourceOperationMask = .copy }
        let before = describe(list.roots)
        _ = table.draggingEntered(info)
        let operation = table.draggingUpdated(info)
        if let held {
            shots += 1
            let url = out.appendingPathComponent(String(format: "%02d-%@.png", shots, held))
            try shot(to: url)
            written.append(url)
            note("shot \(url.lastPathComponent) (the drag held, \(operation == .copy ? "copying" : "not copying"))")
        }
        guard !operation.isEmpty else {
            table.draggingExited(info)
            note("drag \(id) row \(what) onto row \(onto): refused, order \(before)")
            return
        }
        let accepted = table.performDragOperation(info)
        table.concludeDragOperation(info)
        await catchUp()
        note(
            "drag \(id) row \(what) onto row \(onto): \(accepted ? "dropped" : "not accepted"), "
                + "order \(describe(list.roots)); targets \(describeTargets(list))")
    }

    /// Each cue that has a target, as `cue -> target` by their numbers (else names).
    private func describeTargets(_ list: CueListViewController) -> String {
        func label(_ n: CueNode) -> String { n.cue.number ?? (n.cue.displayName.isEmpty ? "-" : n.cue.displayName) }
        var pairs: [String] = []
        func walk(_ nodes: [CueNode]) {
            for n in nodes {
                if let raw = n.cue.raw["kind"]?["target"]?.stringValue, let t = list.node(ModelID(raw)) {
                    pairs.append("\(label(n)) -> \(label(t))")
                }
                walk(n.children)
            }
        }
        walk(list.roots)
        return pairs.isEmpty ? "none" : pairs.joined(separator: ", ")
    }

    /// The cues in list order, a child's number after a `>` per level.
    private func describe(_ nodes: [CueNode]) -> String {
        func walk(_ nodes: [CueNode], _ depth: Int) -> [String] {
            nodes.flatMap { n in
                [
                    String(repeating: ">", count: depth)
                        + (n.cue.number ?? (n.cue.displayName.isEmpty ? "-" : n.cue.displayName))
                ] + walk(n.children, depth + 1)
            }
        }
        return walk(nodes, 0).joined(separator: ", ")
    }

    /// The view and the rectangle (its coordinates; nil: all of it) a step aims at: the control, or
    /// a column header or a cue's row of the table `id` names.
    private func aim(_ id: String, _ part: Part?) throws -> (NSView, NSRect?) {
        let view = try control(id)
        guard let part else { return (view, nil) }
        func outline() throws -> NSOutlineView {
            guard let table = view as? NSOutlineView else {
                throw Failure("\"\(id)\" is not an outline: no headers or rows")
            }
            return table
        }
        switch part {
        case .segment(let name): return try segment(name, in: view, id: id)
        case .header(let title):
            let table = try outline()
            guard let header = table.headerView else { throw Failure("\"\(id)\" has no header") }
            let titles = table.tableColumns.map { $0.title.isEmpty ? $0.identifier.rawValue : $0.title }
            guard let i = titles.firstIndex(of: title) else {
                throw Failure("no column header \"\(title)\" in \"\(id)\"; headers: \(titles.joined(separator: ", "))")
            }
            return (header, header.headerRect(ofColumn: i))
        case .row(let what):
            let table = try outline()
            let node = try cue(what)
            let row = table.row(forItem: node)
            guard row >= 0 else { throw Failure("cue \(what) has no row in \"\(id)\" (inside a closed group?)") }
            return (table, table.rect(ofRow: row))
        }
    }

    /// The segmented control in `view` with a segment named `name` (its tooltip, else its label), and
    /// that segment's rectangle.
    private func segment(_ name: String, in view: NSView, id: String) throws -> (NSView, NSRect) {
        var bars: [NSSegmentedControl] = []
        func walk(_ v: NSView) {
            if let bar = v as? NSSegmentedControl, !v.isHiddenOrHasHiddenAncestor { bars.append(bar) }
            v.subviews.forEach(walk)
        }
        walk(view)
        var names: [String] = []
        for bar in bars {
            for i in 0..<bar.segmentCount {
                let n = bar.toolTip(forSegment: i).flatMap { $0.isEmpty ? nil : $0 } ?? bar.label(forSegment: i) ?? ""
                names.append(n)
                guard n == name else { continue }
                guard let rects = Self.segmentRects(of: bar) else {
                    throw Failure("AppKit gives no layout for the segments of \"\(id)\"")
                }
                return (bar, rects[i])
            }
        }
        throw Failure("no segment \"\(name)\" in \"\(id)\"; segments: \(names.joined(separator: ", "))")
    }

    /// Each segment's rectangle in `bar`'s coordinates, as AppKit lays the segments out: the frames of
    /// the accessibility elements its cell gives them (no public call gives a segment's rectangle, and
    /// working them out from widths and dividers drifts between macOS versions). Nil when the cell
    /// gives no element a segment or a frame outside the control (it is not laid out yet).
    static func segmentRects(of bar: NSSegmentedControl) -> [NSRect]? {
        guard let window = bar.window else { return nil }
        let elements = (bar.cell?.accessibilityChildren() ?? []).compactMap { $0 as? NSAccessibilityElement }
        guard elements.count == bar.segmentCount else { return nil }
        let rects = elements.map { bar.convert(window.convertFromScreen($0.accessibilityFrame()), from: nil) }
        let room = bar.bounds.insetBy(dx: -1, dy: -1)
        return rects.allSatisfy { room.contains($0) } ? rects : nil
    }

    /// The column a header part names, to log its width around a drag.
    private func columnOf(_ id: String, _ part: Part?) -> NSTableColumn? {
        guard case .header(let title)? = part, let table = try? control(id) as? NSTableView else { return nil }
        return table.tableColumns.first { ($0.title.isEmpty ? $0.identifier.rawValue : $0.title) == title }
    }

    /// The tooltip AppKit would show for `view` with the pointer at window point `p`: a header cell's,
    /// a segment's, else the nearest view up from it that has one.
    private func tooltip(of view: NSView, at p: NSPoint) -> String? {
        let local = view.convert(p, from: nil)
        if let header = view as? NSTableHeaderView, let table = header.tableView {
            let i = header.column(at: local)
            if i >= 0, let tip = table.tableColumns[i].headerToolTip, !tip.isEmpty { return tip }
        }
        // The segment under the pointer, from where AppKit lays the segments out; a divider is none's.
        if let bar = view as? NSSegmentedControl, let rects = Self.segmentRects(of: bar),
            let i = rects.firstIndex(where: { $0.contains(local) }), let tip = bar.toolTip(forSegment: i), !tip.isEmpty
        {
            return tip
        }
        var up: NSView? = view
        while let v = up {
            if let tip = v.toolTip, !tip.isEmpty { return tip }
            up = v.superview
        }
        return nil
    }

    /// The view a press at `p` lands on, which must be `view` or inside it.
    private func hitView(at p: NSPoint, inside view: NSView) throws -> NSView {
        guard let content = window.contentView, let frame = content.superview,
            let hit = content.hitTest(frame.convert(p, from: nil))
        else { throw Failure("nothing in the window at \(Self.text(p))") }
        guard hit === view || hit.isDescendant(of: view) else {
            let id = hit.accessibilityIdentifier()
            throw Failure("the press lands on \(hit.className)\(id.isEmpty ? "" : " \"\(id)\""), covering the control")
        }
        return hit
    }

    // MARK: Input

    /// Tags the events this run posts, to tell them from any other in the queue.
    private static let tag = 0x5CE7

    private func mouse(_ type: NSEvent.EventType, at p: NSPoint, _ mods: NSEvent.ModifierFlags, clicks: Int) throws
        -> NSEvent
    {
        try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: p, modifierFlags: mods, timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, eventNumber: Self.tag, clickCount: clicks,
                pressure: type == .leftMouseUp ? 0 : 1))
    }

    /// Each press (a `leftMouseDown` and what follows it) goes to the view under it as the window's
    /// dispatch sends it: the window's press hook, then `mouseDown`. The events after the down are in
    /// the queue first, so a view that tracks the mouse inside `mouseDown` (tables) reads them there
    /// and returns; those it did not read go to the view's own handlers. A standard control in a
    /// window that is not key ignores the press (only a real click would make the window key), so
    /// its cell tracks the events instead, as the control's `mouseDown` does in a key window.
    private func press(_ events: [NSEvent], on view: NSView) throws -> String {
        guard let first = events.first else { return "" }
        let target = try hitView(at: first.locationInWindow, inside: view)
        // Its menu runs its own tracking loop on real input: it would wait for ever.
        if target is NSPopUpButton {
            throw Failure("a pop-up button's menu needs real input; the runner cannot open it")
        }
        var groups: [[NSEvent]] = []
        for e in events {
            if e.type == .leftMouseDown { groups.append([e]) } else { groups[groups.count - 1].append(e) }
        }
        // What the window does with a press before a view gets it, in the order of its `sendEvent`.
        let workspace = window as? WorkspaceWindow
        for group in groups {
            for e in group.dropFirst() { NSApp.postEvent(e, atStart: false) }
            workspace?.onPress?(true)
            workspace?.onMouseDown?(group[0])
            target.mouseDown(with: group[0])
            var left = drainPosted()
            // A field that tracks the press itself (a Geometry number field) takes the moves as events.
            if !left.isEmpty, !(target is GeometryField), let control = target as? NSControl, let cell = control.cell {
                for e in left { NSApp.postEvent(e, atStart: false) }
                _ = cell.trackMouse(with: group[0], in: control.bounds, of: control, untilMouseUp: true)
                left = drainPosted()
            }
            workspace?.onPress?(false)
            for e in left {
                if e.type == .leftMouseDragged { target.mouseDragged(with: e) } else { target.mouseUp(with: e) }
            }
        }
        // AppKit's table tracks a press against the live event stream and ignores one built here, so a
        // plain press on a row selects it as the table would, if its delegate allows it (a Control-press
        // opens the context menu instead and selects nothing here).
        if let table = view as? NSTableView, !(target is NSTableHeaderView), !(target is NSControl),
            first.modifierFlags.intersection([.command, .shift, .option, .control]).isEmpty
        {
            let row = table.row(at: table.convert(first.locationInWindow, from: nil))
            if row >= 0, !table.isRowSelected(row) {
                let proposed = IndexSet(integer: row)
                let allowed: IndexSet
                if let filtered = table.delegate?.tableView?(table, selectionIndexesForProposedSelection: proposed) {
                    allowed = filtered
                } else if table.delegate?.tableView?(table, shouldSelectRow: row) == false {
                    allowed = []
                } else {
                    allowed = proposed
                }
                if !allowed.isEmpty { table.selectRowIndexes(allowed, byExtendingSelection: false) }
            }
        }
        let id = target.accessibilityIdentifier()
        return "\(target.className)\(id.isEmpty ? "" : " \"\(id)\"")"
    }

    /// This run's mouse events still in the queue (the view did not track them), in order.
    private func drainPosted() -> [NSEvent] {
        var ours: [NSEvent] = []
        var others: [NSEvent] = []
        while let e = NSApp.nextEvent(
            matching: [.leftMouseDragged, .leftMouseUp], until: .distantPast, inMode: .default, dequeue: true)
        {
            if e.windowNumber == window.windowNumber, e.eventNumber == Self.tag {
                ours.append(e)
            } else {
                others.append(e)
            }
        }
        for e in others.reversed() { NSApp.postEvent(e, atStart: true) }
        return ours
    }

    private func keyEvent(_ chars: String, code: UInt16, _ mods: NSEvent.ModifierFlags) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: mods, timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, characters: chars,
                charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code))
    }

    /// A key as the app takes it: Esc's panic and the transport keys first (the app's key monitor),
    /// then a key equivalent, then the window's first responder.
    private func key(_ name: String, _ mods: NSEvent.ModifierFlags) throws {
        guard let k = Self.key(name) else { throw Failure("unknown key \(name)") }
        let event = try keyEvent(k.chars, code: k.code, mods)
        // Esc: the app's key monitor sends its panic through the app's session (this run has none
        // connected) and passes the key on.
        if k.code == 53 && mods.isEmpty {
            Task { await panic() }
            return window.sendEvent(event)
        }
        guard let passed = app.handleKeyDown(event) else { return }
        if mods.contains(.command) || mods.contains(.control), window.performKeyEquivalent(with: passed) { return }
        window.sendEvent(passed)
    }

    /// The numbers of the selected cues, for the log after a prompt answers.
    private func promptSelection() -> [String] {
        wc.cueList.selectedIDs().map { wc.store.model?.cue($0)?.number ?? "-" }
    }

    private func type(_ text: String, into view: NSView, enter: Bool) throws {
        // A field already being edited keeps its editor: focusing it again would end that edit first.
        let editing = (view as? NSControl)?.currentEditor() != nil || window.firstResponder === view
        guard editing || window.makeFirstResponder(view) else { throw Failure("it does not take the keyboard focus") }
        if let field = window.firstResponder as? NSTextView {
            field.selectAll(nil)
            // An empty text empties the field, as Delete over the selection does.
            if text.isEmpty { field.deleteBackward(nil) }
        }
        for ch in text {
            let event = try keyEvent(String(ch), code: 0, [])
            guard let passed = app.handleKeyDown(event) else { continue }
            window.sendEvent(passed)
        }
        if enter {
            let ret = try keyEvent("\r", code: 36, [])
            if let prompt = window as? CuePromptWindow {
                // Return in the never-shown prompt reaches its default button as a key equivalent.
                guard prompt.performKeyEquivalent(with: ret), wc.cuePrompt?.window !== prompt else {
                    throw Failure("Return did not answer the prompt")
                }
            } else {
                window.sendEvent(ret)
            }
        }
    }

    // MARK: Shots

    /// The whole window (title bar included) at 2x, drawn offscreen.
    private func shot(to url: URL) throws {
        // A focused sheet is shot over its window, as it shows on screen.
        let (shown, sheetOfWindow) = sheetOver(window)
        let sheet = sheetOfWindow ?? alertWindow
        guard let frame = shown.contentView?.superview else { throw Failure("the window has no frame view") }
        frame.layoutSubtreeIfNeeded()
        var rep = try renderView(frame, scale: 2, background: shown.backgroundColor)
        if let sheet { rep = try overlay(sheet, on: rep, over: shown) }
        try drawFloating(on: rep, in: shown)
        guard let png = rep.representation(using: .png, properties: [:]) else { throw Failure("PNG encoding failed") }
        try png.write(to: url)
    }

    /// The open pop-up menu and the hovered control's tooltip, drawn over the window's picture (AppKit
    /// shows both in windows of their own, which a shot of the window's view tree cannot reach). The
    /// picture is of the menu's items and the tooltip's text, not AppKit's own drawing of them.
    private func drawFloating(on rep: NSBitmapImageRep, in shown: NSWindow) throws {
        guard openMenu != nil || tip != nil || !contextLevels.isEmpty else { return }
        guard let context = NSGraphicsContext(bitmapImageRep: rep) else { throw Failure("no context") }
        let area = shown.contentView?.frame ?? .zero
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        context.cgContext.scaleBy(x: 2, y: 2)
        defer { NSGraphicsContext.restoreGraphicsState() }
        shown.effectiveAppearance.performAsCurrentDrawingAppearance {
            if let popup = openMenu { drawMenu(of: popup, within: area) }
            if !contextLevels.isEmpty { drawContextMenu(within: area) }
            if let tip { drawTip(tip.text, at: tip.at, within: area) }
        }
    }

    private func drawMenu(of popup: NSPopUpButton, within area: NSRect) {
        let font = NSFont.menuFont(ofSize: 0)
        let items = Self.shownItems(of: popup)
        let rowHeight: CGFloat = 22
        let heights = items.map { $0.isSeparatorItem ? CGFloat(9) : rowHeight }
        let widest = items.map { ($0.title as NSString).size(withAttributes: [.font: font]).width }.max() ?? 0
        let iconRoom = items.compactMap { $0.image?.size.width }.max().map { $0 + 6 } ?? 0
        let button = popup.convert(popup.bounds, to: nil)
        let size = NSSize(width: max(button.width, widest + 44 + iconRoom), height: heights.reduce(0, +) + 10)
        // A pop-up's menu opens with the chosen item over the button; a pull-down's opens below it.
        var above: CGFloat = 5
        if popup.pullsDown {
            above = -button.height
        } else if let chosen = popup.selectedItem, let i = items.firstIndex(of: chosen) {
            above += heights[..<i].reduce(0, +) - (rowHeight - button.height) / 2
        }
        var box = NSRect(x: button.minX, y: button.maxY + above - size.height, width: size.width, height: size.height)
        box.origin.x = min(max(area.minX + 4, box.minX), area.maxX - size.width - 4)
        box.origin.y = min(max(area.minY + 4, box.minY), area.maxY - size.height - 4)
        let shape = NSBezierPath(roundedRect: box, xRadius: 6, yRadius: 6)
        NSColor.windowBackgroundColor.setFill()
        shape.fill()
        NSColor.separatorColor.setStroke()
        shape.stroke()
        var top = box.maxY - 5
        for (item, height) in zip(items, heights) {
            top -= height
            if item.isSeparatorItem {
                NSColor.separatorColor.setFill()
                NSRect(x: box.minX + 8, y: top + height / 2, width: box.width - 16, height: 1).fill()
                continue
            }
            let colour = item.isEnabled ? NSColor.labelColor : NSColor.disabledControlTextColor
            let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: colour]
            let y = top + (height - font.boundingRectForFont.height) / 2 - font.descender / 2
            if item.state == .on {
                ("\u{2713}" as NSString).draw(at: NSPoint(x: box.minX + 8, y: y), withAttributes: attributes)
            }
            if let image = item.image {
                Self.menuIcon(image, colour).draw(
                    in: NSRect(
                        x: box.minX + 24, y: top + (height - image.size.height) / 2, width: image.size.width,
                        height: image.size.height))
            }
            let textX = 26 + (item.image.map { $0.size.width + 6 } ?? 0)
            (item.title as NSString).draw(at: NSPoint(x: box.minX + textX, y: y), withAttributes: attributes)
            if item.submenu != nil {
                ("\u{25B8}" as NSString).draw(at: NSPoint(x: box.maxX - 16, y: y), withAttributes: attributes)
            }
            if let open = openSubmenu, open.title == item.title {
                drawSubmenu(open.menu, besideRowTop: top + height, of: box, within: area)
            }
        }
    }

    /// A menu item's icon as AppKit draws it: a template image takes the text's colour.
    private static func menuIcon(_ image: NSImage, _ colour: NSColor) -> NSImage {
        guard image.isTemplate else { return image }
        return NSImage(size: image.size, flipped: false) { rect in
            image.draw(in: rect)
            colour.set()
            rect.fill(using: .sourceIn)
            return true
        }
    }

    /// `menu` (a sub-menu) drawn open to the right of the row of its parent that ends at `rowTop`.
    private func drawSubmenu(_ menu: NSMenu, besideRowTop rowTop: CGFloat, of parent: NSRect, within area: NSRect) {
        let font = NSFont.menuFont(ofSize: 0)
        let items = menu.items.filter { !$0.isHidden }
        let rowHeight: CGFloat = 22
        let heights = items.map { $0.isSeparatorItem ? CGFloat(9) : rowHeight }
        let widest = items.map { ($0.title as NSString).size(withAttributes: [.font: font]).width }.max() ?? 0
        let iconRoom: CGFloat = items.contains { $0.image != nil } ? 28 : 0
        let size = NSSize(width: widest + 52 + iconRoom, height: heights.reduce(0, +) + 10)
        var box = NSRect(x: parent.maxX - 4, y: rowTop + 5 - size.height, width: size.width, height: size.height)
        box.origin.x = min(max(area.minX + 4, box.minX), area.maxX - size.width - 4)
        box.origin.y = min(max(area.minY + 4, box.minY), area.maxY - size.height - 4)
        let shape = NSBezierPath(roundedRect: box, xRadius: 6, yRadius: 6)
        NSColor.windowBackgroundColor.setFill()
        shape.fill()
        NSColor.separatorColor.setStroke()
        shape.stroke()
        var top = box.maxY - 5
        for (item, height) in zip(items, heights) {
            top -= height
            if item.isSeparatorItem { continue }
            let colour = item.isEnabled ? NSColor.labelColor : NSColor.disabledControlTextColor
            let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: colour]
            let y = top + (height - font.boundingRectForFont.height) / 2 - font.descender / 2
            if item.state == .on {
                ("\u{2713}" as NSString).draw(at: NSPoint(x: box.minX + 8, y: y), withAttributes: attributes)
            }
            var textX: CGFloat = 26
            if let image = item.image {
                Self.menuIcon(image, colour).draw(
                    in: NSRect(
                        x: box.minX + 24, y: top + (height - image.size.height) / 2, width: image.size.width,
                        height: image.size.height))
                textX += image.size.width + 6
            }
            (item.title as NSString).draw(at: NSPoint(x: box.minX + textX, y: y), withAttributes: attributes)
        }
    }

    /// The context menu's levels, the first at the click and each next beside the item opened in the one before.
    private func drawContextMenu(within area: NSRect) {
        let font = NSFont.menuFont(ofSize: 0)
        let rowHeight: CGFloat = 22
        var origin = contextAnchor
        for (level, items) in contextLevels.enumerated() {
            let heights = items.map { $0.isSeparatorItem ? CGFloat(9) : rowHeight }
            let widest = items.map { ($0.title as NSString).size(withAttributes: [.font: font]).width }.max() ?? 0
            let size = NSSize(width: widest + 52, height: heights.reduce(0, +) + 10)
            var box = NSRect(x: origin.x, y: origin.y - size.height, width: size.width, height: size.height)
            box.origin.x = min(max(area.minX + 4, box.minX), area.maxX - size.width - 4)
            box.origin.y = min(max(area.minY + 4, box.minY), area.maxY - size.height - 4)
            let shape = NSBezierPath(roundedRect: box, xRadius: 6, yRadius: 6)
            NSColor.windowBackgroundColor.setFill()
            shape.fill()
            NSColor.separatorColor.setStroke()
            shape.stroke()
            var top = box.maxY - 5
            var next = origin
            let opened = level + 1 < contextLevels.count ? contextLevels[level + 1] : nil
            for (item, height) in zip(items, heights) {
                top -= height
                if item.isSeparatorItem {
                    NSColor.separatorColor.setFill()
                    NSRect(x: box.minX + 8, y: top + height / 2, width: box.width - 16, height: 1).fill()
                    continue
                }
                let colour = item.isEnabled ? NSColor.labelColor : NSColor.disabledControlTextColor
                let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: colour]
                let y = top + (height - font.boundingRectForFont.height) / 2 - font.descender / 2
                if item.state != .off {
                    ((item.state == .mixed ? "\u{2212}" : "\u{2713}") as NSString).draw(
                        at: NSPoint(x: box.minX + 8, y: y), withAttributes: attributes)
                }
                (item.title as NSString).draw(at: NSPoint(x: box.minX + 26, y: y), withAttributes: attributes)
                if item.submenu != nil {
                    ("\u{25B8}" as NSString).draw(at: NSPoint(x: box.maxX - 16, y: y), withAttributes: attributes)
                    if let opened, item.submenu?.items == opened {
                        NSColor.selectedContentBackgroundColor.withAlphaComponent(0.25).setFill()
                        NSRect(x: box.minX + 3, y: top, width: box.width - 6, height: height).fill()
                        next = NSPoint(x: box.maxX - 2, y: top + height + 5)
                    }
                }
            }
            origin = next
        }
    }

    private func drawTip(_ text: String, at p: NSPoint, within area: NSRect) {
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.toolTipsFont(ofSize: 0), .foregroundColor: NSColor.black,
        ]
        let size = (text as NSString).size(withAttributes: attributes)
        var box = NSRect(x: p.x + 4, y: p.y - 12 - size.height - 6, width: size.width + 12, height: size.height + 6)
        box.origin.x = min(max(area.minX + 2, box.minX), area.maxX - box.width - 2)
        box.origin.y = max(area.minY + 2, box.minY)
        let shape = NSBezierPath(roundedRect: box, xRadius: 3, yRadius: 3)
        NSColor(calibratedRed: 1, green: 1, blue: 0.87, alpha: 1).setFill()
        shape.fill()
        NSColor.separatorColor.setStroke()
        shape.stroke()
        (text as NSString).draw(at: NSPoint(x: box.minX + 6, y: box.minY + 3), withAttributes: attributes)
    }

    /// What a virtual display shows (every stage on it, stacked, as the stage host's window draws
    /// them), read back through the stage host's test probe at a grid of points and drawn as blocks.
    private func displayShot(_ id: String, to url: URL) async throws {
        guard let engine else { throw Failure("no engine") }
        guard case .success(let listed) = await engine.request(.listDisplays),
            case .displays(let all, _)? = listed.data,
            let display = all.first(where: { $0.id == id })
        else {
            throw Failure("the stage host lists no display \"\(id)\"")
        }
        try await probeShot(width: Int(display.width), height: Int(display.height), to: url) { chunk in
            guard case .success(let ok) = await engine.request(.displayProbe(display: id, points: chunk)),
                case .stageProbe(_, let got)? = ok.data, got.count == chunk.count
            else { throw Failure("the stage host did not answer the probe of display \"\(id)\"") }
            return got
        }
    }

    /// A stage's monitor window as the stage host draws it (the stage fitted, black bars elsewhere),
    /// read back as a display is.
    private func monitorShot(_ monitor: MonitorShot, to url: URL) async throws {
        guard let rig,
            let stage = rig.store.model?.stages.first(where: { $0.raw["name"]?.stringValue == monitor.stage })
        else { throw Failure("no stage named \"\(monitor.stage)\"") }
        let (w, h) =
            monitor.size
            ?? MonitorShot.opening(
                width: Int(stage.raw["width"]?.doubleValue ?? 1), height: Int(stage.raw["height"]?.doubleValue ?? 1))
        try await probeShot(width: w, height: h, to: url) { chunk in
            guard
                case .success(let ok) = await rig.store.client.send({
                    .request(
                        id: $0, .monitorProbe(stage: stage.id, width: UInt32(w), height: UInt32(h), points: chunk))
                }),
                case .stageProbe(_, let got)? = ok.data
            else { throw Failure("the stage host did not answer the probe of \"\(monitor.stage)\"'s monitor") }
            guard got.count == chunk.count else { throw Failure("\"\(monitor.stage)\" has no monitor window open") }
            return got
        }
    }

    /// A picture of `width` x `height` pixels read back at a grid of about a thousand points
    /// (`probe` answers a chunk of them as RGBA) and drawn as 8-pixel blocks.
    private func probeShot(
        width: Int, height: Int, to url: URL, probe: ([[Double]]) async throws -> [[UInt8]]
    ) async throws {
        let (cols, rows) = Self.displayGrid(width: Double(width), height: Double(height))
        var colours: [[UInt8]] = []
        let points = (0..<rows).flatMap { r in
            (0..<cols).map { c in [(Double(c) + 0.5) / Double(cols), (Double(r) + 0.5) / Double(rows)] }
        }
        for start in stride(from: 0, to: points.count, by: Self.probePoints) {
            colours += try await probe(Array(points[start..<min(points.count, start + Self.probePoints)]))
        }
        let block = 8
        guard
            let rep = NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: cols * block, pixelsHigh: rows * block, bitsPerSample: 8,
                samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0,
                bitsPerPixel: 0),
            let context = NSGraphicsContext(bitmapImageRep: rep)
        else { throw Failure("no bitmap for the shot") }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        for (i, c) in colours.enumerated() where c.count == 4 {
            NSColor(
                deviceRed: CGFloat(c[0]) / 255, green: CGFloat(c[1]) / 255, blue: CGFloat(c[2]) / 255,
                alpha: CGFloat(c[3]) / 255
            ).setFill()
            NSRect(x: (i % cols) * block, y: (rows - 1 - i / cols) * block, width: block, height: block).fill()
        }
        NSGraphicsContext.restoreGraphicsState()
        guard let png = rep.representation(using: .png, properties: [:]) else { throw Failure("PNG encoding failed") }
        try png.write(to: url)
    }

    /// The most points one probe reads.
    private static let probePoints = 64

    /// A grid of about a thousand sample points in the display's shape (at most 64 a side).
    static func displayGrid(width: Double, height: Double) -> (cols: Int, rows: Int) {
        let aspect = max(width, 1) / max(height, 1)
        let cols = min(64, max(1, Int((1024 * aspect).squareRoot())))
        let rows = min(64, max(1, Int((Double(cols) / aspect).rounded())))
        return (cols, rows)
    }

    /// A shown scroller draws through its own layer on screen, which a forced draw leaves out: its
    /// slot and knob are drawn again where it is, so a shot shows that the list scrolls.
    private func drawScrollers(in root: NSView, on rep: NSBitmapImageRep) {
        var scrollers: [NSScroller] = []
        func find(_ v: NSView) {
            guard !v.isHidden else { return }
            if let s = v as? NSScroller { scrollers.append(s) }
            v.subviews.forEach(find)
        }
        find(root)
        guard !scrollers.isEmpty, let context = NSGraphicsContext(bitmapImageRep: rep) else { return }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        defer { NSGraphicsContext.restoreGraphicsState() }
        for s in scrollers {
            let r = s.convert(s.bounds, to: root)
            let cg = context.cgContext
            cg.saveGState()
            cg.scaleBy(x: 2, y: 2)
            if s.isFlipped {
                cg.translateBy(x: r.minX, y: r.maxY)
                cg.scaleBy(x: 1, y: -1)
            } else {
                cg.translateBy(x: r.minX, y: r.minY)
            }
            s.drawKnobSlot(in: s.rect(for: .knobSlot), highlight: false)
            s.drawKnob()
            cg.restoreGState()
            note("  drew the sheet's scroller")
        }
    }

    /// `sheet` drawn where AppKit puts a sheet: centred, under the window's title bar.
    private func overlay(_ sheet: NSWindow, on rep: NSBitmapImageRep, over base: NSWindow) throws
        -> NSBitmapImageRep
    {
        sheet.appearance = base.appearance
        guard let frame = sheet.contentView else { throw Failure("the sheet has no content") }
        frame.layoutSubtreeIfNeeded()
        // On screen a scroll view tiles again once its document has its size (its scroller comes then).
        func tile(_ v: NSView) {
            (v as? NSScrollView)?.tile()
            v.subviews.forEach(tile)
        }
        tile(frame)
        frame.layoutSubtreeIfNeeded()
        // Off screen the sheet's colours resolve in the drawing appearance: the window's, as on screen.
        let drawing = NSAppearance.current
        NSAppearance.current = sheet.appearance
        defer { NSAppearance.current = drawing }
        let top = try renderView(frame, scale: 2, background: .windowBackgroundColor)
        drawScrollers(in: frame, on: top)
        guard let context = NSGraphicsContext(bitmapImageRep: rep) else { throw Failure("no context") }
        let titleBar = (base.frame.height - base.contentLayoutRect.height) * 2
        let x = (CGFloat(rep.pixelsWide) - CGFloat(top.pixelsWide)) / 2
        let y = CGFloat(rep.pixelsHigh) - titleBar - CGFloat(top.pixelsHigh)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        top.draw(in: NSRect(x: x, y: y, width: CGFloat(top.pixelsWide), height: CGFloat(top.pixelsHigh)))
        NSGraphicsContext.restoreGraphicsState()
        return rep
    }

    // MARK: Text

    static func describe(_ step: Step) -> String {
        switch step {
        case .select(let s): return "select \(s.joined(separator: ", "))"
        case .pasteProperties(let s, _): return "paste_properties \(s)"
        case .cuePrompt(let move): return "cue_prompt \(move ? "move" : "select")"
        case .click(let id, _, _, let n): return "\(n == 2 ? "double_click" : "click") \(id)"
        case .drag(let id, _, _, _, let part, _, _): return "drag \(id)\(partText(part))"
        case .hover(let id, _, let part): return "hover \(id)\(partText(part))"
        case .openMenu(let id, _): return "open_menu \(id)"
        case .menuCommand(let name): return "menu_command \(name)"
        case .tool(let name): return "tool \(name)"
        case .list(let name): return "list \(name)"
        case .contextMenu(let onRow, let name, _): return "\(onRow ? "row_menu" : "list_menu") \(name)"
        case .menuBar(let title, _): return "menu_bar \(title)"
        case .deleteList(let name, let answer): return "delete_list \(name) \(answer)"
        case .confirm(let name, _): return "confirm \(name)"
        case .removeStage(let name, let answer): return "remove_stage \(name) \(answer)"
        case .type(let id, _, _): return "type \(id)"
        case .key(let k, let m): return "key \(modifierText(m))\(k)"
        case .scroll(let id, _, _, _, _, _): return "scroll \(id)"
        case .magnify(let id, _, _): return "magnify \(id)"
        case .activeRow(let cue, let mouse, let at): return "active_row \(cue) \(mouse) \(at)"
        case .sidebarWidth(let width): return "sidebar_width \(width)"
        case .advance(let s): return "advance \(s)"
        case .device(let change, let output): return "device \(change.rawValue) \(output)"
        case .midi(let what, let name, _, _): return "midi \(what) \(name)"
        case .input(let what, let name, _, _): return "input \(what) \(name)"
        case .mtc(let device, let from, _, _, _): return "mtc \(device) \(from)"
        case .resize(let s): return "resize \(Int(s.width))x\(Int(s.height))"
        case .tab(let t): return "tab \(t)"
        case .focus(let w, _): return "focus \(w)"
        case .shot(let s, _, _): return "shot \(s)"
        case .inside(let id, let of): return "inside \(id) of \(of)"
        case .setMedia(let cue, let file): return "set_media \(cue) \(file)"
        case .choose(let id, let item): return "choose \(id) \(item)"
        case .dropFolder(let files, _, let before): return "drop_folder \(files.count) file(s) before \(before)"
        case .findMissingFiles(let files, _): return "find_missing_files \(files.count) file(s)"
        case .update(let look): return "update \(look.rawValue)"
        case .receive(let text): return "receive \(text.prefix(60))"
        case .findState(let state): return "find_state \(state.rawValue)"
        }
    }

    private static func partText(_ part: Part?) -> String {
        switch part {
        case nil: return ""
        case .header(let t)?: return " header \(t)"
        case .row(let r)?: return " row \(r)"
        case .segment(let n)?: return " segment \(n)"
        }
    }

    /// The items a pop-up's open menu lists: not the hidden ones, nor a pull-down's title item.
    private static func shownItems(of popup: NSPopUpButton) -> [NSMenuItem] {
        (popup.menu?.items ?? []).dropFirst(popup.pullsDown ? 1 : 0).filter { !$0.isHidden }
    }

    private static func menuLine(_ item: NSMenuItem) -> String {
        if item.isSeparatorItem { return "-" }
        return (item.state == .on ? "[x] " : "") + item.title + (item.isEnabled ? "" : " (off)")
            + (item.submenu != nil ? " >" : "")
    }

    private static func modifierText(_ m: NSEvent.ModifierFlags) -> String {
        [(NSEvent.ModifierFlags.control, "control"), (.option, "option"), (.shift, "shift"), (.command, "command")]
            .filter { m.contains($0.0) }.map { "\($0.1)+" }.joined()
    }

    private static func text(_ p: NSPoint) -> String { "(\(Int(p.x.rounded())), \(Int(p.y.rounded())))" }
}

/// `make ui-shots`: the scenario named by `OPENLAB_SCENARIO`, its shots into `OPENLAB_SHOTS_OUT`
/// (both reach the test process through xcodebuild's `TEST_RUNNER_` prefix). Without a scenario it
/// reports a skip. The tests after it are the runner's own.
/// The dragging info a real drag session would give the outline, for a drag that ends at one point.
private final class StandInDraggingInfo: NSObject, NSDraggingInfo {
    let location: NSPoint
    weak var targetWindow: NSWindow?
    let board = NSPasteboard(name: NSPasteboard.Name("dev.openlab.scenario-drag"))
    init(at point: NSPoint, window: NSWindow) {
        location = point
        targetWindow = window
        board.clearContents()
    }
    var draggingDestinationWindow: NSWindow? { targetWindow }
    var draggingSourceOperationMask: NSDragOperation = .every
    var draggingLocation: NSPoint { location }
    var draggedImageLocation: NSPoint { location }
    var draggedImage: NSImage? { nil }
    var draggingPasteboard: NSPasteboard { board }
    var draggingSource: Any? { nil }
    var draggingSequenceNumber: Int { 1 }
    var draggingFormation: NSDraggingFormation = .default
    var animatesToDestination = false
    var numberOfValidItemsForDrop = 1
    var springLoadingHighlight: NSSpringLoadingHighlight { .none }
    func slideDraggedImage(to screenPoint: NSPoint) {}
    func enumerateDraggingItems(
        options enumOpts: NSDraggingItemEnumerationOptions, for view: NSView?, classes classArray: [AnyClass],
        searchOptions: [NSPasteboard.ReadingOptionKey: Any],
        using block: (NSDraggingItem, Int, UnsafeMutablePointer<ObjCBool>) -> Void
    ) {}
    func resetSpringLoading() {}
}

@MainActor
final class ScenarioShotTests: XCTestCase {
    func testScenario() async throws {
        let env = ProcessInfo.processInfo.environment
        guard let path = env["OPENLAB_SCENARIO"], !path.isEmpty else {
            throw XCTSkip("no scenario: run `make ui-shots SCENARIO=<file.json> [OUT=<dir>]`")
        }
        let file = URL(fileURLWithPath: path)
        let out =
            env["OPENLAB_SHOTS_OUT"].flatMap { $0.isEmpty ? nil : URL(fileURLWithPath: $0) }
            ?? FileManager.default.temporaryDirectory.appendingPathComponent("openlab-shots", isDirectory: true)
        let data: Data
        do { data = try Data(contentsOf: file) } catch { return XCTFail("cannot read the scenario \(path): \(error)") }
        let scenario: ScenarioRunner.Scenario
        do { scenario = try ScenarioRunner.parse(data, base: file.deletingLastPathComponent()) } catch {
            try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
            try? "FAILED: \(error)\n".write(
                to: out.appendingPathComponent("steps.log"), atomically: true, encoding: .utf8)
            return XCTFail("\(path): \(error)")
        }
        let runner = ScenarioRunner(scenario: scenario, out: out)
        do { try await runner.run() } catch let skip as XCTSkip { throw skip } catch { XCTFail("\(path): \(error)") }
    }

    // MARK: The runner's own tests

    private var out: URL!

    override func setUp() async throws {
        out = FileManager.default.temporaryDirectory.appendingPathComponent(
            "openlab-shots-\(UUID().uuidString)", isDirectory: true)
    }

    override func tearDown() async throws {
        if let out { try? FileManager.default.removeItem(at: out) }
    }

    private func scenario(_ json: String) throws -> ScenarioRunner.Scenario {
        try ScenarioRunner.parse(Data(json.utf8), base: out)
    }

    /// The steps' message, and the engine the run started has ended.
    private func failure(of json: String) async throws -> String {
        let runner = ScenarioRunner(scenario: try scenario(json), out: out)
        var pid: Int32?
        do {
            try await runner.run()
            XCTFail("the run should fail")
        } catch let skip as XCTSkip {
            throw skip
        } catch {
            pid = runner.enginePid
            if let pid { XCTAssertEqual(kill(pid, 0), -1, "the engine \(pid) still runs") }
            let log = try String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)
            XCTAssertTrue(log.contains("FAILED: \(error)"), log)
            return "\(error)"
        }
        return ""
    }

    func testAScenarioWritesItsShotsAtTwiceTheWindowsSize() async throws {
        let runner = ScenarioRunner(
            scenario: try scenario(
                """
                {"show": "Demo", "window": {"width": 900, "height": 600}, "appearance": "light",
                 "steps": [{"shot": "start"}, {"select": "2"}, {"key": "space"}, {"advance": 0.2},
                           {"resize": [1000, 640]}, {"shot": "after-go"}]}
                """), out: out)
        try await runner.run()
        XCTAssertEqual(runner.written.map(\.lastPathComponent), ["01-start.png", "02-after-go.png"])
        let frames = [NSSize(width: 900, height: 600), NSSize(width: 1000, height: 640)]
        for (url, content) in zip(runner.written, frames) {
            let rep = try XCTUnwrap(NSBitmapImageRep(data: try Data(contentsOf: url)), url.path)
            // The whole window: its content and the title bar above it.
            let frame = NSWindow.frameRect(forContentRect: NSRect(origin: .zero, size: content), styleMask: .titled)
            XCTAssertEqual(rep.pixelsWide, Int(frame.width * 2), url.lastPathComponent)
            XCTAssertEqual(rep.pixelsHigh, Int(frame.height * 2), url.lastPathComponent)
        }
        let log = try String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)
        XCTAssertTrue(log.contains("key space"), log)
        // The first shot is taken once the engine's status has come, with all well: no alarm.
        let first = try XCTUnwrap(log.split(separator: "\n").first { $0.hasPrefix("shot 01-start.png") }, log)
        XCTAssertTrue(first.contains("(alarm: none)"), String(first))
        XCTAssertTrue(log.hasSuffix("done: 2 shot(s) in \(out.path)\n"), log)
        if let pid = runner.enginePid { XCTAssertEqual(kill(pid, 0), -1, "the engine ended") }
    }

    /// A show named by its path is opened as a copy, with the media it names: the engine's backups of it
    /// go beside the copy, never beside the original.
    func testAShowGivenByItsPathIsLeftAsItWasWithNothingBesideIt() async throws {
        let folder = out.appendingPathComponent("original", isDirectory: true)
        let source = try XCTUnwrap(TestEngine.testShows).appendingPathComponent("Demo")
        try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        try FileManager.default.copyItem(at: source, to: folder)
        let before = try FileManager.default.subpathsOfDirectory(atPath: folder.path).sorted()
        let show = folder.appendingPathComponent("Demo.openlab")
        let bytes = try Data(contentsOf: show)
        let runner = ScenarioRunner(
            scenario: try scenario(
                """
                {"show": "original/Demo.openlab",
                 "steps": [{"select": "2"}, {"type": "inspector-name", "text": "changed"}, {"advance": 60}, {"shot": "a"}]}
                """), out: out)
        try await runner.run()
        XCTAssertEqual(try FileManager.default.subpathsOfDirectory(atPath: folder.path).sorted(), before)
        XCTAssertEqual(try Data(contentsOf: show), bytes)
        // The copy has the media the original has: only the cue whose file is missing there, and the group it is
        // in, are broken.
        let log = try String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)
        XCTAssertTrue(log.contains("\nbroken cues at the end: 2, 2.3\n"), log)
    }

    /// A press that raises a question no step answers stops the run at once with the question's words.
    func testAPressThatRaisesAnUnansweredQuestionStopsTheRun() async throws {
        let text = try await failure(
            of: """
                {"show": "Video", "steps": [{"focus": "settings"}, {"tab": "video"},
                 {"click": "settings-video-remove-1"}]}
                """)
        XCTAssertTrue(text.contains("the app asked"), text)
        XCTAssertTrue(text.contains("Stage 1"), text)
    }

    /// A resize below a window's least size stops at it, as a drag of the window's corner does: the
    /// settings window asked for 808x552 is drawn at its least, 808x710.
    func testAResizeBelowTheWindowsLeastSizeStopsThere() async throws {
        let runner = ScenarioRunner(
            scenario: try scenario(
                """
                {"show": "Demo", "steps": [{"focus": "settings"}, {"resize": [808, 552]}, {"shot": "least"}]}
                """), out: out)
        try await runner.run()
        let rep = try XCTUnwrap(NSBitmapImageRep(data: try Data(contentsOf: try XCTUnwrap(runner.written.first))))
        let frame = NSWindow.frameRect(
            forContentRect: NSRect(x: 0, y: 0, width: 808, height: 710), styleMask: [.titled, .closable, .resizable])
        XCTAssertEqual(rep.pixelsHigh, Int(frame.height * 2), "drawn at the least height")
        let log = try String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)
        XCTAssertTrue(log.contains("resize 808x710 (asked 808x552; the window's least)"), log)
    }

    /// Reproduce (the scenario window's off-screen layout): 1000x700, cue 1 (30 s) played, the
    /// sidebar on Active Cues, its Reset All pressed. The inspector is shorter than the Basics tab's
    /// left column, and the column slid up over the tabs, Number and Duration out of sight. It must
    /// keep its top and be cut at the bottom.
    func testResetAllWithActiveCuesShownKeepsTheBasicsFieldsInsideTheTab() async throws {
        let runner = ScenarioRunner(
            scenario: try scenario(
                """
                {"show": "Demo", "media": {"media/a.wav": 30}, "window": {"width": 1000, "height": 700},
                 "steps": [{"select": "1"}, {"key": "space"}, {"advance": 1.0},
                           {"click": "toggle-sidebar"}, {"click": "sidebar-tabs", "at": [0.5, 0.5]}, {"select": "2.1"}, {"shot": "active"},
                           {"click": "transport-reset"}, {"advance": 0.5}, {"shot": "after-reset"},
                           {"inside": "inspector-number", "of": "inspector-tabs"},
                           {"inside": "inspector-pre-wait", "of": "inspector-tabs"}]}
                """), out: out)
        do {
            try await runner.run()
        } catch let skip as XCTSkip {
            throw skip
        } catch {
            let log = (try? String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)) ?? ""
            XCTFail("\(error)\n\(log)")
        }
    }

    /// A scroll step over the cue list scrolls it as the wheel does: rows further down come into view.
    func testAScrollStepOverTheCueListScrollsIt() async throws {
        let runner = ScenarioRunner(
            scenario: try scenario(
                """
                {"show": "Demo", "window": {"width": 900, "height": 400},
                 "steps": [{"shot": "top"}, {"scroll": "cue-list", "dy": -400, "at": [0.5, 0.05]}, {"shot": "scrolled"}]}
                """), out: out)
        do { try await runner.run() } catch let skip as XCTSkip { throw skip } catch {
            let log = (try? String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)) ?? ""
            return XCTFail("\(error)\n\(log)")
        }
        let log = try String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)
        let line = try XCTUnwrap(log.split(separator: "\n").first { $0.hasPrefix("scrolled cue-list to y ") }, log)
        let y = try XCTUnwrap(Int(line.dropFirst("scrolled cue-list to y ".count)), String(line))
        XCTAssertGreaterThan(y, 0, "the first rows went out of view: \(log)")
        let shots = try runner.written.map { try Data(contentsOf: $0) }
        XCTAssertEqual(shots.count, 2, log)
        XCTAssertNotEqual(shots.first, shots.last, "the list shows other rows after the scroll")
    }

    /// A sideways scroll step over the cue list moves its column header with the rows, as the wheel does
    /// (the step checks the two stay together and fails otherwise). The columns fit the least window with
    /// the sidebar open, so the Pre-Wait column is first widened by its header's edge until they do not.
    func testASidewaysScrollStepMovesTheCueListsHeaderWithItsRows() async throws {
        let runner = ScenarioRunner(
            scenario: try scenario(
                """
                {"show": "Demo", "window": {"width": 800, "height": 500},
                 "steps": [{"click": "toggle-sidebar"},
                           {"drag": "cue-list", "header": "Pre-Wait", "from": [0.999, 0.5], "to": [1.8, 0.5]},
                           {"scroll": "cue-list", "dx": -60, "at": [0.5, 0.05]},
                           {"shot": "sideways"}]}
                """), out: out)
        do { try await runner.run() } catch let skip as XCTSkip { throw skip } catch {
            let log = (try? String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)) ?? ""
            return XCTFail("\(error)\n\(log)")
        }
        XCTAssertEqual(runner.written.count, 1)
        let log = try String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)
        let line = try XCTUnwrap(log.split(separator: "\n").first { $0.contains("sideways to x ") }, log)
        XCTAssertFalse(line.contains("to x 0,"), "the list moved sideways: \(line)")
    }

    func testAnUnknownIdentifierFailsListingTheIdentifiersShown() async throws {
        let message = try await failure(of: #"{"show": "Demo", "steps": [{"click": "no-such-button"}]}"#)
        XCTAssertTrue(message.hasPrefix("step 1 (click no-such-button): no control with identifier"), message)
        XCTAssertTrue(message.contains("go-button"), "the identifiers in the window are listed: \(message)")
    }

    func testAMissingShowFailsNamingTheTestShows() async throws {
        let message = try await failure(of: #"{"show": "Nope", "steps": []}"#)
        // The list is every show in TestShows; a new show must not break this test.
        XCTAssertTrue(message.contains("show \"Nope\" not found: test shows are "), message)
        XCTAssertTrue(message.contains("Demo, "), message)
        XCTAssertTrue(message.contains("Three"), message)
        let path = try await failure(of: #"{"show": "gone/x.openlab", "steps": []}"#)
        XCTAssertTrue(path.contains("show not found: no file at \(out.path)/gone/x.openlab"), path)
    }

    /// A view that paints past its bounds (as one that does not clip does on screen) shows that paint
    /// in a window shot, over its neighbour.
    func testAWindowShotShowsDrawingOutsideAViewsBounds() throws {
        final class Spill: NSView {
            override func draw(_ dirtyRect: NSRect) {
                NSColor.red.setFill()
                NSRect(x: -20, y: 0, width: 10, height: bounds.height).fill()
            }
        }
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 100), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        let spill = Spill(frame: NSRect(x: 100, y: 20, width: 50, height: 50))
        spill.clipsToBounds = false
        window.contentView?.addSubview(spill)
        let frame = try XCTUnwrap(window.contentView?.superview)
        let rep = try renderView(frame, scale: 2, background: .black)
        // 15 points left of the view, inside its height (rows of the bitmap run top-down).
        let y = rep.pixelsHigh - Int(45 * 2)
        let c = try XCTUnwrap(rep.colorAt(x: Int(85 * 2), y: y)?.usingColorSpace(.sRGB))
        XCTAssertGreaterThan(c.redComponent, 0.9, "the spill is in the shot: \(c)")
        XCTAssertLessThan(c.greenComponent, 0.1, "\(c)")
    }

    func testMalformedJSONFailsWithWhereItBroke() throws {
        XCTAssertThrowsError(try scenario(#"{"show": "Demo", "steps": [{"shot": "a"},]"#)) { error in
            XCTAssertTrue("\(error)".hasPrefix("the scenario is not valid JSON: "), "\(error)")
        }
        XCTAssertThrowsError(try scenario(#"{"show": "Demo", "steps": [{"clik": "go-button"}]}"#)) { error in
            XCTAssertTrue("\(error)".hasPrefix("step 1: a step needs exactly one of select, click"), "\(error)")
        }
        XCTAssertThrowsError(try scenario(#"{"show": "Demo", "steps": [{"key": "f99"}]}"#)) { error in
            XCTAssertTrue("\(error)".contains("unknown key \"f99\""), "\(error)")
        }
    }

    func testPopUpHoverCommandHeaderAndDisplayStepsParse() throws {
        let s = try scenario(
            """
            {"show": "Video", "displays": "V1:1920x1080,V2:1280x720", "steps": [
              {"open_menu": "fade-geometry-mode"}, {"choose": "fade-geometry-mode", "item": "Relative"},
              {"hover": "cue-toolbar", "at": [0.2, 0.5]}, {"hover": "cue-list", "header": "Name", "at": [1.5, 0.5]},
              {"menu_command": "undo"}, {"menu_command": "paste"},
              {"drag": "cue-list", "header": "Name", "from": [0.5, 0.5], "to": [-3, 0.5]},
              {"hover": "cue-list", "row": "2", "at": [0.1, 4]},
              {"shot": "both", "display": ["V1", "V2"]}, {"shot": "one", "display": "V1"}]}
            """)
        XCTAssertEqual(s.steps.count, 10)
        guard case .drag(_, _, let to, _, let part, _, _) = s.steps[6] else { return XCTFail("\(s.steps[6])") }
        XCTAssertEqual(part, .header("Name"))
        XCTAssertEqual(to, CGPoint(x: -3, y: 0.5))
        guard case .shot(_, let displays, nil) = s.steps[8] else { return XCTFail("\(s.steps[8])") }
        XCTAssertEqual(displays, ["V1", "V2"])
    }

    /// A shot names a stage whose monitor window is shot beside it, at the size it opens at or one
    /// given.
    func testAShotTakesAStagesMonitorAtItsOpeningSizeOrOneGiven() throws {
        let s = try scenario(
            """
            {"show": "Video", "steps": [{"shot": "a", "monitor": "Stage 1"},
              {"shot": "b", "monitor": "Stage 1", "monitor_size": [400, 400]}]}
            """)
        guard case .shot(_, _, let first) = s.steps[0], case .shot(_, _, let second) = s.steps[1] else {
            return XCTFail("\(s.steps)")
        }
        XCTAssertEqual(first, ScenarioRunner.MonitorShot(stage: "Stage 1", size: nil))
        XCTAssertEqual(second, ScenarioRunner.MonitorShot(stage: "Stage 1", size: (400, 400)))
        XCTAssertTrue(ScenarioRunner.MonitorShot.opening(width: 1920, height: 1080) == (640, 360))
        XCTAssertTrue(ScenarioRunner.MonitorShot.opening(width: 1080, height: 1920) == (360, 640))
    }

    func testPopUpHoverCommandHeaderAndDisplayStepsRefuseBadInput() throws {
        func refused(_ step: String, _ text: String, displays: String = "") throws {
            let json = #"{"show": "Demo", \#(displays) "steps": [\#(step)]}"#
            XCTAssertThrowsError(try scenario(json), step) { error in
                XCTAssertTrue("\(error)".contains(text), "\(step): \(error)")
            }
        }
        try refused(
            #"{"menu_command": "select_all"}"#,
            "unknown command \"select_all\"; known: copy, cut, delete, paste, redo, undo")
        try refused(#"{"menu_command": "undo", "at": [0, 0]}"#, "\"menu_command\" does not take \"at\"")
        try refused(#"{"open_menu": ""}"#, "\"open_menu\" must be a non-empty string")
        try refused(#"{"hover": "x", "at": [1.5, 0.5]}"#, "fractions 0 to 1 of the control")
        try refused(
            #"{"hover": "x", "header": "a", "row": "1"}"#, "one \"header\", \"row\" or \"segment\", not header and row")
        try refused(#"{"hover": "x", "row": "1", "segment": "Wait"}"#, "not row and segment")
        try refused(#"{"drag": "x", "segment": "Wait"}"#, "\"drag\" does not take \"segment\"")
        try refused(#"{"active_row": "1", "mouse": "tap"}"#, "\"mouse\" must be")
        try refused(#"{"active_row": "1", "mouse": "hover", "at": 3}"#, "\"at\" must be -1 to 2")
        try refused(#"{"sidebar_width": 100}"#, "250 to 600")
        try refused(#"{"drag": "x", "header": "a", "to": [0, 99]}"#, "fractions -20 to 20 of the header or row")
        try refused(#"{"drag": "x", "row": "1"}"#, "a row drag needs \"to_row\"")
        try refused(#"{"drag": "x", "to_row": "1"}"#, "\"to_row\" needs \"row\"")
        try refused(#"{"drag": "x", "to": [0, 99]}"#, "fractions -20 to 20 of the header or row")
        try refused(#"{"click": "x", "header": "a"}"#, "\"click\" does not take \"header\"")
        try refused(
            #"{"shot": "a", "display": "V3"}"#, "display \"V3\" is not one of the scenario's \"displays\" (V1)",
            displays: #""displays": "V1:1920x1080","#)
        try refused(#"{"shot": "a", "display": "V1"}"#, "(none)")
        try refused(#"{"shot": "a", "display": []}"#, "\"display\" must be a display id or a list of them")
        for bad in [#""monitor": """#, #""monitor_size": [640, 360]"#, #""monitor": "S", "monitor_size": [0, 9]"#] {
            try refused(#"{"shot": "a", \#(bad)}"#, "\"monitor\" must be a stage's name")
        }
    }

    /// A `device` step unplugs, plugs in or makes the system output either virtual output, the
    /// first unless `output` says 2.
    func testDeviceStepsNameEitherOutputAndRefuseAnyOther() throws {
        let s = try scenario(
            """
            {"show": "Demo", "steps": [{"device": "lose"}, {"device": "restore", "output": 2},
              {"device": "default", "output": 2}, {"device": "lose", "output": 1}]}
            """)
        let changes: [(ScenarioRunner.DeviceChange, Int)] = s.steps.compactMap {
            if case .device(let change, let output) = $0 { return (change, output) } else { return nil }
        }
        XCTAssertEqual(changes.map(\.0), [.lose, .restore, .makeDefault, .lose])
        XCTAssertEqual(changes.map(\.1), [1, 2, 2, 1])
        for (step, text) in [
            (#"{"device": "unplug"}"#, "\"device\" must be \"lose\", \"restore\" or \"default\""),
            (#"{"device": "lose", "output": 3}"#, "\"output\" must be 1 or 2"),
            (#"{"device": "lose", "output": "2"}"#, "\"output\" must be a number"),
            (#"{"device": "lose", "at": [0, 0]}"#, "\"device\" does not take \"at\""),
        ] {
            XCTAssertThrowsError(try scenario(#"{"show": "Demo", "steps": [\#(step)]}"#), step) { error in
                XCTAssertTrue("\(error)".contains(text), "\(step): \(error)")
            }
        }
    }

    /// #666, #720: device steps plug the second virtual output in (the patch's row then offers it and
    /// a `choose` maps the patch to it), make it the system output (the row's system-output entry
    /// then names it) and unplug it again, on the real engine.
    func testDeviceStepsPlugInTheSecondOutputMakeItTheSystemOutputAndUnplugIt() async throws {
        let second = TestEngine.deviceNames[1]
        let system = String(format: loc("settings.audio.systemOutput"), second)
        let runner = ScenarioRunner(
            scenario: try scenario(
                """
                {"show": "Demo", "steps": [
                  {"device": "restore", "output": 2}, {"advance": 2}, {"focus": "settings"}, {"tab": "audio"},
                  {"choose": "settings-patch-device-1", "item": "\(second)"}, {"advance": 1}, {"shot": "opened"},
                  {"device": "default", "output": 2}, {"advance": 2}, {"focus": "settings"},
                  {"choose": "settings-patch-device-1", "item": "\(system)"}, {"advance": 1},
                  {"device": "lose", "output": 2}, {"advance": 2}, {"shot": "unplugged"}]}
                """), out: out)
        do { try await runner.run() } catch let skip as XCTSkip { throw skip } catch {
            let log = (try? String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)) ?? ""
            return XCTFail("\(error)\n\(log)")
        }
        let log = try String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)
        for line in [
            "device restore: \(second)", "choose settings-patch-device-1: \(second)", "device default: \(second)",
            "choose settings-patch-device-1: \(system)", "device lose: \(second)",
        ] {
            XCTAssertTrue(log.contains(line), "\(line)\n\(log)")
        }
        // Drawn offscreen, the settings window is read again before a shot: the device has opened.
        XCTAssertTrue(log.contains("01-opened.png (alarm: none) (patch rows: \"\")"), log)
        XCTAssertEqual(runner.written.count, 2, log)
    }

    func testTheDisplayGridFollowsTheDisplaysShapeWithinOneProbeEach() {
        for (w, h) in [(1920.0, 1080.0), (1080.0, 1920.0), (3840.0, 1080.0), (1.0, 16384.0), (16384.0, 1.0)] {
            let (cols, rows) = ScenarioRunner.displayGrid(width: w, height: h)
            XCTAssertTrue((1...64).contains(cols) && (1...64).contains(rows), "\(w)x\(h): \(cols)x\(rows)")
        }
        let (cols, rows) = ScenarioRunner.displayGrid(width: 1920, height: 1080)
        XCTAssertEqual(Double(cols) / Double(rows), 16.0 / 9.0, accuracy: 0.1)
    }

    /// The cue_prompt step's controls act as in the app: the number typed and the button (or Return) select
    /// the cue, and a control of a prompt that has closed stops the run.
    func testTheCuePromptStepsButtonsAndReturnAnswerThePrompt() async throws {
        let button = try await runLog(
            of: #"""
                {"show": "Demo", "steps": [{"select": "1"}, {"cue_prompt": "select"},
                  {"type": "cue-prompt-field", "text": "2", "enter": false}, {"click": "cue-prompt-ok"}]}
                """#)
        XCTAssertTrue(button.contains("the prompt answered and closed; selected [\"2\"]"), button)
        let ret = try await runLog(
            of: #"""
                {"show": "Demo", "steps": [{"select": "1"}, {"cue_prompt": "select"},
                  {"type": "cue-prompt-field", "text": "2"}, {"shot": "after"}]}
                """#)
        XCTAssertTrue(ret.contains("Return answered the prompt; selected [\"2\"]"), ret)
        let gone = try await failure(
            of:
                #"{"show": "Demo", "steps": [{"cue_prompt": "select"}, {"click": "cue-prompt-close"}, {"click": "cue-prompt-ok"}]}"#
        )
        XCTAssertTrue(gone.contains("no control with identifier \"cue-prompt-ok\""), gone)
    }

    func testMenuCommandsReachTheCuesAndAnImpossibleOneStopsTheRun() async throws {
        // Delete takes the selected cue (a later step cannot find it), Undo brings it back.
        let deleted = try await failure(
            of: #"{"show": "Demo", "steps": [{"select": "1"}, {"menu_command": "delete"}, {"select": "1"}]}"#)
        XCTAssertTrue(deleted.contains("step 3 (select 1): no cue numbered or named \"1\""), deleted)
        let back = ScenarioRunner(
            scenario: try scenario(
                #"{"show": "Demo", "steps": [{"select": "1"}, {"menu_command": "delete"}, {"menu_command": "undo"}, {"select": "1"}]}"#
            ), out: out)
        try await back.run()
        let log = try String(contentsOf: out.appendingPathComponent("steps.log"), encoding: .utf8)
        XCTAssertTrue(log.contains("menu_command undo: AppDelegate"), log)
        // Redo with nothing undone is greyed out in the menu, so the step stops.
        let off = try await failure(of: #"{"show": "Demo", "steps": [{"menu_command": "redo"}]}"#)
        XCTAssertTrue(off.contains("Edit > redo is off"), off)
    }

    func testHoverMenuAndHeaderStepsStopWithWhatIsThere() async throws {
        let noHeader = try await failure(
            of: #"{"show": "Demo", "steps": [{"hover": "cue-list", "header": "Nope"}]}"#)
        XCTAssertTrue(noHeader.contains("no column header \"Nope\" in \"cue-list\"; headers: "), noHeader)
        let noRow = try await failure(of: #"{"show": "Demo", "steps": [{"hover": "cue-list", "row": "99"}]}"#)
        XCTAssertTrue(noRow.contains("no cue numbered or named \"99\""), noRow)
        let notPopUp = try await failure(of: #"{"show": "Demo", "steps": [{"open_menu": "toggle-sidebar"}]}"#)
        XCTAssertTrue(notPopUp.contains("\"toggle-sidebar\" is not a pop-up button"), notPopUp)
        let noSegment = try await failure(
            of: #"{"show": "Demo", "steps": [{"hover": "cue-toolbar", "segment": "Nope"}]}"#)
        XCTAssertTrue(noSegment.contains("no segment \"Nope\" in \"cue-toolbar\"; segments: Group, Audio, "), noSegment)
        let noTip = try await failure(of: #"{"show": "Demo", "steps": [{"hover": "cue-list"}]}"#)
        XCTAssertTrue(noTip.contains("no tooltip at"), noTip)
    }

    /// Runs the scenario and returns its `steps.log`.
    private func runLog(of json: String) async throws -> String {
        let logFile = out.appendingPathComponent("steps.log")
        do { try await ScenarioRunner(scenario: try scenario(json), out: out).run() } catch let skip as XCTSkip {
            throw skip
        } catch {
            // XCTest can name an async test's thrown error by something else entirely; the log names the step.
            XCTFail((try? String(contentsOf: logFile, encoding: .utf8)) ?? "\(error)")
            throw error
        }
        return try String(contentsOf: logFile, encoding: .utf8)
    }

    func testHoverReadsTheTooltipOfTheHeaderAndTheSegmentUnderThePointer() async throws {
        let log = try await runLog(
            of: """
                {"show": "Demo", "steps": [
                  {"hover": "cue-list", "header": "Duration"},
                  {"hover": "cue-toolbar", "segment": "Audio"},
                  {"hover": "cue-toolbar", "segment": "Wait"},
                  {"hover": "cue-toolbar", "segment": "Wait", "at": [0.97, 0.5]},
                  {"hover": "cue-toolbar", "segment": "Memo", "at": [0.03, 0.5]}]}
                """)
        let tips = log.split(separator: "\n").compactMap { line -> String? in
            guard let r = line.range(of: "tooltip \"") else { return nil }
            return String(line[r.upperBound...].prefix { $0 != "\"" })
        }
        XCTAssertEqual(tips.count, 5, log)
        XCTAssertEqual(tips[0], loc("cuelist.time.showRemaining"), log)
        XCTAssertEqual(tips[1], "Audio", log)
        // The middle of a segment, a point just inside its right edge, and one just past the divider.
        XCTAssertEqual(tips[2], "Wait", log)
        XCTAssertEqual(tips[3], "Wait", log)
        XCTAssertEqual(tips[4], "Memo", log)
        XCTAssertTrue(log.contains("drawn by the runner, not AppKit"), log)
    }

    /// The segment rectangles the runner aims at and reads tooltips by are AppKit's layout: each as wide
    /// as the toolbar sets it (within the point AppKit rounds a share of the row to), left to right, apart,
    /// inside the control; none before it is laid out.
    func testSegmentRectsAreTheSegmentsAsLaidOut() throws {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1000, height: 60), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let toolbar = CueToolbarView(frame: window.contentView?.bounds ?? .zero)
        window.contentView?.addSubview(toolbar)
        let bar = try XCTUnwrap(toolbar.segmentedControls.last)
        XCTAssertNil(ScenarioRunner.segmentRects(of: NSSegmentedControl()), "a control in no window has none")
        window.orderFront(nil)
        window.layoutIfNeeded()
        window.displayIfNeeded()
        let rects = try XCTUnwrap(ScenarioRunner.segmentRects(of: bar))
        XCTAssertEqual(rects.count, bar.segmentCount)
        for (i, r) in rects.enumerated() {
            XCTAssertEqual(r.width, bar.width(forSegment: i), accuracy: 1, "segment \(i): \(rects)")
            XCTAssertTrue(bar.bounds.insetBy(dx: -1, dy: -1).contains(r), "segment \(i): \(r) in \(bar.bounds)")
            if i > 0 { XCTAssertGreaterThanOrEqual(r.minX, rects[i - 1].maxX, "segment \(i) after \(i - 1)") }
        }
    }

    func testOpenMenuListsTheItemsWithTheChosenOneTickedAndLeavesOutAPullDownsTitle() async throws {
        let log = try await runLog(
            of: """
                {"show": "VideoSound", "displays": "V1:1920x1080", "media": {"media/talk.mov": 4}, "steps": [
                  {"select": "5"}, {"tab": "fadeGeometry"},
                  {"open_menu": "fade-geometry-mode"},
                  {"choose": "fade-geometry-mode", "item": "Relative"},
                  {"open_menu": "fade-geometry-mode"},
                  {"focus": "settings"}, {"tab": "audio"}, {"click": "settings-patch-edit-1"},
                  {"focus": "patch-editor"}, {"open_menu": "patch-editor-copy"}]}
                """)
        XCTAssertTrue(log.contains("open_menu fade-geometry-mode: [x] Absolute | Relative"), log)
        XCTAssertTrue(log.contains("open_menu fade-geometry-mode: Absolute | [x] Relative"), log)
        let pullDown = try XCTUnwrap(log.split(separator: "\n").first { $0.hasPrefix("open_menu patch-editor-copy") })
        XCTAssertTrue(pullDown.contains(loc("patchEditor.copyDefaults")), "\(pullDown)")
        XCTAssertFalse(pullDown.contains(loc("patchEditor.copyRouting")), "the title item is not listed: \(pullDown)")
    }

    func testOpenMenuOfAPopUpThatIsNotShownStopsTheRun() async throws {
        // The Geometry tab's pop-up is not in the window until a Fade cue is selected.
        let message = try await failure(
            of: #"{"show": "Demo", "steps": [{"open_menu": "fade-geometry-mode"}]}"#)
        XCTAssertTrue(message.contains("no control with identifier \"fade-geometry-mode\""), message)
    }

    func testAHeaderDragOnAResizableColumnResizesItAndOnTheNameColumnDoesNot() async throws {
        let log = try await runLog(
            of: """
                {"show": "Demo", "steps": [
                  {"drag": "cue-list", "header": "Pre-Wait", "from": [0.999, 0.5], "to": [1.4, 0.5]},
                  {"drag": "cue-list", "header": "Name", "from": [0.999, 0.5], "to": [0.5, 0.5]}]}
                """)
        let widths = log.split(separator: "\n").compactMap { line -> (Int, Int)? in
            guard let r = line.range(of: ", width ") else { return nil }
            let parts = line[r.upperBound...].components(separatedBy: " -> ").compactMap { Int($0) }
            return parts.count == 2 ? (parts[0], parts[1]) : nil
        }
        XCTAssertEqual(widths.count, 2, log)
        XCTAssertGreaterThan(widths[0].1, widths[0].0, "Pre-Wait was widened: \(log)")
        XCTAssertEqual(widths[1].0, widths[1].1, "Name takes no user resize: \(log)")
    }

    func testADragFromANamedRowOntoAnotherNamedRowMovesTheCueInTheList() async throws {
        // Over the last child of the open group Act One, AppKit proposes a drop below it in the group; over the
        // group's own row (lower part), as the group's first child.
        let log = try await runLog(
            of: """
                {"show": "Demo", "steps": [
                  {"drag": "cue-list", "row": "2.1", "to_row": "2.3", "to": [0.3, 0.9]},
                  {"drag": "cue-list", "row": "1", "to_row": "Act One", "to": [0.3, 0.9]}]}
                """)
        let orders = log.split(separator: "\n").filter { $0.contains("order ") }.map {
            $0.components(separatedBy: "order ")[1].components(separatedBy: ";")[0]
        }
        XCTAssertEqual(orders.count, 2, log)
        XCTAssertEqual(orders[0], "1, -, 2, >2.2, >2.3, >2.1", "cue 2.1 now follows 2.3 inside the group")
        XCTAssertEqual(orders[1], "-, 2, >1, >2.2, >2.3, >2.1", "cue 1 became the group's first child")
    }

    func testADragWithOptionHeldCopiesTheCueAndIsShotBeforeTheDrop() async throws {
        let log = try await runLog(
            of: """
                {"show": "Demo", "steps": [
                  {"drag": "cue-list", "row": "2.1", "to_row": "2.3", "to": [0.3, 0.9], "modifiers": ["option"],
                   "held": "held"}]}
                """)
        XCTAssertTrue(log.contains("shot 01-held.png (the drag held, copying)"), log)
        XCTAssertTrue(log.contains("order 1, -, 2, >2.1, >2.2, >2.3, >Door slam"), log)
    }

    func testADropOnAnotherCuesTargetCellSetsItsTargetAndDoesNotReorder() async throws {
        let log = try await runLog(
            of: """
                {"show": "Demo", "window": {"width": 1200, "height": 800}, "steps": [
                  {"drag": "cue-list", "row": "2.1", "to_row": "fade and stop Intro", "to": [0.74, 0.5]}]}
                """)
        XCTAssertTrue(log.contains("order 1, -, 2, >2.1, >2.2, >2.3;"), "the order is unchanged: \(log)")
        XCTAssertTrue(log.contains("- -> 2.1"), "the fade cue now targets cue 2.1: \(log)")
    }

    func testADropIsRefusedInShowModeAndTheRunGoesOn() async throws {
        let log = try await runLog(
            of: """
                {"show": "Demo", "steps": [
                  {"click": "mode-switch", "at": [0.9, 0.5]}, {"advance": 0.3},
                  {"drag": "cue-list", "row": "2.1", "to_row": "2.3", "to": [0.3, 0.9]},
                  {"shot": "after"}]}
                """)
        XCTAssertTrue(log.contains("onto row 2.3: refused, order 1, -, 2, >2.1, >2.2, >2.3"), log)
        XCTAssertTrue(log.contains("shot 01-after.png"), "the run went on: \(log)")
    }

    func testADragOntoAnUnknownRowNameStopsTheRunWithTheCueList() async throws {
        let message = try await failure(
            of: #"{"show": "Demo", "steps": [{"drag": "cue-list", "row": "1", "to_row": "nope"}]}"#)
        XCTAssertTrue(message.contains("no cue numbered or named \"nope\"; cues: "), message)
        let from = try await failure(
            of: #"{"show": "Demo", "steps": [{"drag": "cue-list", "row": "zz", "to_row": "1"}]}"#)
        XCTAssertTrue(from.contains("no cue numbered or named \"zz\""), from)
        let header = try await failure(
            of: #"{"show": "Demo", "steps": [{"drag": "cue-list", "header": "Nope"}]}"#)
        XCTAssertTrue(header.contains("no column header \"Nope\" in \"cue-list\"; headers: "), header)
    }

    func testEscInAScenarioTakesTickedGuidesOffAsTheAppDoes() async throws {
        let log = try await runLog(
            of: """
                {"show": "Video", "displays": "V1:1920x1080",
                 "settings": {"settings_version": 1, "workspaces": {"00000000-0000-0000-0000-0000000000f0": {
                   "patches": {}, "routes": {"00000000-0000-0000-0000-0000000000f1":
                     {"display": "V1", "name": "Stage 1", "width": 1920, "height": 1080}}}}},
                 "steps": [{"focus": "settings"}, {"tab": "videoRouting"}, {"click": "settings-video-guides-1"},
                   {"advance": 0.3}, {"key": "escape"}, {"advance": 0.3}]}
                """)
        XCTAssertTrue(log.contains("Esc took the guides off (0 still showing)"), log)
    }

    func testAShotWithADisplayWritesItsCompositeBesideTheWindowShotAndShowsTheCardWhilePlaying() async throws {
        let log = try await runLog(
            of: """
                {"show": "Video", "displays": "V1:1920x1080",
                 "settings": {"settings_version": 1, "workspaces": {"00000000-0000-0000-0000-0000000000f0": {
                   "patches": {}, "routes": {"00000000-0000-0000-0000-0000000000f1":
                     {"display": "V1", "name": "Stage 1", "width": 1920, "height": 1080}}}}},
                 "media": {"media/clip.mov": 4, "media/still.png": 1, "media/card.jpg": 1,
                   "media/A very long name for a projection clip used in the second act.mov": 2},
                 "steps": [{"advance": 0.1}, {"select": "1"}, {"shot": "idle", "display": "V1"},
                   {"key": "space"}, {"advance": 1.5}, {"shot": "playing", "display": "V1"}]}
                """)
        XCTAssertTrue(log.contains("shot 02-playing-display-V1.png"), log)
        func blocks(_ name: String) throws -> NSBitmapImageRep {
            let data = try Data(contentsOf: out.appendingPathComponent(name))
            return try XCTUnwrap(NSBitmapImageRep(data: data), name)
        }
        let (cols, rows) = ScenarioRunner.displayGrid(width: 1920, height: 1080)
        func lit(_ rep: NSBitmapImageRep) -> Int {
            var n = 0
            for y in 0..<rep.pixelsHigh {
                for x in 0..<rep.pixelsWide {
                    guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { continue }
                    if c.redComponent + c.greenComponent + c.blueComponent > 0.3 { n += 1 }
                }
            }
            return n
        }
        let idle = try blocks("01-idle-display-V1.png")
        let playing = try blocks("02-playing-display-V1.png")
        XCTAssertEqual(playing.pixelsWide, cols * 8)
        XCTAssertEqual(playing.pixelsHigh, rows * 8)
        XCTAssertEqual(lit(idle), 0, "nothing is shown before GO")
        XCTAssertGreaterThan(lit(playing), playing.pixelsWide * playing.pixelsHigh / 2, "the test card fills the stage")
        XCTAssertTrue(FileManager.default.fileExists(atPath: out.appendingPathComponent("02-playing.png").path))
    }

    func testMenuCommandWhileTextIsBeingEditedStopsTheRun() async throws {
        let message = try await failure(
            of:
                #"{"show": "Demo", "steps": [{"select": "1"}, {"type": "inspector-name", "text": "x", "enter": false}, {"menu_command": "copy"}]}"#
        )
        XCTAssertTrue(message.contains("text is being edited"), message)
    }
}
