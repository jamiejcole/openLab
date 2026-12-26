// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import ImageIO
import UniformTypeIdentifiers

/// A desktop picture as the system takes and gives it: its file, and how it is laid on the display.
struct DesktopPicture: Codable, Equatable, Sendable {
    var path: String
    /// `NSImageScaling`, whether it may be cut off, and the colour round it (sRGB); nil: the system's own.
    var scaling: UInt?
    var clips: Bool?
    var fill: [Double]?
}

/// A connected display and the picture its desktop has now (nil: the system does not say).
struct DesktopDisplay: Codable, Equatable, Sendable {
    /// ColorSync's id of it, the same after it was unplugged and after a restart.
    var id: String
    var name: String
    var picture: DesktopPicture?
}

enum DesktopRefusal: Error, Equatable {
    /// The picture's file is not there.
    case missing
    case refused(String)
    case noAnswer
}

/// The system's desktop pictures. The app has the real one (`DesktopHelper`); an `AppController` given none (a
/// test's) has its menu items off and changes nothing.
protocol DesktopSystem: Sendable {
    func displays() async throws -> [DesktopDisplay]
    /// Gives the file the system says the desktop has afterwards.
    func set(_ picture: DesktopPicture, on display: String) async throws -> String?
}

/// What one display had before its desktop was turned black.
struct DesktopNote: Codable, Equatable, Sendable {
    var display: String
    var picture: DesktopPicture
    /// The file the system said the desktop had once it was black, should that not be the one it was given (empty:
    /// it said none).
    var black: String?
}

/// Tools > Turn Desktops Black and Put Desktop Pictures Back: what each display had is noted in this Mac's
/// preferences, and only then changed, so a crash at any moment can still be put right. Nothing is put back by
/// itself, and the show has no part in it.
@MainActor
final class DesktopBlackout {
    nonisolated static let defaultsKey = "desktop-pictures-before-black"
    /// Displays noted at most, the longest noted given up first, and how large the stored notes may be.
    nonisolated static let mostNotes = 64
    nonisolated static let mostBytes = 1 << 20

    private let system: DesktopSystem
    private nonisolated(unsafe) let defaults: UserDefaults
    /// Where the black picture is kept: the desktop needs its file after the app has quit too.
    private let folder: URL
    /// The longest noted first.
    private(set) var notes: [DesktopNote]
    /// One change at a time.
    private(set) var isWorking = false

    init(system: DesktopSystem, defaults: UserDefaults, folder: URL) {
        self.system = system
        self.defaults = defaults
        self.folder = folder
        notes = Self.read(defaults.data(forKey: Self.defaultsKey))
    }

    static var live: DesktopBlackout {
        DesktopBlackout(system: DesktopHelper(), defaults: .standard, folder: NotesKeeper.folder)
    }

    var canBlackOut: Bool { !isWorking }
    var canRestore: Bool { !isWorking && !notes.isEmpty }

    /// Turns the desktop of every connected display black. What the operator has to be told, if anything.
    func blackOut() async -> [String] {
        await work { black in
            let displays = try await system.displays()
            guard !displays.isEmpty else { throw DesktopRefusal.noAnswer }
            var next = notes
            var asks: [DesktopDisplay] = []
            var added: Set<String> = []
            var unread: [String] = []
            for display in displays where display.picture?.path != black.path {
                let old = next.first { $0.display == display.id }
                guard let picture = display.picture else {
                    if old?.black != "" { unread.append(display.name) }
                    continue
                }
                asks.append(display)
                // Black already, by the name the system has for our picture: the first note stays.
                if let old, old.black == picture.path { continue }
                next.removeAll { $0.display == display.id }
                next.append(DesktopNote(display: display.id, picture: picture))
                added.insert(display.id)
            }
            next = next.suffix(Self.mostNotes)
            guard await keep(next) else { return [loc("desktop.notKept")] }
            var refused: [String] = []
            for display in asks {
                do {
                    let shown = try await system.set(black, on: display.id)
                    if shown != black.path {
                        engineLog.error("a desktop turned black is said to have another picture")
                        if let at = next.firstIndex(where: { $0.display == display.id }) {
                            next[at].black = shown ?? ""
                            _ = await keep(next)
                        }
                    }
                } catch {
                    Self.log(error, display.name)
                    refused.append(display.name)
                    // It has its picture still. With no answer that is not known, and the note stays.
                    if error as? DesktopRefusal != .noAnswer, added.contains(display.id) {
                        next.removeAll { $0.display == display.id }
                    }
                }
            }
            if next != notes { _ = await keep(next) }
            return Self.said("desktop.blackOut.failed", refused) + Self.said("desktop.unread", unread)
        }
    }

    /// Puts back what each connected display had, where its desktop is still black by us. What the operator has
    /// to be told, if anything.
    func restore() async -> [String] {
        await work { black in
            let displays = try await system.displays()
            guard !displays.isEmpty else { throw DesktopRefusal.noAnswer }
            let here = notes.filter { note in displays.contains { $0.id == note.display } }
            guard !here.isEmpty else { return notes.isEmpty ? [] : [loc("desktop.restore.away")] }
            var done: Set<String> = []
            var lost: [String] = []
            var refused: [String] = []
            for note in here {
                guard let display = displays.first(where: { $0.id == note.display }) else { continue }
                let shown = display.picture?.path ?? ""
                guard shown == black.path || shown == note.black else {
                    // Another picture was chosen meanwhile.
                    done.insert(note.display)
                    continue
                }
                do {
                    _ = try await system.set(note.picture, on: note.display)
                    done.insert(note.display)
                } catch {
                    Self.log(error, display.name)
                    if error as? DesktopRefusal == .missing {
                        lost.append(display.name)
                    } else {
                        refused.append(display.name)
                    }
                }
            }
            _ = await keep(notes.filter { !done.contains($0.display) })
            return Self.said("desktop.restore.lost", lost) + Self.said("desktop.restore.failed", refused)
        }
    }

    private func work(_ change: @MainActor (_ black: DesktopPicture) async throws -> [String]) async -> [String] {
        guard !isWorking else { return [] }
        isWorking = true
        defer { isWorking = false }
        do {
            let folder = folder
            return try await change(Task.detached { try Self.makeBlack(in: folder) }.value)
        } catch {
            Self.log(error, nil)
            return [loc("desktop.noAnswer")]
        }
    }

    /// Stores the notes; false when they are not known to be on the disk.
    private func keep(_ next: [DesktopNote]) async -> Bool {
        let defaults = UncheckedDefaults(defaults)
        let kept = await Task.detached { () -> Bool in
            guard let data = try? JSONEncoder().encode(next), data.count <= Self.mostBytes else { return false }
            if next.isEmpty {
                defaults.it.removeObject(forKey: Self.defaultsKey)
            } else {
                defaults.it.set(data, forKey: Self.defaultsKey)
            }
            return defaults.it.synchronize()
        }.value
        if kept {
            notes = next
        } else {
            engineLog.error("the desktop pictures could not be noted")
        }
        return kept
    }

    /// The notes stored, less what no note of ours can be: the preferences are a file anything may have changed.
    nonisolated static func read(_ data: Data?) -> [DesktopNote] {
        guard let data, data.count <= mostBytes,
            let entries = (try? JSONSerialization.jsonObject(with: data)) as? [Any]
        else { return [] }
        var out: [DesktopNote] = []
        for entry in entries.suffix(mostNotes) {
            guard let entry = entry as? [String: Any], let one = try? JSONSerialization.data(withJSONObject: entry),
                var note = try? JSONDecoder().decode(DesktopNote.self, from: one),
                !note.display.isEmpty, note.picture.path.hasPrefix("/"),
                note.picture.path.utf8.count < Int(PATH_MAX), !note.picture.path.contains("\0"),
                !out.contains(where: { $0.display == note.display })
            else { continue }
            if let scaling = note.picture.scaling, NSImageScaling(rawValue: scaling) == nil || scaling > 3 {
                note.picture.scaling = nil
            }
            if let fill = note.picture.fill, fill.count != 3 || !fill.allSatisfy({ (0...1).contains($0) }) {
                note.picture.fill = nil
            }
            out.append(note)
        }
        return out
    }

    /// The black picture's file, written when it is not there as it should be.
    private nonisolated static func makeBlack(in folder: URL) throws -> DesktopPicture {
        let side = 256
        guard
            let context = CGContext(
                data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: 0,
                space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)
        else { throw CocoaError(.fileWriteUnknown) }
        context.setFillColor(red: 0, green: 0, blue: 0, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: side, height: side))
        let data = NSMutableData()
        guard let image = context.makeImage(),
            let out = CGImageDestinationCreateWithData(data, UTType.png.identifier as CFString, 1, nil)
        else { throw CocoaError(.fileWriteUnknown) }
        CGImageDestinationAddImage(out, image, nil)
        guard CGImageDestinationFinalize(out) else { throw CocoaError(.fileWriteUnknown) }
        let file = folder.appendingPathComponent("black-desktop.png")
        if (try? Data(contentsOf: file)) != data as Data {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try (data as Data).write(to: file, options: .atomic)
        }
        return DesktopPicture(
            path: file.path, scaling: NSImageScaling.scaleAxesIndependently.rawValue, clips: true, fill: [0, 0, 0])
    }

    private static func said(_ key: String, _ names: [String]) -> [String] {
        names.isEmpty ? [] : [String(format: loc(key), names.joined(separator: ", "))]
    }

    private static func log(_ error: Error, _ display: String?) {
        engineLog.error(
            "desktop picture of \(display ?? "every display", privacy: .public): \(String(describing: error), privacy: .public)"
        )
    }
}

/// `UserDefaults` may be used from any thread.
private struct UncheckedDefaults: @unchecked Sendable {
    let it: UserDefaults
    init(_ it: UserDefaults) { self.it = it }
}

extension AppController {
    func blackOutDesktops() { changeDesktops { await $0.blackOut() } }
    func restoreDesktops() { changeDesktops { await $0.restore() } }

    /// What went wrong is a footer line and a log record, in Edit Mode too: never a dialog.
    private func changeDesktops(_ change: @escaping @MainActor (DesktopBlackout) async -> [String]) {
        guard let desktop else { return }
        desktopChange = Task { [weak self] in
            let said = await change(desktop).joined(separator: " ")
            guard !said.isEmpty, let self else { return }
            if let window = frontController ?? allWindows.first {
                window.quietNotice(said, error: true)
            } else {
                launcher.showNotice(said)
            }
        }
    }
}
