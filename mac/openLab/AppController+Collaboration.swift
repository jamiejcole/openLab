// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// Shows on other computers (NET-06): joining one, leaving one, Esc in one, and saying why one closed.
extension AppController {
    /// A show of ours is in Show Mode: no window is brought up over it, not even one asked for.
    var connectBlocked: Bool { controllers.values.contains { $0.isShowMode && !$0.store.isRemote } }

    /// File > Connect to Show, and the launcher's button.
    @discardableResult
    func showConnect() -> Task<Void, Never>? {
        guard !connectBlocked else {
            beep()
            return nil
        }
        return connectWindow.present()
    }

    /// The Connect to Show window, made on first use.
    var connectWindow: ConnectWindowController {
        if let existingConnectWindow { return existingConnectWindow }
        let made = ConnectWindowController(
            join: { [session] in await session.joinShow(address: $0, code: $1, workspace: $2, found: $3) },
            findShows: { [session] in await session.findShows(again: $0) },
            listHosts: { [session] in await session.listHosts() },
            forgetHost: { [session] in await session.forgetHost($0) })
        made.cancelJoin = { [session] in await session.cancelJoin() }
        made.openShows = { [weak self] host in self?.shows(of: host).count ?? 0 }
        made.leaveShows = { [weak self] host in
            for (doc, store) in self?.shows(of: host) ?? [] {
                guard await self?.leave(doc, store) == true else { return false }
            }
            return true
        }
        joinWaitsSub = session.appClient.joinWaits.sink { [weak made] waits in
            MainActor.assumeIsolated { made?.waits(for: waits.host) }
        }
        made.onJoined = { [weak self] doc, wanted in
            // Joined after the operator gave up on it: it is left again.
            if wanted { self?.show(doc) } else { Task { await self?.closeWorkspace(doc) } }
        }
        existingConnectWindow = made
        return made
    }

    /// The shows of `host` open here, told by its key: a name can be another computer's too.
    private func shows(of host: CollabHost) -> [(ModelID, WorkspaceStore)] {
        windows.compactMap { doc, wc in
            wc.store.remote?.key == host.key ? (doc, wc.store) : nil
        }
    }

    /// Leaves another computer's show, which goes on there: nothing is asked and nothing is lost but what is
    /// typed and not sent, which is sent first if it may be.
    func leave(_ doc: ModelID, _ store: WorkspaceStore) async -> Bool {
        _ = await bounded { await self.windows[doc]?.commitPendingEdits() }
        switch await bounded({ await self.session.close(doc: doc, discardChanges: true) }) {
        case .success?, .failure(.engine(.noWorkspace, _))?: break
        case .failure(let e)?:
            raise(FailureText.message(.close, name: name(of: doc), e), from: store)
            return false
        case nil:
            raise(FailureText.message(.close, name: name(of: doc), .timeout), from: store)
            return false
        }
        session.left(doc)
        dropWindow(ObjectIdentifier(store))
        showLauncherIfNoWindows()
        return true
    }

    /// The other computer's show whose windows the keys are in, its status window and the one that lists its
    /// files included, or a sheet or popover on one of them: where Esc acts beside the shows open here. An
    /// alert that holds the whole app belongs to the window it came up over.
    var remoteInFront: WorkspaceStore? {
        guard let front = isModalUp() ? mainWindow() : keyWindow() else { return nil }
        let windows = front.withHosts()
        return controllers.values.first { wc in
            wc.store.isRemote
                && windows.contains {
                    wc.ownsKeys(of: $0) || wc.existingStatusWindow?.window === $0 || wc.showFiles?.window === $0
                }
        }?.store
    }

    /// Another computer's show closed here by itself: said in an alert that takes no keys and holds up nothing,
    /// or, while a show runs here, in that show's footer.
    func remoteShowEnded(_ doc: ModelID, show: String, host: String, reason: RemoteLink.End) {
        windows[doc]?.keepTypedNotes()
        // This computer joined it again: its window is there.
        if reason == .replaced { return }
        let words = RemoteText.ended(show: show, host: host, reason: reason)
        let live = controllers.values.filter { $0.isShowMode && !$0.store.isRemote }
        guard live.isEmpty else {
            for wc in live { wc.quietNotice("\(words.title) \(words.detail)", error: false) }
            return
        }
        endedAlert?.window.orderOut(nil)
        let alert = FloatingAlert(
            critical: false, title: words.title, message: words.detail,
            buttons: [
                .init(
                    title: loc("alert.dismiss"), id: "remote-ended-dismiss",
                    action: { [weak self] in
                        self?.endedAlert?.window.orderOut(nil)
                        self?.endedAlert = nil
                    })
            ], messageIDs: ("remote-ended-title", "remote-ended-message", "remote-ended-detail"))
        alert.window.identifier = NSUserInterfaceItemIdentifier("remote-ended")
        alert.window.center()
        endedAlert = alert
        presentEnded(alert.window)
    }

    /// Follows who may join `store`'s show, for the question before a delete nobody could undo. Asked again on
    /// every connection: later changes come by themselves.
    func watchSharing(of store: WorkspaceStore) {
        guard !store.isRemote else { return }
        sharingSubs[ObjectIdentifier(store)] = store.$connectionState.removeDuplicates().sink { [weak store] state in
            guard state == .connected else { return }
            Task { @MainActor [weak store] in _ = await store?.refreshCollaboration() }
        }
    }
}

extension NSWindow {
    /// This window and those it hangs on, all the way up: a popover's, and a sheet's unless `sheets` is off.
    func withHosts(sheets: Bool = true) -> [NSWindow] {
        var all = [self]
        while let last = all.last, let next = (sheets ? last.sheetParent : nil) ?? last.parent, !all.contains(next) {
            all.append(next)
        }
        return all
    }
}
