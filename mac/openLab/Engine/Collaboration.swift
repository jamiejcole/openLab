// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

// Collaboration (NET-06): the types of its requests and messages (docs/protocol.md "Collaboration";
// Rust: openlab-core's collab.rs, settings.rs and protocol/server.rs).

/// What a computer may do in a show it has joined. Edit and Control need View.
struct CollabRights: Hashable, Sendable, Codable {
    var view: Bool
    var edit: Bool
    var control: Bool

    static let viewOnly = CollabRights(view: true, edit: false, control: false)

    /// What can be chosen of these, the least first.
    var choices: [CollabRights] {
        var sets = [Self.viewOnly]
        if edit { sets.append(CollabRights(view: true, edit: true, control: false)) }
        if sets.last != self { sets.append(self) }
        return sets
    }
}

/// What to change of a computer's rights: each one named is given or taken away, a nil one stays as it is.
struct RightsChange: Hashable, Sendable, Codable {
    var view: Bool?
    var edit: Bool?
    var control: Bool?

    /// `now` with the change made.
    func of(_ now: CollabRights) -> CollabRights {
        CollabRights(view: view ?? now.view, edit: edit ?? now.edit, control: control ?? now.control)
    }
}

/// Who may join a workspace of ours from another computer. The rights and the list are this Mac's,
/// for every show shared on it.
struct CollaborationState: Hashable, Sendable, Decodable {
    let sharing: Bool
    /// The addresses to type on the other computer; empty while the workspace is not shared.
    let addresses: [String]
    /// Why nobody can join although it is shared (the port is taken).
    let error: String?
    let code: JoinCode?
    let guests: [GuestEntry]
    /// Whether a new computer waits to be let in.
    let askFirst: Bool
    /// The computers that wait for an answer to join this show, the first first.
    let asking: [AskingGuest]

    private enum CodingKeys: String, CodingKey {
        case sharing, addresses, error, code, guests, asking
        case askFirst = "ask_first"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sharing = try c.decode(Bool.self, forKey: .sharing)
        addresses = try c.decodeIfPresent([String].self, forKey: .addresses) ?? []
        error = try c.decodeIfPresent(String.self, forKey: .error)
        code = try c.decodeIfPresent(JoinCode.self, forKey: .code)
        guests = try c.decode([GuestEntry].self, forKey: .guests)
        askFirst = try c.decodeIfPresent(Bool.self, forKey: .askFirst) ?? false
        asking = try c.decodeIfPresent([AskingGuest].self, forKey: .asking) ?? []
    }
}

/// A computer that gave the right code and waits to be let in. Nothing of it is kept.
struct AskingGuest: Hashable, Sendable, Decodable {
    let key: String
    /// The name it gave itself.
    let name: String
    let address: String
}

/// The code a new computer joins with, good for one; another replaces it after `expiresIn` seconds.
struct JoinCode: Hashable, Sendable, Decodable {
    let code: String
    let expiresIn: UInt32
    enum CodingKeys: String, CodingKey {
        case code
        case expiresIn = "expires_in"
    }
}

/// A computer that has joined a show here and was not forgotten.
struct GuestEntry: Hashable, Sendable, Decodable {
    let key: String
    let name: String
    /// The rights it was given; in Show Mode it has View alone.
    let rights: CollabRights
    /// Where it is joined to this workspace from; nil: it is not joined now.
    let address: String?
}

/// What one person on a shared show has selected.
struct PersonSelection: Hashable, Sendable, Decodable {
    /// 0 is the show computer's operator.
    let person: UInt64
    /// The name that person's computer gave itself; nil: the show computer.
    let name: String?
    /// Which colour stands for them, the same on every computer.
    let colour: UInt8
    let cues: [ModelID]
}

/// Whose action moved a playhead, a GO included.
enum HeadMover: Hashable, Sendable, Decodable {
    /// Somebody at this computer; at the show computer its consoles too.
    case you
    /// Another person, by their number (`PersonSelection.person`).
    case person(UInt64)

    private enum CodingKeys: String, CodingKey { case person }

    init(from decoder: Decoder) throws {
        if let c = try? decoder.container(keyedBy: CodingKeys.self) {
            self = .person(try c.decode(UInt64.self, forKey: .person))
            return
        }
        let word = try decoder.singleValueContainer().decode(String.self)
        guard word == "you" else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "by \(word)"))
        }
        self = .you
    }
}

/// A computer whose show this one has joined.
struct CollabHost: Hashable, Sendable, Decodable {
    let key: String
    let name: String
    let address: String
}

/// A show another computer shares, to choose from.
struct SharedShow: Hashable, Sendable, Decodable {
    let workspaceId: ModelID
    let name: String
    enum CodingKeys: String, CodingKey {
        case name
        case workspaceId = "workspace_id"
    }
}

/// A show another computer announces on the local network. All of it is what that computer says; the link
/// checks the code or the key.
struct FoundShow: Hashable, Sendable, Decodable {
    /// What it is announced as: the same for as long as it is shared.
    let tag: String
    /// With a number behind it when another entry would read the same.
    let name: String
    let computer: String
    let address: String
    /// It claims to be a computer this one has joined before. Nobody has checked that.
    let known: Bool
    /// Joining it will be refused: its openLab is another version.
    let otherVersion: Bool
    /// The entry: the same tag from another address may be somebody else's.
    var entry: String { "\(tag) \(address)" }
    enum CodingKeys: String, CodingKey {
        case tag, name, computer, address, known
        case otherVersion = "other_version"
    }
}

/// How the search for shows goes, for when none is found.
enum ShowFindState: String, Hashable, Sendable, Decodable {
    case looking
    /// No answer for some seconds.
    case nothingFound = "nothing_found"
    /// This Mac is on no network.
    case noNetwork = "no_network"
    /// This Mac cannot search.
    case unavailable
}

/// A workspace that is another computer's, as this one has joined it.
struct RemoteShowState: Hashable, Sendable, Decodable {
    /// The show computer's name.
    let host: String
    /// Its key, as in the list of computers joined (`CollabHost`).
    let key: String
    let address: String
    /// What we may do now: Edit and Control are off in Show Mode and while the link is down.
    let rights: CollabRights
    let link: RemoteLink
    /// What we were given, where that is more: Show Mode has not taken it away for good.
    var given: CollabRights?
    /// What the show computer gave us, where fewer were chosen here: `rights` and `given` are of those then.
    var allowed: CollabRights?
}

/// How the link to the show computer is.
enum RemoteLink: Hashable, Sendable, Decodable {
    enum End: String, Hashable, Sendable, Decodable {
        case showClosed = "show_closed"
        case accessEnded = "access_ended"
        /// Joining again needs a code.
        case forgotten
        // It dropped, and could not be got back:
        /// the engine has stopped trying,
        case unreachable
        /// another computer answers at that address,
        case hostChanged = "host_changed"
        /// the show computer has another openLab version now,
        case otherVersion = "other_version"
        /// or takes no more computers.
        case refused
        /// This computer joined that show computer again.
        case replaced
    }

    case connected
    /// It dropped and the engine tries again by itself.
    case retrying
    /// It is over; `closed` follows.
    case ended(End)

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        switch try c.decode(String.self, forKey: "type") {
        case "connected": self = .connected
        case "retrying": self = .retrying
        case "ended": self = .ended(try c.decode(End.self, forKey: "reason"))
        case let other:
            throw DecodingError.dataCorrupted(.init(codingPath: c.codingPath, debugDescription: "link \(other)"))
        }
    }
}
