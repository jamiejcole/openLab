// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The real desktop pictures. AppKit wants them read and set on the main thread, where a system slow to answer
/// would hold up GO: so each call is a short run of this program with `argument`, on the main thread of a process
/// of its own, ended when it takes too long.
struct DesktopHelper: DesktopSystem {
    static let argument = "--desktop-pictures"
    /// How long one call may take, in seconds.
    static let limit = 10.0

    struct Change: Codable {
        var display: String
        var picture: DesktopPicture
        /// What the desktop showed when the app read it (nil: the system did not say).
        var over: DesktopPicture?
    }

    struct Answer: Codable {
        var displays: [DesktopDisplay]?
        var shown: String?
        var missing: Bool?
        var refused: String?
        /// Another picture showed than `Change.over`, and nothing was changed.
        var changed: Bool?
        /// `NSApplication.ActivationPolicy` of the process as the system came to know it.
        var policy: Int?

        /// What a change came to: the file the desktop has now, or why it was not made.
        func outcome() throws -> String? {
            if missing == true { throw DesktopRefusal.missing }
            if changed == true { throw DesktopRefusal.changed }
            if let refused { throw DesktopRefusal.refused(refused) }
            return shown
        }
    }

    func displays() async throws -> [DesktopDisplay] {
        guard let displays = try await Self.read().displays else { throw DesktopRefusal.noAnswer }
        return displays
    }

    static func read() async throws -> Answer { try await ask([argument]) }

    func set(_ picture: DesktopPicture, on display: String, over shown: DesktopPicture?) async throws -> String? {
        let change = try JSONEncoder().encode(Change(display: display, picture: picture, over: shown))
        return try await Self.ask([Self.argument, String(decoding: change, as: UTF8.self)]).outcome()
    }

    // MARK: In the app

    private static func ask(_ arguments: [String]) async throws -> Answer {
        guard let program = Bundle.main.executableURL else { throw DesktopRefusal.noAnswer }
        let process = Process()
        process.executableURL = program
        process.arguments = arguments
        let kept = ["HOME", "USER", "LOGNAME", "TMPDIR"]
        process.environment = ProcessInfo.processInfo.environment.filter { kept.contains($0.key) }
        process.standardInput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        let output = Pipe()
        process.standardOutput = output
        let run = Run(process: process, output: output.fileHandleForReading)
        let data: Data? = await withCheckedContinuation { continuation in
            run.start { continuation.resume(returning: $0) }
        }
        guard let data, let answer = try? JSONDecoder().decode(Answer.self, from: data) else {
            throw DesktopRefusal.noAnswer
        }
        return answer
    }

    /// One run: its output once it ends, nil when it cannot start or its time is up, whichever comes first.
    private final class Run: @unchecked Sendable {
        private let process: Process
        private let output: FileHandle
        private let lock = NSLock()
        private var done: (@Sendable (Data?) -> Void)?

        init(process: Process, output: FileHandle) {
            self.process = process
            self.output = output
        }

        func start(_ done: @escaping @Sendable (Data?) -> Void) {
            self.done = done
            DispatchQueue.global(qos: .userInitiated).async { [self] in
                do {
                    try process.run()
                } catch {
                    finish(nil)
                    return
                }
                DispatchQueue.global(qos: .userInitiated).asyncAfter(deadline: .now() + DesktopHelper.limit) {
                    [weak self] in
                    guard let self, finish(nil) else { return }
                    kill(process.processIdentifier, SIGKILL)
                }
                finish(try? output.readToEnd())
            }
        }

        /// Whether this was the first word.
        @discardableResult
        private func finish(_ data: Data?) -> Bool {
            let done = lock.withLock {
                defer { self.done = nil }
                return self.done
            }
            done?(data)
            return done != nil
        }
    }

    // MARK: In the process of its own

    /// Does what this process was started for, if it is that; nil: it is the app.
    @MainActor static func runIfAsked(_ arguments: [String] = CommandLine.arguments) -> Int32? {
        guard arguments.count > 1, arguments[1] == argument else { return nil }
        let policy = stayOutOfTheDock()
        var answer: Answer
        if arguments.count == 2 {
            answer = Answer(displays: displaysNow())
        } else if let change = try? JSONDecoder().decode(Change.self, from: Data(arguments[2].utf8)) {
            answer = make(change)
        } else {
            return 2
        }
        answer.policy = policy.rawValue
        guard let data = try? JSONEncoder().encode(answer) else { return 1 }
        FileHandle.standardOutput.write(data)
        return 0
    }

    /// Makes this process one with no Dock icon that never comes to the front. The system takes what a process is
    /// from its bundle as the first call that reaches the screen makes it known, and this bundle is an app's: a
    /// policy set after that comes too late, with an icon there for a moment. So the bundle is made to say it, in
    /// this process alone, before any such call. What the system then holds it for is given back, and set should it
    /// not be that.
    @MainActor private static func stayOutOfTheDock() -> NSApplication.ActivationPolicy {
        if let info = CFBundleGetInfoDictionary(CFBundleGetMainBundle()) {
            // The bundle's own dictionary, which Core Foundation makes a mutable one.
            CFDictionarySetValue(
                unsafeBitCast(info, to: CFMutableDictionary.self),
                Unmanaged.passUnretained("LSBackgroundOnly" as CFString).toOpaque(),
                Unmanaged.passUnretained(kCFBooleanTrue).toOpaque())
        }
        let policy = NSApplication.shared.activationPolicy()
        if policy != .prohibited { NSApplication.shared.setActivationPolicy(.prohibited) }
        return policy
    }

    @MainActor private static func displaysNow() -> [DesktopDisplay] {
        NSScreen.screens.enumerated().compactMap { at, screen in
            guard let id = BlackBackstop.displayID(of: screen) else { return nil }
            let name = screen.localizedName
            return DesktopDisplay(
                id: id, name: name.isEmpty ? String(format: loc("desktop.display"), at + 1) : name,
                picture: picture(of: screen))
        }
    }

    @MainActor private static func picture(of screen: NSScreen) -> DesktopPicture? {
        guard let url = NSWorkspace.shared.desktopImageURL(for: screen), url.isFileURL else { return nil }
        let options = NSWorkspace.shared.desktopImageOptions(for: screen) ?? [:]
        let fill = (options[.fillColor] as? NSColor)?.usingColorSpace(.sRGB).map {
            [$0.redComponent, $0.greenComponent, $0.blueComponent].map { min(max(Double($0), 0), 1) }
        }
        return DesktopPicture(
            path: url.path, scaling: (options[.imageScaling] as? NSNumber)?.uintValue,
            clips: (options[.allowClipping] as? NSNumber)?.boolValue, fill: fill)
    }

    @MainActor private static func make(_ change: Change) -> Answer {
        guard FileManager.default.fileExists(atPath: change.picture.path) else { return Answer(missing: true) }
        guard let screen = NSScreen.screens.first(where: { BlackBackstop.displayID(of: $0) == change.display }) else {
            return Answer(refused: "the display is not connected")
        }
        var options: [NSWorkspace.DesktopImageOptionKey: Any] = [:]
        if let scaling = change.picture.scaling { options[.imageScaling] = NSNumber(value: scaling) }
        if let clips = change.picture.clips { options[.allowClipping] = NSNumber(value: clips) }
        if let fill = change.picture.fill, fill.count == 3 {
            options[.fillColor] = NSColor(srgbRed: fill[0], green: fill[1], blue: fill[2], alpha: 1)
        }
        let file = URL(fileURLWithPath: change.picture.path)
        return lay(
            over: change.over, showing: { picture(of: screen) },
            set: { try NSWorkspace.shared.setDesktopImageURL(file, for: screen, options: options) })
    }

    /// Sets only while what is `showing` is what the app read: its picture is noted, another Space's is not. The
    /// look is the last thing before the set, since the system has no call that does both.
    @MainActor static func lay(
        over read: DesktopPicture?, showing: () -> DesktopPicture?, set: () throws -> Void
    ) -> Answer {
        let now = showing()
        guard now.map({ now in read.map(now.isLike) ?? false }) ?? (read == nil) else { return Answer(changed: true) }
        do {
            try set()
        } catch {
            return Answer(refused: error.localizedDescription)
        }
        return Answer(shown: showing()?.path)
    }
}
