// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import Foundation

/// The edits of the audio effects of cues and of patches' outputs, from the inspector's tab, the patch editors
/// and the effect windows of one workspace: sends each, and holds the ones the engine has not answered, so
/// every view shows the effects as they were last set and a drag never springs back.
@MainActor
final class EffectEdits {
    let store: WorkspaceStore
    /// The effects of a cue or an output as shown changed other than by the model: an edit sent, answered or
    /// refused.
    let changed = PassthroughSubject<EffectHolder, Never>()
    /// The words of a refused or failed edit.
    let refused = PassthroughSubject<(holder: EffectHolder, text: String), Never>()
    private enum Change {
        case effects(EffectEdit)
        /// How many channels go through an output's effects together.
        case channels(Int)
    }
    private struct Waiting {
        let number: Int
        let holder: EffectHolder
        let change: Change
    }
    private var waiting: [Waiting] = []
    private var inFlight: [Int: Task<Void, Never>] = [:]
    private var sent = 0
    /// Edits refused so far, so a caller that waits for the answers knows whether one was.
    private(set) var refusals = 0
    /// Template types whose first edit, which also stores the template, is not answered yet.
    private var templateSetups = Set<String>()

    init(store: WorkspaceStore) { self.store = store }

    /// The cue `id`, or the template a Cue Templates page shows under it.
    func cue(_ id: ModelID) -> Cue? {
        if let cue = store.model?.cue(id) { return cue }
        guard let kind = templateKind(id), let model = store.model else { return nil }
        return CueTemplates.shown(kind, in: model)
    }

    private func templateKind(_ id: ModelID) -> String? {
        CueTemplates.order.map(\.wireType).first { CueTemplates.id(for: $0) == id }
    }

    /// The effects of `cue` with every unanswered edit made to them.
    func effects(of cue: ModelID) -> [CueEffect] {
        waiting.reduce(CueEffect.list(of: self.cue(cue))) { list, held in
            guard held.holder == .cue(cue), case .effects(let edit) = held.change else { return list }
            return edit.applied(to: list)
        }
    }

    /// The patch `id` with every unanswered edit of its outputs' effects and pairs made to it; nil once it has
    /// gone.
    func patch(_ id: ModelID) -> JSONValue? {
        guard let raw = store.model?.patches.first(where: { $0.id == id })?.raw else { return nil }
        return waiting.reduce(raw) { patch, held in
            guard case .output(id, let place) = held.holder, var chain = OutputChain.of(patch, at: place) else {
                return patch
            }
            switch held.change {
            case .effects(let edit): chain.effects = edit.applied(to: chain.effects)
            case .channels(let count): chain.channels = count
            }
            return chain.placed(in: patch, at: place)
        }
    }

    /// The effects of `holder` with every unanswered edit made to them.
    func effects(of holder: EffectHolder) -> [CueEffect] {
        switch holder {
        case .cue(let id): return effects(of: id)
        case .output(let id, let place): return patch(id).flatMap { OutputChain.of($0, at: place) }?.effects ?? []
        }
    }

    private func isThere(_ holder: EffectHolder) -> Bool {
        switch holder {
        case .cue(let id): return cue(id) != nil
        case .output(let id, let place): return patch(id).flatMap { OutputChain.of($0, at: place) } != nil
        }
    }

    /// Sends `edits` to the effects of `holder`. Every edit with the same `gesture` is one undo step. Nothing is
    /// sent in Show Mode, or for a cue or an output that has gone.
    func send(_ edits: [EffectEdit], to holder: EffectHolder, gesture: String? = nil) {
        guard !store.showMode, isThere(holder) else { return }
        for edit in edits { send(.effects(edit), to: holder, gesture: gesture) }
        if !edits.isEmpty { changed.send(holder) }
    }

    func send(_ edits: [EffectEdit], to cue: ModelID, gesture: String? = nil) {
        send(edits, to: .cue(cue), gesture: gesture)
    }

    /// Has `count` channels (1, or 2 with the next output) go through the effects of an output of `patch`.
    func setChannels(_ count: Int, of patch: ModelID, at place: PatchPlace) {
        let holder = EffectHolder.output(patch, place)
        guard !store.showMode, isThere(holder) else { return }
        send(.channels(count), to: holder, gesture: nil)
        changed.send(holder)
    }

    private func command(_ change: Change, to holder: EffectHolder) -> Command {
        switch holder {
        case .cue(let id):
            // Only an output has channels (`setChannels`).
            guard case .effects(let edit) = change else { return Command(.null) }
            return Command(
                .object(["type": .string("set_cue_property"), "id": .string(id.raw), "property": edit.property]))
        case .output(let id, let place):
            var property: JSONValue
            switch change {
            case .effects(let edit): property = edit.property
            case .channels(let count):
                property = .object(["type": .string("channels"), "value": .int(Int64(count))])
            }
            property.set("at", place.json)
            return .setPatchProperty(id, property.objectValue ?? [:])
        }
    }

    private func send(_ change: Change, to holder: EffectHolder, gesture: String?) {
        sent += 1
        let number = sent
        waiting.append(Waiting(number: number, holder: holder, change: change))
        let command = self.command(change, to: holder)
        var kind: String?
        if case .cue(let id) = holder, store.model?.cue(id) == nil { kind = templateKind(id) }
        inFlight[number] = Task { [weak self, kind] in
            guard let self else { return }
            let outcome = await store.send(command: templated(command, kind: kind), coalesce: gesture)
            if let kind { templateSetups.remove(kind) }
            // Answered: the model holds the edit already, or the engine refused it.
            waiting.removeAll { $0.number == number }
            inFlight[number] = nil
            if case .failure(let error) = outcome {
                refusals += 1
                if case .engine = error {
                    let text = String(format: loc("inspector.refused"), FailureText.editReason(error))
                    refused.send((holder, text))
                } else {
                    refused.send((holder, loc("inspector.failed")))
                }
            }
            changed.send(holder)
        }
    }

    /// `command` as an edit of the template of `kind`: the first one also stores the template.
    private func templated(_ command: Command, kind: String?) -> Command {
        guard let kind, let model = store.model else { return command }
        let setsUp = !templateSetups.contains(kind) && CueTemplates.stored(kind, in: model) == nil
        if setsUp { templateSetups.insert(kind) }
        return CueTemplates.rewrite(command, wireType: kind, model: model, setUp: setsUp)
    }

    /// Waits until the engine has answered every edit sent; false when it refused one meanwhile.
    func settle() async -> Bool {
        let before = refusals
        while let task = inFlight.values.first { await task.value }
        return refusals == before
    }

    private static var gestures = 0
    /// A key for one drag's edits, of no other drag, launch or client.
    static func gesture(_ effect: String) -> String {
        gestures += 1
        return "effect:\(effect):\(InspectorViewController.launchToken):\(gestures)"
    }
}
