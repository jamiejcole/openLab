// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import os

/// What an operator is told when a request to the engine fails: what did not happen, to which
/// workspace, and what to do next, chosen by the engine's error code (`docs/protocol.md`). The
/// engine's own English message is for the log: it quotes paths, parser errors and OS text.
/// The one message an operator is meant to read as the engine wrote it is a refused edit's
/// reason (`command_refused`).
enum FailureText {
    enum Action: String {
        case open, save, close, recover, discardAutosave, restore
    }

    /// The cases the words differ on.
    enum Kind: String {
        case tooNew, damaged, notFound, unreadable, alreadyOpen, busy, notConnected, timeout, overdue, other
    }

    static func kind(_ e: EngineError) -> Kind {
        switch e {
        case .notConnected, .disconnected: return .notConnected
        case .timeout: return .timeout
        case .engine(let code, _):
            switch code {
            case .showFileTooNew: return .tooNew
            case .badShowFile: return .damaged
            case .notFound: return .notFound
            case .io: return .unreadable
            case .alreadyOpen: return .alreadyOpen
            case .commandRefused: return .busy
            case .overdue: return .overdue
            default: return .other
            }
        default: return .other
        }
    }

    /// Two paragraphs, a headline and what to do: `AppKitAlerts` shows them as an alert's message
    /// and its detail. `name` is the workspace the request was for, nil when there is none yet.
    static func message(_ action: Action, name: String?, _ e: EngineError) -> String {
        log(action, e)
        let headline =
            name.flatMap { $0.isEmpty ? nil : $0 }.map { String(format: loc("error.\(action.rawValue).title"), $0) }
            ?? loc("error.\(action.rawValue).title.unnamed")
        return headline + paragraphBreak + detail(action, e)
    }

    /// The same on one line, for the footer, the launcher and the log.
    static func oneLine(_ action: Action, name: String?, _ e: EngineError) -> String {
        oneLine(message(action, name: name, e))
    }

    static func oneLine(_ message: String) -> String {
        message.replacingOccurrences(of: paragraphBreak, with: " ")
    }

    static let paragraphBreak = "\n\n"

    /// What to do, for `action` and the error: the action's own wording, else the common one.
    static func detail(_ action: Action, _ e: EngineError) -> String {
        if let text = RemoteText.reason(e) { return text }
        let kind = kind(e)
        return specific("error.\(action.rawValue).\(kind.rawValue)") ?? common(kind)
    }

    /// The reason for a failure with no action of its own (a refused edit, a command that did not
    /// reach the engine): a refusal's reason as the engine states it, else the common words.
    static func detail(_ e: EngineError) -> String {
        if let text = RemoteText.reason(e) { return text }
        if case .engine(.commandRefused, let message) = e, !message.isEmpty { return refusalReason(message) }
        log(nil, e)
        return common(kind(e))
    }

    /// Why an edit was not made, to follow "That change was not made:": a refused edit's reason as the engine
    /// states it, else the common words for the error. A frame the engine could not read (`bad_request`,
    /// `unknown_message`) is the app's own fault; its parser text goes to the log, never to the operator.
    static func editReason(_ e: EngineError) -> String {
        if case .engine(.commandRefused, let message) = e, !message.isEmpty { return message }
        return detail(e)
    }

    /// A refusal's reason as the engine states it, less the lead-in and the ids it names the cue by:
    /// the operator is told what is wrong with the edit, not which record.
    static func refusalReason(_ message: String) -> String {
        var text = message
        for lead in ["cue values are invalid: ", "values are invalid: "] where text.hasPrefix(lead) {
            text.removeFirst(lead.count)
        }
        if let ids = idPrefix {
            text = ids.stringByReplacingMatches(
                in: text, range: NSRange(text.startIndex..., in: text), withTemplate: "")
        }
        return ProblemText.sentence(text.prefix(1).uppercased() + text.dropFirst())
    }

    /// Why an output device was refused, naming it: a device the engine cannot find is said to be
    /// not connected, with what to do; anything else as `detail(_:)` says it.
    static func device(_ name: String, _ e: EngineError) -> String {
        if case .engine(.notFound, _) = e { return String(format: loc("error.device.notFound"), name) }
        return detail(e)
    }

    /// The reason at the end of the engine's words for a failure ("could not listen on
    /// 0.0.0.0:53000: it is already in use"), less the system's error number, starting lower case
    /// so it reads inside a sentence: "it is already in use".
    static func osReason(_ text: String) -> String {
        var out = text.components(separatedBy: ": ").last ?? text
        if let r = out.range(of: #"\s*\(os error -?\d+\)"#, options: .regularExpression) { out.removeSubrange(r) }
        out = out.trimmingCharacters(in: .whitespaces)
        guard let first = out.first, out.dropFirst().first?.isLowercase ?? true else { return out }
        return first.lowercased() + out.dropFirst()
    }

    private static let idPrefix = try? NSRegularExpression(
        pattern: "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}: ")

    private static func common(_ kind: Kind) -> String { loc("error.common.\(kind.rawValue)") }

    private static func specific(_ key: String) -> String? { ProblemText.text(for: key) }

    private static func log(_ action: Action?, _ e: EngineError) {
        engineLog.error(
            "\(action?.rawValue ?? "request", privacy: .public) failed: \(String(describing: e), privacy: .public)")
    }

    /// The part of a `message` before its detail: an alert's message text.
    static func headline(of message: String) -> String {
        message.components(separatedBy: paragraphBreak).first ?? message
    }

    /// The part of a `message` after its headline, if it has one: an alert's informative text.
    static func informative(of message: String) -> String? {
        guard let r = message.range(of: paragraphBreak) else { return nil }
        return String(message[r.upperBound...])
    }
}
