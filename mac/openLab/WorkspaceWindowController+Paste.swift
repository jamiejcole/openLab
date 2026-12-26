// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// Edit > Paste Cue Properties (ED-06; QLab 5, manual p. 154): a cue copied, other cues selected, a
/// sheet of the copied cue's properties to set on them. Off in Show Mode, which opens no sheet.
extension WorkspaceWindowController {
    /// The item can be chosen: Edit Mode, a cue on the pasteboard, cues selected in the list the keys are in,
    /// no sheet up on its window.
    var canPasteProperties: Bool {
        !isEditLocked && pasteSheet == nil && keyList.view.window?.attachedSheet == nil
            && !keyList.selectedIDs().isEmpty && editor.clipboardCue != nil
    }

    /// A cue's label for the sheet's one-line title: at most 60 characters, cut in the middle.
    static func shortened(_ label: String, to most: Int = 60) -> String {
        guard label.count > most else { return label }
        let half = (most - 1) / 2
        return String(label.prefix(half)) + "\u{2026}" + String(label.suffix(most - 1 - half))
    }

    /// Opens the sheet for `cues` (the selection when it was chosen: the playhead may move it while
    /// the sheet is up, and the paste is for what the operator chose) on `host`, the window of the list the
    /// command came from (this workspace's window when nil).
    func promptPasteProperties(onto cues: [ModelID], in host: NSWindow? = nil) {
        guard !isEditLocked, pasteSheet == nil, let window = host ?? window, window.attachedSheet == nil,
            let source = editor.clipboardCue, let model = store.model
        else { return NSSound.beep() }
        let targets = cues.compactMap { model.cue($0) }
        let offered = PasteProperty.offered(
            from: source, to: targets, media: store.mediaDurations, model: model)
        guard !targets.isEmpty, !offered.isEmpty else { return NSSound.beep() }
        let name = [source.number, source.displayName].compactMap { $0 }.filter { !$0.isEmpty }
            .joined(separator: " \u{00B7} ")
        let label = Self.shortened(name.isEmpty ? CueKindStyle.kindLabel(source.kindType) : name)
        let title =
            targets.count == 1
            ? String(format: loc("paste.title.one"), label) : String(format: loc("paste.title"), label, targets.count)
        let sheet = PastePropertiesSheet(
            title: title, offered: offered, previous: PastePropertiesSheet.remembered(pasteDefaults),
            defaults: pasteDefaults)
        pasteSheet = sheet
        pasteSheetHost = window
        sheet.window.appearance = window.appearance
        sheet.onDone = { [weak self] ticked in
            guard let self else { return }
            pasteSheet = nil
            guard let ticked else { return }
            PastePropertiesSheet.remember(ticked, in: pasteDefaults)
            Task { await self.editor.pasteProperties(ticked, from: source, onto: cues) }
        }
        if let presentSheet { return presentSheet(sheet.window) }
        StandBack.beginSheet(sheet.window, on: window) { sheet.cancel() }
    }

    /// Tools > Paste Levels: the copied cue's levels onto the selected cues at once, without the sheet.
    var canPasteLevels: Bool {
        guard !isEditLocked, let source = editor.clipboardCue, let model = store.model else { return false }
        let targets = keyList.selectedIDs().compactMap { store.cueByID($0) }
        // The sheet offers a category only when every selected cue takes it; this one goes onto those that do.
        return targets.contains {
            PasteProperty.levels.applies(from: source, to: $0, media: store.mediaDurations, model: model)
        }
    }

    /// Tools > Take Levels from Target and Take Geometry from Target: what the Fade's inspector buttons do. Off
    /// while a list window is key: the inspector shows the cue selected in this window, not the one there.
    var canTakeLevelsFromTarget: Bool {
        !isEditLocked && keyList === cueList && inspector.canSetFadeLevelsFromTarget
    }
    var canTakeGeometryFromTarget: Bool {
        !isEditLocked && keyList === cueList && inspector.canSetFadeGeometryFromTarget
    }

    func takeLevelsFromTarget() {
        guard canTakeLevelsFromTarget else { return NSSound.beep() }
        inspector.setFadeLevelsFromTarget()
    }

    func takeGeometryFromTarget() {
        guard canTakeGeometryFromTarget else { return NSSound.beep() }
        inspector.setFadeGeometryFromTarget()
    }

    /// Tools > Revert Fade Action: the last runs of the Fade cues selected in the list the keys are
    /// in, undone on their targets, by the engine (it alone knows what each changed and what has changed
    /// since). Not an edit of the show, so Show Mode keeps it; a Fade that has not run is left as it is.
    var canRevertFade: Bool { !selectedFades.isEmpty }

    private var selectedFades: [ModelID] {
        guard store.model != nil else { return [] }
        return keyList.selectedIDs().filter { store.cueByID($0)?.kindType == "fade" }
    }

    func revertFade() {
        let fades = selectedFades
        guard !fades.isEmpty else { return NSSound.beep() }
        if store.refuses(store.controlRefusal) { return NSSound.beep() }
        let answers = store.press(fades.map { .revertFade(cue: $0) })
        Task {
            for case .failure(let e) in await answers.value ?? [] {
                // Refused or undelivered: a beep and a show-log line, as for any transport action.
                NSSound.beep()
                if store.isRemote { return store.tellRefusal(e) }
                _ = store.receive(
                    .log(.error, String(format: loc("error.transportFailed"), EngineSession.describe(e))))
            }
        }
    }

    /// Tools > Paste Fade Shape: the copied cue's fade shape onto the selected cues at once, without the sheet.
    var canPasteFadeShape: Bool {
        guard !isEditLocked, let source = editor.clipboardCue, let model = store.model else { return false }
        return keyList.selectedIDs().compactMap { store.cueByID($0) }.contains {
            PasteProperty.integratedFade.applies(from: source, to: $0, media: store.mediaDurations, model: model)
        }
    }

    func pasteFadeShape() {
        guard canPasteFadeShape, let source = editor.clipboardCue else { return NSSound.beep() }
        let cues = keyList.selectedIDs()
        Task { await editor.pasteProperties([.integratedFade], from: source, onto: cues) }
    }

    func pasteLevels() {
        guard canPasteLevels, let source = editor.clipboardCue else { return NSSound.beep() }
        let cues = keyList.selectedIDs()
        Task { await editor.pasteProperties([.levels], from: source, onto: cues) }
    }
}
