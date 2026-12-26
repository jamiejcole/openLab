# Dependency register

All dependencies must be GPLv3-compatible (`cargo deny` enforces licences). Every dependency needs a row here. Prefer std or an existing crate.

| Crate | Purpose | Licence |
|---|---|---|
| cpal | audio device I/O (CoreAudio, WASAPI) | Apache-2.0 |
| symphonia | decoding WAV/AIFF/FLAC/MP3/AAC/OGG | MPL-2.0 |
| rubato | resampling | MIT |
| signalsmith-stretch | playing a cue at a rate with its pitch kept: the stretcher, a small C++ library the crate builds and wraps (its own two licence files are in the notices). Its build script runs bindgen, so building needs libclang (`docs/dev-setup.md`); on Windows (MSVC) the C++ is built with the static runtime (`engine/.cargo/config.toml`), so it needs no msvcp140.dll | MIT |
| rtrb | lock-free SPSC queues | MIT/Apache-2.0 |
| crossbeam-channel | control-thread inbox | MIT/Apache-2.0 |
| assert_no_alloc | RT allocation guard in debug/test (a normal dependency of openlab-audio for the callback guard and of openlab-engine for the debug global allocator) | BSD-1-Clause |
| rosc | OSC encode/decode | MIT/Apache-2.0 |
| midir | MIDI device lists, input and output on Windows and Linux (TRG-02, CT-31; `engine` crate only): WinMM through windows, ALSA (the alsa version cpal already uses). Std has no MIDI; writing those back ends by hand would be far more unsafe code. Brings parking_lot (Windows); on macOS it is not built | MIT (parking_lot: MIT/Apache-2.0) |
| coremidi | MIDI on macOS (TRG-02, CT-31; `engine` crate only): one CoreMIDI client kept for the MIDI thread's life, whose run loop that thread runs, so devices plugged in later are listed; midir makes a client per open, which CoreMIDI never frees, and offers no run loop. Brings coremidi-sys, core-foundation and block2 | MIT (core-foundation: MIT/Apache-2.0; block2: MIT) |
| tokio, tokio-tungstenite | async networking, WebSocket | MIT |
| socket2 | OSC UDP socket buffer sizes (macOS refuses a reply larger than its default send buffer); network output sockets bound to a chosen interface (feature `all`) | MIT/Apache-2.0 |
| if-addrs | this computer's addresses and their networks (`engine`, `net/collab/find/lan.rs`), to announce and find shared shows on each; std has no such list, and by hand it is unsafe code for each system. No default features; uses libc and windows-sys, both in the tree. Loads only `iphlpapi.dll` and `ws2_32.dll` on Windows. The crate `mdns-sd`, which would do all of it, keeps and reads without bound under a flood (0.23.1), so the messages are our own | MIT/BSD-3-Clause |
| futures-util (`sink` only) | `StreamExt`/`SinkExt` on the WebSocket stream | MIT/Apache-2.0 |
| getrandom | OS CSPRNG for the session token and collaboration's join codes (std has none) | MIT/Apache-2.0 |
| rustls (features `ring`, `std`) | TLS 1.3 with bare public keys for the collaboration link (`engine`, `net/collab/link.rs`); std has no TLS. rustls marks its ring provider deprecated (0.23.48: no post-quantum key exchange); allowed at its one use. Brings rustls-pki-types, rustls-webpki, subtle, untrusted, zeroize | Apache-2.0/ISC/MIT (rustls-pki-types, zeroize: MIT/Apache-2.0; rustls-webpki, untrusted: ISC; subtle: BSD-3-Clause) |
| tokio-rustls (feature `ring`) | rustls over tokio's sockets, same place | MIT/Apache-2.0 |
| ring | rustls's cryptography, and directly the collaboration key pair (Ed25519), the join code's PBKDF2 and its HMAC proofs (`net/collab/keys.rs`): one crypto library in the build. Brings getrandom 0.2 beside the 0.4 openLab uses. Its C and assembly are built by its own build script (a C compiler; no libclang) | Apache-2.0 AND ISC |
| serde, serde_json | serialisation | MIT/Apache-2.0 |
| uuid | cue/workspace ids | MIT/Apache-2.0 |
| thiserror | error types | MIT/Apache-2.0 |
| dirs | per-platform app-support paths | MIT/Apache-2.0 |
| unicode-normalization | NFC normalisation of media paths (core; pure) | MIT/Apache-2.0 |
| tempfile (dev) | temp dirs in persistence tests | MIT/Apache-2.0 |
| proptest (dev) | property tests | MIT/Apache-2.0 |
| naga (dev; `openlab-video`) | validates the video effects' WGSL and makes its checked-in Metal and Direct3D texts (`crates/video` `effects`), so the two are written once; not in the stage host or the engine. Already in the tree through wgpu (the Windows app), so it adds no crate | MIT OR Apache-2.0 |
| objc2, objc2-foundation, objc2-core-foundation, dispatch2 | Objective-C runtime, Foundation, CoreFoundation and the main queue for the stage host (`crates/video`, macOS only); already in the tree through cpal | MIT / Zlib OR Apache-2.0 OR MIT |
| objc2-app-kit | stage host output windows, screens, accessory activation policy (`crates/video`, macOS only) | Zlib OR Apache-2.0 OR MIT |
| objc2-core-graphics | display list, display UUIDs and pixel sizes, display reconfiguration callback (`crates/video`, macOS only) | Zlib OR Apache-2.0 OR MIT |
| objc2-metal | stage drawing (`crates/video`, macOS only) | Zlib OR Apache-2.0 OR MIT |
| objc2-quartz-core | `CAMetalLayer` of each output window (`crates/video`, macOS only) | Zlib OR Apache-2.0 OR MIT |
| objc2-av-foundation, objc2-core-media | reading movies: the probe (codec, size, frame rate, length, first frame) and test-support test movies (`crates/video`, macOS only) | Zlib OR Apache-2.0 OR MIT |
| objc2-av-foundation (in `openlab-audio` too) | the microphone access the system gives openLab (`AVCaptureDevice` authorization status), read before an audio input opens for a Mic cue (`crates/audio` feature `device`, macOS only); already in the tree for the stage host, with only the `AVCaptureDevice` and `AVMediaFormat` headers | Zlib OR Apache-2.0 OR MIT |
| objc2-core-video | pixel buffers of movie frames (`crates/video`, macOS only) | Zlib OR Apache-2.0 OR MIT |
| objc2-image-io | still images: the probe, test-support test stills (`crates/video`, macOS only) | Zlib OR Apache-2.0 OR MIT |
| windows | Win32 windows and displays, Direct3D 11, DXGI, DirectComposition, Media Foundation, the imaging component and DirectWrite for the stage host (`crates/video`), and the adapter list, the socket option that sends by one the clocks that stand and that go on in a sleep, power throttling, the Show Mode keyboard hook and WinHTTP for the list of releases (`crates/adapters`); both Windows only; already in the tree through cpal, only the features used are built | MIT OR Apache-2.0 |
| windows-core | the `windows` crate's core, named directly because its `implement` macro (a COM class of openLab's own: the stream a movie file is handed to Media Foundation as) refers to it by name (`crates/video`, Windows only); already in the tree through `windows` | MIT OR Apache-2.0 |
| snap | Snappy unpacking of HAP movie frames (`crates/video` `hap.rs`, every platform: pure Rust, no dependencies of its own); the format packs frames with Snappy, so there is no std alternative | BSD-3-Clause |
| eframe (with egui, egui-wgpu, winit and wgpu) | the Windows app's window, input and drawing (`crates/app`). Default features off: no bundled fonts (the system's are used), no OpenGL, no Linux window systems; accesskit, clipboard and wgpu on. wgpu and not OpenGL: DirectX 12 with its software adapter is on every Windows 10 machine, OpenGL drivers are not | MIT/Apache-2.0 (its clipboard-win and error-code: BSL-1.0) |
| rfd | the system's open and save dialogs (`crates/app`); default features off | MIT |
| png | writes the self-check's picture of the window (`crates/app` `ui/self_check.rs`); already in the tree through eframe's clipboard images, so it adds no crate | MIT/Apache-2.0 |
| read-fonts | checks that a font file a Text cue names parses before the Windows app hands it to egui, whose font loader stops the program on one it cannot parse (`crates/app` `ui/cue_fonts.rs`); already in the tree as egui's own font reader, so it adds no crate | MIT/Apache-2.0 |
| egui_kittest (dev) | drives and draws the Windows app without a screen in its tests and pictures (`crates/app`) | MIT/Apache-2.0 |
| cargo-fuzz's LLVM harness binding crate (named in `engine/fuzz/Cargo.toml`; fuzz crate only) | fuzz harness; not in shipped binaries | MIT/Apache-2.0 (the LLVM library: Apache-2.0 WITH LLVM-exception) |

Video crates approved by the user (2026-11-13) and added with the code that uses them: objc2-av-foundation, objc2-core-media, objc2-core-video, objc2-image-io and snap (in the table above). Each is used with default features off and only the headers it needs; the stage host is the only crate that links them, except objc2-av-foundation, which `openlab-audio` also links for the microphone access (row above).

## Hand-declared system calls
Calls std lacks are declared next to their one use, each with a `// SAFETY:` comment and a test, not pulled in through a crate:
- `getrusage` / `GetProcessTimes` (`diag::cpu`)
- `pthread_sigmask` / `sigwait` (`platform::signals`)
- ColorSync `CGDisplayCreateUUIDFromDisplayID` (`openlab-video`, `platform::mac::displays`)
- `_exit` (`openlab-video`, `platform::mac::end_now`)
- IOKit `IOPMAssertionCreateWithName` / `IOPMAssertionRelease` and CoreFoundation `CFStringCreateWithBytes` / `CFRelease` (`platform::power`; macOS frameworks linked by name)

## No `tracing`
The show log's records are structured protocol values (`LogEntry`) that clients read with `log_tail`. A small writer thread in `diag/` (bounded channel, size rotation, drop-and-count) replaces the crate and its tree. Skill `engine-lifecycle`.

A new or updated shipped crate changes `THIRD-PARTY-NOTICES.txt`: run `scripts/third-party-notices.py generate` and commit the result (`make lint` fails otherwise).
