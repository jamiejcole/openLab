// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// What a drop of files and folders from Finder holds: the files that make a cue, those in the folders
/// among them, in the order Finder lists them. Only names are read, no file is opened.
struct DroppedFiles: Equatable, Sendable {
    /// How far the folders of one drop are read. Past any of these what was found until then is taken, and
    /// `cut` says that there is more.
    struct Limits: Sendable {
        /// Folders below the one dropped that are entered.
        var depth = 16
        /// Files and folders looked at, of any kind.
        var entries = 100_000
        /// The most cues one drop makes, of files dropped loose too.
        var files = 500
        var seconds = 20.0
    }

    /// The files to make cues of, in order.
    var files: [URL] = []
    /// Those no cue plays, packages and links. Hidden files are not told of.
    var leftOut = 0
    /// Those that make a cue past the most a drop takes.
    var over = 0
    /// Not everything in the folders was looked at.
    var cut = false

    /// What the names alone say of `urls`, in the order they were dropped.
    init(names urls: [URL] = [], limits: Limits = Limits()) {
        for url in urls { take(url, most: limits.files) }
    }

    private mutating func take(_ url: URL, most: Int) {
        if CueEditor.cueKind(forFile: url) == nil {
            leftOut += 1
        } else if files.count >= most {
            over += 1
        } else {
            files.append(url)
        }
    }

    private enum Kind { case file, folder, leftOut }

    private static let keys: Set<URLResourceKey> = [
        .isDirectoryKey, .isPackageKey, .isSymbolicLinkKey, .isAliasFileKey,
    ]

    /// Reads a drop; the disk can hold this for as long as a dead share stays mounted. `folders` is told the
    /// files dropped beside them once folders are among it, before they are read. nil: `stopped` said so.
    ///
    /// Loose files alone keep the order they came in. With a folder among them the whole is one run by name,
    /// a folder's files together at its place, as an open folder in Finder.
    static func read(
        _ urls: [URL], limits: Limits = Limits(), stopped: @escaping () -> Bool, folders: ([URL]) -> Void
    ) -> DroppedFiles? {
        let all = urls.map { ($0, droppedKind($0)) }
        if all.allSatisfy({ $0.1 == .file }) { return DroppedFiles(names: urls, limits: limits) }
        folders(all.filter { $0.1 == .file }.map(\.0))
        var walk = Walk(limits: limits, stopped: stopped)
        for (url, kind) in sorted(all) { walk.take(url, kind, depth: 0) }
        return stopped() ? nil : walk.dropped
    }

    /// What was dropped itself. A link to a file is taken as the file, as it always was; one to a folder is
    /// not followed. What cannot be looked at is a file: the engine says what is wrong with it.
    private static func droppedKind(_ url: URL) -> Kind {
        let kind = kind(url)
        guard kind == .leftOut else { return kind }
        var isFolder: ObjCBool = false
        FileManager.default.fileExists(atPath: url.path, isDirectory: &isFolder)
        return isFolder.boolValue ? .leftOut : .file
    }

    private static func kind(_ url: URL) -> Kind {
        guard let values = try? url.resourceValues(forKeys: keys) else { return .file }
        if values.isSymbolicLink == true || values.isAliasFile == true || values.isPackage == true { return .leftOut }
        return values.isDirectory == true ? .folder : .file
    }

    private static func sorted(_ all: [(URL, Kind)]) -> [(URL, Kind)] {
        all.sorted { a, b in
            switch a.0.lastPathComponent.localizedStandardCompare(b.0.lastPathComponent) {
            case .orderedAscending: return true
            case .orderedDescending: return false
            case .orderedSame: return a.0.path < b.0.path
            }
        }
    }

    private struct Walk {
        let limits: Limits
        let stopped: () -> Bool
        let began = DispatchTime.now()
        var entries = 0
        /// No more is read: a limit was met, or nobody waits for the drop any more.
        var ended = false
        var dropped = DroppedFiles()

        mutating func take(_ url: URL, _ kind: Kind, depth: Int) {
            switch kind {
            case .file: dropped.take(url, most: limits.files)
            case .leftOut: dropped.leftOut += 1
            case .folder where ended || depth > limits.depth: dropped.cut = true
            case .folder: for (url, kind) in list(url) { take(url, kind, depth: depth + 1) }
            }
        }

        /// What a folder holds, in order, less what is hidden.
        private mutating func list(_ folder: URL) -> [(URL, Kind)] {
            var failed = false
            let found = FileManager.default.enumerator(
                at: folder, includingPropertiesForKeys: Array(DroppedFiles.keys),
                options: [.skipsHiddenFiles, .skipsSubdirectoryDescendants]
            ) { _, _ in
                failed = true
                return true
            }
            var all: [(URL, Kind)] = []
            while let url = found?.nextObject() as? URL {
                entries += 1
                let seconds = Double(DispatchTime.now().uptimeNanoseconds - began.uptimeNanoseconds) / 1e9
                ended = stopped() || entries > limits.entries || seconds >= limits.seconds
                if ended { break }
                all.append((url, DroppedFiles.kind(url)))
            }
            if failed || ended || found == nil { dropped.cut = true }
            return DroppedFiles.sorted(all)
        }
    }
}

/// Reads drops away from the main thread. Nothing waits for a disk that does not answer: past a wait the
/// names alone decide, and a late answer is dropped.
@MainActor
final class DropReader {
    struct Answer {
        var dropped: DroppedFiles
        /// There were folders in the drop.
        var folders = false
        /// They, or what may be one, were left out: the disk did not answer.
        var unanswered = false
    }

    /// How long the look for folders may take when no URL dropped says it is one.
    static let lookSeconds = 4.0
    /// A folder that takes longer than this to read is said to be read.
    static let saySeconds = 1.0
    /// How long after that it may still take: with it longer than its own limit, which ends a slow disk's, and
    /// than a sleeping disk takes to wake.
    static let folderSeconds = 29.0
    /// Drops being read at once, those stuck on a disk that does not answer included.
    private static let most = 4

    /// Runs `work` away from the main thread (a seam: a test holds the work back, as a dead volume does).
    var run: (@escaping @Sendable () -> Void) -> Void = { DispatchQueue.global(qos: .userInitiated).async(execute: $0) }
    var scheduler: Scheduler = SystemScheduler()
    /// Drops being read, those nobody waits for any more included.
    private(set) var reading = 0

    private final class Stop: @unchecked Sendable {
        private let lock = NSLock()
        private var set = false
        var isSet: Bool { lock.withLock { set } }
        func stop() { lock.withLock { set = true } }
    }

    /// `slow` is called when folders take long enough to read that the operator is told.
    func read(_ urls: [URL], slow: @escaping @MainActor () -> Void) async -> Answer {
        // By the names alone: what is taken when the disk does not answer.
        let named = urls.contains(where: \.hasDirectoryPath)
        let unread = Answer(
            dropped: DroppedFiles(names: urls.filter { !$0.hasDirectoryPath }), folders: named, unanswered: named)
        guard reading < Self.most else { return unread }
        reading += 1
        let stop = Stop()
        let scheduler = scheduler
        return await withCheckedContinuation { done in
            var answer = unread
            var finished = false
            var wait: Task<Void, Never>?
            let finish: @MainActor () -> Void = {
                guard !finished else { return }
                finished = true
                wait?.cancel()
                stop.stop()
                done.resume(returning: answer)
            }
            let waitForFolders: @MainActor () -> Void = {
                wait?.cancel()
                wait = Task { @MainActor in
                    try? await scheduler.sleep(seconds: Self.saySeconds)
                    guard !Task.isCancelled else { return }
                    slow()
                    try? await scheduler.sleep(seconds: Self.folderSeconds)
                    if !Task.isCancelled { finish() }
                }
            }
            if named {
                waitForFolders()
            } else {
                wait = Task { @MainActor in
                    try? await scheduler.sleep(seconds: Self.lookSeconds)
                    if !Task.isCancelled { finish() }
                }
            }
            let found: @MainActor ([URL]) -> Void = { loose in
                guard !finished, !named else { return }
                answer = Answer(dropped: DroppedFiles(names: loose), folders: true, unanswered: true)
                waitForFolders()
            }
            let read: @MainActor (DroppedFiles?) -> Void = { [weak self] dropped in
                self?.reading -= 1
                guard !finished, let dropped else { return }
                answer.dropped = dropped
                answer.unanswered = false
                finish()
            }
            run {
                let dropped = DroppedFiles.read(urls, stopped: { stop.isSet }) { loose in
                    DispatchQueue.main.async { MainActor.assumeIsolated { found(loose) } }
                }
                DispatchQueue.main.async { MainActor.assumeIsolated { read(dropped) } }
            }
        }
    }
}
