<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# The stage host on Windows (`platform/windows`)

Read with the skill's platform-neutral parts: `host.rs`, `platform/paint.rs` (what is drawn), `platform/pictures.rs` (the decode thread and its limits), `platform/pacing.rs` (when a frame is drawn) are the same code as on macOS. Only what differs is here.

## Windows, displays and the keys
- Win32 windows drawn with Direct3D 11 (`gpu.rs`) through DXGI flip-discard swap chains (`chain.rs`); Microsoft's software renderer (WARP) where there is no graphics card, so CI draws the same pixels. Shaders are the Mac's, compiled at start by the system's `d3dcompiler_47`.
- Displays (`displays.rs`): the active paths of `QueryDisplayConfig`; a display's id is its monitor device path (stable across restarts and the same port), else its GDI name. Sizes are real pixels (the process is per-monitor DPI aware). The main display is first. `WM_DISPLAYCHANGE` on a hidden window reads them again, and once more 500 ms later.
- An output (`output.rs`) is a topmost, never-activated tool window over the display's whole area, shown only once its first frame is drawn, and put on top again about once a second (the taskbar and other topmost windows come up silently). Exclusive full screen is never used: it takes the keys and is lost with them.
- Stand back: not topmost and at the bottom of the stack (over the desktop), set at once on every open window. Guides alone: another window, layered and click-through, drawn through DirectComposition with premultiplied alpha, up before the one it replaces goes.
- Keys (`operator.rs`): a click on a stage gives the app's front main window the foreground; every poll does the same (at most every 250 ms) if a window of the stage host has it.
- While a stage covers a display the displays and the computer are kept from sleeping.

## Frames
- The main thread waits for window messages and one event, which the line reader, the 16 ms timer and the pacing display's refresh thread (`refresh.rs`, `WaitForVBlank`) set. It never waits for a display: a frame is drawn only if the swap chain's latency handle says there is room. Otherwise the display is owed the frame (drawn at the next one), and past 100 ms the host is told it is skipping.
- Monitor windows (`monitor.rs`) live on a thread of their own, since Windows holds a window's thread for as long as it is dragged. The main thread orders and reads through `Shared`, waits for neither, and draws into the window's child view.
- A monitor's Float box and clone button are in a strip over the picture, drawn by us (a system control would take the keys). Its frame crosses the link as on macOS: the bottom left corner, up from the bottom of the main display.

## Media
- `media.rs`: H.264 and HEVC through Media Foundation's source reader, on the graphics card's decoder with a fall back to software; every frame is copied to memory on its decode thread.
  - The file is opened by openLab (`stream.rs`, an `IStream` over a std file) and handed over as a stream: Media Foundation's own file opening keeps others from writing it, so a file saved over under a show would be refused.
    - A movie keeps the file it was opened from (`Movie::file`), and every later reader (a seek, a loop's next pass, a step ahead) reads that file, as AVFoundation's asset does: `stream::again` opens it anew while its path still names it (told by volume and file number, or by length and times where the volume gives no number), else gives the held one. Opened anew because Windows does one thing at a time with an open file: a read ahead waiting for a slow volume would hold up the length check of every frame.
  - A file cut short under a playing movie plays to the cut: Media Foundation reads well ahead of the frame it hands out, and its reading ahead meeting the missing data could fail the whole reader seconds early, its good frames lost (seen on CI's runner).
    - So the stream reads the part the file no longer holds as zeros, up to where the index's frames end but never past the file's length when the movie was opened (`media.rs` `kept`; also the size the stream tells, so Media Foundation is never told a size the file never had, whatever a damaged index claims). A movie already cut short when opened gets no zeros: its reader may fail before the cut.
    - `next` fails "cut short" at the first frame, by display time, whose data by the index (`mov.rs`, read for every movie; none for a movie in fragments, which keeps no check) is past the file's length now or reaches the lowest place any of the movie's streams read zeros (`stream.rs` `Zeroed`, shared by its streams, only lowered).
    - So a frame decoded from zeros is refused even once the file is whole again (a movie saved over itself in place: cut, then written back), with every frame stored after it. `Movie::cut_at` is worked out again only when the length or that place changes; also at an end the decoder reaches early.
    - A movie whose first frame by the index is past the cut, or was read as zeros, is refused at its open as cut short, whatever Media Foundation made of it.
  - The reader's video processor has its frame rate conversion turned off (`MF_XVP_DISABLE_FRC`): it gave frames the times of an even rate, so a still tail slowed every frame. Media Foundation is looked up at run time: a Windows without it (an N edition, a bare server) starts and plays everything else, and such a movie's cue is broken with that reason.
- HEVC needs Microsoft's extension from its store; without it the cue is broken and the reason names the codec. ProRes is refused: Windows has no decoder.
- `mov.rs` reads a movie's index (codec, size, rate, length, edits, HAP's frames): Media Foundation hands over no samples of a codec it does not know, and starts some movies' times elsewhere than AVFoundation does.
- Stills: the imaging component, premultiplied, turned as a photo's orientation tag says.
- Text (`text.rs`): DirectWrite. A font is found by its PostScript name; Helvetica's names (a new cue's font) give Arial, made to its measures (skill `qlab-behaviour` Q1331).

## A lost graphics card
- A driver update, a driver restart or a card taken away fails the next draw. `Win::revive` then makes a new device (looked for at most once a second while there is none), gives each window a new swap chain (the window stays, so the desktop never shows) and reads every picture again at its place. The host is told nothing: its pictures are open.
- Test: `mod.rs` `a_lost_graphics_card_is_replaced_and_every_picture_drawn_again_where_it_is`.

## Tests
- `stages.rs`, `video_cues.rs` and the shared unit tests run on Windows as on macOS. A test's shell script never hands over to a long-running command (`exec sleep`): killing the shell on Windows leaves what it started running, holding the test's output open. Media is made by the stage host: stills, HAP, and H.264 or HEVC where this Windows has the encoder. No AAC track and no ProRes is made: those tests record a skip.
- `output_window.rs` is macOS only (it reads AppKit's own window); what it proves is in `mod.rs` `a_stage_covers_its_display_and_never_takes_the_keys` and `monitor.rs`.
- CI runs them in the `video-windows` job (`scripts/rust-checks.sh test-video`, Media Foundation installed first); the Windows `rust` job leaves the crate out (`test-no-video`).
- On that hosted runner (no graphics card, so the software renderer, and no HEVC encoder) the tests that need ProRes, HEVC or AAC record a skip: twelve of `video_cues.rs` (one for its AAC case only), each named in the skip file with its reason.
  - `media.rs` tests that frames keep their own times, that a movie being read leaves its file open to writers and that one cut short while read gives every frame before the cut, then fails, also when the file is written back after zeros were read, that one cut before its first frame is refused at its open, how long a stream is kept and where the cut falls.
  - `stream.rs` tests the stream itself, which file another reader gets, a file cut short under it, and that where zeros were read stays marked once the file grows back.
- Only a real machine shows: a graphics card's decoder, refresh pacing on a real display, several displays, HEVC, and a window over another app's.
