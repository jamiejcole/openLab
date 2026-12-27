# Collaboration link (`net/collab/`)

TLS 1.3 between two engines, by which a second computer joins a show and works on it.
**Off by default:** both sides exist only in an engine started with `--collaboration NAME` (`host/mod.rs`, `Collaboration`), as the apps start it (skills `mac-app` and `windows-app`, `references/collaboration.md`); even then no port is open until a show is shared, and no thread or link of the joining side until the app sends `join_show`.
Files, both sides: `keys.rs` (key pair, code, proofs), `wire.rs` (frames, messages in parts), `link.rs` (TLS, joining side's hello), `wires.rs` (an accepted link in both directions at once).
- Show computer: `listener.rs`, `door.rs` (what strangers may cost it), `guesses.rs` (the thread that tests codes), `share.rs` (a guest at a show), `broadcasts.rs` (each guest's queue).
- Joining computer: `relay.rs` (join, retry, the show's task), `peer.rs` (the show computer as heard), `outbox.rs` (what is asked of it), `copy.rs` (its show as known here).

## Must not break
- **Off means no socket.** `Listener::new` opens nothing and starts no thread; `set(None)` closes the port first, then ends every link.
- **Nothing here can hold up the show.** The thread and runtime are its own; `set`, `state`, `new_code` and `let_go` return at once; the audio thread has no part in it.
- **A fault stays here.** A panic in one link's task ends that link; one in the thread itself shows a problem, and switching on starts a new thread.
- **No secret is printed.** `CollabCode`, `Proof`, `Identity` and `Link` have redacted `Debug`; errors and log lines never name a code. `HostState::code` holds the live code: for the local screen only, never for a link or the show log.
- **No cryptography of our own.** TLS is rustls; keys, PBKDF2 and HMAC are ring. Change a construction only for another published one.
- **A guess is limited and counted before it is tested** (`Desk::admit`), as the test costs a stretch; a right one is taken back from the count. The test is made off every lock, so `Desk::redeem` then uses the code up in one step under one lock, and only if it is still the very one that was tested and has not expired.
- **Codes are stretched for nobody but on the thread `openlab-codes`** (`guesses.rs`), one at a time and at a lower priority than what plays the show; never on the link's thread or its helpers. A computer that comes with its key alone causes no stretch.
- The code shown is the one that is open: both change under one lock (`Shared::set_code`). A wake of `code_gone` may be left over from an earlier code, so `keep_code` looks at the desk and never withdraws a code for the wake alone.
- **A remote show never reaches the control thread.** It is no `Doc`: its windows are served by the relay's own threads (`openlab-join`, started by the first join). The control loop only keeps the list of hosts and hands out the doc id (`control/hosts.rs`), so a fault, flood or stall of one costs no show here anything. A lost link is an `info` log line: no alarm, no relaunch, no recovery offer.
- **Nothing is ever sent twice** (`Outbox::fail`), and **a code is only used for the join it was typed for**: every later try has the pinned key.

## Who is who
- Each computer has one Ed25519 key pair, `<app-support>/openLab/collab.key` (PKCS#8), mode 0600 on Unix, tightened again if found open. On Windows it is in `%LOCALAPPDATA%\openLab`, which does not roam to other computers as `%APPDATA%` does; the user's profile protects it.
- A computer is known by the SHA-256 of its public key's `SubjectPublicKeyInfo` (core's `CollabKey`); that is what either side pins, settings keep and the app is shown.
- TLS carries bare public keys (RFC 7250) both ways: no certificates, no authority, no session resumption, ALPN `openlab-collab/1`.
- Key file missing: a new key. Damaged: kept as `.corrupt`, a new key, and `HostState::problem` says so; computers that pinned the old key refuse this one until they join with a code again. Unreadable: sharing does not start and the file stays, as the key may be good.
- **First join:** a code of eight digits (core's `CollabCode`, one of 10^8, all as likely), replaced when used, after 10 minutes or by `new_code`, never for wrong guesses. Both sides stretch it anew for each connection (PBKDF2-HMAC-SHA-256, 600 000 rounds), with a salt exported from the TLS session under a label of its own (`CODE_SALT` in `link.rs`; RFC 8446, 7.5): fresh each time, known to both ends and neither's to choose. No message carries it.
- A sanitizer build alone stretches with 1 000 rounds (cfg `openlab_sanitizer`, which only the Makefile's `sanitize-*` targets set): instrumented, the shipped number does not fit the link's time limits.
- A proof is HMAC-SHA-256 under that key over a side label, the session's `tls-exporter` binding (RFC 9266) and both public keys. The keys are named because the TLS 1.3 exporter does not cover the joining side's.
- The joining side proves first; the show computer answers with its own proof, and without a right one the joining side believes nothing and pins nothing.
- **Later joins:** the joining side pins the show computer's key (checked inside TLS, before it sends anything) and the show computer asks `People::admission` about the other's: known with View, known without (`Refusal::NoAccess`) or not known (`CodeNeeded`).
- **Asked first** (the default): a new computer whose code was right is kept nowhere. `Book` lets its link stay (`set_asking`), its `Join` is answered only once the operator has, and the link says `FromHost::Asked` meanwhile. Pings go on, so a computer that waits and goes is noticed at once. The code is used up either way.
- **What eight digits stand up to.**
  - Guessing online: the door's limits below. One address gets some 10 guesses a minute, a flood from ever new addresses some 18 000 while a code lives: one chance in about 5 500 each 10 minutes, for as long as sharing stays on and the flood lasts.
  - Guessing offline: hardly. An impostor at the show computer's address (or in the middle) gets one proof from a computer that joins there with a code. The salt is that connection's own, so nothing made beforehand helps: finding the code takes up to 10^8 stretches within its 10 minutes. One graphics card does some 15 000 a second (an estimate from published rates), about a tenth of them; a dozen cards do them all.
  - What it has then: it can ask the show computer to be let in, as a new computer. **Being asked first is still what guards**: nothing is shown and nobody is let in until the operator says so.
  - The name in that question is the one the computer gives itself, so an impostor can take the expected one; the address beside it is the network's.
  - With asking first off it is let in with View alone (`NEW_GUEST_RIGHTS`): it reads the show, writes notes and flags, and neither edits nor runs cues until the operator ticks more.
  - And it can answer the joining computer as the show computer would, which then pins the wrong key: that window is on the impostor's show. What comes over the link is untrusted there anyway, and nothing of that computer's own shows is reached.
  - Later joins rest on the keys, not on the code. A code that stands up offline whatever the attacker owns needs a password-authenticated key exchange, or more characters.

## Limits
- 10 s from accept to the answered hello, in total, both stretches of a first join and the wait for a turn included. Before that at most 16 KiB from a peer; a frame is at most 1 KiB, refused from its length alone.
- **At the door** (`door.rs`), before anybody is known: 48 connections in all, 24 per IPv6 /64, 8 per address. A full door sends away an old silent one, never the newcomer: the oldest of the same address, else of the stranger's address with the most. Addresses a known computer has joined from (since the listener was made) keep their places.
- Handshakes begun: per address 8 at once then 1 a second, per IPv6 /64 12 then 5, all strangers together 20 then 20. An address that has not tried for 10 s has 10 a second more with others like it, so those who try without a pause do not use up its chance. A known computer's address has its own allowance and is outside the last three.
- Connections are taken from the system 32 at a time with 5 ms between, from a queue of 1024 (a Mac allows 128). Measured on Linux with 600 sockets of one address connecting without end: a known computer joins in 0.13 s at most and the thread takes 7 % of a core (85 % with no pause). With a queue of 128 a join there took up to about 1 s, as a connection that finds it full is tried again a second later.
- Wrong codes: OSC's `Lockouts` (an instance of its own): 5 per address lock it out for 30 s, 25 a minute from one IPv6 /64 stop that network, 50 a minute in all stop every try. A locked-out try is refused untested. A try whose connection ends before its test does stays counted.
- **Codes being tested:** one at a time, 8 strangers waiting, one of an address; computers in the list wait in a queue of their own (8) that goes first. No room: told to wait (`Refusal::Wait`), not counted. A flood from ever new addresses can so keep one core busy while it lasts, and a new computer waiting; switched off, the queue is dropped and nothing waits for the stretch under way.
  The last two hold only for an address that guessed wrongly in the last minute, so they alone keep out nobody who typed the right code (while eight strangers' guesses wait, though, one more is told to wait): what bounds the guesses of ever new addresses is the handshakes, some 18 000 while a code lives, of its 10^8. Known computers are not affected.
- A computer joins at most 4 shows (`MAX_REMOTE_SHOWS`), 4 joins under way at once (`MAX_JOINS`).
- **Its rights come first:** `JoinAnswer::Joined` carries them and they go out before the answer to its joining. Until told, a guest's engine goes by a new guest's rights and would refuse a GO it may give.
- 16 links, those that wait to be let in among them. A computer that joins again replaces its own link (`Bye::Replaced`), at most once a second; sooner it is told to wait before its code is tested, so the code stays good.
- A show message is JSON in parts of 16 KiB, 1 MiB (guest's) or 32 MiB in all; pings and a guest's stops go between the parts. After the hello a frame is at most a part.
- **Each guest's broadcasts:** 4096 or 64 MB waiting, meters and the like 64; past that it is cut off, never waited for, and takes the show anew when it joins again.
- The joining side reads 8 MB/s on average, 64 MB at once, and time spent acting on it counts as bytes (a quarter of a processor for long), a rest never over 10 s; the rest waits in the network. An answer is passed on up to 64 KiB, a piece of a cue's picture up to one part (16 KiB), a list of the show folder's files up to 4 MiB, a waveform up to 16 MiB, its first parts 32 times up to 4 MiB.
- A piece of a cue's picture (`cue_still`) fits one part and a guest asks for the next only once it has one, so what else it is sent waits behind one part at most. Both engines check it (`StillPiece::is_sound` in `guest_message`), the app again as it puts it together (`StillParts`).
- Host pings every 10 s, and as a guest is seated, with its monotonic clock; a link leaving 30 s of them unanswered ends. A `pong` counts once and only for a ping sent; anything else out of turn ends the link.
- Refusals are logged at most every 10 s with a count. A port in use or an unreadable key is logged once, shown in `HostState::problem` and tried again every 5 s.
- One socket for IPv6 and IPv4 (IPv4 alone where IPv6 is off). Addresses count whole; a /64, which a whole LAN shares, has the wider limits above.
- What to type on another computer (`addresses.rs`, `HostState::addresses`): one address of each network this computer is on, IPv4 where there is any, the one it calls from first, a self-given one (169.254) last, a tunnel's only when there is nothing else, at most 4. Read off the listener's thread every 2 s while it listens, so it follows a change of network; a look that fails keeps the last. An engine on `--loopback` tells its loopback address.

## Finding shows on the network (`find/`)
Announces the shared shows and lists others' by multicast DNS (`_openlab-show._tcp`, UDP 5353, IPv4). It saves typing an address and nothing else: the code, the key and the encryption stay the link's.
- Our own code on `socket2` and `if-addrs`, not the crate `mdns-sd`: that one keeps everything it is sent (measured: 300 MB in 4 s of a flood) and takes no order, a stop included, until the flood ends.
- **On a thread of its own** (`openlab-find`), started by the first show shared or the first `find_shows`; `Finder`'s methods return at once except `stop`. A fault or a socket that cannot be had is one log line, `unavailable` in the window, and joining by address goes on. After 3 faults it is not started again.
- **The socket is open only while a show is shared or a window looks**; what others announce is only read while a window looks (each `find_shows` holds for 5 s). `again` (Refresh) asks anew over sockets just opened, which joins the groups afresh, and drops who does not answer within 4 s.
- **Nothing heard is believed or acted on.** `packet.rs` reads bounded lengths and counts, cleans names with `wire.rs` `fit`, and is in the fuzz body. The address of an entry is the one the message came from, on a network this computer is on; what the message says of addresses is not read.
- **Bounds:** 667 messages a second read, 67 at once, the rest lost; 128 entries, 16 from one address, 30 s each; a known computer's entry takes a stranger's place. One answer a second, however many ask.
- **The tag** (`tag.rs`): 8 bytes hashed from the workspace id, then 16 hashed from those and the show computer's key. A joining computer tells one it knows by trying the keys it has pinned, so neither the key nor the workspace id is sent. Copied by another computer it only leads to `host_changed`, as the pinned key does not answer; so entries of one tag are never merged over addresses, or a copy could hide the genuine one.
- What is announced: show name (as its window has it), computer name, port, protocol version, tag. Never a path, a code or a key.
- `directory.rs` is pure (time and messages passed in); `lan.rs` has the sockets behind the trait `Net`. Networks are looked at every 3 s, and a change opens the socket anew and says and asks everything again.
- `Listener` tells the `Finder` (`Shared::announce`) when it listens and stops; the control loop which shows (`HostLink::announce`). `find_shows` is answered by the control loop (`control/hosts.rs`), which only copies what the thread last found.
- A test-support engine with `--collaboration-port` finds and announces nothing unless `--collaboration-finder PORT` gives it a port on the loopback.
- Known limits: a flood hides the shows of computers never joined before while it lasts (one that claims to be a known computer from eight addresses, 16 entries each, known ones too), and anybody on the network can read the names. No IPv6-only network, and nothing beyond the local network (a VPN, a routed one): the address is typed there.

## For the code that joins this to the engine
- Show computer: `ListenerConfig::new(key_file, name, people, inbox, changed)`, `Listener::new`, `set(Option<port>)`, `state()` after each `changed`, `code_expires_in()`, `new_code()`, `let_go(&key, why)`, `stop()`.
- `People` (`admission`, `remember`) is the list in the machine's settings (core `settings.rs`, `CollabSettings::guests`). To forget someone or take View away, change the list first, then `let_go`.
- The port is core's `COLLAB_PORT`. Off by default is the caller's: core's `is_shared` says whether an open show is shared.
- Broadcasts for guests: `WsServer::broadcasts`, handed to `GuestDoor::listener_config`.
- Joining side: `ServerConfig::joins` (a `RelayConfig`) and `ControlConfig::joins_shows`.
- What an app asks of a joined show is dated by its `timing` (`ShowHandle::ask`), not by when this engine read it, or a press made before this computer stood still would be new to the show computer. One past its time is refused here (`overdue`) unless it only stops something; of a `batch` the stops go on (core `stops_of_batch`, which the show computer goes by too for one that is `too_late`).
- `stop` waits up to `STOP_WAIT` (2 s). `Control::shutdown` runs it beside the final recovery writes, so it is not added to `EXIT_DEADLINE`: that would pass the 25 s after which the app kills the engine.
- The control loop's side (`control/guests/link.rs`: `People`, `HostLink`, `GuestDoor::listener_config`): skill `engine-control`, "Guests".

## A guest's place at a show (`share.rs`)
- After the hello the guest sends `Join`; the answer is a `result` with id 0. Then its messages go to its `GuestLine` and what its `GuestFeed` and the broadcasts give goes back, in the order of `net/order.rs`, as to an app. While a snapshot it asked for is out, its broadcasts wait in their queue.
- The line lives in the link's task, so it is dropped with the link however that ends.

## A joined show (`relay.rs`)
- One task holds the link, the copy and what was asked. Windows reach it through `ShowHandle` (`ws.rs`, `Conn::remote`); it reaches them through the hub. The hub merges the two halves of the `workspaces` list, so OSC (the tap) and guests here never see a remote show.
- **What is retried:** a link that was `Lost` or `Silent`, with the key, after 2, 4, 8, 15, then 30 s, 20 times; a link that held for a minute starts the count afresh, so one that flaps ends too. A `Bye`, another key, another version or a refusal ends it, told as `remote_show` `ended` before `closed`. Only "wait a moment" (`Refusal::Wait`) counts as one more failed try.
- **A joining told to wait** (`Refusal::Wait`: it joined within the last second, as with an engine that crashed and is back) asks again after each of those waits once, about a minute in all, then fails as `host_unreachable`. Both apps close the window of a show whose joining again fails, so the waiting is done here.
- **Everything the show computer sends is untrusted.** `Peer` bounds it, `guest_message` filters it again here (so no path but one in its show folder is named), and `Copy` refuses what no engine sends (`is_sound`: an id given twice would make an app's walk up the groups endless) and what would not fit one snapshot. Nothing in it is ever opened: a path from there names no file here.
- **A join can take minutes** while the operator there is asked: `join_timeout` gives way to `ask_timeout`, longer than the show computer's `ASK_WAIT`, and `cancel_join` ends it (`UnderWay`). A computer that was never let in is not remembered as joined.
- **The rights chosen here** (`set_remote_rights`, `Show::chosen`): fewer than those given, for every window of that show. `act_on` is the one way of anything a window asks, and refuses there what was given up (`given_up`), by core's `message_class` as the show computer does; that one still enforces what it gave and is told nothing. They follow the given rights down, never up; kept over a lost link, gone with a new join. The end of a press made while Control was held goes on (`pressed`).
- What the others have selected (`selections`) is kept beside the copy, sent again with each snapshot and taken away as the link drops; what is selected here goes one at a time in a lane of its own.
- The copy numbers revisions and seqs itself, on and on; a gap, or a change that is not sound, asks for one new snapshot. A new `RuntimeChange` or field of `Snapshot` goes into `Copy`.
- **Order of what is asked** (`outbox.rs`): as asked for, held back at the host's limits per kind; stops ahead of everything, by the host's own rule (`control/guests/stops.rs`), and a message half sent is taken back (`End::TakenBack`) if a stop calls it off. The joining side's socket buffer is small (64 KiB): what the system holds, no stop can overtake.
  - Of a batch called off the stops and pauses stay in its place (`Waiting::keep_stops`), written anew under its ticket; the host's yes to them is told as `answer_in_part`.
  - Each message has a number of the link's own (a ticket) in place of its window's id.
- **An edit is read here and written again for the show computer**, so what reading notes beside a value is lost there. Effects that could not be read whole, and an OSC argument whose number is not finite, are refused before they are sent, in the host's words (core `Command::damaged_values`); a new lenient reader, or a new `f32` (a larger JSON number reads as infinity and is written as `null`), needs the same.
- What is asked is dated on the host's clock from its pings (`HostTime`), never ahead of it: on a slow link a GO looks older than it is and is refused, never made late.
- A window's connection reads on past 64 unanswered requests (`MAX_INFLIGHT_REMOTE`), so a stalled link never keeps an Esc out.
- Everything asked is answered, also as the show ends (`turn_away`): the queue is closed, then read with `recv` until it says that no more can come. `try_recv` finds it empty while a message has its place but is not in it yet, and that one is lost. Never empty a closed tokio queue with `try_recv`.

## Known limits of the design
- A flood that comes from a hundred new addresses every ten seconds (or from one IPv6 network, for IPv6) can use up the strangers' handshakes, the newcomers' too: it delays new computers, and known ones at an address they have not joined from since the listener was made. It never ends a link that is up.
- Anyone who can reach the port learns this computer's public key and openLab version.
- A copied `collab.key` is that computer until it is removed on the show computer.

## Tests
Unit tests sit in the modules (`listener.rs` runs both sides over loopback, with an impostor and hostile peers; `relay/tests.rs` plays a show computer that says what no engine would). `share.rs` meets hostile and deaf guests in `tests/control/guests.rs`;
  Two real engines work on one show in `tests/net/collab.rs`, over a network that stalls, drops and repeats (`cable`, `tests/common`), and five at once. The fuzz body `fuzz/src/collab_input.rs` (target `collab`, seeds `fuzz/collab-seeds`) runs on stable in `tests/fuzz_protocol.rs`.
  The unit tests' waits end by `testing.rs`'s `guard` (120 s), and the limits a test is not about are `LONG`: under the thread sanitizer the whole test process was seen to stand still for 56 s.
  A test of many steps names each with `session::step`: a wait that never ends then says in which step, and a failed test prints for each engine whether it runs (on Linux each thread's state), what it logged last and what its connections were sent last.
