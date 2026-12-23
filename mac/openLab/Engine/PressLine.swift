// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// What the operator fires (GO, the transport keys and buttons, cue hotkeys, playhead moves), sent to the
/// engine in the order it was pressed, whatever window or workspace it was pressed in. A show on another
/// computer has a line of its own (`EngineSession.makeStore`): a slow link holds up nothing here.
///
/// A press takes its place at once and is sent on a turn of the main queue, not in the press itself: the
/// edits asked for before it (text just typed, a cue just deleted) each begin as a task on that queue, and a
/// GO that went ahead of them would play the show as it was before them.
///
/// What stops everything (Esc, Stop All, Reset All) never waits. It calls off what was pressed before it and
/// is not sent yet: sent after the stop, a GO would play in a stopped show. Playhead moves are still made.
/// What is pressed after an Esc waits until the engine has answered it (`hold`): the panic goes on a connection
/// of its own, and a GO read before it would be stopped by it.
@MainActor
final class PressLine {
    private final class Press {
        /// The workspace it acts on; nil: every one (a cue hotkey).
        let workspace: ObjectIdentifier?
        let movesPlayhead: Bool
        /// It waits for something of its own (text to be taken first), which a turn of the queue does not end.
        let waitsForText: Bool
        /// Its turn has come; it goes once those before it have gone.
        var isDue = false
        /// Sends it, or (`false`) tells who pressed it that it was called off.
        let end: (Bool) -> Void

        init(workspace: ObjectIdentifier?, movesPlayhead: Bool, waitsForText: Bool, end: @escaping (Bool) -> Void) {
            self.workspace = workspace
            self.movesPlayhead = movesPlayhead
            self.waitsForText = waitsForText
            self.end = end
        }
    }

    private var waiting: [Press] = []
    /// How many panics are out and not answered.
    private var holds = 0

    /// Puts a press at the end of the line. `end(true)` sends it, called once those before it are sent;
    /// `end(false)`: it was called off, or `text` (what it needs taken by the engine first) was refused.
    func add(
        in store: WorkspaceStore?, movesPlayhead: Bool = false, after text: (@MainActor () async -> Bool)? = nil,
        end: @escaping (Bool) -> Void
    ) {
        let press = Press(
            workspace: store.map(ObjectIdentifier.init), movesPlayhead: movesPlayhead, waitsForText: text != nil,
            end: end)
        waiting.append(press)
        Task {
            if let text, await !text(), let at = waiting.firstIndex(where: { $0 === press }) {
                waiting.remove(at: at)
                press.end(false)
            }
            press.isDue = true
            sendDue()
        }
    }

    /// A panic was sent: what is pressed from now on waits for as many `letGo`.
    func hold() { holds += 1 }

    func letGo() {
        holds -= 1
        sendDue()
    }

    private func sendDue() {
        while holds == 0, let first = waiting.first, first.isDue { send(first) }
    }

    /// Everything in `store` (nil: in every workspace) is about to be stopped by a message sent as this
    /// returns: what waits to act there is called off. Playhead moves, and a hotkey that also acts in other
    /// workspaces, go now, ahead of the stop.
    func stop(in store: WorkspaceStore?) {
        let pressed = waiting
        waiting = []
        for press in pressed {
            if let store, let workspace = press.workspace, workspace != ObjectIdentifier(store) {
                waiting.append(press)
            } else {
                let goes = press.movesPlayhead || (store != nil && press.workspace == nil)
                if !goes { engineLog.notice("a press not sent yet was called off by a stop of everything") }
                press.end(goes)
            }
        }
    }

    /// Sends what waits only for its turn or a panic's answer. For a key let go while an alert holds the main
    /// queue: neither would come until the alert is answered.
    func sendWaiting() {
        while let first = waiting.first, first.isDue || !first.waitsForText { send(first) }
    }

    private func send(_ first: Press) {
        waiting.removeFirst()
        first.end(true)
    }
}
