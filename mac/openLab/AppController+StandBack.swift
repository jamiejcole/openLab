// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// #708: the operator is never locked out of their own display by a stage covering it. A question
/// of the app's stands the stage there back (`StandBack`); so does an engine that stops answering
/// (the app's black at once here, the stage host's window by its own silence limit).
extension AppController {
    /// How often the engine is asked whether it answers while the display with the menu bar is
    /// covered; one not answered by the next ask counts as not answering.
    static let engineWatchEvery = 1.0

    /// The app's black on the display with the menu bar stands back at once (it goes under the
    /// stage's window, which follows it down), but comes back over the display only once the
    /// engine has answered that the stage's window covers it again (`sendStandBack`): raised
    /// first, it was over the picture until the stage host moved, a black frame after a Cancel.
    func questionsChanged(_ asking: Bool) {
        if asking { backstop.asking = true }
        sendStandBack(asking)
    }

    /// Tells the engine whether a question is up (`on`, as it was when it changed): one send after
    /// another, so an on and the off that follows it arrive in that order however short the
    /// question. Also sent, as it is then, each time the app's connection comes back (a relaunched
    /// engine starts with no question up). The engine answers an off once the stage host's window
    /// covers its display again (at once with none up), or the send fails (no engine, so no stage
    /// host either): then the app's black covers the display again too, unless a question went up
    /// meanwhile.
    func sendStandBack(_ on: Bool = StandBack.shared.isAsking) {
        let previous = standBackSend
        let client = session.appClient
        standBackSend = Task { [weak self] in
            await previous?.value
            _ = await client.send { .request(id: $0, .setStandBack(on: on)) }
            guard !on, let self, !StandBack.shared.isAsking else { return }
            self.backstop.asking = false
        }
    }

    /// Watches the engine's answers while the display with the menu bar is covered, by the app's black
    /// or by a stage's picture (`covered`), and stops when it no longer does.
    func watchEngine(_ covered: Bool) {
        engineWatch?.cancel()
        engineWatch = nil
        engineAsked = false
        backstop.engineSilent = false
        guard covered else { return }
        let scheduler = engineWatchScheduler
        engineWatch = Task { [weak self] in
            while !Task.isCancelled {
                guard (try? await scheduler.sleep(seconds: Self.engineWatchEvery)) != nil, !Task.isCancelled,
                    let self
                else { return }
                self.askEngine()
            }
        }
    }

    /// One look: an ask still unanswered (or no connection) means the engine is not answering, and
    /// the app's black on the operator's display stands back until an answer comes.
    private func askEngine() {
        if engineAsked || session.connectionState != .connected { backstop.engineSilent = true }
        guard !engineAsked else { return }
        engineAsked = true
        let client = session.appClient
        let asking = StandBack.shared.isAsking
        Task { [weak self] in
            let answer = await client.send { .request(id: $0, .setStandBack(on: asking)) }
            guard let self else { return }
            self.engineAsked = false
            if case .success = answer { self.backstop.engineSilent = false }
        }
    }
}
