// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A cue list's or cart's own settings read and edited as a cue's (docs/file-format.md section 4.6
/// `settings`): the engine judges them on a stand-in cue, and the inspector shows them on one, so a list's
/// triggers are the cue's Triggers tab and not a copy of it. The stand-in has the list's id, number and
/// name; its edits are made as a cue's (`set_cue_property`) and sent as the list's
/// (`set_cue_list_property`).
enum ListAsCue {
    /// The stand-in's kind for a cue list and for a cart: no cue has either.
    static let listKind = "cue_list"
    static let cartKind = "cart"

    /// Whether `cue` is such a stand-in.
    static func isList(_ cue: Cue) -> Bool { cue.kindType == listKind || cue.kindType == cartKind }

    /// What a list has while it was never set: a new cue's values, the hotkey trigger off.
    private static let defaults: [String: JSONValue] = [
        "armed": .bool(true),
        "triggers": .object(["hotkey": .null, "hotkey_enabled": .bool(false)]),
    ]

    static func cue(_ list: CueList) -> Cue? {
        var raw = defaults
        if case .object(let own)? = list.settings { raw.merge(own) { _, set in set } }
        raw["id"] = .string(list.id.raw)
        raw["name"] = .string(list.name)
        raw["number"] = list.number.map { .string($0) } ?? .null
        raw["kind"] = .object(["type": .string(list.isCart ? cartKind : listKind)])
        return try? Cue(json: .object(raw))
    }

    /// `command` with every `set_cue_property` on one of `lists` (a transaction's included) made the list's
    /// own edit; anything else unchanged.
    static func rewrite(_ command: Command, lists: Set<ModelID>) -> Command {
        func step(_ json: JSONValue) -> JSONValue {
            guard json["type"]?.stringValue == "set_cue_property",
                let id = json["id"]?.stringValue, lists.contains(ModelID(id))
            else { return json }
            var own = json
            own.set("type", .string("set_cue_list_property"))
            return own
        }
        guard command.json["type"]?.stringValue == "transaction", let steps = command.json["commands"]?.arrayValue
        else { return Command(step(command.json)) }
        var json = command.json
        json.set("commands", .array(steps.map(step)))
        return Command(json)
    }
}

extension CueList {
    /// Off, neither a trigger nor a start starts the list; GO on it still works.
    var isArmed: Bool { settings?["armed"] != .bool(false) }
}

extension WorkspaceModel {
    /// The list or cart `id` as a cue the inspector shows; nil when `id` is no list.
    func listAsCue(_ id: ModelID) -> Cue? {
        cueLists.first { $0.id == id }.flatMap(ListAsCue.cue)
    }

    func isList(_ id: ModelID) -> Bool { cueLists.contains { $0.id == id } }

    /// The list GO acts on when nobody has said another: the first that is not a cart, as the engine's.
    var mainList: ModelID? { cueLists.first { !$0.isCart }?.id }
}

extension WorkspaceStore {
    /// The list GO fires when that is not `shown`, the one a view shows; nil when it is.
    func goListElsewhere(notShown shown: ModelID?) -> ModelID? {
        guard let goList, goList != shown, model?.isList(goList) == true else { return nil }
        return goList
    }

    /// That list's name.
    func goListName(notShown shown: ModelID?) -> String? {
        guard let id = goListElsewhere(notShown: shown) else { return nil }
        return model?.cueLists.first { $0.id == id }?.name
    }
}
