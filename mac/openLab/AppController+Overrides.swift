// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The Override Controls panel (PB-10) and its link to the engine. The override is engine-wide and
/// in memory only: the panel shows what the engine's `status` says, so a restarted engine (off
/// again) or another client's change is followed, and a relaunched app starts with it on.
extension AppController {
    func showOverrideControls() {
        overrides.onChange = { [weak self] network, timecode, midi in
            Task { await self?.setOutputOverrides(network: network, timecode: timecode, midi: midi) }
        }
        overrides.onTimecodeInputChange = { [weak self] disabled in
            Task { await self?.setTimecodeInputOverride(disabled: disabled) }
        }
        overrides.onNetworkInputChange = { [weak self] input in
            Task { await self?.setNetworkInputOverrides(input) }
        }
        syncOverridePanel()
        overrides.show()
    }

    /// Redraws the panel whenever this store's `status` changes.
    func watchOverride(of store: WorkspaceStore) {
        // `$status` publishes before it changes: hop one turn so the stores hold the new value.
        statusSubs[ObjectIdentifier(store)] = store.$status
            .map { OverrideState(status: $0) }
            .removeDuplicates()
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in MainActor.assumeIsolated { self?.syncOverridePanel() } }
    }

    /// `store`'s status when it is this Mac's engine's: another computer's show has that computer's.
    private func ours(_ store: WorkspaceStore) -> SystemStatus? { store.isRemote ? nil : store.status }

    /// The engine's override state as the stores last heard it; nil with no status to go by.
    var networkOutputDisabled: Bool? {
        let flags = session.orderedStores.compactMap { ours($0.store)?.networkOutputDisabled }
        return flags.isEmpty ? nil : flags.contains(true)
    }

    var timecodeOutputDisabled: Bool? {
        let flags = session.orderedStores.compactMap { ours($0.store)?.timecodeOutputDisabled }
        return flags.isEmpty ? nil : flags.contains(true)
    }

    var timecodeInputDisabled: Bool? {
        let flags = session.orderedStores.compactMap { ours($0.store)?.timecodeInputDisabled }
        return flags.isEmpty ? nil : flags.contains(true)
    }

    var networkInputOverrides: NetworkInputOverrides? {
        session.orderedStores.compactMap { ours($0.store).map { NetworkInputOverrides($0) } }.first
    }

    /// The MIDI overrides as the stores last heard them; nil with no status to go by. Engine-wide, so any
    /// workspace's status says them.
    var midiOverrides: MidiOverrides? {
        session.orderedStores.compactMap { ours($0.store)?.midiOverrides }.first
    }

    func syncOverridePanel() {
        overrides.sync(
            networkDisabled: networkOutputDisabled, timecodeDisabled: timecodeOutputDisabled, midi: midiOverrides,
            timecodeInputDisabled: timecodeInputDisabled, networkInput: networkInputOverrides)
    }

    func setNetworkInputOverrides(_ input: NetworkInputOverrides) async {
        if case .failure(let e) = await session.setNetworkInputOverrides(
            externalDisabled: input.externalDisabled, localDisabled: input.localDisabled)
        {
            beep()
            for (_, store) in session.orderedStores { log(e, on: store) }
            syncOverridePanel()
        }
    }

    func setTimecodeInputOverride(disabled: Bool) async {
        if case .failure(let e) = await session.setTimecodeInputOverride(disabled: disabled) {
            beep()
            for (_, store) in session.orderedStores { log(e, on: store) }
            syncOverridePanel()
        }
    }

    /// The panel sends every value it shows (the engine sets them all with each request), so a click on
    /// one switch leaves the others as they are.
    func setOutputOverrides(network: Bool, timecode: Bool, midi: MidiOverrides = MidiOverrides()) async {
        if case .failure(let e) = await session.setOutputOverrides(
            networkDisabled: network, timecodeDisabled: timecode, midi: midi)
        {
            beep()
            for (_, store) in session.orderedStores { log(e, on: store) }
            // The engine did not take it: the switch goes back to what the engine says.
            syncOverridePanel()
        }
    }
}

/// What the override panel draws from one workspace's `status`.
struct OverrideState: Equatable {
    var network: Bool?
    var timecode: Bool?
    var midi: MidiOverrides?
    var timecodeInput: Bool?
    var networkInput: NetworkInputOverrides?

    init(status: SystemStatus?) {
        network = status?.networkOutputDisabled
        timecode = status?.timecodeOutputDisabled
        midi = status?.midiOverrides
        timecodeInput = status?.timecodeInputDisabled
        networkInput = status.map { NetworkInputOverrides($0) }
    }
}
