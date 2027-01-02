// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// NFR-01: the Swift codec against the Rust golden files. The tests iterate the directories, so a
/// fixture added on the Rust side without a Swift type fails here.
final class ProtocolFixtureTests: XCTestCase {
    private func serverTypeName(_ m: ServerMessage) -> String {
        switch m {
        case .welcome: return "welcome"
        case .snapshot: return "snapshot"
        case .modelChanged: return "model_changed"
        case .document: return "document"
        case .runtime: return "runtime"
        case .progress: return "progress"
        case .meters: return "meters"
        case .log: return "log"
        case .logEntry: return "log_entry"
        case .status: return "status"
        case .warnings: return "warnings"
        case .result: return "result"
        case .error: return "error"
        case .appWelcome: return "welcome"
        case .workspaces: return "workspaces"
        case .closed: return "closed"
        case .videoOutputs: return "video_outputs"
        case .mediaCopyProgress: return "media_copy_progress"
        case .mediaCopied: return "media_copied"
        case .oscCaptured: return "osc_captured"
        case .midiCaptured: return "midi_captured"
        case .midiDevices: return "midi_devices"
        case .inputDevices: return "input_devices"
        case .waveformPartial: return "waveform_partial"
        case .collaboration: return "collaboration"
        case .remoteShow: return "remote_show"
        case .joinWaiting: return "join_waiting"
        case .selections: return "selections"
        case .unknown(_): return "?"
        }
    }

    func testEveryServerFixtureDecodes() throws {
        let files = try Fixtures.files("server")
        XCTAssertGreaterThan(files.count, 50)
        for file in files {
            let text = try String(contentsOf: file, encoding: .utf8)
            let message = try ServerMessage.decode(text)
            let expected = try XCTUnwrap(JSONValue.parse(text)?["type"]?.stringValue)
            // A fixture whose type has no Swift case decodes to .unknown / "?": that is the failure.
            XCTAssertEqual(serverTypeName(message), expected, file.lastPathComponent)
        }
    }

    func testEveryClientFixtureRoundTrips() throws {
        let files = try Fixtures.files("client")
        XCTAssertGreaterThan(files.count, 30)
        for file in files {
            let data = try Data(contentsOf: file)
            let timed = try JSONDecoder().decode(TimedMessage.self, from: data)
            let message = timed.message
            let encoded = Data(try message.text(timing: timed.timing).utf8)
            let a = try JSONSerialization.jsonObject(with: data) as? NSDictionary
            let b = try JSONSerialization.jsonObject(with: encoded) as? NSDictionary
            XCTAssertEqual(a, b, file.lastPathComponent)
            // And the frame the client really sends decodes back to the same message.
            let again = try JSONDecoder().decode(ClientMessage.self, from: Data(try message.text().utf8))
            XCTAssertEqual(again, message, file.lastPathComponent)
        }
    }

    /// A `batch` transport decodes to its items in order.
    func testBatchTransportDecodesItsItemsInOrder() throws {
        let m = try JSONDecoder().decode(
            ClientMessage.self, from: Data(try Fixtures.text("client", "transport_batch").utf8))
        guard case .transport(_, .batch(let items)) = m else { return XCTFail("batch") }
        XCTAssertEqual(
            items,
            [
                .start(cue: "00000000-0000-0000-0000-00000000000a"),
                .start(cue: "00000000-0000-0000-0000-00000000000b"),
                .pause(cue: "00000000-0000-0000-0000-00000000000c"),
                .resume(cue: "00000000-0000-0000-0000-00000000000d"),
            ])
    }

    /// A `seek` transport (a click in a cue's waveform) decodes to its cue and file position.
    func testSeekTransportDecodesItsCueAndPosition() throws {
        let m = try JSONDecoder().decode(
            ClientMessage.self, from: Data(try Fixtures.text("client", "transport_seek").utf8))
        guard case .transport(_, .seek(let cue, let position)) = m else { return XCTFail("seek") }
        XCTAssertEqual(cue, "00000000-0000-0000-0000-00000000000a")
        XCTAssertEqual(position, 3.5)
    }

    /// A `scrub` transport (a row's line let go) decodes to its cue, its time and what that counts.
    func testScrubTransportDecodesItsCueTimeAndWhatItCounts() throws {
        let first: ModelID = "00000000-0000-0000-0000-000000000001"
        let fixtures: [(String, ModelID, ScrubOf)] = [
            ("transport_scrub", "00000000-0000-0000-0000-00000000000a", .action),
            ("transport_scrub_pass", first, .pass), ("transport_scrub_post_wait", first, .postWait),
        ]
        for (name, sent, counts) in fixtures {
            let m = try JSONDecoder().decode(
                ClientMessage.self, from: Data(try Fixtures.text("client", name).utf8))
            guard case .transport(_, .scrub(let cue, _, let of)) = m else { return XCTFail(name) }
            XCTAssertEqual(cue, sent)
            XCTAssertEqual(of, counts)
        }
    }

    func testTheTimecodeInputOverrideRequestDecodesFromItsFixture() throws {
        let text = try Fixtures.text("client", "request_set_timecode_input_override")
        guard
            case .request(_, .setTimecodeInputOverride(let disabled)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(text.utf8))
        else { return XCTFail("set_timecode_input_override") }
        XCTAssertTrue(disabled)
    }

    func testTheNetworkInputOverridesDecodeFromTheirFixtures() throws {
        let text = try Fixtures.text("client", "request_set_network_input_overrides")
        guard
            case .request(_, .setNetworkInputOverrides(let external, let local)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(text.utf8))
        else { return XCTFail("set_network_input_overrides") }
        XCTAssertTrue(external)
        XCTAssertFalse(local)
        guard
            case .status(let status) = try JSONDecoder().decode(
                ServerMessage.self, from: Data(try Fixtures.text("server", "status").utf8))
        else { return XCTFail("status") }
        XCTAssertTrue(status.networkExternalInputDisabled)
        XCTAssertFalse(status.networkLocalInputDisabled, "absent means on")
    }

    func testTheNetworkOutputOverridesByKindDecodeFromTheirFixtures() throws {
        func network(_ fixture: String) throws -> (Bool, NetworkOutputOverrides?)? {
            guard
                case .request(_, .setOutputOverrides(let disabled, let network, _, _)) = try JSONDecoder().decode(
                    ClientMessage.self, from: Data(try Fixtures.text("client", fixture).utf8))
            else { return nil }
            return (disabled, network)
        }
        let byKind = try XCTUnwrap(network("request_set_output_overrides_by_kind"))
        XCTAssertFalse(byKind.0)
        XCTAssertEqual(byKind.1, NetworkOutputOverrides(externalDisabled: true))
        let older = try XCTUnwrap(network("request_set_output_overrides"))
        XCTAssertTrue(older.0)
        XCTAssertNil(older.1)

        func status(_ text: String) throws -> SystemStatus? {
            guard case .status(let s) = try JSONDecoder().decode(ServerMessage.self, from: Data(text.utf8)) else {
                return nil
            }
            return s
        }
        let one = try Fixtures.text("server", "status")
        XCTAssertEqual(try status(one)?.networkOutput, NetworkOutputOverrides(localDisabled: true))
        let olderEngine = one.replacingOccurrences(of: "\"network_local_output_disabled\": true,", with: "")
            .replacingOccurrences(
                of: "\"network_output_disabled\": false", with: "\"network_output_disabled\": true")
        XCTAssertEqual(try status(olderEngine)?.networkOutput.sendsNothing, true, "one switch is both kinds")

        guard
            case .document(let document) = try JSONDecoder().decode(
                ServerMessage.self, from: Data(try Fixtures.text("server", "document_network_held_back").utf8))
        else { return XCTFail("document") }
        XCTAssertEqual(document.networkHeldBack, ["00000000-0000-0000-0000-00000000001e"])
    }

    func testOutputDeviceAndPatchMappingMessagesDecodeFromTheirFixtures() throws {
        guard
            case .request(_, .setOutputDevice(let device)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(try Fixtures.text("client", "request_set_output_device").utf8))
        else { return XCTFail("set_output_device") }
        XCTAssertEqual(device, "Scarlett 2i2")
        let devicesText = try Fixtures.text("server", "result_devices")
        guard case .result(_, .ok(let devices)) = try ServerMessage.decode(devicesText),
            case .devices(let list, let selected)? = devices.data
        else { return XCTFail("devices") }
        XCTAssertEqual(list.map(\.name), ["Scarlett 2i2", "MOTU 828", "Headphones"])
        XCTAssertEqual(list.map(\.state), [.up, .reconfiguring, nil])
        XCTAssertEqual(list.map(\.primary), [true, false, false])
        XCTAssertEqual(selected, "Scarlett 2i2")
        let mappingsText = try Fixtures.text("server", "result_patch_mappings")
        guard case .result(_, .ok(let ok)) = try ServerMessage.decode(mappingsText),
            case .patchMappings(let entries)? = ok.data
        else { return XCTFail("patch_mappings") }
        XCTAssertEqual(entries.count, 4)
        XCTAssertEqual(entries[0].mapping, PatchMapping(device: "Scarlett 2i2", channels: [0, 1]))
        XCTAssertNil(entries[1].mapping)
        // #685: a patch on the system output, resolved to the device that is now.
        XCTAssertEqual(entries[2].mapping, .systemOutput(channels: [0, 1]))
        XCTAssertEqual(entries[2].resolution?.json["device"]?.stringValue, "MacBook Pro Speakers")
        XCTAssertEqual(entries.map { $0.resolution?.type }, ["mapped", "unmapped", "mapped", "device_missing"])
    }

    /// VID-01: the display list, the routes' displays and a route's display choice decode from
    /// their fixtures.
    func testStageDisplayMessagesDecodeFromTheirFixtures() throws {
        guard
            case .request(_, .setRouteDisplay(let route, let display, let partial)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(try Fixtures.text("client", "request_set_route_display").utf8))
        else { return XCTFail("set_route_display") }
        XCTAssertEqual(route, "00000000-0000-0000-0000-000000000090")
        XCTAssertEqual(display, "37D8832A-2D66-02CA-B9F7-8F30A301B230")
        XCTAssertEqual(partial, DisplayPart(columns: 2, rows: 1, index: 1))
        guard
            case .result(_, .ok(let shown)) = try ServerMessage.decode(try Fixtures.text("server", "result_displays")),
            case .displays(let displays, let video)? = shown.data
        else { return XCTFail("displays") }
        XCTAssertEqual(displays.map(\.name), ["Projector"])
        XCTAssertEqual(displays.map(\.width), [3840])
        XCTAssertEqual(displays.map(\.fps), [60])
        XCTAssertEqual(video, true)
        // A display from a stage host that predates the refresh rate reads as unknown (0).
        let old = try JSONDecoder().decode(
            StageDisplay.self,
            from: Data(#"{"id":"A","name":"Old","width":1920,"height":1080}"#.utf8))
        XCTAssertEqual(old.fps, 0)
        XCTAssertFalse(old.main)
        guard
            case .result(_, .ok(let mapped)) = try ServerMessage.decode(
                try Fixtures.text("server", "result_route_displays")),
            case .routeDisplays(let routes, let stages)? = mapped.data
        else { return XCTFail("route_displays") }
        XCTAssertEqual(routes.map { $0.state?.state }, ["shown", "no_display", "failed", nil])
        XCTAssertEqual(routes[0].mapping?.name, "Projector")
        XCTAssertEqual(routes[0].mapping?.partial, DisplayPart(columns: 2, rows: 1, index: 1))
        XCTAssertNil(routes[1].mapping)
        XCTAssertEqual(stages.map(\.stage), ["00000000-0000-0000-0000-000000000080"])
        guard case .videoOutputs(let outputs) = try ServerMessage.decode(try Fixtures.text("server", "video_outputs"))
        else { return XCTFail("video_outputs") }
        XCTAssertEqual(outputs.displays.map(\.main), [true])
        XCTAssertEqual(outputs.routes.map { $0.state?.state }, ["display_missing", "guides_only"])
        XCTAssertEqual(outputs.stages.map(\.panicked), [false, true])
        XCTAssertEqual(outputs.stages.map(\.monitor), [true, false])
        // #821: each route's guides and their colour.
        XCTAssertEqual(outputs.routes.map(\.guides), [true, true])
        XCTAssertEqual(outputs.routes.map(\.guideColour), ["#00c8ff", "#00c800"])
        guard
            case .request(_, .setRouteGuides(let shown, let show)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(try Fixtures.text("client", "request_set_route_guides").utf8))
        else { return XCTFail("set_route_guides") }
        XCTAssertEqual(shown, ["00000000-0000-0000-0000-000000000090", "00000000-0000-0000-0000-000000000091"])
        XCTAssertTrue(show)
    }

    /// The Load to Time slider's span: `sequence_span` and its answer, with and without an end.
    func testSequenceSpanRequestAndResultMatchTheFixtures() throws {
        guard
            case .request(_, .sequenceSpan(let cue)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(try Fixtures.text("client", "request_sequence_span").utf8))
        else { return XCTFail("sequence_span") }
        XCTAssertEqual(cue, "00000000-0000-0000-0000-00000000000a")
        for (file, span) in [("result_sequence_span", 9.5 as Double?), ("result_sequence_span_unknown", nil)] {
            guard case .result(_, .ok(let ok)) = try ServerMessage.decode(try Fixtures.text("server", file)),
                case .sequenceSpan(let got)? = ok.data
            else { return XCTFail(file) }
            XCTAssertEqual(got, span, file)
        }
    }

    /// NET-06: the files of a remote show's folder, asked for and told.
    func testShowFilesRequestAndResultMatchTheFixtures() throws {
        guard
            case .request(_, .listShowFiles(let kind)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(try Fixtures.text("client", "request_list_show_files").utf8))
        else { return XCTFail("list_show_files") }
        XCTAssertEqual(kind, "audio")
        guard case .result(_, .ok(let ok)) = try ServerMessage.decode(try Fixtures.text("server", "result_show_files")),
            case .showFiles(let files, let cut)? = ok.data
        else { return XCTFail("result_show_files") }
        XCTAssertEqual(files, ["rain.wav", "act 2/thunder.aif"])
        XCTAssertTrue(cut)
    }

    /// NET-06: the picture of a remote show's file, asked for and told; one that is here already comes without
    /// pixels.
    func testCueStillRequestAndResultMatchTheFixtures() throws {
        let name = "00112233445566778899aabbccddeeff"
        for (file, have, from) in [("request_cue_still", name as String?, 0), ("request_cue_still_next", nil, 12_000)] {
            guard
                case .request(_, .cueStill(_, let gotHave, let gotFrom)) = try JSONDecoder().decode(
                    ClientMessage.self, from: Data(try Fixtures.text("client", file).utf8))
            else { return XCTFail(file) }
            XCTAssertEqual(gotHave, have, file)
            XCTAssertEqual(gotFrom, UInt32(from), file)
        }
        for (file, bytes) in [("result_cue_still", [255, 0, 0, 255, 0, 0, 128, 128]), ("result_cue_still_same", [])] {
            guard case .result(_, .ok(let ok)) = try ServerMessage.decode(try Fixtures.text("server", file)),
                case .cueStill(let piece)? = ok.data
            else { return XCTFail(file) }
            XCTAssertEqual(piece.still, name, file)
            XCTAssertEqual([piece.width, piece.height], [2, 1], file)
            XCTAssertEqual(piece.bytes, Data(bytes.map { UInt8($0) }), file)
        }
    }

    /// A transport answer names the runtime `seq` once the action was handled.
    func testTransportResultCarriesTheRuntimeSeq() throws {
        guard case .result(_, .ok(let ok)) = try ServerMessage.decode(try Fixtures.text("server", "result_transport")),
            case .transport(let seq)? = ok.data
        else { return XCTFail("result_transport") }
        XCTAssertEqual(seq, 42)
    }

    /// A panic's or a hotkey's answer names the runtime `seq` of every open workspace.
    func testActedResultCarriesTheSeqOfEveryWorkspace() throws {
        guard case .result(_, .ok(let ok)) = try ServerMessage.decode(try Fixtures.text("server", "result_acted")),
            case .acted(let docs)? = ok.data
        else { return XCTFail("result_acted") }
        XCTAssertEqual(docs, [DocSeq(doc: "0", seq: 42), DocSeq(doc: "2", seq: 7)])
    }

    /// A cue loaded to a time: how far into its action it stands, and a voice's file point beside it.
    func testLoadedProgressCarriesTheTimeIntoTheAction() throws {
        guard case .progress(let items, _, _) = try ServerMessage.decode(try Fixtures.text("server", "progress_loaded"))
        else { return XCTFail("progress_loaded") }
        XCTAssertEqual(items.map(\.elapsed), [2.5, 4.0])
        XCTAssertEqual(items.map(\.position), [32.5, nil])
    }

    /// AUD-02: `status` describes every open output device, the primary first.
    func testStatusListsEveryOutputDevice() throws {
        guard case .status(let ok) = try ServerMessage.decode(try Fixtures.text("server", "status")) else {
            return XCTFail("status")
        }
        XCTAssertEqual(ok.outputs.map(\.name), ["Scarlett 2i2", "MOTU 828"])
        XCTAssertEqual(ok.outputs.map(\.state), [.up, .opening])
        XCTAssertEqual(ok.outputs.map(\.primary), [true, false])
        XCTAssertEqual(ok.outputs.map(\.blockFrames), [256, nil])
        guard case .status(let lost) = try ServerMessage.decode(try Fixtures.text("server", "status_device_lost"))
        else { return XCTFail("status_device_lost") }
        XCTAssertEqual(lost.outputs.map(\.state), [.lost, .up, .closed, .failed])
    }

    func testStorePatchMappingKeepsADeviceThisMacLacks() throws {
        let stored = try JSONDecoder().decode(
            ClientMessage.self, from: Data(try Fixtures.text("client", "request_store_patch_mapping").utf8))
        guard case .request(_, .storePatchMapping(let patch, let mapping)) = stored else { return XCTFail("store") }
        XCTAssertEqual(patch, "00000000-0000-0000-0000-000000000070")
        XCTAssertEqual(mapping, PatchMapping(device: "Studio Interface 99", channels: [0, 1]))
        let again = try JSONDecoder().decode(ClientMessage.self, from: Data(try stored.text().utf8))
        XCTAssertEqual(again, stored, "encodes as the fixture has it")
    }

    func testStoreRouteDisplayKeepsADisplayThisMacLacks() throws {
        let stored = try JSONDecoder().decode(
            ClientMessage.self, from: Data(try Fixtures.text("client", "request_store_route_display").utf8))
        guard case .request(_, .storeRouteDisplay(let route, let choice)) = stored else { return XCTFail("store") }
        XCTAssertEqual(route, "00000000-0000-0000-0000-000000000090")
        XCTAssertEqual(
            choice, RouteDisplayChoice(display: "ghost-display", name: "Projector 3", width: 1920, height: 1080))
        let again = try JSONDecoder().decode(ClientMessage.self, from: Data(try stored.text().utf8))
        XCTAssertEqual(again, stored, "encodes as the fixture has it")
    }

    func testSetPatchMappingSetsAndClears() throws {
        let set = try JSONDecoder().decode(
            ClientMessage.self, from: Data(try Fixtures.text("client", "request_set_patch_mapping").utf8))
        guard case .request(_, .setPatchMapping(let patch, let mapping)) = set else { return XCTFail("set") }
        XCTAssertEqual(patch, "00000000-0000-0000-0000-000000000070")
        XCTAssertEqual(mapping, PatchMapping(device: "Scarlett 18i20", channels: [2, 3]))
        let clear = try JSONDecoder().decode(
            ClientMessage.self, from: Data(try Fixtures.text("client", "request_clear_patch_mapping").utf8))
        guard case .request(_, .setPatchMapping(_, let cleared)) = clear else { return XCTFail("clear") }
        XCTAssertNil(cleared)
        // A clear is sent as an explicit null, as the fixture has it.
        XCTAssertTrue(try clear.text().contains("\"mapping\":null"))
        // #685: the system output is sent as the fixture has it; a named device sends no `system`.
        let system = try JSONDecoder().decode(
            ClientMessage.self,
            from: Data(try Fixtures.text("client", "request_set_patch_mapping_system_output").utf8))
        XCTAssertEqual(
            system,
            .request(
                id: 66,
                .setPatchMapping(
                    patch: "00000000-0000-0000-0000-000000000071",
                    mapping: .systemOutput(channels: [0, 1]))))
        XCTAssertTrue(try system.text().contains("\"system\":true"))
        XCTAssertFalse(try set.text().contains("system"))
    }

    /// AUD-14: the `waveform` request is sent as the fixture has it and its answer decodes.
    func testWaveformRequestAndResultMatchTheFixtures() throws {
        let sent = ClientMessage.request(
            id: 58, .waveform(cue: "00000000-0000-0000-0000-00000000000a", start: 0, end: 62.5, buckets: 800))
        let golden = try JSONDecoder().decode(
            ClientMessage.self, from: Data(try Fixtures.text("client", "request_waveform").utf8))
        XCTAssertEqual(sent, golden)
        guard case .result(_, .ok(let ok)) = try ServerMessage.decode(try Fixtures.text("server", "result_waveform")),
            case .waveform(let w)? = ok.data
        else { return XCTFail("waveform") }
        XCTAssertEqual(w.cue, "00000000-0000-0000-0000-00000000000a")
        XCTAssertEqual([w.duration, w.start, w.end], [62.5, 1.5, 2.0])
        XCTAssertEqual(
            w.channels,
            [
                WaveformPeaks.Channel(min: [-32767, -120, 0], max: [32767, 4000, 0]),
                WaveformPeaks.Channel(min: [-16384, -1, 0], max: [16384, 1, 0]),
            ])
    }

    /// AUD-14: a `waveform_partial` decodes, and what is drawn from it is the columns it holds over the
    /// stretch they cover; one that does not hold together draws nothing.
    func testWaveformPartialMatchesTheFixture() throws {
        guard case .waveformPartial(let p) = try ServerMessage.decode(try Fixtures.text("server", "waveform_partial"))
        else { return XCTFail("waveform_partial") }
        XCTAssertEqual(p.id, 52)
        XCTAssertEqual(p.cue, "00000000-0000-0000-0000-00000000000a")
        XCTAssertEqual([p.duration, p.start, p.end], [62.5, 1.5, 2.0])
        XCTAssertEqual(p.buckets, 6)
        // Two of six columns over 1.5 s ... 2.0 s: the first third.
        let peaks = try XCTUnwrap(p.peaks)
        XCTAssertEqual(peaks.start, 1.5)
        XCTAssertEqual(peaks.end, 1.5 + 0.5 * 2 / 6, accuracy: 1e-9)
        XCTAssertEqual(peaks.channels.count, 2)
        let tooMany = WaveformPartial(
            id: 1, cue: p.cue, duration: 62.5, start: 1.5, end: 2.0, buckets: 1, channels: p.channels)
        XCTAssertNil(tooMany.peaks, "more columns than the answer will have")
        let ragged = WaveformPartial(
            id: 1, cue: p.cue, duration: 62.5, start: 1.5, end: 2.0, buckets: 6,
            channels: [p.channels[0], WaveformPeaks.Channel(min: [0], max: [0])])
        XCTAssertNil(ragged.peaks, "channels of different lengths")
        let empty = WaveformPartial(
            id: 1, cue: p.cue, duration: 62.5, start: 1.5, end: 2.0, buckets: 6,
            channels: [WaveformPeaks.Channel(min: [], max: [])])
        XCTAssertNil(empty.peaks, "no columns")
        let wild = WaveformPartial(
            id: 1, cue: p.cue, duration: 62.5, start: 1.5, end: .infinity, buckets: 6, channels: p.channels)
        XCTAssertNil(wild.peaks, "a stretch that is not finite")
    }

    /// The snapshot's `media_durations` and the `media_duration` runtime change.
    func testMediaDurationsDecode() throws {
        guard case .snapshot(let snap) = try ServerMessage.decode(try Fixtures.text("server", "snapshot")) else {
            return XCTFail("snapshot")
        }
        XCTAssertEqual(
            snap.mediaDurations,
            [
                CueMediaDuration(
                    cue: "00000000-0000-0000-0000-00000000000a", file: 62.5, trimmed: 60, duration: 120, channels: 2)
            ])
        guard
            case .runtime(let seq, let changes) = try ServerMessage.decode(
                try Fixtures.text("server", "runtime_media_duration"))
        else { return XCTFail("runtime") }
        XCTAssertEqual(seq, 44)
        let decoded: [CueMediaDuration] = changes.compactMap {
            if case .mediaDuration(let d) = $0 { return d }
            return nil
        }
        XCTAssertEqual(
            decoded,
            [
                CueMediaDuration(
                    cue: "00000000-0000-0000-0000-00000000000a", file: 62.5, trimmed: 60.25, duration: nil, channels: 6,
                    audioFile: AudioFileFormat(codec: "flac", channels: 6, sampleRate: 48000)),
                CueMediaDuration(
                    cue: "00000000-0000-0000-0000-00000000000b", file: nil, trimmed: nil, duration: nil, channels: nil),
            ])
        // A Video cue's lengths come with its file's format.
        guard
            case .runtime(_, let video) = try ServerMessage.decode(
                try Fixtures.text("server", "runtime_media_duration_video"))
        else { return XCTFail("video") }
        let pictures: [PictureFormat?] = video.compactMap {
            if case .mediaDuration(let d) = $0 { return d.picture }
            return nil
        }
        XCTAssertEqual(
            pictures,
            [
                PictureFormat(
                    type: "video", codec: "prores", format: nil, width: 1920, height: 1080, fps: 25, duration: 12.5),
                PictureFormat(
                    type: "still", codec: nil, format: "png", width: 3840, height: 2160, fps: nil, duration: nil),
            ])
        // A snapshot without the field (none known) still decodes.
        var bare = try Fixtures.json("server", "snapshot")
        bare["snapshot"]?["media_durations"] = nil
        guard case .snapshot(let old) = try ServerMessage.decode(try bare.text()) else { return XCTFail("bare") }
        XCTAssertNil(old.mediaDurations)
    }

    /// The snapshot's `shown_times` and the `shown_times` runtime change.
    func testShownTimesDecode() throws {
        func times(_ n: String, _ length: Double?, _ postWait: Double?) -> CueShownTimes {
            CueShownTimes(cue: ModelID("00000000-0000-0000-0000-0000000000\(n)"), length: length, postWait: postWait)
        }
        guard case .snapshot(let snap) = try ServerMessage.decode(try Fixtures.text("server", "snapshot")) else {
            return XCTFail("snapshot")
        }
        XCTAssertEqual(snap.shownTimes, [times("0c", 17, nil)])
        guard
            case .runtime(_, let changes) = try ServerMessage.decode(
                try Fixtures.text("server", "runtime_shown_times"))
        else { return XCTFail("runtime") }
        let decoded: [CueShownTimes] = changes.compactMap {
            if case .shownTimes(let t) = $0 { return t }
            return nil
        }
        XCTAssertEqual(
            decoded, [times("0c", 14, nil), times("0d", 0, 0), times("0a", nil, 7), times("0b", nil, nil)])
        // A snapshot without the field (none) still decodes.
        var bare = try Fixtures.json("server", "snapshot")
        bare["snapshot"]?["shown_times"] = nil
        guard case .snapshot(let old) = try ServerMessage.decode(try bare.text()) else { return XCTFail("bare") }
        XCTAssertNil(old.shownTimes)
    }

    /// A channel count outside what a file can have (1 to 64) is a peer's mistake: not known, never a
    /// matrix of 0 or 100 000 rows.
    func testAnImpossibleChannelCountFromAPeerIsNotKnown() throws {
        func lengths(_ channels: String) throws -> CueMediaDuration {
            let json = "{\"cue\":\"00000000-0000-0000-0000-00000000000a\",\"file\":1.0\(channels)}"
            return try JSONDecoder().decode(CueMediaDuration.self, from: Data(json.utf8))
        }
        XCTAssertEqual(try lengths(",\"channels\":6").fileChannels, 6)
        XCTAssertEqual(try lengths(",\"channels\":64").fileChannels, 64)
        for bad in ["0", "-1", "65", "100000"] {
            XCTAssertNil(try lengths(",\"channels\":\(bad)").fileChannels, bad)
        }
        XCTAssertNil(try lengths("").fileChannels, "an engine that sends no count")
    }

    /// The real engine probes the demo show's files and the store holds what it reports: Door slam
    /// plays its 1.25 s file once, the looping cues have a file length but no duration, Radio's
    /// missing file has no entry.
    @MainActor
    func testTheEngineReportsMediaDurationsOfTheOpenedShow() async throws {
        let rig = try await Rig.open()
        let d = rig.store.mediaDurations
        XCTAssertEqual(d[TestSnapshots.door]?.file, 1.25)
        XCTAssertEqual(d[TestSnapshots.door]?.duration, 1.25)
        XCTAssertEqual(d[TestSnapshots.door]?.channels, 2, "the demo files are stereo")
        XCTAssertEqual(d[TestSnapshots.intro]?.file, 1.0)
        XCTAssertNil(d[TestSnapshots.intro]?.duration, "a cue that loops until devamped has no duration")
        XCTAssertEqual(d[TestSnapshots.rain]?.file, 2.0)
        XCTAssertNil(d[TestSnapshots.radio], "its file is missing")
    }

    func testMediaCopyMessagesDecode() throws {
        guard
            case .mediaCopyProgress(let p) = try ServerMessage.decode(
                try Fixtures.text("server", "media_copy_progress"))
        else { return XCTFail("media_copy_progress") }
        XCTAssertEqual(p.cues.count, 2)
        XCTAssertEqual(p.filesDone, 1)
        XCTAssertEqual(p.filesTotal, 2)
        XCTAssertEqual(p.bytesTotal, 3_145_728)
        XCTAssertTrue(p.onDemand)
        guard case .mediaCopied(let r) = try ServerMessage.decode(try Fixtures.text("server", "media_copied"))
        else { return XCTFail("media_copied") }
        XCTAssertEqual(r.copied, 3)
        XCTAssertEqual(r.reused, 1)
        XCTAssertEqual(r.inFolder, 2)
        XCTAssertEqual(r.failedCount, 1)
        XCTAssertEqual(r.failed.first?.reason, "missing")
        XCTAssertEqual(r.failed.first?.file, "/Volumes/Library/Thunder.wav")
        XCTAssertFalse(r.cancelled)
    }

    func testDecodedValuesAreRight() throws {
        guard
            case .welcome(let v, let snap, _) = try ServerMessage.decode(try Fixtures.text("server", "welcome"))
        else {
            return XCTFail("welcome")
        }
        XCTAssertEqual(v, protocolVersion)
        XCTAssertEqual(snap.revision, 7)
        XCTAssertEqual(snap.runtimeSeq, 42)
        XCTAssertEqual(snap.workspace.name, "Test")
        XCTAssertEqual(snap.workspace.cueLists.first?.cues.first?.name, "Intro")
        XCTAssertEqual(snap.cueStates.first?.state, .running)
        XCTAssertEqual(snap.problems.first?.problems.first?.type, "target_missing")
        XCTAssertEqual(snap.document.path, "/Users/sam/Shows/Hamlet.openlab")

        guard
            case .result(let id, .error(let e)) = try ServerMessage.decode(try Fixtures.text("server", "result_error"))
        else { return XCTFail("result_error") }
        XCTAssertEqual(id, 2)
        XCTAssertEqual(e.code, .commandRefused)

        guard case .result(_, .ok(let ok)) = try ServerMessage.decode(try Fixtures.text("server", "result_relink")),
            case .relink(let r)? = ok.data
        else { return XCTFail("relink") }
        XCTAssertEqual(ok.revision, 9)
        XCTAssertEqual(r.relinked, 3)
        XCTAssertEqual(r.ambiguous.count, 1)
        XCTAssertEqual(r.unmatched.count, 1)
        XCTAssertTrue(r.truncated)
        XCTAssertEqual(r.skipped, 2)
        XCTAssertEqual(r.matches, [])
        XCTAssertFalse(r.capped)

        guard
            case .result(_, .ok(let preview)) = try ServerMessage.decode(
                try Fixtures.text("server", "result_relink_preview")),
            case .relink(let p)? = preview.data
        else { return XCTFail("relink preview") }
        XCTAssertNil(preview.revision)
        XCTAssertEqual(p.matches.map(\.file), ["media/rain.wav"])
        XCTAssertTrue(p.capped)
    }

    /// AUD-16: the effect catalogue comes with the welcome, each parameter with its range, and `tailing`
    /// with a cue's state (absent: false).
    func testTheEffectCatalogueAndTailingDecodeFromTheEngineFixtures() throws {
        guard
            case .welcome(_, _, let sent) = try ServerMessage.decode(try Fixtures.text("server", "welcome")),
            let effects = sent
        else { return XCTFail("welcome effects") }
        XCTAssertEqual(effects.maxPerCue, 8)
        XCTAssertEqual(effects.maxPerOutput, 4)
        XCTAssertEqual(
            effects.kinds.map(\.kind),
            [
                "eq", "compressor", "delay", "reverb", "colour", "exposure", "gamma", "tint", "invert",
                "temperature", "key", "shutter", "blur", "sharpen", "bloom", "shadow",
            ])
        XCTAssertEqual(
            effects.kinds.map(\.medium),
            Array(repeating: "sound", count: 4) + Array(repeating: "picture", count: 12))
        let tint = try XCTUnwrap(effects.kinds.first { $0.kind == "tint" }).params
        XCTAssertEqual(tint.filter { $0.group == "colour" }.map(\.key), ["red", "green", "blue"])
        let eq = try XCTUnwrap(effects.kinds.first).params
        func range(_ key: String) -> EffectParam.Range? { eq.first { $0.key == key }?.range }
        XCTAssertEqual(range("high_pass.on"), .toggle(initial: false))
        XCTAssertEqual(range("band_1.freq"), .number(min: 20, max: 20000, initial: 200, unit: "hz"))
        XCTAssertEqual(range("low_pass.slope"), .choice(values: [12, 24], initial: 12, unit: "db_per_octave"))
        for (fixture, expected) in [("runtime_state_tailing", true), ("runtime_state_idle", false)] {
            guard case .runtime(_, let changes) = try ServerMessage.decode(try Fixtures.text("server", fixture)),
                case .cueState(_, let state, _, let tailing, _)? = changes.first
            else { return XCTFail(fixture) }
            XCTAssertEqual(state, .idle, fixture)
            XCTAssertEqual(tailing, expected, fixture)
        }
    }

    /// The workspace's live fade preview reaches the app from its own fixture; absent reads as false, and
    /// the request decodes from the engine's fixture.
    func testLiveFadePreviewDecodesFromTheEngineFixtureAndTheRequestMatchesIt() throws {
        guard
            case .document(let on) = try ServerMessage.decode(try Fixtures.text("server", "document_live_fade_preview"))
        else { return XCTFail("document_live_fade_preview") }
        XCTAssertTrue(on.liveFadePreview)
        XCTAssertFalse(on.showMode)
        guard case .document(let plain) = try ServerMessage.decode(try Fixtures.text("server", "document_show_mode"))
        else { return XCTFail("document_show_mode") }
        XCTAssertFalse(plain.liveFadePreview)
        guard
            case .request(_, .setLiveFadePreview(let asked)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(try Fixtures.text("client", "request_set_live_fade_preview").utf8))
        else { return XCTFail("set_live_fade_preview") }
        XCTAssertTrue(asked)
    }

    /// PB-09: audition from the engine's fixtures: the actions, the document flag, the runtime change,
    /// the snapshot list with its settings, and the settings command the app builds.
    func testAuditionDecodesFromTheEngineFixturesAndTheCommandMatchesThem() throws {
        for (fixture, expected) in [
            ("transport_start_audition", true), ("transport_start", false),
        ] {
            let text = try Fixtures.text("client", fixture)
            guard
                case .transport(_, .start(_, let audition)) = try JSONDecoder().decode(
                    ClientMessage.self, from: Data(text.utf8))
            else { return XCTFail(fixture) }
            XCTAssertEqual(audition, expected, fixture)
        }
        guard case .document(let on) = try ServerMessage.decode(try Fixtures.text("server", "document_always_audition"))
        else { return XCTFail("document_always_audition") }
        XCTAssertTrue(on.alwaysAudition)
        let windows = try Fixtures.text("client", "request_set_audition_windows_every")
        guard
            case .request(_, .setAuditionWindows(let open, let every)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(windows.utf8))
        else { return XCTFail("request_set_audition_windows_every") }
        XCTAssertTrue(open && every)
        let runtime = try Fixtures.text("server", "runtime_auditioning")
        guard case .runtime(_, let changes) = try ServerMessage.decode(runtime),
            case .auditioning(_, let active)? = changes.first
        else { return XCTFail("runtime_auditioning") }
        XCTAssertTrue(active)
        guard case .snapshot(let s) = try ServerMessage.decode(try Fixtures.text("server", "snapshot_auditioning"))
        else { return XCTFail("snapshot_auditioning") }
        XCTAssertEqual(s.auditioning?.count, 1)
        XCTAssertEqual(s.previewsFading, s.previewing)
        let fades = try Fixtures.text("server", "runtime_preview_fading")
        guard case .runtime(_, let faded) = try ServerMessage.decode(fades),
            case .preview(_, let still, let fading)? = faded.first
        else { return XCTFail("runtime_preview_fading") }
        XCTAssertTrue(still && fading)
        XCTAssertEqual(s.workspace.audition[.video], .window)
        XCTAssertEqual(s.workspace.audition[.midi], AuditionValue.none)
        XCTAssertEqual(s.workspace.audition[.network], .unchanged)
        XCTAssertEqual(s.workspace.audition[.patchCues], AuditionValue.none)
        // A chosen stage is one of the show, where the audience sees it.
        let front = AuditionOutputs(json: .object(["video": .object(["stage": .string("front")])]))
        XCTAssertEqual(front.inShow, [.audio, .video])
        let edit = try JSONValue.parse(Fixtures.text("client", "command_set_workspace_setting_audition_audio"))
        let patch = try XCTUnwrap(edit?["command"]?["setting"]?["row"]?["value"]?["patch"]?.stringValue)
        XCTAssertEqual(edit?["command"], Command.setAudition(.audio, .patch(ModelID(patch))).json)
    }

    /// The capture wait (Workspace Settings, Controls, OSC) from the engine's fixtures: the wait's
    /// number in `document`, absent when none; the captured address; the request that starts it.
    func testOscCaptureDecodesFromTheEngineFixturesAndTheRequestMatchesThem() throws {
        let fixture = try Fixtures.text("server", "document_osc_capture")
        guard case .document(let waiting) = try ServerMessage.decode(fixture) else {
            return XCTFail("document_osc_capture")
        }
        XCTAssertEqual(waiting.oscCapture, 3)
        guard case .document(let plain) = try ServerMessage.decode(try Fixtures.text("server", "document_show_mode"))
        else { return XCTFail("document_show_mode") }
        XCTAssertNil(plain.oscCapture)
        guard case .oscCaptured(let address) = try ServerMessage.decode(try Fixtures.text("server", "osc_captured"))
        else { return XCTFail("osc_captured") }
        XCTAssertEqual(address, "/btn/7")
        guard
            case .request(_, .setOscCapture(let on)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(try Fixtures.text("client", "request_set_osc_capture").utf8))
        else { return XCTFail("set_osc_capture") }
        XCTAssertTrue(on)
        let edit = try JSONValue.parse(Fixtures.text("client", "command_set_workspace_setting_osc_control"))
        XCTAssertEqual(edit?["command"], Command.setOscControl(.panicAll, "/btn/7").json)
    }

    /// TRG-04: a list's timecode status decodes from the engine's fixture, and the settings command the app
    /// builds is the engine's.
    func testTimecodeInputStatusAndTheListTimecodeCommandMatchTheFixtures() throws {
        guard
            case .runtime(let seq, let changes) = try ServerMessage.decode(
                try Fixtures.text("server", "runtime_timecode_input"))
        else { return XCTFail("runtime") }
        XCTAssertEqual(seq, 45)
        let statuses: [TimecodeInputStatus] = changes.compactMap {
            if case .timecodeInput(let s) = $0 { return s }
            return nil
        }
        XCTAssertEqual(statuses.map(\.state), [.running, .freewheel, .waiting, .off])
        XCTAssertEqual(statuses.map(\.frame), [108_000, 108_030, nil, nil])
        XCTAssertEqual(statuses.map(\.freewheelLeft), [nil, 0.125, nil, nil])
        XCTAssertEqual(statuses.map(\.formatSeen), ["fps_30_nd", "fps_25", nil, nil])
        XCTAssertEqual(statuses.map(\.problem), [nil, .unreadable, .sourceMissing, .backwards])
        let golden = try XCTUnwrap(Fixtures.json("client", "command_set_cue_list_timecode")["command"])
        let built = Command.setCueListTimecode(
            id: ModelID(try XCTUnwrap(golden["id"]?.stringValue)), timecode: try XCTUnwrap(golden["timecode"]))
        XCTAssertEqual(built.json, golden)
    }

    /// CL-04: the app's cart edits are the engine's own fixtures, key for key.
    func testCartCommandsMatchTheEngineFixtures() throws {
        func golden(_ name: String) throws -> JSONValue {
            try XCTUnwrap(Fixtures.json("client", name)["command"])
        }
        let cart = ModelID("00000000-0000-0000-0000-000000000006")
        let a = ModelID("00000000-0000-0000-0000-00000000000a")
        let b = ModelID("00000000-0000-0000-0000-00000000000b")
        XCTAssertEqual(
            Command.addCart(id: cart, name: "Cue Cart", index: 1, grid: CartGrid(rows: 4, columns: 4)).json,
            try golden("command_add_cart"))
        XCTAssertEqual(
            Command.setCartGrid(id: cart, grid: CartGrid(rows: 15, columns: 2)).json,
            try golden("command_set_cart_grid"))
        XCTAssertEqual(
            Command.moveCartCue(a, to: CartPosition(row: 2, column: 3)).json, try golden("command_move_cart_cue"))
        XCTAssertEqual(Command.swapCartCues(a, b).json, try golden("command_swap_cart_cues"))
        XCTAssertEqual(
            Command.setCartTileSize(.small).json, try golden("command_set_workspace_setting_cart_tile_size"))
    }

    /// SM-07: the engine's Show Mode reaches the app from its own fixture; absent reads as false.
    func testDocumentShowModeDecodesFromTheEngineFixture() throws {
        guard case .document(let on) = try ServerMessage.decode(try Fixtures.text("server", "document_show_mode"))
        else {
            return XCTFail("document_show_mode")
        }
        XCTAssertTrue(on.showMode)
        XCTAssertEqual(on.undoName, "rename_route")
        XCTAssertEqual(on.redoName, "add_region")
        guard
            case .welcome(_, let snapshot, _) = try ServerMessage.decode(try Fixtures.text("server", "welcome"))
        else {
            return XCTFail("welcome")
        }
        XCTAssertFalse(snapshot.document.showMode)
    }

    func testProgressWaitsDecodeAndDefaultToNone() throws {
        let text = try Fixtures.text("server", "progress_waits")
        guard case .progress(let items, let waits, _) = try ServerMessage.decode(text) else {
            return XCTFail("progress_waits")
        }
        XCTAssertEqual(items.first?.remaining, 4.0)
        XCTAssertEqual(waits.map(\.wait), [.postWait, .preWait])
        XCTAssertEqual(waits.first?.cue, items.first?.cue)
        XCTAssertEqual(waits.last?.elapsed, 0.5)
        XCTAssertEqual(waits.last?.remaining, 1.5)
        // An older engine sends no `waits`.
        guard
            case .progress(_, let none, let patches) = try ServerMessage.decode(try Fixtures.text("server", "progress"))
        else {
            return XCTFail("progress")
        }
        XCTAssertEqual(none, [])
        XCTAssertEqual(patches, [])
    }

    /// CT-10: the patch levels a Fade has moved, each kind of level with its outputs.
    func testProgressCarriesThePatchLevelsAFadeMoved() throws {
        let text = try Fixtures.text("server", "progress_patches")
        guard case .progress(_, _, let patches) = try ServerMessage.decode(text) else {
            return XCTFail("progress_patches")
        }
        let levels = try XCTUnwrap(patches.first?.levels)
        XCTAssertEqual(levels.map(\.level), [.master, .output, .crosspoint, .deviceOutput])
        XCTAssertEqual(levels.map(\.db), [-6, -3, -120, 0])
        XCTAssertEqual(levels.map(\.output), [nil, 1, 0, nil])
        XCTAssertEqual(levels.map(\.deviceOutput), [nil, nil, 1, 0])
    }

    func testUnknownFieldsAreIgnored() throws {
        var welcome = try Fixtures.json("server", "welcome")
        welcome.set("future_field", .int(1))
        welcome["snapshot"]?.set("future_field", .string("x"))
        welcome["snapshot"]?["document"]?.set("future_field", .bool(true))
        XCTAssertNoThrow(try ServerMessage.decode(try welcome.text()))

        var hello = try Fixtures.json("client", "hello")
        hello.set("future_field", .null)
        XCTAssertNoThrow(try JSONDecoder().decode(ClientMessage.self, from: Data(try hello.text().utf8)))
    }

    func testUnknownServerTypeDecodesToUnknownNotAnError() throws {
        for type in ["stats_v2", "log_tail", "something_new"] {
            let m = try ServerMessage.decode(#"{"type":"\#(type)","anything":[1,2]}"#)
            guard case .unknown(let t) = m else { return XCTFail("\(type)") }
            XCTAssertEqual(t, type)
        }
    }

    func testUnknownRuntimeChangeAndNestedVariantsDoNotFailTheMessage() throws {
        let m = try ServerMessage.decode(
            #"{"type":"runtime","seq":1,"changes":[{"type":"from_the_future","x":1},{"type":"warning","warning":{"type":"new_warning"}}]}"#
        )
        guard case .runtime(_, let changes) = m else { return XCTFail() }
        XCTAssertEqual(changes.count, 2)
    }

    /// A cue state, a reason and a wait of another version cost themselves and not the message: the other
    /// cues' states and times beside them are taken, and a show in which one is so opens.
    func testAnUnknownStateLeavesOutThatCueAlone() throws {
        let m = try ServerMessage.decode(
            #"{"type":"runtime","seq":1,"changes":[{"type":"cue_state","cue":"a","state":"hovering"},"#
                + #"{"type":"cue_state","cue":"b","state":"broken","reason":"beam_lost"},"#
                + #"{"type":"playhead","list":"l","cue":"b"}]}"#)
        guard case .runtime(1, let changes) = m, changes.count == 2,
            case .cueState("b", .broken, nil, false, nil) = changes[0],
            case .playhead(let list, let head, _, _, _) = changes[1]
        else { return XCTFail("\(m)") }
        XCTAssertEqual(list, "l")
        XCTAssertEqual(head, "b")

        let times = try ServerMessage.decode(
            #"{"type":"progress","items":[{"cue":"b","elapsed":1,"remaining":2}],"waits":["#
                + #"{"cue":"a","wait":"beam_wait","elapsed":1,"remaining":2},"#
                + #"{"cue":"b","wait":"post_wait","elapsed":1,"remaining":2}]}"#)
        guard case .progress(let items, let waits, let patches) = times else { return XCTFail("progress") }
        XCTAssertEqual(items.map(\.cue), ["b"])
        XCTAssertEqual(waits.map(\.cue), ["b"])
        XCTAssertEqual(patches, [])

        var golden = try XCTUnwrap(JSONValue.parse(try Fixtures.text("server", "welcome")))
        var snapshot = try XCTUnwrap(golden["snapshot"])
        snapshot.set(
            "cue_states",
            .array([
                .object(["cue": .string("a"), "state": .string("hovering")]),
                .object(["cue": .string("b"), "state": .string("running")]),
            ]))
        golden.set("snapshot", snapshot)
        guard case .welcome(_, let shown, _) = try ServerMessage.decode(try golden.text()) else {
            return XCTFail("welcome")
        }
        XCTAssertEqual(shown.cueStates.map(\.cue), ["b"])
    }

    func testNonJSONFrameThrows() {
        XCTAssertThrowsError(try ServerMessage.decode("not json"))
        XCTAssertThrowsError(try ServerMessage.decode(#"{"no_type":1}"#))
    }

    func testHelloOmitsWorkspaceWhenNilAndSendsItWhenBound() throws {
        let plain = try ClientMessage.hello(Hello(protocolVersion: 1, token: "t", clientName: "c")).text()
        XCTAssertFalse(plain.contains("workspace"))
        XCTAssertFalse(plain.contains("pid"), "no pid: omitted, as the engine expects")
        let withPID = try ClientMessage.hello(Hello(protocolVersion: 1, token: "t", clientName: "c", pid: 812)).text()
        XCTAssertEqual(JSONValue.parse(withPID)?["pid"], .int(812))
        let bound = try ClientMessage.hello(Hello(protocolVersion: 1, token: "t", clientName: "c", workspace: "1"))
            .text()
        XCTAssertEqual(JSONValue.parse(bound)?["workspace"], .int(1), "a doc id is a number on the wire")
        // A store key that is not a doc id is never sent as one.
        XCTAssertThrowsError(
            try ClientMessage.hello(Hello(protocolVersion: 1, token: "t", clientName: "c", workspace: "default")).text()
        )
    }

    func testWorkspaceMessagesDecode() throws {
        let app = try ServerMessage.decode(
            #"{"type":"welcome","protocol_version":3,"workspaces":[{"doc":4,"workspace_id":"w","name":"A","path":null,"dirty":false}]}"#
        )
        guard case .appWelcome(_, let list) = app else { return XCTFail() }
        XCTAssertEqual(list.first?.doc, "4")
        XCTAssertNil(list.first?.pathHash, "an engine before path_hash: no hash")
        guard case .workspaces(let listed) = try ServerMessage.decode(try Fixtures.text("server", "workspaces"))
        else { return XCTFail("workspaces") }
        XCTAssertEqual(listed.map(\.pathHash), ["0123456789abcdef", nil, nil])
        XCTAssertEqual(listed.map(\.fromTemplate), [false, true, false])
        XCTAssertEqual(listed.map(\.host), [nil, nil, "Booth"], "the last is another computer's show")
        let closed = try ServerMessage.decode(#"{"type":"closed","doc":4}"#)
        guard case .closed(let d) = closed else { return XCTFail() }
        XCTAssertEqual(d, "4")
        // A doc id is a number: a string one is not a protocol 2 message.
        XCTAssertThrowsError(try ServerMessage.decode(#"{"type":"closed","doc":"4"}"#))
        guard case .result(_, .ok(let ok)) = try ServerMessage.decode(try Fixtures.text("server", "result_ok_opened"))
        else { return XCTFail("opened") }
        XCTAssertEqual(ok.data?.openedDoc, "4")
        let close = ClientMessage.close(id: 5, doc: "4", discardChanges: true)
        let again = try JSONDecoder().decode(ClientMessage.self, from: Data(try close.text().utf8))
        XCTAssertEqual(again, close)
    }

    /// NET-06: who may join, the state of a joined show and the answers to joining one decode from
    /// their fixtures.
    func testCollaborationMessagesDecodeFromTheirFixtures() throws {
        guard case .collaboration(let state) = try ServerMessage.decode(try Fixtures.text("server", "collaboration"))
        else { return XCTFail("collaboration") }
        XCTAssertTrue(state.sharing)
        XCTAssertEqual(state.code, JoinCode(code: "40718926", expiresIn: 540))
        XCTAssertEqual(state.guests.map(\.name), ["Front of house", "Stage manager"])
        XCTAssertEqual(state.guests.map(\.address), ["192.0.2.20", nil])
        XCTAssertEqual(state.guests.last?.rights, CollabRights(view: true, edit: false, control: false))
        // One right named: the others are left out, not sent as they are thought to be.
        let text = try Fixtures.text("client", "request_set_guest_rights")
        guard
            case .request(_, .setGuestRights(_, let rights)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(text.utf8))
        else { return XCTFail("set_guest_rights") }
        XCTAssertEqual(rights, RightsChange(edit: false))
        let sent = JSONValue.parse(try ClientMessage.request(id: 103, .setGuestRights(key: "k", rights: rights)).text())
        XCTAssertEqual(sent?["request"]?["rights"], .object(["edit": .bool(false)]))
        XCTAssertTrue(state.askFirst)
        XCTAssertEqual(state.asking.map(\.name), ["Production desk"])
        guard
            case .joinWaiting(let join, let host) = try ServerMessage.decode(
                try Fixtures.text("server", "join_waiting"))
        else { return XCTFail("join_waiting") }
        XCTAssertEqual(join, 7)
        XCTAssertEqual(host, "Booth")
        guard case .selections(let people) = try ServerMessage.decode(try Fixtures.text("server", "selections"))
        else { return XCTFail("selections") }
        XCTAssertEqual(people.map(\.name), [nil, "Front of house"])
        XCTAssertEqual(people.map(\.colour), [0, 1])
        XCTAssertEqual(people.map(\.cues.count), [1, 2])
        guard case .runtime(_, let changes) = try ServerMessage.decode(try Fixtures.text("server", "runtime"))
        else { return XCTFail("runtime") }
        let movers = changes.compactMap { change -> HeadMover?? in
            if case .playhead(_, _, let rev, _, let by) = change, rev == 9 { return .some(by) } else { return nil }
        }
        XCTAssertEqual(movers, [.you, .person(3)])
        guard
            case .transport(_, .goSeen(_, let cue?, let rev, 0, false)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(try Fixtures.text("client", "transport_go_seen").utf8)),
            case .transport(_, .goSeen(_, nil, 7, let pending, true)) = try JSONDecoder().decode(
                ClientMessage.self, from: Data(try Fixtures.text("client", "transport_go_seen_audition").utf8))
        else { return XCTFail("go_seen") }
        XCTAssertEqual(cue, ModelID("00000000-0000-0000-0000-00000000000a"))
        XCTAssertEqual(rev, 7)
        XCTAssertEqual(pending, 2)
        guard case .remoteShow(let shown) = try ServerMessage.decode(try Fixtures.text("server", "remote_show"))
        else { return XCTFail("remote_show") }
        XCTAssertEqual(shown.given, CollabRights(view: true, edit: true, control: true))
        XCTAssertNil(shown.allowed)
        guard
            case .remoteShow(let lowered) = try ServerMessage.decode(
                try Fixtures.text("server", "remote_show_lowered"))
        else { return XCTFail("remote_show_lowered") }
        XCTAssertEqual(lowered.allowed, CollabRights(view: true, edit: true, control: true))
        XCTAssertEqual(shown.key, String(repeating: "f0", count: 32))
        for (fixture, link) in [
            ("remote_show", RemoteLink.connected), ("remote_show_retrying", .retrying),
            ("remote_show_show_closed", .ended(.showClosed)), ("remote_show_access_ended", .ended(.accessEnded)),
            ("remote_show_forgotten", .ended(.forgotten)), ("remote_show_unreachable", .ended(.unreachable)),
            ("remote_show_host_changed", .ended(.hostChanged)),
            ("remote_show_other_version", .ended(.otherVersion)), ("remote_show_refused", .ended(.refused)),
            ("remote_show_replaced", .ended(.replaced)),
        ] {
            guard case .remoteShow(let show) = try ServerMessage.decode(try Fixtures.text("server", fixture))
            else { return XCTFail(fixture) }
            XCTAssertEqual(show.link, link, fixture)
        }
        let otherVersion = try Fixtures.text("server", "result_other_version")
        guard case .result(_, .error(let refused)) = try ServerMessage.decode(otherVersion)
        else { return XCTFail("other_version") }
        XCTAssertEqual(refused.code, .otherVersion)
        XCTAssertEqual(refused.version, "0.2.0")
        let unknown = try Fixtures.text("server", "result_outcome_unknown")
        guard case .result(_, .error(let dropped)) = try ServerMessage.decode(unknown)
        else { return XCTFail("outcome_unknown") }
        XCTAssertEqual(dropped.code, .outcomeUnknown)
        for (fixture, expected) in [
            ("result_shared_shows", "Hamlet"), ("result_hosts", "Booth"), ("result_found_shows", "Hamlet"),
        ] {
            guard case .result(_, .ok(let ok)) = try ServerMessage.decode(try Fixtures.text("server", fixture))
            else { return XCTFail(fixture) }
            switch ok.data {
            case .sharedShows(let shows): XCTAssertEqual(shows.map(\.name), [expected])
            case .hosts(let hosts): XCTAssertEqual(hosts.map(\.name), [expected])
            case .foundShows(let shows, let state):
                XCTAssertEqual(shows.map(\.name), [expected])
                XCTAssertEqual(shows.map(\.computer), ["Booth"])
                XCTAssertEqual(shows.map(\.known), [true])
                XCTAssertEqual(state, .looking)
            default: XCTFail(fixture)
            }
        }
    }

    /// A playlist's crossfade: the command as core's fixture, the group's key read back, the mark of the
    /// leaving cue and the problem of a child too short for it.
    func testTheCrossfadeMatchesTheEngineFixtures() throws {
        let cue: ModelID = "00000000-0000-0000-0000-00000000000c"
        var value = PlaylistCrossfade()
        value.on = true
        value.duration = 5
        value.fadeOut.shape.type = "linear"
        value.fadeOut.start = 0.25
        value.fadeIn.shape.type = "custom"
        value.fadeIn.shape.points = [.init(t: 0.5, v: 0.75)]
        value.fadeIn.end = 0.75
        let golden = try Fixtures.json("client", "command_set_crossfade")["command"]
        let encoded = JSONValue.parse(try Command.setProperty(cue, .crossfade(value)).json.text())
        XCTAssertEqual(normalised(encoded), normalised(golden))
        XCTAssertEqual(PlaylistCrossfade(json: golden?["property"]?["value"]), value)
        XCTAssertEqual(PlaylistCrossfade(json: nil), PlaylistCrossfade())

        let marked = try ServerMessage.decode(try Fixtures.text("server", "runtime_state_crossfading_out"))
        guard case .runtime(_, let changes) = marked, case .cueState(_, .running, _, _, let side)? = changes.first
        else { return XCTFail("\(marked)") }
        XCTAssertEqual(side, "out")

        let short = try ServerMessage.decode(try Fixtures.text("server", "runtime_problem_shorter_than_crossfade"))
        guard case .runtime(_, let reports) = short, case .problems(_, let problems)? = reports.first,
            let problem = problems.first
        else { return XCTFail("\(short)") }
        XCTAssertFalse(problem.letsPlay)
        XCTAssertNotEqual(loc("problem.shorter_than_crossfade"), "problem.shorter_than_crossfade")
    }

    /// The Basics and Triggers properties encode as core's fixtures (`command_set_cue_*`).
    func testOthersPropertiesEncodeAsTheFixtures() throws {
        let cue: ModelID = "00000000-0000-0000-0000-00000000000c"
        let cases: [(CueProperty, String)] = [
            (.duckOthers(enabled: true, db: -18, duration: 1.5), "command_set_cue_duck_others"),
            (.fadeAndStopOthers(enabled: true, scope: "list", duration: 2), "command_set_cue_fade_and_stop_others"),
            (.secondColor("light_blue"), "command_set_cue_second_color"),
            (.autoLoad(true), "command_set_cue_auto_load"),
            (.skipIfDisarmed(true), "command_set_cue_skip_if_disarmed"),
            (
                .triggers(
                    hotkey: KeyChord("j", []).hotkeyJSON, enabled: false,
                    wallClock: {
                        var t = WallClockTrigger()
                        t.enabled = true
                        t.hours = 19
                        t.minutes = 25
                        t.days = Set(1...6)
                        t.twelveHour = true
                        return t.json
                    }()),
                "command_set_cue_triggers"
            ),
        ]
        for (property, name) in cases {
            let encoded = normalised(JSONValue.parse(try Command.setProperty(cue, property).json.text()))
            XCTAssertEqual(encoded, normalised(try Fixtures.json("client", name)["command"]), name)
        }
        let blend = Command.setProperty("00000000-0000-0000-0000-00000000000a", .blendMode("multiply"))
        XCTAssertEqual(
            normalised(JSONValue.parse(try blend.json.text())),
            normalised(try Fixtures.json("client", "command_set_cue_blend_mode")["command"]))
        let tick = EffectEdit.setFade("00000000-0000-0000-0000-000000000001", key: "brightness", true)
        XCTAssertEqual(
            normalised(tick.property(in: .picture)),
            normalised(try Fixtures.json("client", "command_set_cue_edit_effects_set_fade")["command"]?["property"]))
        XCTAssertEqual(
            normalised(JSONValue.parse(try Command.setNewCuesAutoLoad(true).json.text())),
            normalised(try Fixtures.json("client", "command_set_workspace_setting_new_cues_auto_load")["command"]))
        // Notes with a styled part, as the notes field reads it from its text.
        let base = TextBase.notes(size: TextBase.notesSize)
        let styled = NSMutableAttributedString(string: "Watch the door", attributes: base.attributes)
        let part = NSRange(location: 6, length: 3)
        let menlo = try XCTUnwrap(NSFont(name: "Menlo-Regular", size: 18))
        styled.addAttributes(
            [
                .font: NSFontManager.shared.convert(menlo, toHaveTrait: [.boldFontMask, .italicFontMask]),
                .foregroundColor: NSColor(srgbRed: 1, green: 0, blue: 0, alpha: 1),
                .backgroundColor: NSColor(srgbRed: 32 / 255, green: 32 / 255, blue: 32 / 255, alpha: 1),
                .underlineStyle: NSUnderlineStyle.single.rawValue,
            ], range: part)
        let runs = StyledText.runs(of: styled, base: base)
        let fixture = try XCTUnwrap(Fixtures.json("client", "command_styled_notes")["command"])
        let command = Command.setProperty("00000000-0000-0000-0000-00000000000a", .notes("Watch the door", runs: runs))
        let encoded = try XCTUnwrap(normalised(JSONValue.parse(try command.json.text())))
        // Menlo has a bold face: the bold italic font is a name of its own, which the fixture's flags restate.
        XCTAssertEqual(encoded["property"]?["runs"]?.arrayValue?.first?["font"]?.stringValue?.hasPrefix("Menlo-"), true)
        let laid = StyledText.attributed(
            "Watch the door", runs: fixture["property"]?["runs"]?.arrayValue ?? [], base: base)
        XCTAssertEqual(
            StyledText.canonical(StyledText.runs(of: laid, base: base)), StyledText.canonical(runs),
            "the fixture's part reads back as the same style the field writes")
        XCTAssertEqual(encoded["property"]?["value"], fixture["property"]?["value"])
    }
}
