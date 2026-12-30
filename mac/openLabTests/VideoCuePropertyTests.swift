// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The Video cue's stage property encodes exactly as the engine's golden fixtures, a picture that
/// failed mid-show decodes as its own broken reason, the I/O tab's frame rate reads as a frame rate,
/// Paste Properties offers a duration only between cues whose duration is typed, and a turn reads
/// as the Geometry tab's three rotation angles and back.
final class VideoCuePropertyTests: XCTestCase {
    private let cue: ModelID = "00000000-0000-0000-0000-00000000000f"

    /// Three decimals at most, trailing zeros dropped: the NTSC rates keep their fractions.
    func testTheFrameRateReadsToThreeDecimals() {
        let cases: [(Double, String)] = [
            (25, "25"), (29.97, "29.97"), (30000.0 / 1001, "29.97"), (23.976, "23.976"), (24000.0 / 1001, "23.976"),
            (59.94, "59.94"), (60000.0 / 1001, "59.94"), (24, "24"), (12.5, "12.5"), (.nan, "?"), (0, "?"),
        ]
        for (fps, shown) in cases { XCTAssertEqual(VideoIOControls.fpsText(fps), shown, "\(fps)") }
    }

    // MARK: Rotation angles

    /// Angles that cover every quarter, the ends of each range and both edge-on readings.
    private static let angleGrid: [Double] = [
        -180, -179.9, -135, -90, -45, -0.1, 0, 0.1, 30, 89.9, 90, 135, 179.9, 180,
    ]
    private static let yGrid: [Double] = [-90, -89.99999, -89.9, -60, -30, 0, 0.05, 45, 89.9, 89.99999, 90]

    /// Every turn read as three angles composes back to the same turn (either sign of the
    /// quaternion), each angle finite and in its range: X and Z within -180 to 180, Y within -90
    /// to 90; away from the range's ends and edge on, the same three angles come back.
    func testRotationAnglesRoundTripOverAGrid() {
        for x in Self.angleGrid {
            for y in Self.yGrid {
                for z in Self.angleGrid {
                    let o = AxisAngles(x: x, y: y, z: z).orientation
                    let read = AxisAngles(o)
                    let label = "\(x) \(y) \(z) read \(read)"
                    XCTAssertTrue(read.x.isFinite && read.y.isFinite && read.z.isFinite, label)
                    let (half, quarter) = (-180.000_001...180.000_001, -90.000_001...90.000_001)
                    XCTAssertTrue(half.contains(read.x) && half.contains(read.z) && quarter.contains(read.y), label)
                    XCTAssertTrue(read.orientation.near(o, tolerance: 1e-7), label)
                    if abs(y) < 89, abs(x) < 179.95, abs(z) < 179.95 {
                        XCTAssertEqual(read.x, x, accuracy: 1e-9, label)
                        XCTAssertEqual(read.y, y, accuracy: 1e-9, label)
                        XCTAssertEqual(read.z, z, accuracy: 1e-9, label)
                    }
                }
            }
        }
    }

    /// Turned edge on about Y (90 or -90), where X and Z turn about the same line: no NaN, X reads
    /// 0, Z takes the turn, and the reading composes back to the turn exactly.
    func testRotationAnglesEdgeOnReadXAsZero() {
        for y in [90.0, -90] {
            for (x, z) in [(0.0, 0.0), (30, 0), (0, 30), (45, -60), (180, 90), (-170, 170)] {
                let o = AxisAngles(x: x, y: y, z: z).orientation
                let read = AxisAngles(o)
                XCTAssertEqual(read.x, 0, "\(x) \(y) \(z)")
                XCTAssertEqual(read.y, y, accuracy: 1e-6)
                XCTAssertTrue(read.z.isFinite)
                XCTAssertTrue(read.orientation.near(o, tolerance: 1e-7), "\(x) \(y) \(z) read \(read)")
            }
        }
    }

    /// Turns from a fixed sequence of quaternions (not unit length, either sign) read and compose
    /// back to the same turn; a quaternion of no length or not finite reads as upright.
    func testRotationAnglesOfAnyTurn() {
        var seed: UInt64 = 0x9E37_79B9_7F4A_7C15
        func next() -> Double {
            seed = seed &* 6_364_136_223_846_793_005 &+ 1_442_695_040_888_963_407
            return Double(seed >> 11) / Double(1 << 53) * 2 - 1
        }
        for _ in 0..<2000 {
            let o = Orientation(w: next(), x: next(), y: next(), z: next())
            let read = AxisAngles(o)
            XCTAssertTrue(read.orientation.near(o.normalized, tolerance: 1e-7), "\(o) read \(read)")
        }
        for o in [
            Orientation(w: 0, x: 0, y: 0, z: 0), Orientation(w: .nan, x: 0, y: 1, z: 0),
            Orientation(w: .infinity, x: 0, y: 0, z: 0),
        ] {
            XCTAssertEqual(AxisAngles(o), AxisAngles(x: 0, y: 0, z: 0), "\(o)")
        }
    }

    /// An angle typed in one field of an upright picture is the same turn the earlier control made
    /// for that many degrees about that axis; Z typed on any turn keeps turning it about the stage's
    /// Z as before.
    func testOneAngleOnAnUprightPictureIsTheTurnAboutItsAxis() {
        for axis in StageAxis.allCases {
            for degrees in [-170.0, -45, 0, 30, 45, 90, 170, 400, -100_000] {
                var a = AxisAngles(.upright)
                a[axis] = degrees
                XCTAssertTrue(
                    a.orientation.near(Orientation.upright.then(.about(axis, degrees)), tolerance: 1e-12),
                    "\(degrees) about \(axis)")
            }
        }
        let turned = AxisAngles(x: 25, y: -40, z: 10).orientation
        var a = AxisAngles(turned)
        a.z += 30
        XCTAssertTrue(a.orientation.near(turned.then(.about(.z, 30)), tolerance: 1e-12))
    }

    /// A field shows an angle to a tenth, within -180 (left out) to 180.
    func testRotationAngleText() {
        let cases: [(Double, String)] = [
            (45, "45"), (45.000_000_001, "45"), (12.34, "12.3"), (-12.36, "-12.4"), (-0.04, "0"), (180, "180"),
            (-180, "180"), (179.96, "180"), (-179.96, "180"), (400, "40"), (-190, "170"), (540, "180"),
            (.nan, "0"), (.infinity, "0"),
        ]
        for (degrees, shown) in cases { XCTAssertEqual(AxisAngles.text(degrees), shown, "\(degrees)") }
    }

    private func video(_ id: ModelID, duration: Double?) throws -> Cue {
        var kind = try XCTUnwrap(NewCueKind.video.kindJSON(patch: nil, stage: "00000000-0000-0000-0000-000000000002"))
        kind.set("duration", duration.map(JSONValue.double) ?? .null)
        return try Cue(json: TestSnapshots.cueJSON(id: id.raw, number: nil, name: "", kind: kind))
    }

    private func media(_ id: ModelID, _ type: String) -> CueMediaDuration {
        CueMediaDuration(
            cue: id, file: nil, trimmed: nil, duration: nil, channels: nil,
            picture: PictureFormat(
                type: type, codec: nil, format: nil, width: 10, height: 10, fps: nil, duration: nil))
    }

    /// An Audio cue copied with a patch the targets' workspace lacks (another workspace's, or one
    /// removed since): the output patch is not offered and not sent; one it has is.
    func testPastePropertiesLeavesOutAPatchTheWorkspaceLacks() throws {
        let snap = try Fixtures.json("server", "welcome")["snapshot"]
        let model = try JSONDecoder().decode(
            WorkspaceModel.self, from: Data(try XCTUnwrap(snap?["workspace"]).text().utf8))
        let known = try XCTUnwrap(model.patches.first?.id)
        func audio(_ id: String, patch: String) throws -> Cue {
            var kind = TestSnapshots.audioKind("a.wav")
            kind.set("patch", .string(patch))
            return try Cue(json: TestSnapshots.cueJSON(id: id, number: nil, name: "", kind: kind))
        }
        let target = try audio("t", patch: known.raw)
        let foreign = try audio("s", patch: "00000000-0000-0000-0000-0000000000ee")
        XCTAssertNil(PasteProperty.offered(from: foreign, to: [target], model: model).first { $0.category == .io })
        XCTAssertTrue(PasteProperty.commands([.outputPatch], from: foreign, to: [target], model: model).isEmpty)
        let own = try audio("o", patch: known.raw)
        XCTAssertEqual(
            PasteProperty.offered(from: own, to: [target], model: model).first { $0.category == .io }?.properties,
            [.outputPatch])
    }

    func testPastePropertiesOffersTheStageAndAStillsDurationButNotAMoviesDuration() throws {
        let still: ModelID = "s"
        let other: ModelID = "t"
        let movie: ModelID = "m"
        let source = try video(still, duration: nil)
        let media = [still: media(still, "still"), other: media(other, "still"), movie: media(movie, "video")]
        let toMovie = PasteProperty.offered(from: source, to: [try video(movie, duration: nil)], media: media)
        XCTAssertEqual(toMovie.first { $0.category == .io }?.properties, [.stage])
        XCTAssertFalse(toMovie.flatMap(\.properties).contains(.duration), "a movie's length is its file's")
        let target = try video(other, duration: 3)
        XCTAssertTrue(
            PasteProperty.offered(from: source, to: [target], media: media).flatMap(\.properties).contains(.duration))
        // "Until stopped" goes over as itself.
        XCTAssertEqual(
            PasteProperty.commands([.duration], from: source, to: [target], media: media).map(\.json),
            [Command.setProperty(other, .kindFields(["duration": .null])).json])
    }

    func testStagePropertyMatchesTheFixtures() throws {
        let cases: [(String, CueProperty)] = [
            ("command_set_cue_stage", .stage("00000000-0000-0000-0000-000000000002")),
            ("command_set_cue_stage_none", .stage(nil)),
        ]
        for (name, property) in cases {
            let encoded = JSONValue.parse(try Command.setProperty(cue, property).json.text())
            XCTAssertEqual(encoded, try Fixtures.json("client", name)["command"] ?? .null, name)
        }
    }

    func testDecodeFailedIsABrokenReason() throws {
        let text = try Fixtures.text("server", "runtime_state_broken_decode_failed")
        guard case .runtime(_, let changes) = try ServerMessage.decode(text),
            case .cueState(_, .broken, let reason, _, _)? = changes.first
        else { return XCTFail("not a broken cue state") }
        XCTAssertEqual(reason, .decodeFailed)
    }

    // MARK: Sound

    private func sounding(_ id: ModelID, tracks: [AudioTrackFormat]) -> CueMediaDuration {
        var m = media(id, "video")
        m.audioTracks = tracks
        m.audioTrack = 0
        return m
    }

    private let stereo = AudioTrackFormat(codec: "lpcm", channels: 2, sampleRate: 48000)

    /// The sound-format line: codec by name (its four-character code when this build has no name
    /// for it), channel count, sample rate in kHz.
    func testTheSoundFormatReadsCodecChannelsAndSampleRate() {
        XCTAssertEqual(VideoIOControls.soundText(stereo), "PCM, 2 channels, 48 kHz")
        XCTAssertEqual(
            VideoIOControls.soundText(AudioTrackFormat(codec: "mp4a", channels: 1, sampleRate: 44100)),
            "AAC, 1 channel, 44.1 kHz")
        XCTAssertEqual(
            VideoIOControls.soundText(AudioTrackFormat(codec: "alac", channels: 6, sampleRate: 88200)),
            "Apple Lossless, 6 channels, 88.2 kHz")
        XCTAssertEqual(
            VideoIOControls.soundText(AudioTrackFormat(codec: "xyz9", channels: 2, sampleRate: 96000)),
            "xyz9, 2 channels, 96 kHz")
    }

    /// The format line names every codec the engine's probe reports by name, HAP's three
    /// flavours included, never a string-table key.
    func testTheVideoFormatNamesEveryCodecTheProbeReports() {
        for (codec, name) in [
            ("h264", "H.264"), ("hevc", "HEVC"), ("prores", "ProRes"),
            ("hap", "HAP"), ("hap_alpha", "HAP Alpha"), ("hap_q", "HAP Q"),
        ] {
            let p = PictureFormat(
                type: "video", codec: codec, format: nil, width: 288, height: 160, fps: 25, duration: 2)
            XCTAssertEqual(VideoIOControls.formatText(p), "\(name), 288 × 160, 25 fps", codec)
        }
    }

    /// A new Video cue takes the patch it is given and that patch's default levels, exactly an
    /// Audio cue's; with no patch it has none and the main level alone.
    func testANewVideoCueTakesThePatchAndAnAudioCuesDefaultLevels() throws {
        let patch = ModelObject(
            id: "00000000-0000-0000-0000-000000000001",
            raw: .object(["outputs": .array([.object([:]), .object([:]), .object([:])])]))
        let video = try XCTUnwrap(NewCueKind.video.kindJSON(patch: patch))
        let audio = try XCTUnwrap(NewCueKind.audio.kindJSON(patch: patch))
        XCTAssertEqual(video["patch"], .string(patch.id.raw))
        XCTAssertEqual(video["levels"], audio["levels"])
        XCTAssertEqual(video["levels"]?["crosspoints"]?.arrayValue?.count, 3)
        XCTAssertEqual(video["audio_track"], .int(0))
        let none = try XCTUnwrap(NewCueKind.video.kindJSON(patch: nil))
        XCTAssertEqual(none["patch"], .null)
        XCTAssertEqual(none["levels"]?["outputs"], .array([]))
        XCTAssertEqual(none["levels"]?["master_db"], .double(0))
        // A patch of more outputs than a file can have channels: only routes the engine takes.
        let wide = ModelObject(id: "w", raw: .object(["outputs": .array(Array(repeating: .object([:]), count: 100))]))
        let levels = NewCueKind.defaultLevels(patch: wide)
        XCTAssertEqual(levels["outputs"]?.arrayValue?.count, 100)
        XCTAssertEqual(levels["crosspoints"]?.arrayValue?.count, LevelSet.maxInputs)
    }

    /// A Video cue's tabs: Levels then Trim last, only while its probed movie has sound. A Fade's Levels tab
    /// goes while its Video target has none; its Geometry tab stays. Several Video cues have Levels when all have sound.
    @MainActor func testTheLevelsTabFollowsTheMoviesSound() throws {
        let v: ModelID = "v"
        let cue = try video(v, duration: nil)
        var fadeKind = try XCTUnwrap(NewCueKind.fade.kindJSON(patch: nil))
        fadeKind.set("target", .string(v.raw))
        let fade = try Cue(json: TestSnapshots.cueJSON(id: "f", number: nil, name: "", kind: fadeKind))
        var snap = TestSnapshots.emptySnapshot(name: "x")
        var ws = try XCTUnwrap(snap["workspace"])
        var lists = try XCTUnwrap(ws["cue_lists"]?.arrayValue)
        lists[0].set("cues", .array([cue.raw, fade.raw]))
        ws.set("cue_lists", .array(lists))
        snap.set("workspace", ws)
        let model = try JSONDecoder().decode(WorkspaceModel.self, from: Data(try ws.text().utf8))
        let video = ["basics", "triggers", "io", "geometry", "timeLoops"]
        for silent in [[:], [v: media(v, "video")], [v: media(v, "still")], [v: sounding(v, tracks: [])]] {
            XCTAssertEqual(InspectorTabs.ids(for: cue, model: model, media: silent), video + ["videoFx"])
            XCTAssertEqual(
                InspectorTabs.ids(for: fade, model: model, media: silent),
                ["basics", "triggers", "curve", "fadeGeometry", "fadeAudioFx", "fadeVideoFx"])
        }
        let heard = [v: sounding(v, tracks: [stereo])]
        XCTAssertEqual(
            InspectorTabs.ids(for: cue, model: model, media: heard), video + ["levels", "trim", "audioFx", "videoFx"])
        XCTAssertEqual(
            InspectorTabs.ids(for: fade, model: model, media: heard),
            ["basics", "triggers", "curve", "fadeLevels", "fadeGeometry", "fadeAudioFx", "fadeVideoFx"])
        XCTAssertEqual(
            InspectorViewController.batchTabs(forKinds: ["video"]), ["basics", "triggers", "io", "timeLoopsBatch"])
        XCTAssertEqual(
            InspectorViewController.batchTabs(forKinds: ["video"], allSound: true),
            ["basics", "triggers", "io", "timeLoopsBatch", "levels"])
        XCTAssertEqual(
            InspectorViewController.batchTabs(forKinds: ["video", "audio"], allSound: true),
            ["basics", "triggers", "timeLoopsBatch"])
    }

    /// Flow "Save, reopen, copy": an Audio cue's rate and keep-pitch setting paste onto a Video cue and back,
    /// a Video cue with no sound and a still included; a cue with no rate stored gives 1 and pitch off.
    func testPastePropertiesTakesTheRateAndPitchBetweenAudioAndVideoCues() throws {
        let a: ModelID = "a"
        let v: ModelID = "v"
        var audioKind = TestSnapshots.audioKind("a.wav")
        audioKind.set("rate", .double(1.5))
        audioKind.set("preserve_pitch", .bool(true))
        let audio = try Cue(json: TestSnapshots.cueJSON(id: a.raw, number: nil, name: "", kind: audioKind))
        let movie = try video(v, duration: nil)
        let media = [v: media(v, "video")]
        func offered(_ from: Cue, _ to: Cue) -> [PasteProperty] {
            PasteProperty.offered(from: from, to: [to], media: media).first { $0.category == .timeLoops }?.properties
                ?? []
        }
        XCTAssertEqual(offered(audio, movie), [.rate, .preservePitch])
        XCTAssertEqual(offered(movie, audio), [.rate, .preservePitch])
        XCTAssertEqual(
            PasteProperty.commands([.rate, .preservePitch], from: audio, to: [movie], media: media).map(\.json),
            [
                Command.setProperty(v, .kindFields(["rate": .double(1.5)])).json,
                Command.setProperty(v, .kindFields(["preserve_pitch": .bool(true)])).json,
            ])
        XCTAssertEqual(
            PasteProperty.commands([.rate, .preservePitch], from: movie, to: [audio], media: media).map(\.json),
            [
                Command.setProperty(a, .kindFields(["rate": .double(1)])).json,
                Command.setProperty(a, .kindFields(["preserve_pitch": .bool(false)])).json,
            ], "none stored: 1, the pitch moving with it")
    }

    /// Paste Properties: levels and the output patch go between Audio cues and Video cues with
    /// sound, either way; never from or to a Video cue without sound, whose levels are shown
    /// nowhere. A Video cue's patch of none goes to Video cues only.
    func testPastePropertiesTakesLevelsAndPatchBetweenCuesWithSound() throws {
        let a: ModelID = "a"
        let v: ModelID = "v"
        let q: ModelID = "q"
        let patch = "00000000-0000-0000-0000-000000000001"
        var audioKind = TestSnapshots.audioKind("a.wav")
        audioKind.set("patch", .string(patch))
        let audio = try Cue(json: TestSnapshots.cueJSON(id: a.raw, number: nil, name: "", kind: audioKind))
        let withSound = try video(v, duration: nil)
        let quiet = try video(q, duration: nil)
        let media = [v: sounding(v, tracks: [stereo]), q: media(q, "video")]
        func offered(_ from: Cue, _ to: Cue) -> [PasteProperty] {
            PasteProperty.offered(from: from, to: [to], media: media).flatMap(\.properties).filter {
                $0 == .levels || $0 == .outputPatch
            }
        }
        XCTAssertEqual(offered(audio, withSound), [.outputPatch, .levels])
        XCTAssertEqual(offered(withSound, audio), [.levels], "no patch to give: an Audio cue always has one")
        XCTAssertEqual(offered(withSound, withSound), [.outputPatch, .levels])
        XCTAssertEqual(offered(audio, quiet), [])
        XCTAssertEqual(offered(quiet, audio), [])
        XCTAssertEqual(offered(quiet, withSound), [])
        XCTAssertEqual(
            PasteProperty.commands([.outputPatch], from: audio, to: [withSound], media: media).map(\.json),
            [Command.setProperty(v, .kindFields(["patch": .string(patch)])).json])
        XCTAssertEqual(
            PasteProperty.commands([.outputPatch], from: withSound, to: [withSound], media: media).map(\.json),
            [Command.setProperty(v, .kindFields(["patch": .null])).json], "none goes over as none")
        // The levels are fitted to the target's own outputs, as between Audio cues.
        let sent = PasteProperty.commands([.levels], from: audio, to: [withSound], media: media)
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(
            sent.first?.json["property"]?["value"]?["levels"]?["master_db"], audio.raw["kind"]?["levels"]?["master_db"])
    }
}
