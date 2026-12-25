// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// The pictures of another computer's files (NET-06): how they are put together from their pieces, what is kept
/// and how many requests are under way. What the operator sees is in `RemoteShowTests`.
@MainActor
final class RemoteStillsTests: XCTestCase {
    /// A plain picture as a show computer has it.
    private struct Host {
        let still: String
        let size: (width: Int, height: Int)
        let bytes: Data

        init(_ digit: Character, width: Int = 320, height: Int = 180) {
            still = String(repeating: digit, count: 32)
            size = (width, height)
            bytes = Data(repeating: digit.asciiValue ?? 0, count: width * height * 4)
        }

        func piece(have: String?, from: Int) -> StillPiece {
            let same = have == still
            let start = same || from >= bytes.count ? 0 : from
            let pixels = same ? Data() : bytes[start..<min(start + StillPiece.pieceBytes, bytes.count)]
            return StillPiece(
                still: still, width: size.width, height: size.height, from: start,
                pixels: pixels.base64EncodedString())
        }
    }

    private func place(_ n: Int) -> RemoteStills.Place {
        RemoteStills.Place(cue: ModelID("\(n)"), media: "video/\(n).png")
    }

    func testAPictureIsPutTogetherOnceAndAskedAboutAgain() async {
        let (stills, host) = (RemoteStills(), Host("a"))
        var asked = 0
        let found = await stills.fetch(place(1)) { have, from in
            asked += 1
            return .success(host.piece(have: have, from: from))
        }
        guard case .picture(let image) = found else { return XCTFail("\(found)") }
        XCTAssertEqual(image.size, NSSize(width: 320, height: 180))
        XCTAssertEqual(asked, 20)
        let again = await stills.fetch(place(1)) { have, from in
            asked += 1
            return .success(host.piece(have: have, from: from))
        }
        guard case .unchanged = again else { return XCTFail("\(again)") }
        XCTAssertEqual(asked, 21, "told that it is the same")
        XCTAssertTrue(stills.image(of: place(1)) === image)
        XCTAssertNil(stills.image(of: RemoteStills.Place(cue: "1", media: "video/other.png")), "another file")
    }

    /// The file changes on the way: begun again once and never mixed; changing on and on, it has none.
    func testAFileThatChangesOnTheWayIsBegunAgainOnce() {
        let (a, b) = (Host("a"), Host("b", height: 60))
        func fetched(_ host: (Int) -> Host) -> StillParts.Taken {
            var parts = StillParts(have: nil)
            for n in 0..<100 {
                let taken = parts.take(host(n).piece(have: parts.have, from: parts.from))
                if taken != .more { return taken }
            }
            return .more
        }
        for change in 1..<20 {
            let whole = StillParts.Taken.whole(still: b.still, width: 320, height: 60, pixels: b.bytes)
            XCTAssertEqual(fetched { $0 < change ? a : b }, whole, "\(change)")
        }
        XCTAssertEqual(fetched { $0.isMultiple(of: 2) ? a : b }, .nothing)
    }

    func testWhatNoEngineSendsIsNoPicture() {
        let good = Host("a").piece(have: nil, from: 0)
        XCTAssertNotNil(good.bytes)
        func piece(
            still: String? = nil, width: Int = 320, height: Int = 180, from: Int = 0, pixels: String? = nil
        ) -> StillPiece {
            StillPiece(
                still: still ?? good.still, width: width, height: height, from: from, pixels: pixels ?? good.pixels)
        }
        for bad in [
            piece(still: "../x"), piece(width: 0), piece(width: 321), piece(height: -1), piece(height: Int.max),
            piece(from: 1), piece(from: -12_000), piece(from: Int.max), piece(height: 1),
            piece(pixels: String(good.pixels.dropLast(4))), piece(pixels: good.pixels + "AAAA"),
            piece(pixels: "=" + good.pixels.dropFirst()),
        ] {
            XCTAssertNil(bad.bytes, "\(bad.width) \(bad.height) \(bad.from)")
            var parts = StillParts(have: nil)
            XCTAssertEqual(parts.take(bad), .nothing)
        }
    }

    /// However many cues are stepped through, two requests at most are without an answer, and only the last
    /// cue's goes on.
    func testSteppingThroughCuesAsksForTheLastOneOnly() async {
        let (stills, host) = (RemoteStills(), Host("a"))
        var held: [CheckedContinuation<Void, Never>] = []
        var asked: [Int] = []
        var most = 0
        var tasks: [Task<RemoteStills.Found, Never>] = []
        for n in 0..<50 {
            tasks.last?.cancel()
            tasks.append(
                Task { @MainActor in
                    await stills.fetch(self.place(n)) { have, from in
                        asked.append(n)
                        most = max(most, stills.unanswered)
                        if n < 2 { await withCheckedContinuation { held.append($0) } }
                        return .success(host.piece(have: have, from: from))
                    }
                })
            await Task.yield()
        }
        await assertEventually("two are held") { held.count == 2 }
        for next in held { next.resume() }
        let last = await tasks[49].value
        guard case .picture = last else { return XCTFail("\(last)") }
        XCTAssertLessThanOrEqual(most, RemoteStills.mostUnanswered)
        XCTAssertEqual(Set(asked), [0, 1, 49])
        XCTAssertEqual(stills.count, 1)
    }

    func testRefusalsKeepOrDropWhatIsHere() async {
        let (stills, host) = (RemoteStills(), Host("a", width: 2, height: 1))
        func fetch(_ code: ErrorCode?) async -> RemoteStills.Found {
            await stills.fetch(place(1)) { have, from in
                guard let code else { return .success(host.piece(have: have, from: from)) }
                return .failure(.engine(code: code, message: ""))
            }
        }
        _ = await fetch(nil)
        for code in [ErrorCode.showModeViewOnly, .hostUnreachable, .cancelled] {
            guard case .unchanged = await fetch(code) else { return XCTFail(code.raw) }
            XCTAssertNotNil(stills.image(of: place(1)), code.raw)
        }
        guard case .absent = await fetch(.unsupported) else { return XCTFail("unsupported") }
        XCTAssertNil(stills.image(of: place(1)))
    }

    /// The cue's file taken away and put back, or a whole new state that may hide just that: the picture is asked
    /// for again, once, though all is as it was before. An edit of anything else asks for nothing.
    func testACuesFileThatChangedIsAskedAboutAgain() throws {
        let still: ModelID = "00000000-0000-0000-0000-0000000000a2"
        var snapshot = try TestSnapshots.show("Video")
        let probed = #"{"cue":"\#(still)","picture":{"type":"still","format":"png","width":640,"height":360}}"#
        snapshot.set("media_durations", .array([try XCTUnwrap(JSONValue.parse(probed))]))
        let store = try Rig.offline(snapshot).store
        XCTAssertEqual(
            store.receive(try ServerMessage.decode(try Fixtures.text("server", "remote_show"))), .applied)
        let inspector = InspectorViewController(store: store)
        _ = inspector.view
        inspector.setSelection([still])
        inspector.tabView.selectTabViewItem(withIdentifier: "geometry")
        let first = try XCTUnwrap(inspector.mediaFrameTask, "asked for")

        let list = try XCTUnwrap(store.model?.cueLists.first { $0.cues.contains { $0.id == still } })
        let index = try XCTUnwrap(list.cues.firstIndex { $0.id == still })
        func change(_ raw: JSONValue) throws {
            let cue = try Cue(json: raw)
            let upsert = Upsert.cue(list: list.id, parent: nil, index: index, cue: cue)
            let outcome = store.receive(
                .modelChanged(revision: store.revision + 1, upserts: [upsert], deletes: []))
            XCTAssertEqual(outcome, .applied)
        }
        let whole = list.cues[index].raw
        var renamed = whole
        renamed.set("name", .string("Moon"))
        try change(renamed)
        XCTAssertEqual(inspector.mediaFrameTask, first, "nothing about its file")

        var kind = try XCTUnwrap(whole["kind"])
        kind.set("media", .null)
        var bare = whole
        bare.set("kind", kind)
        try change(bare)
        XCTAssertNil(inspector.mediaFrameTask, "no file")
        try change(whole)
        let second = try XCTUnwrap(inspector.mediaFrameTask, "asked for again")
        XCTAssertNotEqual(second, first)

        let state = JSONValue.object(["type": .string("snapshot"), "snapshot": snapshot])
        XCTAssertEqual(store.receive(try ServerMessage.decode(try state.text())), .applied)
        XCTAssertNotEqual(try XCTUnwrap(inspector.mediaFrameTask), second, "a whole new state")
    }

    func testThePicturesKeptAreTheLastUsed() async {
        let (stills, host) = (RemoteStills(), Host("a", width: 2, height: 1))
        for n in 0...RemoteStills.mostKept {
            _ = await stills.fetch(place(n)) { have, from in .success(host.piece(have: have, from: from)) }
            _ = stills.image(of: place(0))
        }
        XCTAssertEqual(stills.count, RemoteStills.mostKept)
        XCTAssertNotNil(stills.image(of: place(0)))
        XCTAssertNil(stills.image(of: place(1)))
    }
}
