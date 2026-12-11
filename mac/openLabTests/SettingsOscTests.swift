// SPDX-License-Identifier: GPL-3.0-or-later

import Darwin
import XCTest

@testable import openLab

/// A blocking OSC-over-TCP client for the engine's listener (SLIP framing, OSC 1.1): what a console
/// on the network does, so the tests see what a peer sees of the settings page's switch and port.
final class OscTcpClient {
    private var fd: Int32 = -1

    /// nil when nothing listens on `port` of the loopback.
    init?(port: UInt16) {
        fd = socket(AF_INET, SOCK_STREAM, 0)
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
        let result = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard result == 0 else {
            close(fd)
            return nil
        }
        var timeout = timeval(tv_sec: 2, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
    }

    deinit { if fd >= 0 { close(fd) } }

    private func padded(_ text: String) -> [UInt8] {
        var bytes = Array(text.utf8) + [0]
        while bytes.count % 4 != 0 { bytes.append(0) }
        return bytes
    }

    /// Sends `address`, with one int, float or string argument when one is given, as one SLIP frame.
    func send(_ address: String, int: Int32? = nil, float: Float? = nil, string: String? = nil) {
        var message =
            padded(address)
            + padded("," + (int == nil ? "" : "i") + (float == nil ? "" : "f") + (string == nil ? "" : "s"))
        if let int {
            message += (0..<4).map { UInt8(truncatingIfNeeded: UInt32(bitPattern: int) >> (24 - 8 * UInt32($0))) }
        }
        if let float { withUnsafeBytes(of: float.bitPattern.bigEndian) { message += $0 } }
        if let string { message += padded(string) }
        var frame: [UInt8] = [0xC0]
        for byte in message {
            switch byte {
            case 0xC0: frame += [0xDB, 0xDC]
            case 0xDB: frame += [0xDB, 0xDD]
            default: frame.append(byte)
            }
        }
        frame.append(0xC0)
        _ = frame.withUnsafeBytes { write(fd, $0.baseAddress, frame.count) }
    }

    /// The reply's text (its JSON body shows in it), nil when none came within two seconds.
    func reply() -> String? {
        var buffer = [UInt8](repeating: 0, count: 65536)
        let n = read(fd, &buffer, buffer.count)
        return n > 0 ? String(decoding: buffer[0..<n], as: UTF8.self) : nil
    }
}

/// Sends `text` as one UDP datagram to `port` of the loopback: a line for the plain-text port.
func sendPlainText(_ text: String, to port: UInt16) {
    let fd = socket(AF_INET, SOCK_DGRAM, 0)
    guard fd >= 0 else { return }
    defer { close(fd) }
    var addr = sockaddr_in()
    addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
    addr.sin_family = sa_family_t(AF_INET)
    addr.sin_port = port.bigEndian
    addr.sin_addr.s_addr = inet_addr("127.0.0.1")
    let bytes = Array(text.utf8)
    _ = withUnsafePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
            sendto(fd, bytes, bytes.count, 0, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
        }
    }
}

/// A socket of `kind` bound to `port` of `address` (by default all of this Mac's); nil when another
/// socket has it.
func boundSocket(_ kind: Int32, _ port: UInt16, address: String = "0.0.0.0") -> Int32? {
    let fd = socket(AF_INET, kind, 0)
    var addr = sockaddr_in()
    addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
    addr.sin_family = sa_family_t(AF_INET)
    addr.sin_port = port.bigEndian
    addr.sin_addr.s_addr = inet_addr(address)
    let bound = withUnsafePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
            Darwin.bind(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
        }
    }
    if bound == 0 { return fd }
    close(fd)
    return nil
}

/// The last port `freeOscPort` gave out.
@MainActor private var lastOscPort = UInt16(20_000 + Int(getpid()) % 10_000)

/// A port nothing has, for TCP and UDP both, and never one given out before. It is below the range the
/// system gives ports out of on its own (49152 and up; UDP ones at random): a port of that range, free a
/// moment ago, can be another program's by the time the engine opens it.
@MainActor
func freeOscPort() -> UInt16 {
    while true {
        lastOscPort = lastOscPort < 45_000 ? lastOscPort + 1 : 20_000
        guard let udp = boundSocket(SOCK_DGRAM, lastOscPort) else { continue }
        defer { close(udp) }
        guard let tcp = boundSocket(SOCK_STREAM, lastOscPort) else { continue }
        close(tcp)
        return lastOscPort
    }
}

/// NET-01: the OSC page of the workspace settings against the real engine with OSC listening (the
/// app-wide listener on a port the system picks) and the workspace on a port of its own, which each
/// test gives it through the page. Each test is a flow of the page: what it shows of the listening
/// port, the switch that stops all OSC control, and a port that cannot be opened.
@MainActor
final class SettingsOscTests: XCTestCase {
    typealias H = CueListHarness
    var engine: TestEngine!
    var port: UInt16 = 0
    var textPort: UInt16 = 0

    /// Types `text` in the port field, leaves it and waits for the engine's answer.
    private func commitPort(_ text: String, _ sc: WorkspaceSettingsWindowController) async throws {
        sc.window?.makeFirstResponder(sc.oscPortField)
        try XCTUnwrap(sc.oscPortField.currentEditor()).string = text
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
    }

    /// Types `text` in the plain-text port field, leaves it and waits for the engine's answer.
    private func commitTextPort(_ text: String, _ sc: WorkspaceSettingsWindowController) async throws {
        sc.window?.makeFirstResponder(sc.oscTextPortField)
        try XCTUnwrap(sc.oscTextPortField.currentEditor()).string = text
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
    }

    override func setUp() async throws {
        port = freeOscPort()
        textPort = freeOscPort()
        engine = try await TestEngine.start(osc: true)
    }

    override func tearDown() async throws { engine?.stop() }

    private func open() async throws -> (Rig, WorkspaceSettingsWindowController) {
        let rig = try await Rig.open("Demo", on: engine)
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        sc.model.localAddresses = { ["192.168.1.20", "10.0.0.7"] }
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        sc.show(page: .osc)
        try await commitPort(String(port), sc)
        return (rig, sc)
    }

    /// Sends a query of cue 1 over `client` until the engine's answer says `status` (the switch's change
    /// reaches the OSC side after the model change), up to a bounded number of tries.
    private func waitForStatus(_ status: String, _ client: OscTcpClient, _ rig: Rig) async throws {
        // Cue 1 exists in the Demo show; the property changes so no probe repeats the one before
        // it (an identical message within 100 ms is dropped unanswered).
        let properties = ["name", "notes", "flagged", "armed", "preWait", "postWait"]
        for n in 0..<200 {
            client.send("/cue/1/\(properties[n % properties.count])")
            if client.reply()?.contains("\"status\":\"\(status)\"") == true { return }
            try await rig.advance(0.01)
        }
        XCTFail("no \(status) answer")
    }

    /// The port the tests give the engine is one it can open: a port another program's UDP socket holds
    /// (TCP free) is not given out.
    func testAFreePortIsFreeForUdpToo() throws {
        let first = freeOscPort()
        let held = ((first + 1)...(first + 8)).compactMap { boundSocket(SOCK_DGRAM, $0, address: "127.0.0.1") }
        defer { for fd in held { close(fd) } }
        let given = freeOscPort()
        XCTAssertFalse(((first + 1)...(first + 8)).contains(given), "\(given) is held for UDP")
    }

    /// Flow "Each workspace listens on its own OSC port": the port typed on the page is the
    /// workspace's, kept in the show and open on both UDP and TCP; one outside 1 to 65535 is
    /// refused with the range stated and the field returns to the port in force.
    func testTheWorkspaceListensOnThePortTypedAndARefusedPortComesBack() async throws {
        let (rig, sc) = try await open()
        XCTAssertEqual(rig.store.model?.settings["osc_port"]?.doubleValue, Double(port))
        XCTAssertNotNil(OscTcpClient(port: port))
        for bad in ["0", "65536", "http", ""] {
            try await commitPort(bad, sc)
            XCTAssertEqual(sc.messageLabel.stringValue, loc("settings.osc.badPort"), bad)
            XCTAssertEqual(sc.oscPortField.stringValue, String(port), "the field returns to the port in force")
        }
        XCTAssertEqual(rig.store.model?.settings["osc_port"]?.doubleValue, Double(port))
    }

    /// Checklist: OSC page → the listening port and whether it is open, this Mac's addresses and a
    /// switch that stops all OSC control.
    func testTheOscPageShowsThePortWhetherItIsOpenThisMacsAddressesAndTheSwitch() async throws {
        let (_, sc) = try await open()
        XCTAssertEqual(sc.oscPortField.stringValue, String(port))
        XCTAssertEqual(sc.oscPortStatus.stringValue, String(format: loc("settings.osc.open"), Int(port)))
        XCTAssertEqual(
            sc.oscAddressesLabel.stringValue, String(format: loc("settings.osc.addresses"), "192.168.1.20, 10.0.0.7"))
        XCTAssertEqual(sc.oscEnabledCheck.state, .on)
        XCTAssertNotNil(OscTcpClient(port: port), "the port is open")
        // Switched off, the page says control is off (the port is still bound), not "listening".
        sc.oscEnabledCheck.performClick(nil)
        await assertEventually("the page says OSC control is off") {
            sc.oscPortStatus.stringValue == String(format: loc("settings.osc.offOpen"), Int(self.port))
        }
    }

    /// Checklist: with the switch off an incoming GO does nothing (and the app's own engine
    /// connection is not affected); switched on again it works.
    func testWithTheSwitchOffAnIncomingGoDoesNothing() async throws {
        let (rig, sc) = try await open()
        let head: () -> ModelID? = { rig.store.playheads[ModelID(H.list)] }
        let client = try XCTUnwrap(OscTcpClient(port: port))
        XCTAssertEqual(head(), H.intro)
        client.send("/go")
        await assertEventually("the GO over OSC moved the playhead") {
            try? await rig.advance(0.02)
            return head() == H.fade
        }
        sc.oscEnabledCheck.performClick(nil)
        await assertEventually { rig.store.isOn(.oscEnabled) == false }
        try await waitForStatus("denied", client, rig)
        client.send("/go")
        client.send("/cue/99/name")
        XCTAssertTrue(client.reply()?.contains("denied") == true)
        try await rig.advance(0.1)
        XCTAssertEqual(head(), H.fade, "an incoming GO did nothing")
        // The app's own connection still works with OSC refused.
        guard case .success = await rig.store.transport(.setPlayhead(list: ModelID(H.list), cue: H.intro)) else {
            return XCTFail("the app's engine connection was affected")
        }
        await assertEventually("the app moved the playhead") { head() == H.intro }
        sc.oscEnabledCheck.performClick(nil)
        await assertEventually { rig.store.isOn(.oscEnabled) == true }
        try await waitForStatus("ok", client, rig)
        client.send("/go")
        await assertEventually("on again: the GO works") {
            try? await rig.advance(0.02)
            return head() == H.fade
        }
    }

    /// The port typed on the page is opened, the old one closed.
    func testChangingThePortOpensTheNewOneAndClosesTheOldOne() async throws {
        let (_, sc) = try await open()
        let new = freeOscPort()
        try await commitPort(String(new), sc)
        XCTAssertEqual(sc.messageLabel.stringValue, "", "not refused")
        XCTAssertEqual(sc.oscPortStatus.stringValue, String(format: loc("settings.osc.open"), Int(new)))
        XCTAssertEqual(sc.oscPortField.stringValue, String(new))
        XCTAssertNotNil(OscTcpClient(port: new))
        await assertEventually("the old port is closed") { OscTcpClient(port: self.port) == nil }
    }

    /// A port typed and left there is opened when the window goes with Done.
    func testAPortTypedIsOpenedWhenTheWindowGoes() async throws {
        let (_, sc) = try await open()
        let new = freeOscPort()
        sc.window?.makeFirstResponder(sc.oscPortField)
        sc.oscPortField.currentEditor()?.string = String(new)
        sc.doneButton.performClick(nil)
        XCTAssertFalse(sc.window?.isVisible == true)
        await sc.edits.answered()
        XCTAssertNil(sc.model.message, "not refused")
        XCTAssertEqual(sc.model.oscListening, OscListening(port: new, open: true, error: nil))
        XCTAssertFalse(sc.window?.isVisible == true)
    }

    /// #944 flow "A port another program holds is reported, not fatal": workspace A listens on its
    /// port; set to a port another program holds, the page says that port is in use, A keeps answering
    /// on its old port and nothing else is affected; a free port typed next opens and the old one
    /// closes. Workspace B set to A's port instead shares it: a message to it acts on both.
    func testAPortAnotherProgramHoldsIsReportedNotFatal() async throws {
        let (rig, sc) = try await open()
        // Another program holds a port (TCP only: the UDP bind that comes first must be undone).
        let busy = freeOscPort()
        let tcp = try XCTUnwrap(boundSocket(SOCK_STREAM, busy, address: "127.0.0.1"))
        defer { close(tcp) }
        listen(tcp, 1)
        try await commitPort(String(busy), sc)
        // Not a refusal of the edit: the page says why in words about ports.
        XCTAssertEqual(sc.messageLabel.stringValue, "")
        XCTAssertEqual(
            sc.oscPortStatus.stringValue,
            String(format: loc("settings.osc.notOpen"), Int(busy), "it is already in use"))
        XCTAssertEqual(sc.oscPortField.stringValue, String(busy))
        let udp = boundSocket(SOCK_DGRAM, busy, address: "127.0.0.1")
        XCTAssertNotNil(udp, "no UDP socket of the engine's is left on it")
        udp.map { _ = close($0) }
        // A still answers on its old port.
        let old = try XCTUnwrap(OscTcpClient(port: port), "A keeps listening on its old port")
        try await waitForStatus("ok", old, rig)
        // The next free port typed opens, the status is plain again and the old port closes.
        let free = freeOscPort()
        try await commitPort(String(free), sc)
        XCTAssertEqual(sc.oscPortStatus.stringValue, String(format: loc("settings.osc.open"), Int(free)))
        XCTAssertNotNil(OscTcpClient(port: free))
        await assertEventually("the old port is closed") { OscTcpClient(port: self.port) == nil }
        // Workspace B (another copy of the show, as a workspace of its own) set to A's port shares it.
        let second = try await Rig.open("Demo", on: engine) { dir in
            let file = dir.appendingPathComponent("Demo.openlab")
            let text = try String(contentsOf: file, encoding: .utf8)
            try text.replacingOccurrences(
                of: "00000000-0000-0000-0000-0000000000d1", with: "00000000-0000-0000-0000-0000000000e1"
            ).write(to: file, atomically: true, encoding: .utf8)
        }
        _ = try await second.store.send(command: .setOscPort(free)).get()
        let shared = try XCTUnwrap(OscTcpClient(port: free))
        shared.send("/cue/1/name", string: "Both")
        await assertEventually("the message acts on both workspaces") {
            try? await rig.advance(0.02)
            await second.sync()
            return rig.store.model?.cue(H.intro)?.name == "Both" && second.store.model?.cue(H.intro)?.name == "Both"
        }
    }

    /// The page opened with the workspace on its own OSC port and its own plain-text port (both typed
    /// on the page: the test engine has no app-wide plain-text port).
    private func openWithTextPort() async throws -> (Rig, WorkspaceSettingsWindowController) {
        let (rig, sc) = try await open()
        try await commitTextPort(String(textPort), sc)
        XCTAssertEqual(sc.messageLabel.stringValue, "", "not refused")
        return (rig, sc)
    }

    /// Checklist (plain-text port): the page shows it beside the OSC port, and a datagram holding a
    /// line of text acts as the OSC message would: `/go` moves the playhead, `/cue/1/name "Door
    /// slam"` names the cue (quotes keep the space), `/cue/1/preWait 2.5` sets its pre-wait.
    func testALineOfTextOnThePlainTextPortActsAsTheOscMessageAndThePageShowsThePort() async throws {
        let (rig, sc) = try await openWithTextPort()
        XCTAssertEqual(sc.oscTextPortField.stringValue, String(textPort))
        XCTAssertEqual(sc.oscTextPortStatus.stringValue, String(format: loc("settings.osc.textOpen"), Int(textPort)))
        XCTAssertEqual(sc.oscPortField.stringValue, String(port), "the OSC port is shown beside it")
        let head: () -> ModelID? = { rig.store.playheads[ModelID(H.list)] }
        XCTAssertEqual(head(), H.intro)
        sendPlainText("/go", to: textPort)
        await assertEventually("the text GO moved the playhead") {
            try? await rig.advance(0.02)
            return head() == H.fade
        }
        let client = try XCTUnwrap(OscTcpClient(port: port))
        sendPlainText(#"/cue/1/name "Door slam""#, to: textPort)
        sendPlainText("/cue/1/preWait 2.5", to: textPort)
        await assertEventually("the cue is named and its pre-wait set") {
            try? await rig.advance(0.02)
            client.send("/cue/1/name")
            let name = client.reply() ?? ""
            client.send("/cue/1/preWait")
            let wait = client.reply() ?? ""
            return name.contains("Door slam") && wait.contains("2.5")
        }
        // Garbage is ignored and the port goes on.
        sendPlainText("", to: textPort)
        sendPlainText("not a line", to: textPort)
        sendPlainText("/go", to: textPort)
        await assertEventually("a GO after the garbage still works") {
            try? await rig.advance(0.02)
            return head() != H.fade
        }
    }

    /// #690 flow "Settings > OSC shows the plain-text port next to the OSC port; the operator changes
    /// it": the engine listens on the new number at once, the old number stops answering, and the
    /// value is saved in the show file: reopened, the page shows it and the workspace listens there.
    func testSettingsOscShowsThePlainTextPortAChangeListensAtOnceAndIsSavedInTheShowFile() async throws {
        let (rig, sc) = try await openWithTextPort()
        XCTAssertEqual(sc.oscTextPortField.stringValue, String(textPort))
        let new = freeOscPort()
        try await commitTextPort(String(new), sc)
        XCTAssertEqual(sc.messageLabel.stringValue, "", "not refused")
        XCTAssertEqual(sc.oscTextPortStatus.stringValue, String(format: loc("settings.osc.textOpen"), Int(new)))
        XCTAssertEqual(sc.oscTextPortField.stringValue, String(new))
        XCTAssertEqual(rig.store.model?.settings["osc_text_port"]?.doubleValue, Double(new))
        await assertEventually("the old number is closed") {
            guard let fd = boundSocket(SOCK_DGRAM, self.textPort, address: "127.0.0.1") else { return false }
            close(fd)
            return true
        }
        let head: () -> ModelID? = { rig.store.playheads[ModelID(H.list)] }
        sendPlainText("/go", to: new)
        await assertEventually("the new port answers") {
            try? await rig.advance(0.02)
            return head() == H.fade
        }
        // Saved with the workspace, not in this Mac's settings.
        let path = engine.folder.appendingPathComponent("text-port-\(UUID().uuidString).openlab").path
        guard case .success = await rig.store.saveAs(path: path) else { return XCTFail("save") }
        await assertEventually("saved") { rig.store.document?.dirty == false }
        let file = try String(contentsOfFile: path, encoding: .utf8)
        XCTAssertTrue(file.contains("\"osc_text_port\": \(new)"), "the show file holds the port")
        sc.close()
        let closed = await rig.testEngine.app.send({ .close(id: $0, doc: rig.doc, discardChanges: false) })
        guard case .success = closed else { return XCTFail("close: \(closed)") }
        await assertEventually("closing the workspace closes its port") {
            try? await self.engine.advance(seconds: 0.02)
            guard let fd = boundSocket(SOCK_DGRAM, new, address: "127.0.0.1") else { return false }
            close(fd)
            return true
        }
        guard case .success(let ok) = await engine.request(.open(path: path)), case .opened(let doc)? = ok.data else {
            return XCTFail("reopen")
        }
        let reopened = Rig(engine: engine, workspace: doc)
        guard await reopened.connect() else { return XCTFail("reconnect") }
        await assertEventually { reopened.store.model != nil }
        let again = WorkspaceSettingsWindowController(store: reopened.store)
        addTeardownBlock { @MainActor in again.close() }
        await again.present().value
        again.show(page: .osc)
        await assertEventually("the reopened page shows the port, listening") {
            again.oscTextPortField.stringValue == String(new)
                && again.oscTextPortStatus.stringValue == String(format: loc("settings.osc.textOpen"), Int(new))
        }
        let reopenedHead: () -> ModelID? = { reopened.store.playheads[ModelID(H.list)] }
        let before = reopenedHead()
        sendPlainText("/go", to: new)
        await assertEventually("the reopened workspace takes text there") {
            try? await reopened.advance(0.02)
            return reopenedHead() != before
        }
    }

    /// #690 flow "A port the operator types that is out of range, already used by the OSC port, or
    /// taken by another program": the first two are refused with the reason and the previous port
    /// keeps working; another program's port is kept and the page says it is not listening and why.
    func testAPlainTextPortOutOfRangeOnTheOscPortOrTakenIsRefusedOrShownNotListening() async throws {
        let (rig, sc) = try await openWithTextPort()
        let head: () -> ModelID? = { rig.store.playheads[ModelID(H.list)] }
        try await commitTextPort("70000", sc)
        XCTAssertEqual(sc.messageLabel.stringValue, loc("settings.osc.badPort"))
        try await commitTextPort(String(port), sc)
        XCTAssertEqual(sc.messageLabel.stringValue, String(format: loc("settings.osc.textIsOscPort"), Int(port)))
        XCTAssertEqual(sc.oscTextPortField.stringValue, String(textPort), "the field shows the port in force")
        XCTAssertEqual(rig.store.model?.settings["osc_text_port"]?.doubleValue, Double(textPort))
        sendPlainText("/go", to: textPort)
        await assertEventually("the previous port still works") {
            try? await rig.advance(0.02)
            return head() == H.fade
        }
        // Another program's port: kept as the setting, shown as not listening with the reason, and the
        // workspace's OSC port goes on.
        let busy = freeOscPort()
        let held = try XCTUnwrap(boundSocket(SOCK_DGRAM, busy, address: "127.0.0.1"))
        defer { close(held) }
        try await commitTextPort(String(busy), sc)
        XCTAssertEqual(sc.messageLabel.stringValue, "", "kept, not refused")
        XCTAssertEqual(sc.oscTextPortField.stringValue, String(busy))
        XCTAssertEqual(
            sc.oscTextPortStatus.stringValue,
            String(format: loc("settings.osc.textNotOpen"), Int(busy), "it is already in use"))
        XCTAssertEqual(sc.oscPortStatus.stringValue, String(format: loc("settings.osc.open"), Int(port)))
        XCTAssertNotNil(OscTcpClient(port: port), "OSC still listens")
    }
}
