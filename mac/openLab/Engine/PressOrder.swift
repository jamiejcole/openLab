// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A doc's runtime `seq` once an action was handled there.
struct DocSeq: Hashable, Sendable, Decodable {
    let doc: ModelID
    let seq: UInt64

    init(doc: ModelID, seq: UInt64) { (self.doc, self.seq) = (doc, seq) }

    private enum Key: String, CodingKey { case doc, seq }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        doc = ModelID(doc: try c.decode(UInt64.self, forKey: .doc))
        seq = try c.decode(UInt64.self, forKey: .seq)
    }
}

/// The starts and Escs whose order in the engine is not known yet, as they were pressed, each named by `Sent`.
///
/// An Esc goes on a connection of its own, so the engine can carry it out before a start pressed ahead of it,
/// which would then play on. Its answers name the place of each in the workspace's order of events (`seq`).
/// Those are compared here, never the order in which the answers come.
struct PressOrder<Sent: Hashable> {
    private struct Entry {
        var sent: Sent
        let isEsc: Bool
        /// An Esc: the workspaces it was sent to again.
        var again: Set<ModelID> = []
        var acted: [DocSeq]?
        /// Its answer is overdue: nothing waits for it, though it is still compared if it comes.
        var isLate = false
    }
    private var entries: [Entry] = []

    var isEmpty: Bool { entries.isEmpty }

    /// Whether every Esc and every start before one is answered, or overdue.
    var isSettled: Bool {
        let last = entries.lastIndex(where: \.isEsc).map { $0 + 1 } ?? 0
        return entries.prefix(last).allSatisfy { $0.acted != nil || $0.isLate }
    }

    /// The starts with no answer yet.
    var unansweredStarts: [Sent] { entries.filter { !$0.isEsc && $0.acted == nil }.map(\.sent) }

    mutating func pressed(_ sent: Sent, isEsc: Bool) {
        entries.append(Entry(sent: sent, isEsc: isEsc))
        prune()
    }

    /// The engine's answer came. Gives the workspaces to which an Esc is to be sent again, once for each time:
    /// they have a start that was pressed before that Esc and carried out after it. (With the same `seq` the
    /// later one changed nothing, so once more does no harm.)
    mutating func acted(_ sent: Sent, _ acted: [DocSeq]) -> [ModelID] {
        if let at = entries.firstIndex(where: { $0.sent == sent }) { entries[at].acted = acted }
        var stop: [ModelID] = []
        for (at, entry) in entries.enumerated() where entry.isEsc {
            guard let esc = entry.acted else { continue }
            for start in entries.prefix(at).filter({ !$0.isEsc }).flatMap({ $0.acted ?? [] })
            where esc.contains(where: { $0.doc == start.doc && start.seq >= $0.seq }) {
                if entries[at].again.insert(start.doc).inserted { stop.append(start.doc) }
            }
        }
        prune()
        return stop
    }

    /// The Escs out were sent to `docs` again already.
    mutating func sentAgain(to docs: [ModelID]) {
        for at in entries.indices where entries[at].isEsc { entries[at].again.formUnion(docs) }
    }

    /// Refused, or can no longer be read.
    mutating func gone(where which: (Sent) -> Bool) {
        entries.removeAll { which($0.sent) }
        prune()
    }

    /// An Esc goes out once more, in its old place.
    mutating func resent(_ old: Sent, as new: Sent) {
        if let at = entries.firstIndex(where: { $0.sent == old }) { entries[at].sent = new }
    }

    mutating func overdue(_ sent: Sent) {
        if let at = entries.firstIndex(where: { $0.sent == sent }) { entries[at].isLate = true }
    }

    /// Forgets what is answered and has nothing left to be compared with.
    private mutating func prune() {
        let all = entries
        entries = all.enumerated().filter { at, entry in
            let others = entry.isEsc ? all[..<at] : all[(at + 1)...]
            return entry.acted == nil || others.contains { $0.isEsc != entry.isEsc && $0.acted == nil }
        }.map(\.element)
    }
}
