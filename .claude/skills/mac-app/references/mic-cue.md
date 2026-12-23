# Mic cue (app)

Engine side (inputs, resolution, loss): skill `devices`. Wire messages: skill `wire-protocol`.

- Mic cues (CT-02, AUD-20; UI map `inspector.mic.*`): the Mic button (Audio's toolbar group) and Cues > Mic (Cmd-2) add one on the first input and output patches (`kindJSON(inputPatch:)`, one channel routed to output 1).
- Tabs: Basics, Triggers, I/O, Levels, Trim, effects (references/effects.md); QLab's Objects is left out, as for an Audio cue.
- It sounds as an Audio cue does (`Cue.sounds`, `LevelSet(kind:)`): its Levels rows are its `channels` (`inputRows`), its meters `.cue(id)`.
- Its Duration is typed (`durationKinds`); 0 has no end (`restingDuration` nil, counted up as a still). A Fade may target it; Paste Cue Properties takes levels, output patch and duration, never rate.
- The I/O tab (`InspectorMicIO.swift`, `MicIOControls`, rows in the I/O grid above the rule):
  - the input pop-up (each patch and its device, None, Audio Inputs Settings…, a submenu making a patch on the system input or a listed device with inputs and putting the cue on it in one transaction, a deleted patch's item), Edit (Audio Inputs page), the channel pop-up (1 to the device's inputs, at most 24) and first input (only inputs that leave room; a cue's own out-of-range value stays listed), the device's input count, and the cue's first problem in words.
  - More channels moves the first input down to fit and routes each new channel to the output of its number.
  - The output patch rows are the Audio cue's, with None.
  - The input list is asked for once (`askedInputDevices`), then `input_devices` keeps `store.inputDevices` current.
- Audio Inputs settings page (`AudioInputsPane`, page `audioInputs` beside Audio Outputs):
  - New Input Patch (Command-N; on the system input), a row per patch (name typed in place, device pop-up with each device's input count and a gone device marked not connected, remove), an access line (grey, as the page's notes) and Privacy Settings… (the system's Microphone privacy page) while access is denied or undetermined.
  - Removing a patch a Mic cue reads is refused naming the cue, as for output patches.
- Test support: `input_plug`, `input_unplug`, `input_access` (`MicCueTests`); a plugged virtual input reads 0.25 on every channel.
