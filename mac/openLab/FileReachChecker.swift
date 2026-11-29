// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Looks for a file on request (a menu action or a button), never while a menu is validated or a
/// key is handled. The look runs off the main thread, since a file on a share that has stopped
/// answering can hold a stat for as long as the mount lasts; the answer is `unreachable` once
/// `waitSeconds` pass, and a late answer is dropped. Once a look for a file has run out of time
/// and its stat is still out, no new one starts for it, so clicks on a dead volume do not park a
/// thread each.
@MainActor
final class FileReachChecker {
    enum Outcome: Equatable {
        /// The first of the asked-for files that exists.
        case found(URL)
        case missing
        case unreachable
    }

    static let waitSeconds = 4.0

    /// Whether a file is there (a seam: tests list files that do not exist). Runs off the main thread.
    var exists: @Sendable (URL) -> Bool = { FileManager.default.fileExists(atPath: $0.path) }
    /// Runs `work` away from the main thread and delivers its result on the main actor (a seam: a
    /// test holds the work back, as a dead volume does).
    var run: (@escaping @Sendable () -> URL?, @escaping @MainActor (URL?) -> Void) -> Void = { work, deliver in
        DispatchQueue.global(qos: .userInitiated).async {
            let result = work()
            DispatchQueue.main.async { MainActor.assumeIsolated { deliver(result) } }
        }
    }
    var scheduler: Scheduler = SystemScheduler()
    /// The first file of each look whose wait ran out before its stat returned.
    private var stalled: Set<URL> = []

    /// Calls `then` once with the first of `candidates` that exists, or with why none was found.
    /// A file whose earlier look ran out of time and has still not answered is `unreachable` at once.
    func look(for candidates: [URL], then: @escaping @MainActor (Outcome) -> Void) {
        guard let key = candidates.first else { return then(.missing) }
        guard !stalled.contains(key) else { return then(.unreachable) }
        let exists = exists
        var finished = false
        // The wait ends with the answer, so a look that answers does not leave a sleeper holding
        // its callback for seconds.
        var timeout: Task<Void, Never>?
        let finish: @MainActor (Outcome) -> Void = { outcome in
            guard !finished else { return }
            finished = true
            timeout?.cancel()
            then(outcome)
        }
        run(
            { candidates.first(where: exists) },
            { [weak self] found in
                self?.stalled.remove(key)
                finish(found.map { .found($0) } ?? .missing)
            })
        guard !finished else { return }
        let scheduler = scheduler
        timeout = Task { @MainActor [weak self] in
            try? await scheduler.sleep(seconds: Self.waitSeconds)
            guard !Task.isCancelled else { return }
            self?.stalled.insert(key)
            finish(.unreachable)
        }
    }
}
