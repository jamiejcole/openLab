// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// A workspace's open cue (started when it opens) and close cue (offered before it closes): the
/// General settings' two start-cue rows (QLab 5, manual p. 100). Neither ever stops an open or a
/// close: a cue that is gone, disarmed or broken, or an engine that does not answer, gives a notice
/// in the footer and the log and the workspace goes on.
extension AppController {
    /// Control and Option are held: the open cue is kept from starting this time.
    var skipKeysHeld: Bool { heldModifiers().isSuperset(of: [.control, .option]) }

    // MARK: Open cue

    /// Queues the open cue of the workspace `doc`, just opened. The queue holds one at a time, in the
    /// order the workspaces opened; the open itself has returned and nothing waits for it.
    func startOpenCue(of doc: ModelID, skipped: Bool) {
        let before = openCueChain
        openCueChain = Task { [weak self] in
            await before?.value
            await self?.runOpenCue(of: doc, skipped: skipped)
        }
    }

    private func runOpenCue(of doc: ModelID, skipped: Bool) async {
        guard let store = session.stores[doc] else { return }
        func notify(_ text: String, _ error: Bool) {
            controllers[ObjectIdentifier(store)]?.quietNotice(text, error: error)
        }
        guard await modelArrived(store) else {
            // Still open but its show never came: whether it has an open cue cannot be known, so say
            // that nothing was started rather than leave the operator expecting a cue.
            if session.stores[doc] === store { notify(loc("openCue.noModel"), true) }
            return
        }
        let state = store.startCue(.open)
        guard state != .off else { return }
        guard case .cue(let cue, let number) = state else { return notify(loc("openCue.gone"), true) }
        if skipped { return notify(String(format: loc("openCue.skipped"), number), false) }
        if let why = Self.cannotStart(cue, in: store, disarmed: "openCue.disarmed", broken: "openCue.broken") {
            return notify(String(format: loc(why), number), true)
        }
        if launchPreferences.askBeforeOpenCue,
            !alerts.confirmRunOpenCue(workspace: name(of: doc), cue: number)
        {
            return
        }
        // The workspace may have been closed while the question was up.
        guard session.stores[doc] === store else { return }
        if case .failure(let e) = await store.transport(.start(cue: cue)) {
            notify(String(format: loc("openCue.failed"), number, describe(e)), true)
        }
    }

    /// The model arrives with the snapshot, a moment after the open returns. Bounded: an engine that
    /// does not answer must not leave the open cue waiting for ever.
    private func modelArrived(_ store: WorkspaceStore) async -> Bool {
        if store.model != nil { return true }
        // Cancelled when the bound passes, so the wait does not hold the store after it closes.
        let arrived: Bool? = await bounded(cancelOnTimeout: true) {
            for await model in store.$model.values where model != nil { return true }
            return false
        }
        return arrived == true
    }

    /// Why the cue would not run, as the localisation key of the notice; nil: it can. A disarmed cue is
    /// passed over by a GO and by a start; one with problems the engine already reported is broken.
    static func cannotStart(_ cue: ModelID, in store: WorkspaceStore, disarmed: String, broken: String) -> String? {
        if store.model?.cue(cue)?.raw["armed"] == .bool(false) { return disarmed }
        if store.cueStates[cue]?.state == .broken || store.problems[cue]?.isEmpty == false { return broken }
        return nil
    }

    // MARK: Close cue

    /// A workspace with a close cue that can be offered: the cue and the number the question names.
    struct CloseCueOffer: Equatable {
        let doc: ModelID
        let cue: ModelID
        let number: String
    }

    /// The close cue of `doc` to offer, if it has one that can run. A cue that is gone, disarmed or
    /// broken is not offered, and the footer and the log say so.
    func closeCueOffer(of doc: ModelID) -> CloseCueOffer? {
        guard let store = session.stores[doc] else { return nil }
        func say(_ key: String, _ number: String?) {
            let text = number.map { String(format: loc(key), $0) } ?? loc(key)
            controllers[ObjectIdentifier(store)]?.quietNotice(text, error: true)
        }
        switch store.startCue(.close) {
        case .off: return nil
        case .missing:
            say("closeCue.gone", nil)
            return nil
        case .cue(let cue, let number):
            if let why = Self.cannotStart(cue, in: store, disarmed: "closeCue.disarmed", broken: "closeCue.broken") {
                say(why, number)
                return nil
            }
            return CloseCueOffer(doc: doc, cue: cue, number: number)
        }
    }

    /// Asks what to do about the close cue. nil: cancelled, nothing started. Otherwise whether to run it.
    /// The workspace's window is brought forward first.
    func askCloseCue(_ offer: CloseCueOffer) -> Bool? {
        show(offer.doc)
        let store = session.stores[offer.doc]
        let context = CloseCueContext(
            playing: store.map(isPlaying) ?? false, showMode: windows[offer.doc]?.isShowMode == true)
        switch alerts.closeCueQuestion(workspace: name(of: offer.doc), cue: offer.number, context: context) {
        case .run: return true
        case .closeWithout: return false
        case .cancel: return nil
        }
    }

    /// Starts the close cue and waits for it to end (at most the app's bound), so a cue that fades or
    /// sends a message is not cut off by the close. A refusal is a notice; the close goes on.
    func runCloseCue(_ offer: CloseCueOffer) async {
        guard let store = session.stores[offer.doc] else { return }
        let before = store.played.contains(offer.cue)
        switch await store.transport(.start(cue: offer.cue)) {
        case .failure(let e):
            controllers[ObjectIdentifier(store)]?.quietNotice(
                String(format: loc("closeCue.failed"), offer.number, describe(e)), error: true)
        case .success:
            // Cancelled when the bound passes: a cue that runs on must not keep the closed
            // workspace's store watched, and so held, for as long as the app runs.
            _ = await bounded(cancelOnTimeout: true) {
                await Self.awaitEnd(of: offer.cue, in: store, playedBefore: before)
            }
        }
    }

    /// Returns once `cue` has been seen to play and is not live any more, or when cancelled (the
    /// publishers' sequence ends then).
    private static func awaitEnd(of cue: ModelID, in store: WorkspaceStore, playedBefore: Bool) async {
        var seenLive = false
        for await (states, played) in store.$cueStates.combineLatest(store.$played).values {
            let live = states[cue]?.state.isActive == true
            seenLive = seenLive || live
            if !live, playedBefore ? seenLive : played.contains(cue) { return }
        }
    }
}
