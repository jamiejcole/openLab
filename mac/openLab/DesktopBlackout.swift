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

    /// Whether this is `other`, as far as two readings of one colour agree.
    func isLike(_ other: DesktopPicture) -> Bool {
        guard path == other.path, scaling == other.scaling, clips == other.clips, fill?.count == other.fill?.count
        else { return false }
        return zip(fill ?? [], other.fill ?? []).allSatisfy { abs($0 - $1) < 1e-6 }
    }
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
    /// Another picture showed than the one read before (another Space is in front), and nothing was changed.
    case changed
}

/// The system's desktop pictures. The app has the real one (`DesktopHelper`); an `AppController` given none (a
/// test's) has its menu items off and changes nothing.
protocol DesktopSystem: Sendable {
    func displays() async throws -> [DesktopDisplay]
    /// Sets `picture` only while the desktop shows `shown`, as `displays` gave it, else refuses with `changed`.
    /// Gives the file the system says the desktop has afterwards.
    func set(_ picture: DesktopPicture, on display: String, over shown: DesktopPicture?) async throws -> String?
}

/// What one display had before its desktop was turned black. A display may have several: macOS keeps a picture for
/// each Space of it, gives and sets only that of the Space in front, and does not say which Space that is.
struct DesktopNote: Codable, Equatable, Sendable {
    var display: String
    var picture: DesktopPicture
    /// How many Spaces were turned black with this picture (none: one): the note goes once each has it back.
    var count: Int?
    /// The files the system said a desktop of the display had once it was black, should that not be the one it was
    /// given (empty: it said none).
    var names: [String]?

    func isOf(_ picture: DesktopPicture, on display: String) -> Bool {
        self.display == display && self.picture == picture
    }

    mutating func know(_ more: [String]) {
        let all = (names ?? []) + more.filter { names?.contains($0) != true }
        names = all.isEmpty ? nil : Array(all.suffix(DesktopBlackout.mostSpaces))
    }
}

/// Tools > Turn Desktops Black and Put Desktop Pictures Back: what each display had is noted in this Mac's
/// preferences, and only then changed, so a crash at any moment can still be put right. A note goes only once its
/// picture is back (or as the oldest of too many): another picture showing may be another Space's. Nothing is put
/// back by itself, and the show has no part in it.
@MainActor
final class DesktopBlackout {
    nonisolated static let defaultsKey = "desktop-pictures-before-black"
    /// Pictures noted at most, the longest noted given up first, and how large the stored notes may be.
    nonisolated static let mostNotes = 64
    nonisolated static let mostBytes = 1 << 20
    /// Spaces counted for one picture at most, and names of the black picture kept; macOS has 16 for a display.
    nonisolated static let mostSpaces = 32
    /// How often the desktops are read for one change, should other pictures come to the front meanwhile.
    nonisolated static let mostReads = 3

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
            var refused: [String] = []
            var unread: [String] = []
            var isNoted = true
            let moving = try await settle { displays in
                var next = notes
                var asks: [(display: DesktopDisplay, picture: DesktopPicture)] = []
                var counted: Set<String> = []
                for display in displays where display.picture?.path != black.path {
                    let isOurs = isBlack(display, black)
                    guard let picture = display.picture else {
                        if !isOurs { unread.append(display.name) }
                        continue
                    }
                    asks.append((display, picture))
                    // Black already, by the name the system has for our picture: nothing to note.
                    if isOurs { continue }
                    // Noted already, for another Space: one more of it, and the newest now.
                    let at = next.firstIndex { $0.isOf(picture, on: display.id) }
                    var note = at.map { next.remove(at: $0) } ?? DesktopNote(display: display.id, picture: picture)
                    let count = at == nil ? 0 : note.count ?? 1
                    if count < Self.mostSpaces {
                        note.count = count + 1
                        counted.insert(display.id)
                    }
                    next.append(note)
                }
                isNoted = await keep(next)
                guard isNoted else { return [] }
                var moved: [DesktopDisplay] = []
                for (display, picture) in asks {
                    do {
                        let shown = try await system.set(black, on: display.id, over: picture)
                        if shown != black.path {
                            engineLog.error("a desktop turned black is said to have another picture")
                            // The picture it had, said still, is no name for black.
                            if shown != picture.path,
                                let at = next.lastIndex(where: { $0.isOf(picture, on: display.id) })
                                    ?? next.lastIndex(where: { $0.display == display.id })
                            {
                                next[at].know([shown ?? ""])
                                _ = await keep(next)
                            }
                        }
                    } catch {
                        Self.log(error, display.name)
                        let why = error as? DesktopRefusal
                        if why == .changed { moved.append(display) } else { refused.append(display.name) }
                        // It has its picture still. With no answer that is not known, and the note stays.
                        if why != .noAnswer, counted.contains(display.id) {
                            next = Self.less(next, picture, of: display.id)
                        }
                    }
                }
                // Only now: a note that was taken back must not have pushed out the oldest.
                next = next.suffix(Self.mostNotes)
                if next != notes { _ = await keep(next) }
                return moved
            }
            return (isNoted ? [] : [loc("desktop.notKept")]) + Self.said("desktop.blackOut.failed", refused)
                + Self.said("desktop.unread", unread) + Self.said("desktop.changed", moving)
        }
    }

    /// Gives each connected display whose desktop is black by us the picture last noted for it, else an older one
    /// if that file is gone. With two Spaces black the pictures may come back swapped. What the operator has to be
    /// told, if anything.
    func restore() async -> [String] {
        await work { black in
            var isDark = false
            var isHere = false
            var lost: [String] = []
            var refused: [String] = []
            var unnoted: [String] = []
            let moving = try await settle { displays in
                var moved: [DesktopDisplay] = []
                for display in displays {
                    let own = notes.filter { $0.display == display.id }
                    if !own.isEmpty { isHere = true }
                    guard isBlack(display, black) else { continue }
                    isDark = true
                    if own.isEmpty { unnoted.append(display.name) }
                    var gone = 0
                    tries: for note in own.reversed() {
                        do {
                            _ = try await system.set(note.picture, on: display.id, over: display.picture)
                            _ = await keep(Self.less(notes, note.picture, of: display.id))
                            break tries
                        } catch {
                            Self.log(error, display.name)
                            switch error as? DesktopRefusal {
                            case .missing:
                                gone += 1
                                continue tries
                            case .changed: moved.append(display)
                            default: refused.append(display.name)
                            }
                            break tries
                        }
                    }
                    if gone > 0, gone == own.count { lost.append(display.name) }
                }
                return moved
            }
            if !isDark, !notes.isEmpty { return [loc(isHere ? "desktop.restore.noneBlack" : "desktop.restore.away")] }
            return Self.said("desktop.restore.lost", lost) + Self.said("desktop.restore.failed", refused)
                + Self.said("desktop.restore.noNote", unnoted) + Self.said("desktop.changed", moving)
        }
    }

    /// Reads the displays and has `change` change them. Those it gives back showed another picture by then, and are
    /// read and changed anew, a few times at most. The names of those that never held still.
    private func settle(_ change: @MainActor ([DesktopDisplay]) async -> [DesktopDisplay]) async throws -> [String] {
        var moved: [DesktopDisplay] = []
        for read in 0..<Self.mostReads {
            let displays = try await system.displays()
            guard !displays.isEmpty else { throw DesktopRefusal.noAnswer }
            // One listed twice (mirrored) is one.
            var seen: Set<String> = []
            moved = await change(
                displays.filter { display in
                    (read == 0 || moved.contains { $0.id == display.id }) && seen.insert(display.id).inserted
                })
            if moved.isEmpty { break }
        }
        return moved.map(\.name)
    }

    /// Whether the desktop in front on `display` shows our black, by its file or by a name the system gave for it.
    private func isBlack(_ display: DesktopDisplay, _ black: DesktopPicture) -> Bool {
        let shown = display.picture?.path ?? ""
        return shown == black.path || notes.contains { $0.display == display.id && $0.names?.contains(shown) == true }
    }

    /// `notes` with one Space less for `picture` of `display`. A note at its last one goes, and the display's newest
    /// takes over the names it knew our black by, or another Space's black could not be told any more.
    private static func less(_ notes: [DesktopNote], _ picture: DesktopPicture, of display: String) -> [DesktopNote] {
        var next = notes
        guard let at = next.firstIndex(where: { $0.isOf(picture, on: display) }) else { return next }
        let left = (next[at].count ?? 1) - 1
        if left > 0 {
            next[at].count = left
        } else {
            let gone = next.remove(at: at)
            if let newest = next.lastIndex(where: { $0.display == display }) { next[newest].know(gone.names ?? []) }
        }
        return next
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
                note.picture.path.utf8.count < Int(PATH_MAX), !note.picture.path.contains("\0")
            else { continue }
            if let scaling = note.picture.scaling, NSImageScaling(rawValue: scaling) == nil || scaling > 3 {
                note.picture.scaling = nil
            }
            if let fill = note.picture.fill, fill.count != 3 || !fill.allSatisfy({ (0...1).contains($0) }) {
                note.picture.fill = nil
            }
            if let count = note.count, !(1...mostSpaces).contains(count) { note.count = nil }
            if let names = note.names { note.names = Array(names.suffix(mostSpaces)) }
            if out.contains(where: { $0.isOf(note.picture, on: note.display) }) { continue }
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
