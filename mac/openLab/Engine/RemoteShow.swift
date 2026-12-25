// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Why something asked for in another computer's show was not done, in words for its window. `code`: what the
/// refusal rests on, so that it goes once that is over (`WorkspaceStore.stillHolds`); nil: it stays its time.
struct RemoteRefusal: Equatable {
    var code: ErrorCode?
    var text: String
}

/// A show on another computer (NET-06, docs/protocol.md "Collaboration"): what may be done in it from
/// here, and why not. The show computer decides; what is known to be refused is not sent, so the operator
/// is told at once and nothing asked for while the link is down can happen later.
extension WorkspaceStore {
    /// The show is another computer's.
    var isRemote: Bool { joined || remote != nil }

    /// The show computer cannot be reached, or has not said yet what is allowed: what is shown is what it last was.
    var isLinkDown: Bool { isRemote && remote?.link != .connected }

    /// The show is in Show Mode, by its document or by the rights that holds back: the two are told one after
    /// the other, and what is said between them is to be right too.
    var isShowModeThere: Bool { document?.showMode == true || remote?.given != nil }

    /// Why no cue can be edited here; nil: they can, as ever in a show of ours.
    var editRefusal: ErrorCode? { refusal(lacking: .needsEdit) { $0.edit } }

    /// Why nothing can be started, stopped or moved to here; nil: it can.
    var controlRefusal: ErrorCode? { refusal(lacking: .needsControl) { $0.control } }

    /// Why a cue's notes and flag cannot be changed here, which View alone allows; nil: they can. In Show
    /// Mode they are locked, as they are on the show computer.
    var noteRefusal: ErrorCode? {
        guard isRemote, !isShowModeThere else { return isRemote ? .showModeViewOnly : nil }
        return refusal(lacking: .noAccess) { $0.view }
    }

    private func refusal(lacking code: ErrorCode, _ has: (CollabRights) -> Bool) -> ErrorCode? {
        guard isRemote else { return nil }
        // Before the first `remote_show` nothing is known to be allowed.
        guard let remote, remote.link == .connected else { return .hostUnreachable }
        // Rights told before the mode are no longer in force. View alone stays.
        if code != .noAccess, isShowModeThere { return .showModeViewOnly }
        return has(remote.rights) ? nil : code
    }

    /// True with a reason, which the window then says; false with none.
    func refuses(_ code: ErrorCode?) -> Bool {
        guard let code else { return false }
        tellRefusal(.engine(code: code, message: ""))
        return true
    }

    /// Says why something asked of the show computer was not done.
    func tellRefusal(_ error: EngineError) {
        var code: ErrorCode?
        if case .engine(let c, _) = error { code = c }
        refused.send(RemoteRefusal(code: code, text: RemoteText.reason(error) ?? FailureText.detail(error)))
    }

    /// Whether a refusal shown is still true, now that the rights, the link or the show's mode may have changed.
    /// One that tells what happened to a single press (too late, a file) stays true.
    func stillHolds(_ code: ErrorCode?) -> Bool {
        if code == .hostUnreachable { return isLinkDown }
        if code == .needsEdit { return editRefusal == code }
        if code == .needsControl { return controlRefusal == code }
        if code == .noAccess { return noteRefusal == code }
        if code == .showModeViewOnly { return isShowModeThere && !isLinkDown }
        return true
    }

    /// Why no file of the show's folder can be chosen from here, in words; nil: it can, as ever in a show of ours.
    var filesRefusal: String? {
        guard isRemote else { return nil }
        if let code = editRefusal { return RemoteText.reason(.engine(code: code, message: "")) }
        return document?.path == nil ? loc("showFiles.noFolder") : nil
    }

    /// Why the file `media` of a cue cannot be cleared from here; nil: it can. One from outside the show folder
    /// could not be chosen again.
    func clearRefusal(_ media: String) -> String? {
        guard isRemote else { return nil }
        return filesRefusal ?? (media.hasPrefix(":/") ? loc("collab.file.outside") : nil)
    }

    /// A file of this Mac is of no use to another computer's show: says so. False for a show of ours.
    func refusesFiles() -> Bool {
        guard isRemote else { return false }
        refused.send(RemoteRefusal(text: loc("collab.files")))
        return true
    }

    /// The playhead and the selection move together: by the show's setting on the show computer, by this
    /// window's own choice elsewhere, while it may run cues.
    var locksPlayhead: Bool {
        isRemote ? followsHere && controlRefusal == nil : isOn(.lockPlayhead) != false
    }

    /// Somebody at another computer is on this show, so who has what selected matters.
    var othersHere: Bool {
        isRemote ? !isLinkDown : collaboration?.guests.contains { $0.address != nil } == true
    }

    /// Another person can edit this show now, so what is added, deleted or moved cannot be undone. In
    /// another computer's show its own operator always can.
    var sharesEditing: Bool {
        isRemote || collaboration?.guests.contains { $0.address != nil && $0.rights.edit } == true
    }
}

/// Where another computer's patches and routes are, as its settings pages show it.
extension WorkspaceStore {
    /// The displays its routes are on, each by its name there: no more is told of them, so each connected one
    /// gets an id of its own here. None of this Mac's.
    func refreshRemoteOutputs() async -> Result<VideoOutputs, EngineError> {
        switch await client.send({ .request(id: $0, .listRouteDisplays) }) {
        case .success(let ok):
            guard case .routeDisplays(let routes, let stages)? = ok.data else {
                return .failure(.encoding("unexpected answer to the display lists"))
            }
            let outputs = Self.remoteOutputs(routes: routes, stages: stages)
            setVideoOutputs(outputs)
            return .success(outputs)
        case .failure(let e): return .failure(e)
        }
    }

    static func remoteOutputs(routes: [RouteEntry], stages: [StageEntry]) -> VideoOutputs {
        var displays: [StageDisplay] = []
        let named = routes.map { entry -> RouteEntry in
            guard let on = entry.mapping else { return entry }
            let id = "\(on.name)\u{0}\(on.width)\u{0}\(on.height)"
            if entry.state?.state != "display_missing", !displays.contains(where: { $0.id == id }) {
                displays.append(StageDisplay(id: id, name: on.name, width: on.width, height: on.height))
            }
            let mapping = DisplayChoice(
                display: id, name: on.name, width: on.width, height: on.height, partial: on.partial)
            return RouteEntry(
                route: entry.route, mapping: mapping, state: entry.state, guides: entry.guides,
                guideColour: entry.guideColour)
        }
        return VideoOutputs(displays: displays, routes: named, stages: stages)
    }
}

/// Somebody else on the show who has a cue selected.
struct Other: Equatable {
    let colour: UInt8
    let name: String
}

/// A playhead another computer moved.
struct UnseenHead: Equatable {
    /// How long a move counts as not seen: a hand on its way down to GO still comes down.
    static let seenAfter: TimeInterval = 0.3
    /// The cue that stood by before (nil: none did), and the number of the change that put it there.
    let from: ModelID?
    let since: UInt64
    var until: TimeInterval
}

/// Something the operator fired, by its number as it was pressed.
enum HeadPress: Hashable {
    case transport(Int)
    case hotkey(Int)
}

/// Where a request of this app's leaves the playhead of a list, as far as is known here.
enum HeadLeaves: Equatable {
    case known(ModelID?)
    case unknown
}

/// A request of this app's that may move the playhead of `list` and is not known to be carried out.
struct HeadAsked {
    let press: HeadPress
    let list: ModelID
    let leaves: HeadLeaves
    /// The runtime message that holds what it did.
    var answered: UInt64?
    /// The operator asked for a step from there, and nobody could say to where: what they press now is for a
    /// cue nobody knows.
    var lost = false
}

/// The words of collaboration.
enum RemoteText {
    /// Who else has a cue selected, over its dots.
    static func selected(by others: [Other]) -> String {
        String(format: loc("collab.selectedBy"), others.map(\.name).joined(separator: ", "))
    }

    /// This openLab's version, as the engine it carries says it to another computer.
    private static var ownVersion: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "dev"
    }

    /// Why the show computer, or the link to it, refused; nil: some other error.
    static func reason(_ error: EngineError) -> String? {
        switch error {
        case .otherVersion(let version):
            return String(format: loc("collab.refused.other_version"), version, ownVersion)
        case .engine(let code, _): return ProblemText.text(for: "collab.refused.\(code.raw)")
        default: return nil
        }
    }

    /// Under a page of another computer's settings: why something on it is off; nil: nothing is for that.
    static func settingsNote(_ page: SettingsPage, refusal: ErrorCode?) -> String? {
        if page.isTheComputers { return loc("collab.settings.page") }
        if refusal == .hostUnreachable { return loc("collab.settings.locked.link") }
        if refusal == .showModeViewOnly { return loc("collab.settings.locked.showMode") }
        if refusal != nil { return loc("collab.settings.locked.edit") }
        switch page {
        case .general: return loc("collab.settings.disk")
        case .oscControls, .midiControls: return loc("collab.settings.capture")
        case .audio, .audioInputs, .midi, .network: return loc("collab.settings.devices")
        case .video, .videoRouting: return loc("collab.settings.displays")
        default: return nil
        }
    }

    /// Why a computer's rights were not changed, or it was not forgotten.
    static func guestUnchanged(_ error: EngineError) -> String {
        switch error {
        case .engine(.notFound, _): return loc("settings.collab.refused.forgotten")
        case .engine(.badRequest, _): return loc("settings.collab.refused.needsView")
        default: return error.detailText
        }
    }

    /// The rights in force, for the footer: what may be done here now.
    static func rights(_ state: RemoteShowState?, showMode: Bool) -> String {
        guard let state, state.link == .connected else { return loc("collab.rights.linkDown") }
        if showMode { return loc("collab.rights.showMode") }
        switch (state.rights.edit, state.rights.control) {
        case (false, false): return loc("collab.rights.view")
        case (true, false): return loc("collab.rights.edit")
        case (false, true): return loc("collab.rights.control")
        case (true, true): return loc("collab.rights.all")
        }
    }

    /// The strip at the top of another computer's show: whose it is, and how the link is.
    /// `host`: its name as it fits there; nil: whole.
    static func strip(_ state: RemoteShowState?, host: String? = nil) -> String {
        guard let state else { return loc("collab.strip.joining") }
        let key = state.link == .connected ? "collab.strip.connected" : "collab.strip.retrying"
        return String(format: loc(key), host ?? state.host)
    }

    /// Who asks to join, from where, and how many `others` wait behind it.
    static func asks(_ guest: AskingGuest, others: Int) -> String {
        String(format: loc("collab.ask.who"), guest.name, guest.address) + more(others)
    }

    /// The same with no address, where there is no room for it.
    static func asksShort(_ name: String, others: Int) -> String {
        String(format: loc("collab.ask.who.short"), name) + more(others)
    }

    private static func more(_ others: Int) -> String {
        others == 0 ? "" : String(format: loc("collab.ask.more"), others)
    }

    /// Why another computer's show closed here by itself: a headline and what to do.
    static func ended(show: String, host: String, reason: RemoteLink.End) -> (title: String, detail: String) {
        (
            String(format: loc("collab.ended.title"), show, host),
            String(format: loc("collab.ended.\(reason.rawValue)"), host)
        )
    }

    /// A show file or a cue's file on the show computer as it can be shown here: what is outside the show
    /// folder comes as `:/` and its name.
    static func fileName(_ media: String) -> String { media.hasPrefix(":/") ? String(media.dropFirst(2)) : media }

    /// `ABCDE-FGHJK`: a code is read and typed more easily in two halves.
    static func code(_ code: String) -> String {
        guard code.count == 10 else { return code }
        return "\(code.prefix(5))-\(code.suffix(5))"
    }

    /// `9:05`: how long a code is still good for.
    static func minutes(_ seconds: Int) -> String {
        String(format: "%d:%02d", max(0, seconds) / 60, max(0, seconds) % 60)
    }
}
