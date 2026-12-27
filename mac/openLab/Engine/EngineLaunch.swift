// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Which engine the app starts. The default is the shipping one: detached, relaunching the app
/// when it ends, its `engine.json` in the user's Application Support folder. Debug builds also have
/// the test engine (`-OpenLabEngine test`): the same bundled engine on its virtual audio device,
/// with an Application Support folder of its own, ending with the app (`--watch-stdin`) and never
/// relaunching it. The app's tests run against it.
enum EngineMode: Equatable {
    case real
    #if DEBUG
        case test(TestEngineOptions)
    #endif

    /// Only the process arguments are read (never a persisted default), and only in Debug builds:
    /// a shipping app cannot be switched to the test engine (and its engine has no virtual device).
    ///
    /// The unit-test host always runs the test engine on the stepped clock, whatever its arguments:
    /// a shipping engine started from a test run would outlive it and relaunch the app over the
    /// UI tests.
    static func fromLaunchArguments(
        _ arguments: [String] = ProcessInfo.processInfo.arguments,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> EngineMode {
        #if DEBUG
            if isUnitTestHost(environment) {
                return .test(TestEngineOptions(clock: .stepped, appSupport: TestEngineOptions.freshFolder()))
            }
            guard value(of: "-OpenLabEngine", in: arguments) == "test" else { return .real }
            let clock = value(of: "-OpenLabVirtualDevice", in: arguments).flatMap(TestEngineOptions.Clock.init)
            let support = value(of: "-OpenLabAppSupport", in: arguments).map { URL(fileURLWithPath: $0) }
            var open: [String] = []
            for (i, a) in arguments.enumerated() where a == "-OpenLabOpen" && i + 1 < arguments.count {
                open.append(arguments[i + 1])
            }
            return .test(
                TestEngineOptions(
                    clock: clock ?? .realtime, appSupport: support ?? TestEngineOptions.freshFolder(), open: open,
                    displays: value(of: "-OpenLabVirtualDisplays", in: arguments)))
        #else
            return .real
        #endif
    }

    #if DEBUG
        /// The recent workspaces a test gives the launcher (`-OpenLabRecent <path>`, repeatable), read
        /// only under the test engine; the system's list is the user's and a test must not fill it.
        static func testRecents(_ arguments: [String] = ProcessInfo.processInfo.arguments) -> [URL]? {
            guard !isUnitTestHost(), value(of: "-OpenLabEngine", in: arguments) == "test" else { return nil }
            var out: [URL] = []
            for (i, a) in arguments.enumerated() where a == "-OpenLabRecent" && i + 1 < arguments.count {
                out.append(URL(fileURLWithPath: arguments[i + 1]))
            }
            return out.isEmpty ? nil : out
        }

        /// The size a test asks for the workspace window (`-OpenLabWindowSize WxH`, in points, or `least`
        /// for the window's least size), read only under the test engine: a small screen's window fills
        /// the screen, where a corner drag cannot resize it, so a test that needs a size starts there.
        static func testWindowSize(_ arguments: [String] = ProcessInfo.processInfo.arguments) -> TestWindowSize? {
            guard !isUnitTestHost(), value(of: "-OpenLabEngine", in: arguments) == "test",
                let text = value(of: "-OpenLabWindowSize", in: arguments)
            else { return nil }
            if text == "least" { return .least }
            let parts = text.split(separator: "x").compactMap { Double($0) }
            guard parts.count == 2, parts.allSatisfy({ $0 > 0 && $0 <= 20000 }) else { return nil }
            return .size(CGSize(width: parts[0], height: parts[1]))
        }
    #endif

    private static func value(of flag: String, in arguments: [String]) -> String? {
        guard let i = arguments.firstIndex(of: flag), i + 1 < arguments.count else { return nil }
        return arguments[i + 1]
    }

    /// The app is the host process of the unit tests (XCTest sets this for it).
    static func isUnitTestHost(_ environment: [String: String] = ProcessInfo.processInfo.environment) -> Bool {
        environment["XCTestConfigurationFilePath"] != nil || environment["XCTestBundlePath"] != nil
    }

    @MainActor
    func make() -> (EngineSession, EngineSupervisor) {
        let processes: SystemEngineProcesses
        switch self {
        case .real:
            processes = SystemEngineProcesses()
        #if DEBUG
            case .test(let options):
                processes = SystemEngineProcesses(
                    infoURL: options.appSupport.appendingPathComponent("openLab/engine.json"),
                    arguments: options.engineArguments, firstSpawnArguments: options.openArguments, watchStdin: true)
        #endif
        }
        let session = EngineSession(transport: WebSocketTransport(), infoProvider: { processes.readInfo() })
        return (session, EngineSupervisor(processes: processes, session: session))
    }
}

#if DEBUG
    enum TestWindowSize: Equatable {
        case least
        case size(CGSize)
    }

    /// The test engine's launch: its clock, its Application Support folder and the shows it opens
    /// when first started (not when restarted after a crash: the app reopens its workspaces then).
    struct TestEngineOptions: Equatable {
        enum Clock: String {
            /// Device time moves only on an `advance` request (unit tests).
            case stepped
            /// Device time follows the system clock (UI tests).
            case realtime
        }

        var clock: Clock
        var appSupport: URL
        var open: [String] = []
        /// Virtual displays for the engine's stage host (`ID:WxH,...`), drawn offscreen; nil: no
        /// stage host (no video output) in this test engine.
        var displays: String?
        /// OSC listens in this test engine, on the loopback and a port the system picks (the
        /// app-wide one); a workspace's own port is the one its settings name.
        var osc = false
        /// The name this test engine shares and joins shows under, on the loopback at a port the system
        /// picks; nil: it does neither.
        var collaboration: String?
        /// The UDP port on the loopback by which the test engines that share it find each other's shows; nil: this
        /// one finds none and announces none.
        var finder: UInt16?
        /// Milliseconds this test engine dates presses ahead of the computer's clock, once this file is there.
        var ahead: URL { appSupport.appendingPathComponent("ahead") }

        var engineArguments: [String] {
            ["--virtual-device", clock.rawValue, "--app-support", appSupport.path, "--watch-stdin"]
                + ["--virtual-clock", ahead.path]
                + (displays.map { ["--virtual-displays", $0] } ?? []) + (osc ? ["--virtual-osc"] : [])
                + (collaboration.map { ["--collaboration", $0, "--collaboration-port", "0"] } ?? [])
                + (finder.map { ["--collaboration-finder", "\($0)"] } ?? [])
        }

        var openArguments: [String] { open.flatMap { ["--open", $0] } }

        /// A new path under the temporary directory, with nothing at it: the engine makes its folder when it
        /// starts. Made here, every reading of the launch arguments would leave an empty folder behind.
        static func freshFolder() -> URL {
            let url = FileManager.default.temporaryDirectory.appendingPathComponent(
                "openlab-test-engine-\(UUID().uuidString)", isDirectory: true)
            return url
        }
    }
#endif
