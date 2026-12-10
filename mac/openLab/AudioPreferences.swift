// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import Foundation

/// The audio part of the application preferences (UI-01, AUD-21): this machine's output devices,
/// the buffer size each is asked for, and the clock device the engine opens at its next start.
/// Machine settings, not the show's: it reads and writes them through the app's own engine
/// connection, which the window never sees.
@MainActor
final class AudioPreferencesModel {
    /// The buffer sizes offered, in frames (the engine takes 16 to 1024; QLab 5 offers powers of two).
    static let bufferSizes: [Int] = [16, 32, 64, 128, 256, 512, 1024]

    private let client: EngineClient
    /// Set by `refresh`; a test sets it to draw a device the engine's host does not have.
    var devices: [DeviceEntry] = []
    /// The device kept for the next engine start (nil: the system default).
    private(set) var chosenDevice: String?
    /// The device list was read: anything here can be changed.
    private(set) var loaded = false
    /// The last refusal or failure, in words; cleared by the next success.
    var message: String?
    /// The last refusal of a preference, in words; cleared by the next success.
    var preferencesMessage: String?

    init(client: EngineClient) { self.client = client }

    /// The connection to the engine, as it changes: the window reads again once it is up.
    var connectionStates: AnyPublisher<ConnectionState, Never> { client.$state.eraseToAnyPublisher() }

    /// Nothing was read yet and the engine has not refused the connection for good: it is still
    /// starting (or reconnecting), so the window waits instead of showing an error.
    var isStarting: Bool {
        if loaded { return false }
        if case .failed = client.state { return false }
        return client.state != .connected
    }

    /// Seconds a workspace is left alone before it is autosaved (nil: not read yet).
    private(set) var autosaveInterval: UInt32?
    static let autosaveRange: ClosedRange<UInt32> = 5...600

    /// Reads the preferences (with `refresh`).
    func refreshPreferences() async {
        if case .success(let ok) = await client.send({ .request(id: $0, .preferences) }),
            case .preferences(let autosave, _, _)? = ok.data
        {
            autosaveInterval = autosave
        }
    }

    /// Sets the autosave interval to `text` seconds. False, with a message naming the range, when
    /// it is not a whole number in range or the engine refuses; the field goes back to the
    /// interval in force.
    @discardableResult
    func setAutosaveInterval(_ text: String) async -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        guard let seconds = UInt32(trimmed), Self.autosaveRange.contains(seconds) else {
            preferencesMessage = String(
                format: loc("prefs.general.autosave.range"), Int(Self.autosaveRange.lowerBound),
                Int(Self.autosaveRange.upperBound))
            return false
        }
        let result = await client.send({
            .request(id: $0, .setPreferences(autosaveInterval: seconds, logLevel: nil, duplicateOscMs: nil))
        })
        await refreshPreferences()
        switch result {
        case .success:
            preferencesMessage = nil
            return true
        case .failure(let e):
            preferencesMessage = e.detailText
            return false
        }
    }

    func refresh() async {
        switch await client.send({ .request(id: $0, .listDevices) }) {
        case .success(let ok):
            if case .devices(let list, let selected)? = ok.data {
                devices = list
                chosenDevice = selected
                loaded = true
            }
        case .failure(let e):
            loaded = false
            message = e.detailText
        }
    }

    /// The device whose clock the show runs on now (the engine's primary).
    var primary: String? { devices.first { $0.primary }?.name }

    /// What the engine opens at its next start: the chosen device, else the system default.
    var nextStartDevice: String? { chosenDevice ?? devices.first { $0.isDefault }?.name }

    /// The next start would open another clock device than the one playing now.
    var needsRestart: Bool {
        guard let next = nextStartDevice, let primary else { return false }
        return next != primary
    }

    /// The chosen device is not in the list (unplugged): the next start falls back to the default.
    var chosenDeviceMissing: Bool {
        guard loaded, let chosen = chosenDevice else { return false }
        return !devices.contains { $0.name == chosen }
    }

    /// Keeps `name` (nil: the system default) as the clock device for the next engine start.
    func chooseDevice(_ name: String?) async {
        switch await client.send({ .request(id: $0, .setOutputDevice(device: name)) }) {
        case .success: message = nil
        case .failure(let e): message = name.map { FailureText.device($0, e) } ?? e.detailText
        }
        await refresh()
    }

    /// Asks `device` for `frames` per callback. A device that plays reopens at once at that size
    /// (its cues play on after the gap), so nothing needs a relaunch.
    func setBufferSize(_ device: String, frames: Int) async {
        guard devices.first(where: { $0.name == device })?.bufferFrames != frames else { return }
        switch await client.send({ .request(id: $0, .setBufferSize(device: device, frames: UInt32(frames))) }) {
        case .success: message = nil
        case .failure(let e): message = FailureText.device(device, e)
        }
        await refresh()
    }
}
