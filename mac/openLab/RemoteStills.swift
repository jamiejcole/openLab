// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A part of the small picture of a Video cue's file on another computer (`cue_still`, NET-06).
struct StillPiece: Hashable, Sendable, Decodable {
    /// Which picture it is of: 32 characters of hexadecimal, worked out from its pixels.
    let still: String
    let width: Int
    let height: Int
    /// Where in the pixels the piece begins, in bytes.
    let from: Int
    /// Base64: four bytes a pixel (red, green, blue, alpha, the colours multiplied by the alpha), in rows from
    /// the top. Empty: the asker has this picture already.
    let pixels: String

    /// The longest side of a picture, and the bytes of pixels in one piece but the last.
    static let longestSide = 320
    static let pieceBytes = 12_000

    /// The piece's bytes, if it is one an engine sends: all of the pixels from `from` on that fit one piece, or
    /// none at all from the start of a picture that is here already.
    var bytes: Data? {
        let sides = 1...Self.longestSide
        let hex = still.utf8.allSatisfy { (0x30...0x39).contains($0) || (0x61...0x66).contains($0) }
        guard hex, still.utf8.count == 32, sides.contains(width), sides.contains(height) else { return nil }
        if pixels.isEmpty { return from == 0 ? Data() : nil }
        let all = width * height * 4
        guard from >= 0, from < all, from % Self.pieceBytes == 0 else { return nil }
        // By its length first, so nothing longer is read.
        let length = min(all - from, Self.pieceBytes)
        guard pixels.utf8.count == (length + 2) / 3 * 4, let data = Data(base64Encoded: pixels),
            data.count == length
        else { return nil }
        return data
    }
}

/// A picture being put together from its pieces.
struct StillParts {
    enum Taken: Equatable {
        /// The next piece is to be asked for.
        case more
        /// All of it.
        case whole(still: String, width: Int, height: Int, pixels: Data)
        /// The picture that was here already is still the cue's.
        case same
        /// No engine sends that, or the file changes again and again.
        case nothing
    }

    private let known: String?
    private var of: (still: String, width: Int, height: Int)?
    private var pixels = Data()
    /// The file changed while its pieces came, and they were asked for anew.
    private var again = false

    /// `have`: the picture of the cue that is here already.
    init(have: String?) { known = have }

    /// What the next request says.
    var have: String? { of == nil ? known : nil }
    var from: Int { pixels.count }

    mutating func take(_ piece: StillPiece) -> Taken {
        guard let bytes = piece.bytes else { return .nothing }
        if bytes.isEmpty { return of == nil && known == piece.still ? .same : .nothing }
        let its = (still: piece.still, width: piece.width, height: piece.height)
        if let of, of != its {
            guard !again else { return .nothing }
            again = true
            self.of = nil
            pixels = Data()
            if piece.from != 0 { return .more }
        }
        guard piece.from == pixels.count else { return .nothing }
        of = its
        pixels.append(bytes)
        if pixels.count < its.width * its.height * 4 { return .more }
        return .whole(still: its.still, width: its.width, height: its.height, pixels: pixels)
    }
}

/// The pictures of Video cues' files in another computer's show, for the Geometry previews of one window: asked
/// for piece by piece, kept once whole, and asked about again whenever a cue is shown again. One is on its way at
/// a time, that of the cue shown last.
@MainActor
final class RemoteStills {
    /// A cue and the file it had: with another file its picture is another.
    struct Place: Hashable {
        let cue: ModelID
        let media: String
    }

    enum Found {
        case picture(NSImage)
        /// The file has none to give.
        case absent
        /// Nothing new is known: what is here stays.
        case unchanged
    }

    typealias Ask = @MainActor (_ have: String?, _ from: Int) async -> Result<StillPiece, EngineError>

    /// Pictures kept; past it the one used longest ago goes.
    static let mostKept = 32
    /// Requests without an answer: the show computer calls the first off for the second and refuses a third.
    static let mostUnanswered = 2
    /// How often a piece refused for another request is asked for again.
    static let mostRefused = 8

    /// The one used longest ago first.
    private var kept: [(place: Place, still: String, image: NSImage)] = []
    private(set) var unanswered = 0
    /// Bytes that have come of the picture on its way (tests).
    private(set) var arrived = 0
    private var waiting: [CheckedContinuation<Void, Never>] = []

    var count: Int { kept.count }

    /// The picture of `place` that is here.
    func image(of place: Place) -> NSImage? {
        guard let i = kept.firstIndex(where: { $0.place == place }) else { return nil }
        let found = kept.remove(at: i)
        kept.append(found)
        return found.image
    }

    /// Asks for the picture of `place`, or whether the one here is still the same. A cancelled task asks for
    /// nothing more, and what came of it is dropped.
    func fetch(_ place: Place, _ ask: Ask) async -> Found {
        var parts = StillParts(have: kept.first { $0.place == place }?.still)
        var refused = 0
        arrived = 0
        while true {
            while unanswered >= Self.mostUnanswered, !Task.isCancelled {
                await withCheckedContinuation { waiting.append($0) }
            }
            guard !Task.isCancelled else { return .unchanged }
            unanswered += 1
            let answer = await ask(parts.have, parts.from)
            unanswered -= 1
            for next in waiting { next.resume() }
            waiting = []
            guard !Task.isCancelled else { return .unchanged }
            switch answer {
            case .success(let piece):
                let taken = parts.take(piece)
                arrived = parts.from
                switch taken {
                case .more: continue
                case .same: return .unchanged
                case .nothing: return drop(place)
                case .whole(let still, let width, let height, let pixels):
                    guard let image = Self.image(width: width, height: height, pixels: pixels) else {
                        return drop(place)
                    }
                    kept.removeAll { $0.place == place }
                    kept.append((place, still, image))
                    kept.removeFirst(max(0, kept.count - Self.mostKept))
                    return .picture(image)
                }
            case .failure(.engine(let code, _)) where code == .cancelled || code == .commandRefused:
                // For another request, or too many of them.
                refused += 1
                if refused >= Self.mostRefused { return .unchanged }
            case .failure(.engine(let code, _)) where code == .unsupported || code == .notFound:
                return drop(place)
            // The link is down, the show in Show Mode or a disk slow: asked again when that changes or the cue
            // is shown again.
            case .failure: return .unchanged
            }
        }
    }

    private func drop(_ place: Place) -> Found {
        kept.removeAll { $0.place == place }
        return .absent
    }

    private static func image(width: Int, height: Int, pixels: Data) -> NSImage? {
        guard let provider = CGDataProvider(data: pixels as CFData),
            let colours = CGColorSpace(name: CGColorSpace.sRGB),
            let image = CGImage(
                width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
                space: colours, bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
                provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
        else { return nil }
        return NSImage(cgImage: image, size: NSSize(width: width, height: height))
    }
}

extension WorkspaceStore {
    /// NET-06: the piece from byte `from` of the picture of `cue`'s file on another computer.
    func cueStill(_ cue: ModelID, have: String?, from: Int) async -> Result<StillPiece, EngineError> {
        switch await client.send({ .request(id: $0, .cueStill(cue: cue, have: have, from: UInt32(from))) }) {
        case .success(let ok):
            guard case .cueStill(let piece)? = ok.data else {
                return .failure(.encoding("cue_still result has no picture"))
            }
            return .success(piece)
        case .failure(let e): return .failure(e)
        }
    }
}

extension InspectorViewController {
    /// The pictures shown of another computer's files are asked about again as they are drawn next: their tab
    /// came into view, or a whole new state came, which does not say what happened to their files before it.
    func forgetRemoteStillsAsked() {
        guard store.isRemote else { return }
        geometry.shownMedia = nil
        fadeGeometry.shownMedia = nil
    }

    /// The picture of a cue's file on the show computer for a Geometry preview: the one that is here at once,
    /// asked about when a cue comes into view and when what stood in its way (the link, Show Mode, a missing
    /// file) changes. Until it is whole the preview draws the outline, named by the file.
    func loadRemoteStill(
        for cue: Cue, into thumbnail: GeometryThumbnail,
        shown: ReferenceWritableKeyPath<InspectorViewController, String?>
    ) {
        let media = cue.raw["kind"]?["media"]?.stringValue ?? ""
        let missing = (store.problems[cue.id] ?? []).contains { $0.type == "media_missing" }
        let probe = media.isEmpty || missing ? nil : store.mediaDurations[cue.id]?.picture
        let held = store.isLinkDown || mediaVolumeStalled
        let key = probe.map { probe in
            "\(cue.id.raw)|\(media)|\(probe)|\(held)|\(store.isShowModeThere)"
        }
        guard key != self[keyPath: shown] else { return }
        mediaFrameTask?.cancel()
        mediaFrameTask = nil
        self[keyPath: shown] = key
        let place = RemoteStills.Place(cue: cue.id, media: media)
        thumbnail.image = key == nil ? nil : remoteStills.image(of: place)
        guard key != nil, !held else { return }
        mediaFrameTask = Task { @MainActor [weak self, weak thumbnail, stills = remoteStills, store = self.store] in
            let found = await stills.fetch(place) { await store.cueStill(place.cue, have: $0, from: $1) }
            guard !Task.isCancelled, let self, self[keyPath: shown] == key else { return }
            switch found {
            case .picture(let image): thumbnail?.image = image
            case .absent: thumbnail?.image = nil
            case .unchanged: break
            }
        }
    }
}
