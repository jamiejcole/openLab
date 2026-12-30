// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The Timecode Status window (TRG-04) and what feeds it: every open workspace's lists that follow
/// timecode and its Timecode cues that send it. A workspace closed takes its rows with it.
extension AppController {
    func showTimecodeStatus() {
        timecodeStatus.show()
        syncTimecodeStatus()
    }

    /// Redraws the window when this store's timecode, cue states or progress change, while it is open.
    func watchTimecode(of store: WorkspaceStore) {
        let changes = store.changes.filter { change in
            switch change {
            case .reset, .model, .runtime, .progress: return true
            case .waits, .shownTimes, .notices: return false
            }
        }.map { _ in () }
        // `$timecodeInputs` publishes before it changes: hop one turn so the store holds the new value.
        let inputSwitch = store.$status.map { $0?.timecodeInputDisabled }.removeDuplicates().map { _ in () }
        timecodeSubs[ObjectIdentifier(store)] = store.$timecodeInputs.map { _ in () }
            .merge(with: changes, inputSwitch)
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in MainActor.assumeIsolated { self?.syncTimecodeStatus() } }
    }

    func syncTimecodeStatus() {
        guard timecodeStatus.isLive else { return }
        var incoming: [TimecodeIncomingRow] = []
        var outgoing: [TimecodeOutgoingRow] = []
        // Every workspace window, in open order (one waiting to be reattached included).
        let windows = allWindows.isEmpty ? Array(controllers.values) : allWindows
        for wc in windows {
            let store = wc.store
            let key = String(UInt(bitPattern: ObjectIdentifier(store).hashValue))
            incoming += Self.incomingRows(store: store, doc: ModelID(key), workspace: wc.workspaceName)
            outgoing += Self.outgoingRows(store: store, doc: ModelID(key), workspace: wc.workspaceName)
        }
        // A cue sending keeps the turn it was first seen in; one that stopped is forgotten.
        let sending = Set(outgoing.map(\.id))
        outgoingSince = outgoingSince.filter { sending.contains($0.key) }
        for row in outgoing where outgoingSince[row.id] == nil { outgoingSince[row.id] = TimecodeInputOrder.next() }
        outgoing = outgoing.map {
            TimecodeOutgoingRow(
                id: $0.id, cue: $0.cue, workspace: $0.workspace, code: $0.code, order: outgoingSince[$0.id] ?? 0)
        }
        timecodeStatus.sync(incoming: incoming, outgoing: outgoing)
    }

    /// The store's lists that follow timecode or are synced, in list order.
    static func incomingRows(store: WorkspaceStore, doc: ModelID, workspace: String) -> [TimecodeIncomingRow] {
        guard let model = store.model else { return [] }
        return model.cueLists.compactMap { list in
            let settings = list.timecodeSettings
            let status = store.timecodeInputs[list.id]
            guard settings.sync || status != nil else { return nil }
            let off = store.status?.timecodeInputDisabled == true
            var detail = TimecodeInputText.state(status, settings: settings)
            // First, so that a narrow window keeps it.
            if off { detail = loc("timecodeStatus.inputOff") + " – " + detail }
            let seen = settings.follows ? TimecodeInputText.mismatch(status, format: settings.format) : nil
            if let seen { detail += " – " + TimecodeInputText.mismatchLine(seen: seen, list: settings.format) }
            let share: Double? =
                status?.state == .freewheel && settings.freewheel > 0
                ? (status?.freewheelLeft ?? 0) / settings.freewheel : nil
            return TimecodeIncomingRow(
                id: "\(doc.raw):\(list.id.raw)", list: list.name, workspace: workspace,
                source: sourceText(settings, model: model), state: status?.state, problem: status?.problem,
                code: TimecodeInputText.frame(status, format: settings.format), detail: detail,
                mismatch: seen != nil || off,
                freewheelLeft: share, onStop: settings.onStop,
                order: status?.state == .running || status?.state == .freewheel
                    ? store.timecodeRunSince[list.id] ?? 0 : 0)
        }
    }

    /// The kind and the source in a few words.
    static func sourceText(_ s: TimecodeSyncSettings, model: WorkspaceModel) -> String {
        let kind = loc("timecode.kind.\(s.kind.rawValue)")
        switch s.kind {
        case .mtc:
            return "\(kind) – \(s.midiDevice ?? loc("inspector.io.patchNone"))"
        case .ltc:
            guard let id = s.inputPatch else { return "\(kind) – \(loc("inspector.io.patchNone"))" }
            guard let patch = model.inputPatches.first(where: { $0.id == id }) else {
                return "\(kind) – \(loc("inspector.io.mic.patchGone"))"
            }
            let name = patch.raw["name"]?.stringValue ?? ""
            return "\(kind) – "
                + String(
                    format: loc("timecodeStatus.ltcSource"), name.isEmpty ? loc("settings.audio.untitledPatch") : name,
                    s.channel)
        }
    }

    /// The store's Timecode cues that are running, with the code each sends now.
    static func outgoingRows(store: WorkspaceStore, doc: ModelID, workspace: String) -> [TimecodeOutgoingRow] {
        guard let model = store.model else { return [] }
        var rows: [TimecodeOutgoingRow] = []
        func walk(_ cues: [Cue]) {
            for cue in cues {
                walk(cue.children)
                guard cue.kindType == "timecode", store.cueStates[cue.id]?.state == .running,
                    let spec = TimecodeSpec(kind: cue.raw["kind"])
                else { continue }
                let elapsed = store.progress[cue.id]?.elapsed ?? 0
                var frame = spec.start + spec.rate.frames(forSeconds: max(elapsed, 0))
                if let end = spec.end { frame = min(frame, end) }
                let title = cue.number.map { "\($0) · \(model.listName(cue))" } ?? model.listName(cue)
                rows.append(
                    TimecodeOutgoingRow(
                        id: "\(doc.raw):\(cue.id.raw)", cue: title, workspace: workspace,
                        code: spec.rate.label(of: frame), order: 0))
            }
        }
        for list in model.cueLists { walk(list.cues) }
        return rows
    }
}
