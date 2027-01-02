# Controlling openLab with OSC

openLab can be driven by OSC (Open Sound Control) from a lighting desk, a tablet remote, a
Stream Deck plug-in, a script or another show computer. It answers the same addresses QLab 5
uses for the features openLab has, so most remotes set up for QLab work without changes. This
page lists everything openLab answers, how to connect, and where it behaves differently from
QLab 5.

Anything not listed here is not implemented: openLab answers it with an `error` reply (see
[Replies](#replies)) and does nothing.

## Connecting

### Ports

| What | Where |
|---|---|
| Messages to openLab | UDP or TCP port **53000**, on every IPv4 network interface of the show computer, for every open workspace; a workspace given another port on its **Workspace Settings > OSC** page also listens there, with any other workspace given the same port |
| Plain text | UDP port **53535** for every open workspace; a workspace given another plain-text port also listens there, with any other workspace given the same port; see [Plain text](#plain-text) |
| Replies and updates over UDP | the sender's IP address, port **53001** (whatever port it sent from), unless it asked for another with `/udpReplyPort` |
| Replies and updates over TCP | back on the same connection |

- **UDP**: one OSC message or bundle per datagram, at most 64 KiB.
- **TCP**: OSC 1.1 framing (SLIP: each packet starts and ends with the byte `0xC0`). The older
  OSC 1.0 framing with a length in front of each packet is not supported; choose "SLIP" or
  "OSC 1.1" in your remote's settings.
- Bundles are taken apart and their messages run at once, in order. A bundle's time tag is
  ignored.
- If port 53000 is taken by another program when openLab starts, OSC is off for that session and
  the show log says why. Quit the other program and restart openLab.

### Plain text

A second UDP port takes one line of text per datagram and reads it as the OSC message it spells, for
a device that can send text but not OSC. `/cue/selected/start` starts the selected cue exactly as
that OSC message to port 53000 would.

- The address starts with `/`; arguments follow, separated by spaces. Digits are an integer,
  digits with a point a decimal, text in double quotes a string (quotes keep spaces; `\"` and `\\`
  are a quote and a backslash), `\T` and `\F` true and false; any other word is a string. So
  `/cue/1/name "Door slam"` names cue 1 and `/cue/1/preWait 2.5` sets its pre-wait.
- At most 32 arguments, strings up to 4096 bytes. An empty datagram, bytes that are not text, a
  line without a leading `/`, or anything else that is not a line is ignored and noted in the show
  log (the reason, never the text).
- Everything after the reading is the OSC port's: the same passcodes and rights, so with no rights
  `/go` is refused and `/connect "1234"` sent as text from the same sender lets its later lines
  through (the session is per sender address; on 53535 it is shared with port 53000), and the same
  [repeat rule](#things-to-know).
- openLab answers nothing that arrives as plain text, as QLab does: a query sent as text does
  nothing, and a refusal or a `/connect` gets no answer. Send queries as OSC.
- Each workspace's plain-text port is set beside its OSC port on **Workspace Settings > OSC**,
  applies at once and is saved with the workspace. A line sent to a port reaches every open
  workspace listening on it as an un-prefixed message does (53535: all of them; another port: the
  workspaces given that port), or the one named with `/workspace/{id}/` in front. A number out of
  range or the workspace's own OSC port is refused and the previous port keeps listening; a port
  another program holds is kept as the setting, and the page says the workspace is not listening
  there and why, while the port it listened on before goes on listening until one that opens is
  set (its OSC port goes on listening too), unless another workspace is given that earlier port
  or listens on it: then the moved workspace stops listening there. The same holds for a
  workspace's own OSC port.
- A workspace joining or leaving a port other workspaces listen on does not interrupt them: their
  TCP connections stay open and their `/connect` sessions stay valid.

### Passcodes and rights

Each workspace has its own passcode table in **Workspace Settings > OSC**. A row is a four-digit
passcode and the rights it gives:

| Right | Lets a remote |
|---|---|
| View | read cue properties, [live values](#live-values) and the cue lists, receive updates and [events](#events), edit cue notes, set its reply port |
| Edit | change cue names, numbers, waits, durations, armed and flagged, flip a cue's switches, move the selection, switch always audition, add, move, delete and number cues, undo, save, and switch Show Mode |
| Control | GO, stop, pause, panic, reset, move the playhead, change the current cue list, switch live fade preview, start, stop or load single cues, and set [live values](#live-values), which edit nothing |

Edit and Control need View. The **No Passcode** row says what a remote may do before it sends a
passcode. A new workspace has one random passcode with every right and nothing without a
passcode, so a remote must connect first.

To connect, send `/connect` with the passcode **as a string**:

```
/connect "4821"
```

The reply says what you may do, for example `ok:view|edit|control`, or `ok:` alone for no
rights. A wrong passcode answers `badpass`. A passcode sent as a number is never accepted (a
leading zero would be lost), so check your remote sends a string. `/connect` with no argument
uses the No Passcode rights.

A remote without the right for a message gets a `denied` reply and nothing happens.

**A connection lasts while the remote keeps talking.** Over UDP it ends after **60 seconds** in
which openLab heard nothing from that IP address; any message renews it. A remote that only
listens for updates should send something (for example `/updates 1`) at least once a minute, or
use TCP, where the connection lasts until it is closed. When it has ended, the remote gets
`denied` until it sends `/connect` again.

Connecting to one open workspace leaves the others locked: a passcode belongs to its workspace.
An `/connect` without a `/workspace/{id}` prefix is tried in every open workspace.

### Wrong passcodes

- After **5** wrong passcodes from one IP address, `/connect` from that address answers `denied`
  for **30 seconds** without checking the passcode. Wait 30 seconds without guessing to try again.
  Reconnecting over TCP does not reset the count.
- If **50** wrong passcodes arrive from anywhere within a minute, every new `/connect` is refused
  until the minute is over. A remote that already connected from that IP address before can
  still connect with the right passcode.
- A wrong `/connect` from a remote that is already connected never disconnects it or lowers its
  rights.

Passcodes travel unencrypted. On a network you do not control, give the No Passcode row no
rights and keep each passcode's rights as narrow as the remote needs.

## Which workspace a message reaches

- Without a prefix, a message goes to **every open workspace**: `/go` fires GO in each one.
  Questions get one reply per workspace.
- With `/workspace/{id}/` in front (for example `/workspace/{id}/go`) it goes to one workspace.
  `{id}` is the workspace's id in upper case, as `/workspaces` and every reply give it, or its
  name exactly as written. A name two open workspaces share is refused (use the id).
- The application messages (`/connect` aside) work only without a prefix: `/version`,
  `/workspaces`, `/updates`, `/udpReplyPort`.

`/go`, `/playhead/...` and `/select/...` act on the **active cue list**: the list whose playhead
moved last, or the one made the current list (`/currentCueList`). It starts as the first list. Moving the playhead of
another list by name (`/cue/{list}/playhead`) leaves the active list as it is.

### Naming a cue

| Form | Means |
|---|---|
| `/cue/{number}/...` | the cue with that number, in any list, inside groups too; when no cue has it, the cue list or cart with that number. Numbers are case-sensitive |
| `/cue_id/{id}/...` | the cue with that unique id, in upper case (`/cue/{number}/uniqueID` reads it). A cue list's or cart's id names it: it answers `name`, `number`, `uniqueID`, and a cart `cartRows` and `cartColumns`; anything else is an `error` |
| `/cue/selected/...` | the cue at the active list's playhead (openLab's selection follows the playhead) |
| `/cue/playhead/...` | the same |
| `/cue/active/...` | every running cue: a read answers once per cue, a change or an action reaches each (`/cue/active/stop` stops them all) |

A cue number may be a **pattern**: `*` any run of characters, `?` one character, `[abc]` or
`[a-c]` one of these, `[!a-c]` none of these, `{1,5,9}` one of the alternatives. The message then
acts on, or answers for, every cue whose number matches: `/cue/1*/stop` stops cues 1, 10, 1.5 and
so on, and `/cue/*/name` returns every cue's name. At most 1024 cues are matched by one message.

Every form takes reads, changes and actions alike: `/cue/selected/start` starts the cue at the
playhead. With nothing at the playhead, or nothing running for `/cue/active/`, the answer is an
`error`.

Addresses are case-sensitive: `/GO` and `/cue/1/Name` are not answered.

## Replies

A message that works gets **no reply** (actions, edits, `/updates`). A read, a query, `/connect`,
and anything that fails or is refused gets one reply, sent to `/reply` followed by the address you
sent, with one string argument holding JSON:

```
/reply/cue/5/name  {"status":"ok","address":"/workspace/{id}/cue/5/name","workspace_id":"{id}","data":"Thunder"}
```

- `status` is `ok`, `error` (no such cue, a wrong argument, an address openLab does not answer, a
  value out of range) or `denied` (no right, or locked out). An `error` for something QLab does and
  openLab cannot has a `warning` that says why.
- `address` is the full address with the workspace prefix; for a pattern or `selected`,
  `playhead` and `active` it is the matched cue's own address.
- `workspace_id` names the workspace that answered. `data` is there only when there is a value.
- A reply too big for one UDP datagram is replaced by an `error`.

## Addresses

In the tables, `{number}` is a cue number (or pattern) and arguments are OSC types: string, int,
float. "Right" is what a remote needs (see [Passcodes and rights](#passcodes-and-rights)).

### Application

| Address | Arguments | Right | Does |
|---|---|---|---|
| `/connect` | passcode string, or none | none | connects with that passcode's rights; replies `ok:...`, `badpass` or `denied` |
| `/workspace/{id}/connect` | passcode string, or none | none | the same for one workspace |
| `/version` | none | none | replies openLab's version |
| `/workspaces` | none | none | replies a list of the open workspaces: `displayName`, `uniqueID`, `port`, `udpReplyPort`, `version` |
| `/updates` | 1 or true to subscribe, 0 or false to stop | none | starts or stops [updates](#updates) to this remote. No reply |
| `/udpReplyPort` | port, int 1 to 65535 | View | sends this remote's UDP replies and updates to that port instead of 53001. Ignored over TCP |

### The whole workspace

| Address | Arguments | Right | Does |
|---|---|---|---|
| `/go` | none, or a cue number string | Control | GO on the active list. With a number: moves the playhead to that cue, then GO |
| `/go/{number}` | none | Control | the same, with the number in the address. An `error` for a cue inside a group and for a cue list |
| `/doubleGoWindowRemaining` | none | View | replies the seconds until double-GO protection takes a GO again; 0 when it would now |
| `/stop` | none | Control | stops every cue at once |
| `/hardStop` | none | Control | as `/stop`, and what the cues' effects still sound (an echo, a reverb) is cut too; after `/stop` it dies away |
| `/panic` | none | Control | fades every cue out over the workspace's panic time; a second panic stops at once |
| `/panicInTime` | seconds, 0 to 60 | Control | as `/panic`, over that time instead of the workspace's; 0 stops at once. A second panic of either kind while one fades stops at once, whatever its time. No number, a negative one or one above 60 is an `error` and stops nothing |
| `/pause` | none | Control | pauses every running cue |
| `/resume` | none | Control | resumes every paused cue |
| `/reset` | none | Control | stops everything, resets every cue and puts every list's playhead on its first cue |
| `/playhead/next` | none | Control | moves the active list's playhead to the next cue |
| `/playhead/previous` | none | Control | moves it to the previous cue |
| `/playhead/{number}` | none | Control | puts the playhead on that cue (a cue at the top of a list, not inside a group); its list becomes active |
| `/playhead/nextSequence` | none | Control | moves the active list's playhead past the cues that follow on from its cue |
| `/playhead/previousSequence` | none | Control | moves it to the first cue of the sequence before |
| `/playhead/none` | none | Control | takes it off every cue: nothing stands by, and a GO starts nothing |
| `/playhead/active` | none | Control | puts it on the first cue of the list, from the top and inside groups too, that runs or is paused; an `error` when none does |
| `/playhead/selected` | none | Control | leaves it where it is: openLab's selection is the playhead |
| `/playheadID/{id}` | none | Control | as `/playhead/{number}`, by the cue's unique id; `/playheadID/none` is `/playhead/none` |
| `/playbackPosition/{target}` | none | Control | every `/playhead/...` above in its older spelling |
| `/playbackPositionID/{id}` | none | Control | the same for `/playheadID/{id}` |
| `/currentCueList` | none to read, or a cue list's number | View to read, Control to change | the active list's number, empty for none; with an argument, that list is the active one from now on, and its playhead stays. A cart has no playhead and cannot be it: `error` |
| `/currentCueListID` | none to read, or a cue list's unique id | View to read, Control to change | the same by unique id |
| `/currentCueListID/{id}` | none | Control | makes that list the active one |
| `/select/next` | none | Edit | the same as `/playhead/next` |
| `/select/previous` | none | Edit | the same as `/playhead/previous` |
| `/select/{number}` | none | Edit | the same as `/playhead/{number}` |
| `/select_id/{id}` | none | Edit or Control | the same as `/playheadID/{id}` |
| `/liveFadePreview` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | the workspace's live fade preview, the same switch as the Tools menu item and a Fade cue's Preview button. A read replies `true` or `false`; setting it to what it already is changes nothing. Works in Show Mode |
| `/toggleLiveFadePreview` | none to flip it, or 1 or true / 0 or false to set | Control | flips live fade preview, or sets it with an argument. No reply |

### Editing and saving the workspace

Each message that changes something is one step of undo on the show computer. A mistake (a wrong argument, no such
cue, a place that does not exist) gets an `error` and changes nothing. None of these addresses takes a pattern.

| Address | Arguments | Right | Does |
|---|---|---|---|
| `/new` | a type; then, if you like, the unique id of a cue, list or cart, and for a cart a row and a column from 1 | Edit | makes a cue of that type from the workspace's template for it, with a number as in the app, and replies its unique id. Types: `audio`, `mic`, `video`, `text`, `timecode`, `network`, `midi`, `fade`, `group`, `start`, `stop`, `pause`, `load`, `reset`, `devamp`, `goto`, `target`, `arm`, `disarm`, `wait`, `memo`, and `cue list` and `cart`. It goes after the cue you name, or at the end of the list or cart; with no id, after the cue at the playhead, or into it when that is a group. The playhead goes to it. A new list or cart comes after the list you name or after the last, and the current list stays |
| `/move/{id}` | a place from 0, then, if you like, the unique id of a group, list or cart | Edit | moves the cue to that place where it is, or into the group, list or cart. Replies `[{"parent_cue_id": ..., "index": ...}]` |
| `/delete/{number}` | none | Edit | deletes the cue with that number, with all that is in it. It stops if it plays. A cue list goes only by its id |
| `/delete/selected` | none | Edit | deletes the cue at the active list's **playhead**. Rows highlighted in the app are not asked about: a remote's selection is the playhead |
| `/delete/active` | none | Edit | deletes every cue that runs or is paused, as one step of undo. An `error` when none does |
| `/delete_id/{id}` | none | Edit | deletes the cue, cue list or cart with that unique id |
| `/renumber` | first number, step above 0, then, if you like, a prefix and a suffix | Edit | numbers the cue at the active list's playhead |
| `/undo` | none | Edit | takes back the **newest** edit made on the show computer, whoever made it: a remote or the operator in the app. With none left nothing happens, as with `/redo` |
| `/redo` | none | Edit | makes the edit taken back last again |
| `/save` | none | Edit | saves the workspace to its file; the reply comes once the file is written. A workspace never saved has no file: `error`; save it in the app first |
| `/showMode` | none to read, or 1 or true / 0 or false to set | View to read, Edit to set | Show Mode. A read replies `true` or `false`; a set has no reply |
| `/toggleEditShowMode` | none | Edit | switches between Edit Mode and Show Mode. No reply |

- **In Show Mode cues are not added, moved, deleted or numbered by these.** `/new`, `/move`, `/delete`, `/delete_id`, `/renumber`, `/undo` and
  `/redo` get an `error`, and Warnings names the sender. What is written to one cue (`/cue/{number}/name`, `/number` and the like) works as in Edit Mode. `/save`, `/showMode` and `/toggleEditShowMode` work.
- A remote may turn Show Mode off; Warnings then names it. Give **Edit** only to remotes that may do so.
- What is half typed in the app as a remote turns Show Mode on is stored first. Notes that cannot be stored are kept
  in a file, other text the app cannot store is named in the footer (on Windows also what is typed in a cue
  list's own field, such as its number).
- Edits and saves that come faster than the show can take them get an `error` with a `warning` that says so, so
  that a GO never waits long for them: send them again. At most 256 wait at a time.

### Auditions

An audition plays a cue on the outputs chosen on **Workspace Settings > Audition**, beside the show.
Only these addresses audition: `/go`, `/cue/{number}/start`, `/cue/{number}/preview` and every other
address play in the show, whether always audition is on or not.

| Address | Arguments | Right | Does |
|---|---|---|---|
| `/auditionGo` | none, or a cue number string | Control | what `/go` does, on the audition outputs: the playhead moves on. With the number of a cue list: a GO of that list |
| `/auditionGo/{number}` | none | Control | the same, with the number in the address |
| `/alwaysAudition` | none to read, or 1 or true / 0 or false to set, or `"toggle"` | View to read, Edit to set | the workspace's always audition, the Tools menu item: the app's own GO and Preview audition while it is on. A read replies `true` or `false`. Works in Show Mode; off when the workspace is opened |
| `/alwaysAudition/toggle` | none | Edit | flips always audition. No reply |
| `/auditionMonitors` | none to read, or 1 or true / 0 or false to set, or `"toggle"` | View to read, Edit or Control to set | shows or hides the audition windows of every stage. A read replies `true` when all of them are open. Hiding them stops no cue. With no video output, an `error` whose `warning` says so |
| `/auditionMonitors/toggle` | none | Edit or Control | hides them when all are open, else shows them all. No reply |
| `/toggleAuditionMonitors` | none | Edit | the same (QLab 5 gives this spelling to Edit alone) |

### Override Controls

The switches of Override Controls. Each is the engine's, for every open workspace, and is on
again after an engine restart. The right is needed in the workspace the message reaches. A read
replies `true` (on) or `false`. A set or a toggle has no reply and sends no update; the next read or toggle sees it.

`networkExternalInput` and `networkLocalInput` are what reaches openLab over OSC and plain text: from
other devices, and from this computer (its loopback address or one of its own network addresses; what
the message says does not count). While one is off, each message of that kind does nothing and is answered
with an `error` whose `warning` says that input is off. Turned on again, nothing held back is made up for.
These are still heard, with the right they always need:

- `/stop`, `/hardStop`, `/panic`, `/panicInTime` and an address of your own set for Panic All,
- the addresses below, so a remote can turn input on again,
- `/connect`.

Anything else in the same bundle is held back. Updates a client has asked for go on being sent.

`networkExternalOutput` and `networkLocalOutput` are what openLab sends over the network: to other devices (a
broadcast or multicast address too), and to this computer. While one is off, Network cues run, complete and
continue, but nothing is sent to an address of that kind. **It holds for remotes too**, by where the remote is:

- it gets no replies, no [updates](#updates) and no [events](#events). What it sends still acts, if input is on
  (a `/connect` too, unanswered);
- the answers to the addresses below are always sent, so a remote can see that output is off and turn it on
  again;
- its connection, `/updates` and `/listen` stay as they were, and what it missed is not sent later. **Once output
  is on again it should ask for all it shows again** (`/cueLists`, `/runningCues`, `/cue/playhead/number`), as
  after an update for `__root__`.

| Address | Arguments | Right | Does |
|---|---|---|---|
| `/overrides/midiInputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | MIDI voice messages received |
| `/overrides/toggleMidiInput` | none | Control | flips MIDI voice messages received |
| `/overrides/midiOutputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | MIDI voice messages sent |
| `/overrides/toggleMidiOutput` | none | Control | flips MIDI voice messages sent |
| `/overrides/mscInputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | MSC received |
| `/overrides/toggleMscInput` | none | Control | flips MSC received |
| `/overrides/mscOutputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | MSC sent |
| `/overrides/toggleMscOutput` | none | Control | flips MSC sent |
| `/overrides/sysexInputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | SysEx received |
| `/overrides/toggleSysexInput` | none | Control | flips SysEx received |
| `/overrides/sysexOutputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | SysEx sent |
| `/overrides/toggleSysexOutput` | none | Control | flips SysEx sent |
| `/overrides/networkExternalOutputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | what openLab sends to other devices: Network cues, replies, updates, events |
| `/overrides/toggleNetworkExternalOutput` | none | Control | flips what openLab sends to other devices |
| `/overrides/networkLocalOutputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | the same to this computer |
| `/overrides/toggleNetworkLocalOutput` | none | Control | flips what openLab sends to this computer |
| `/overrides/networkExternalInputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | OSC and plain text received from other devices |
| `/overrides/toggleNetworkExternalInput` | none | Control | flips OSC and plain text received from other devices |
| `/overrides/networkLocalInputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | OSC and plain text received from this computer |
| `/overrides/toggleNetworkLocalInput` | none | Control | flips OSC and plain text received from this computer |
| `/overrides/timecodeInputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | incoming timecode |
| `/overrides/toggleTimecodeInput` | none | Control | flips incoming timecode |
| `/overrides/timecodeOutputEnabled` | none to read, or 1 or true / 0 or false to set | View to read, Control to set | the LTC Timecode cues send |
| `/overrides/toggleTimecodeOutput` | none | Control | flips the LTC Timecode cues send |

### Questions about the workspace

All need View. Each replies with `data` as shown.

| Address | Replies |
|---|---|
| `/runningCues` | a list of the cues running now (waiting, playing, fading; not paused) |
| `/runningOrPausedCues` | the same, with the paused cues |
| `/selectedCues` | the cue at the active playhead, in a list (empty when there is none) |
| `/cueLists` | every cue list and cart with its cues, groups nested; a cart's `type` is `Cart` |
| `/runningCues/shallow` | as `/runningCues`, without what is inside each (no `cues`) |
| `/runningCues/uniqueIDs` | only the `uniqueID` and `cues` of each |
| `/runningCues/uniqueIDs/shallow` | only the `uniqueID` of each |
| `/runningOrPausedCues/shallow` | as `/runningOrPausedCues`, without what is inside each (no `cues`) |
| `/runningOrPausedCues/uniqueIDs` | only the `uniqueID` and `cues` of each |
| `/runningOrPausedCues/uniqueIDs/shallow` | only the `uniqueID` of each |
| `/selectedCues/shallow` | as `/selectedCues`, without what is inside each (no `cues`) |
| `/selectedCues/uniqueIDs` | only the `uniqueID` and `cues` of each |
| `/selectedCues/uniqueIDs/shallow` | only the `uniqueID` of each |
| `/cueLists/shallow` | as `/cueLists`, without what is inside each (no `cues`) |
| `/cueLists/uniqueIDs` | only the `uniqueID` and `cues` of each |
| `/cueLists/uniqueIDs/shallow` | only the `uniqueID` of each |
| `/thump` | `"thump"`: the workspace is open and answers. Changes nothing |
| `/basePath` | the folder the show is saved in; empty for a show not saved yet |
| `/playheadID` | the unique id of the cue at the active playhead, or `"none"` |
| `/playheadId` | the same, with a note that the spelling is old: use `/playheadID` |

The lists among these, and reading a property of many cues at once (`/cue/*/name`,
`/cue/active/name`), can take a while to answer in a big show. openLab first takes every message
that has arrived, from any sender, and then answers them one by one, so a GO never waits for them
and a reply can come after the reply to a later message. A sender may have 32 of them waiting; one
more, or one still waiting after 2 seconds, gets an `error` reply: ask again.

A cue in these lists has `number`, `uniqueID`, `name`, `listName`, `type`, `colorName`,
`colorName/live`, `flagged`, `armed` and, for a group, its `cues`.

### Acting on a cue

All need Control and take no argument unless shown.

| Address | Does |
|---|---|
| `/cue/{number}/start` | starts the cue (a paused cue resumes) |
| `/cue/{number}/stop` | stops it at once |
| `/cue/{number}/hardStop` | stops it at once and cuts what its effects still sound, which after `stop` dies away |
| `/cue/{number}/panic` | fades the cue (and a group's cues) out over the panic time |
| `/cue/{number}/pause` | pauses it |
| `/cue/{number}/resume` | resumes it |
| `/cue/{number}/load` | loads it ready to start; with a number of seconds (0 or more), loads it that far in |
| `/cue/{number}/reset` | stops it and puts it back to how it was before it ran |
| `/cue/{number}/playlist/next` | a playlist group that is playing moves on to its next cue, with its crossfade; a paused one resumes there. Any other group or cue: `error` |
| `/cue/{number}/playlist/previous` | the same, back to the cue before |
| `/cue/{number}/preview` | plays it on its own without moving the playhead (a Network cue sends its message) |
| `/cue/{number}/auditionGo` | moves the playhead to the cue, then a GO on the audition outputs; a cue inside a group or cart is auditioned where it is and the playhead stays. A cue list named by its number or id: a GO of that list |
| `/cue/{number}/auditionPreview` | as `preview`, on the audition outputs |

### Cue properties

Send the address with **no argument to read** the value; with one argument to change it (a position, a size
and a level take more: see their rows). Reading needs View; changing needs Edit (notes: View). A change goes
the same way as one made in the app, Show Mode or not: it is the Edit right that keeps a remote from editing.

| Address | Value | Notes |
|---|---|---|
| `/cue/{number}/name` | string | |
| `/cue/{number}/notes` | string | |
| `/cue/{number}/number` | string, int or float | an empty string clears the number; a number in use is an `error` |
| `/cue/{number}/preWait` | seconds, 0 to 86400 | |
| `/cue/{number}/postWait` | seconds, 0 to 86400 | a Wait cue's post-wait is its duration: reading or changing one is the other. A playlist's child reads the time to the next one, as the cue list shows; a value written is stored, and read once the cue has left the playlist |
| `/cue/{number}/duration` | seconds, 0 to 86400 | changes only the duration of a Wait, Fade, Network, Mic or Timecode cue (a Network cue with a duration resends or fades its message over it; a Mic or Timecode cue with 0 runs until it is stopped). Reads that duration (an `error` for a Mic or Timecode cue that runs until stopped), an Audio cue's length (an `error` while it is not known, or when it loops until devamped), a Video cue's length (its movie's, or a still's duration; an `error` while it is not known, or for a still shown until stopped), 0 for a cue that acts at once; a Group reads the length the cue list shows for it (0 where that is blank, zero or unknown) and takes no write (`error`); `error` too for a Network cue on a patch that sends text or hex, read or written |
| `/cue/{number}/armed` | 1 or 0, or true or false | |
| `/cue/{number}/flagged` | 1 or 0, or true or false | |
| `/cue/{number}/{switch}/toggle` | none; Edit | flips a switch: `armed`, `flagged`, `fillStage`, `smooth`, `preserveAspectRatio`, `pathSmooth`, `preservePitch`, `infiniteLoop`, `playlist/doCrossfade`, `playlist/doLoop` or `playlist/doShuffle`. The text `toggle` as the argument of one of them does the same. A cue without that switch is an `error` |
| `/cue/{number}/{field}/+` | the step, a number; Edit | adds the step to what the field has now; see [Steps](#steps) for the fields that take one |
| `/cue/{number}/{field}/-` | the step, a number; Edit | takes the step away |
| `/cue/{number}/{field}/+/{step}` | none; Edit | the same, with the step in the address: `/cue/5/preWait/+/0.5` |
| `/cue/{number}/{field}/-/{step}` | none; Edit | the same |
| `/cue/{number}/playhead` | cue number | a cue list's playhead: name the list by its number or id. Reads the number of the cue it is on, empty for a cue without one, `none` for none. Written (**Control**, no Edit) with the number of a cue at the top of that list, or `next`, `previous`, `nextSequence`, `previousSequence` or `none`. The active list stays the one it was. A cue or a cart has none: `error`. A pattern reads, and writes nothing |
| `/cue/{number}/playhead/{target}` | none; Control | the same, with the number or word in the address |
| `/cue/{number}/playheadID` | cue id | as `playhead`, by unique id |
| `/cue/{number}/playheadID/{target}` | none; Control | the same, with the id or word in the address. `playbackPosition` and `playbackPositionID` are older spellings of both |
| `/cue/{number}/uniqueID` | read only | the cue's unique id, for `/cue_id/` |
| `/cue/{number}/isLoaded` | read only | true or false |
| `/cue/{number}/isRunning` | read only | true while waiting, playing, fading or stopping |
| `/cue/{number}/isPaused` | read only | |
| `/cue/{number}/isBroken` | read only | |
| `/cue/{number}/isAuditioning` | read only | true while it runs or previews on the audition outputs |
| `/cue/{number}/isChildAuditioning` | read only | true while a cue inside it does, at any depth. Groups, cue lists and carts only: any other cue answers `error` |
| `/cue/{number}/colorName` | string | `none`, `red`, `orange`, `yellow`, `green`, `cyan`, `blue`, `purple`, `magenta`, `crimson`, `peach`, `olive`, `forest`, `sky blue`, `midnight`, `indigo`, `lavender`, `plum`, `berry`, `hot pink` or `gray`. Another name is an `error` |
| `/cue/{number}/continueMode` | 0, 1 or 2 | does not continue, auto-continue, auto-follow |
| `/cue/{number}/fileTarget` | string | An Audio or Video cue's file: a whole path, one from the home folder of the computer openLab runs on (`~/...`), or one from the show's folder once the show is saved. `none` or empty text clears it. A file that is not there is taken and the cue shows broken. A path to another computer by its network name (`//...`) is an `error`. Reads the whole path, empty for none (in a show never saved, the path as the show has it) |
| `/cue/{number}/startTime` | seconds, 0 to 86400 | Where in its file an Audio or Video cue starts |
| `/cue/{number}/endTime` | seconds, 0 to 86400 | Where it ends. One at or before the start is an `error`. Reads the end of the file when none is set (an `error` while that is not known) |
| `/cue/{number}/playCount` | whole number, 1 or more | How often an Audio or Video cue plays. A cue with slices has a count for each of them and none of its own: `error`, as for `infiniteLoop` |
| `/cue/{number}/infiniteLoop` | 1 or 0, or true or false | Plays over and over until stopped or devamped. Turned off, the cue plays once |
| `/cue/{number}/playlist/doCrossfade` | 1 or 0, or true or false | Whether a playlist group crossfades from cue to cue. Any other cue: `error`. The older spelling `playlistCrossfade` is taken too |
| `/cue/{number}/playlist/crossfade/duration` | seconds, 0 to 86400 | How long its crossfade takes. Any other cue: `error`. The older spelling `playlistCrossfadeDuration` is taken too |
| `/cue/{number}/playlist/doLoop` | 1 or 0, or true or false | A playlist group's Loop box, one undo step. It holds for the run that plays. Any other cue: `error`. The older spelling `playlistLoop` is taken too |
| `/cue/{number}/playlist/doShuffle` | 1 or 0, or true or false | Its Shuffle box, as the inspector's. Any other cue: `error`. The older spelling `playlistShuffle` is taken too |
| `/cue/{number}/playlist/currentCue` | a child's number; Control | The cue the playlist is on. Reads its number (empty if it has none), `none` while the playlist does not run: the one it plays or has paused, in a crossfade the one arriving, on a loaded playlist the one it stands before. Written, that child starts at once, also on a playlist that does not run (without the playlist's pre-wait); a playing one crossfades to it, or with no crossfade lets the cue it was on play on; a paused one resumes on it, the paused cue stopped. A child that already plays (by itself or from before) or would not start (disarmed, broken), and a playlist that is disarmed, in its pre-wait or stopping, are left as they are and no other cue starts: `error`, as for any other cue and a cue that is no child. Only when the engine still has earlier work to do is it a warning in the show log instead |
| `/cue/{number}/playlist/currentCueID` | a child's unique id; Control | the same by unique id |
| `/cue/{number}/level` | row, column, dB | One level of an Audio, Video or Mic cue. Row 0 is the main row, row 1 the file's first channel (up to 64); column 0 is the main column, column 1 the cue's first output (as many as its patch has). So `0 0` is the main level, `0 2` output 2, `1 2` what channel 1 sends to output 2. dB up to 12; `-inf` or anything under -120 is silence, which reads as -120. The limits of the workspace hold. With only a row and a column it reads. Only that one level moves, not those ganged with it |
| `/cue/{number}/level/{row}/{column}` | dB | the same, with the place in the address |
| `/cue/{number}/levels` | read only | every level: a list for each row, the main row first, the main column first in each |
| `/cue/{number}/sliderLevel` | column, dB | the main row alone: `sliderLevel 2 -10` is `level 0 2 -10`. With only a column it reads |
| `/cue/{number}/sliderLevel/{column}` | dB | the same, with the column in the address |
| `/cue/{number}/sliderLevels` | read only | the main row as one list, the main level first |
| `/cue/{number}/text` | string | A Text cue's text, up to 32768 bytes. A new text is all in the cue's own style: styled parts of the old one are gone |
| `/cue/{number}/translation` | x and y, pixels | Where a Video or Text cue's picture sits, from the middle of its stage; each within 65536 either way. Reads `[x, y]` |
| `/cue/{number}/translation/x` | pixels | x alone; y stays |
| `/cue/{number}/translation/y` | pixels | y alone |
| `/cue/{number}/scale` | x and y | How large the picture is, 1 its own size; each within 100 either way (below 0 is mirrored). Reads `[x, y]`. Both are taken as sent, with the scale lock on too |
| `/cue/{number}/scale/x` | number | x alone; y stays |
| `/cue/{number}/scale/y` | number | y alone |
| `/cue/{number}/opacity` | 0 to 1 | Video and Text cues only, as `layer` and `preserveAspectRatio`; the other rows down to `cropRight` are for Video cues only |
| `/cue/{number}/layer` | whole number, 0 (bottom) to 1000 (top) | |
| `/cue/{number}/fillStage` | 1 or 0, or true or false | fill the stage (true) or custom geometry |
| `/cue/{number}/fillStyle` | 0 fit, 1 fill, 2 stretch | an int |
| `/cue/{number}/smooth` | 1 or 0, or true or false | smooth scaling; off draws hard pixel edges |
| `/cue/{number}/preserveAspectRatio` | 1 or 0, or true or false | the scale lock |
| `/cue/{number}/cropTop` | pixels, 0 to 16384 | likewise `cropBottom`, `cropLeft`, `cropRight` |
| `/cue/{number}/cropBottom` | pixels, 0 to 16384 | |
| `/cue/{number}/cropLeft` | pixels, 0 to 16384 | |
| `/cue/{number}/cropRight` | pixels, 0 to 16384 | |
| `/cue/{number}/pathSmooth` | flag | The path of a Fade cue or of a Network cue's 2D fade: smooth (a curve through its points) or straight. Fade and Network cues only |
| `/cue/{number}/targetMode` | int | What a Fade or Reset cue acts on: `0` its cue target, `1` an output patch (`patchTargetID`). Another value is an error. Fade and Reset cues only |
| `/cue/{number}/patchTargetID` | string | The unique id of the output patch a Fade or Reset cue acts on when its `targetMode` is `1` (empty: none). A patch the workspace lacks is accepted and the cue shows broken. Fade and Reset cues only |
| `/cue/{number}/cueTargetNumber` | cue number (text or a number) | The cue, cue list or cart the cue is aimed at, by number; a cue comes before a list with the same number. Empty text clears it. A number nothing has, a target the cue cannot act on, or a cue that takes no target is an error and changes nothing. Reads empty for a target with no number, or none |
| `/cue/{number}/cueTargetID` | string | The same by unique id; `none` or empty text clears it. Reads `none` when there is no target |
| `/cue/{number}/fadeType` | int | A Network cue's fade: `0` none (it sends once, or resends over its duration), `1` one value, `2` two values moving over its duration. Another value is an `error`. Network cues only; on a patch that sends text or hex nothing fades, and this and the other fade addresses below are an `error`, read or written |
| `/cue/{number}/fadeFrom` | number, within 1e9 either way | A 1D fade's start value. A write on a cue not set to a 1D fade changes nothing (no error); a read gives the stored value. Network cues only |
| `/cue/{number}/fadeTo` | number, within 1e9 either way | Its end value, as `fadeFrom` is the start value.
| `/cue/{number}/fadeNumberType` | int | How a fade's values are written: `0` whole numbers, `1` floats. Another value is an `error`; a write on a cue set to no fade changes nothing. Network cues only |
| `/cue/{number}/fps` | whole number, 1 to 120 | Messages a second a Network cue sends over its duration; another number is an `error`. Network cues only |
| `/cue/{number}/rate` | number above 0 | An Audio or Video cue's playback rate. Below 0.03 is held at 0.03, above 33 at 33; 0, a negative or no number is an `error`. A cue that plays follows at once. Audio and Video cues only |
| `/cue/{number}/preservePitch` | 1 or 0, or true or false | Whether a rate other than 1 keeps the pitch. Audio and Video cues only |
| `/cue/{number}/cartPosition` | read only | A cart's cue's tile as `[row, column]`, counted from 1; `[0, 0]` for a cue not in a cart. The `/row` and `/column` selectors are not built |
| `/cue/{number}/cartRows` | read only | A cart's rows. Only a cart answers: name it by its number, by its id (`/cue_id/{id}/cartRows`) or with a pattern. A cue, or a cue list that is not a cart, has none (`error`). Change the grid in the app |
| `/cue/{number}/cartColumns` | read only | A cart's columns, as `cartRows` |

### Steps

`/cue/5/preWait/+ 0.5` and `/cue/5/preWait/+/0.5` both make cue 5's pre-wait half a second longer than it is as
the message has its turn, so two different steps in one packet both count. The cue may be named in any way: by number or
id, `selected`, `active`, or a pattern, whose cues each move from their own value.

- **Numbers, times and levels take a step:** `preWait`, `postWait`, `duration`, `startTime`, `endTime`, `playCount`,
  `rate`, `level`, `sliderLevel`, `opacity`, `layer`, `cropTop`, `cropBottom`, `cropLeft`, `cropRight`,
  `translation/x`, `translation/y`, `scale/x`, `scale/y`, `fadeFrom`, `fadeTo` and `fps`. A level's place goes in the
  address (`/cue/5/level/0/1/+/3`) or before the step (`/cue/5/level/+ 0 1 3`).
- **Lists of choices go round at their ends**, by whole steps: `continueMode`, `fillStyle`, `targetMode`, `fadeType` and
  `fadeNumberType`.
- **All other fields refuse** with an `error` that says why: text, files, targets, colours, switches (they have
  `toggle`), and `translation` and `scale` without `/x` or `/y`. So does a step that is missing or not a finite number.
- **A limit refuses.** A step past what the field may hold, or past the workspace's volume limit, is an `error` and
  changes nothing; it does not stop at the limit.
- **Silence is the end of a level.** A step down to the workspace's lowest level or past it is silence, and one down from
  silence is an `error`. A step up from silence counts from that lowest level: with the usual -60 dB, `+ 3` gives -57.
- `endTime` of a cue that plays to the end of its file counts from there. `playCount` of a cue that loops for ever, and
  `duration` of a Mic or Timecode cue that runs until stopped, have no number to count from: `error`. A step of
  such a `duration` down to nothing is one too, as the cue would then run until stopped.
- A Timecode cue's `duration` is kept in whole frames: a step lands on the nearest, and one too small to reach another
  is an `error`.
- **The same step twice within 100 ms counts once**, as any [repeat](#things-to-know). For a fast knob send steps of
  different sizes, or fewer and larger ones.

### Live values

With `/live` as its last part an address reads or sets what the cue has **now**, as it is heard or seen, and not
what the show has saved. Nothing is edited: the inspector keeps its value, the show is not marked as changed, there is
nothing to undo, and it works in Show Mode. Setting needs the **Control** right alone, reading View or Control.

| Address | Arguments | Notes |
|---|---|---|
| `/cue/{number}/level/live` | row, column, dB | One level, named as for `level`. With only a row and a column it reads |
| `/cue/{number}/level/{row}/{column}/live` | dB | the same, with the place in the address: `/cue/5/level/0/0/live -12` |
| `/cue/{number}/sliderLevel/live` | column, dB | one level of the main row. With only a column it reads |
| `/cue/{number}/sliderLevel/{column}/live` | dB | the same, with the column in the address |
| `/cue/{number}/levels/live` | read only | every level, in lists as `levels` gives them |
| `/cue/{number}/sliderLevels/live` | read only | the main row as one list |
| `/cue/{number}/rate/live` | number above 0 | the playback rate, of an Audio or Video cue; a Video cue's picture and sound stay together. Limits and errors as for `rate` |
| `/cue/{number}/opacity/live` | 0 to 1 | of a Video or Text cue, as the rows after it |
| `/cue/{number}/translation/live` | x and y, pixels | Reads `[x, y]` |
| `/cue/{number}/translation/x/live` | pixels | x alone; y stays |
| `/cue/{number}/translation/y/live` | pixels | y alone |
| `/cue/{number}/scale/live` | x and y | Reads `[x, y]` |
| `/cue/{number}/scale/x/live` | number | x alone; y stays |
| `/cue/{number}/scale/y/live` | number | y alone |
| `/cue/{number}/{field}/+/live` | the step; Control | a [step](#steps) from what is heard or seen: `/cue/5/level/0/0/+/live 3`. Not of a pair. Likewise `/-/live` |
| `/cue/{number}/{field}/+/{step}/live` | none; Control | the same, with the step in the address. Likewise `/-/{step}/live` |

- **A cue that plays or is paused** follows at once, over a few milliseconds (a rate about a tenth of a second
  later, with no jump in the file), and keeps the live value through pauses
  and loops until it ends or is stopped. Its next start is as saved.
- **A cue that is loaded or in its pre-wait** starts at the live value. A rate is read ahead for it first: started before
  that is done, it is on time at the rate it had, from the place in its file that it was loaded to, and goes over to the
  live one as soon as it can.
- **A live rate and the times**: what is left, the end and what follows the cue go by the live rate, as after an edit
  of the saved one. Switching `preservePitch` leaves it.
- **A cue at rest** keeps nothing: the message succeeds, and a read gives the saved value.
- **A Fade cue that is moving the same value ends** there and then, without stopping its target. One that starts later
  moves on from the live value.
- **An edit of the same value** in the app or by a remote takes over from the live one; an edit of another does not.
- **A limit holds the value**, for a step too: past the workspace's volume limits a level stays at the limit, and an
  opacity over 1 is 1; a rate stays between 0.03 and 33. That differs from an edit by a step, which is refused there.
- A muted output or crosspoint stays muted.
- `/live` comes last: `/cue/5/level/0/0/live/+` is an `error`. Of these words `valuesForKeys` knows only
  `colorName/live`.
- Reads of live values are answered in turn with everything else that is sent to the show, and those of a pattern only
  when nothing else waits. Of a pattern over more than 256 cues the first 256 answer, then one `error` says to ask
  again. Lists of every level asked for without a pause may be answered so too.

What a cue is and does, for a remote that shows it. All are read only:

| Address | Reads | Notes |
|---|---|---|
| `/cue/{number}/type` | string | the kind of cue (`Audio`, `Fade`, `Group` ...); `Cue List` or `Cart` for one named by its number or id |
| `/cue/{number}/defaultName` | string | the name the cue has while none is typed: its file's name, the first line of a Text cue, a Timecode cue's start; empty for other cues |
| `/cue/{number}/displayName` | string | the typed name, else the default one |
| `/cue/{number}/listName` | string | the same: what the cue list shows |
| `/cue/{number}/colorName/live` | string | the colour, as `colorName` |
| `/cue/{number}/currentDuration` | seconds | as `duration`, and an `error` where that is one |
| `/cue/{number}/preWaitElapsed` | seconds | how long the pre-wait has run; 0 when it is not running |
| `/cue/{number}/percentPreWaitElapsed` | 0 to 1 | that as a share of the whole pre-wait |
| `/cue/{number}/actionElapsed` | seconds | how long the cue's action has run; 0 when it is not running. It stands still while the cue is paused. A timeline or playlist group's stops at its shown length; a start-first or random group's counts on |
| `/cue/{number}/percentActionElapsed` | 0 to 1 | that as a share of the whole action; 0 where no end is known (an endless loop), and for a group past its shown length or without one |
| `/cue/{number}/postWaitElapsed` | seconds | how long the post-wait has run; 0 when it is not running. A playlist's child counts to the next one instead, and reads 0 once that has started |
| `/cue/{number}/percentPostWaitElapsed` | 0 to 1 | that as a share of the whole post-wait |
| `/cue/{number}/isActionRunning` | true or false | true while the action itself runs: not in a wait, not paused |
| `/cue/{number}/isOverridden` | true or false | true while a switch of the Override Controls window holds back what the cue sends (Network, MIDI and Timecode cues). A Network cue whose host name has not been found yet: only when output to other devices and to this computer are both off |
| `/cue/{number}/isTailingOut` | true or false | true while the cue's audio effects still sound after it |
| `/cue/{number}/isNextInPlaylist` | true or false | true for the cue its playlist group plays next |
| `/cue/{number}/isCrossfadingOut` | true or false | true while the cue falls in its playlist's crossfade |
| `/cue/{number}/isChildFlagged` | true or false | whether a cue inside it is flagged, at any depth. Groups, cue lists and carts only |
| `/cue/{number}/hasFileTargets` | true or false | whether the cue can have a file (Audio and Video cues) |
| `/cue/{number}/hasCueTargets` | true or false | whether the cue can be aimed at another |
| `/cue/{number}/allowsEditingDuration` | true or false | whether `duration` can be changed here |
| `/cue/{number}/children` | list | the cues of a group, or of a cue list or cart named by its number or id, each as in `/cueLists`; empty for any other cue |
| `/cue/{number}/children/shallow` | list | the same without `cues`, what is inside them |
| `/cue/{number}/children/uniqueIDs` | list | only the `uniqueID` and `cues` of each |
| `/cue/{number}/children/uniqueIDs/shallow` | list | only the `uniqueID` of each |
| `/cue/{number}/valuesForKeys` | object | several values at once: see below |
| `/cue/{number}/valuesForKeysWithArguments` | object | the same, for words that take arguments: see below |

There is no address for the time that is left (QLab 5 has none either): it is `currentDuration` less
`actionElapsed`. The elapsed values move at most 30 times a second and send no update: ask for them as
often as you show them.

`valuesForKeys` takes one text, a JSON list of the words above, and answers with an object of their
values. A word openLab does not know, or that the cue has no value for, is left out. A text that is no
such list, or longer than 8192 bytes, is an `error`. One message with a pattern is answered with at
most about 16,000 values: the cues after those are left out.

```
/cue/12/valuesForKeys '["number","displayName","isRunning","actionElapsed"]'
    replies {"status":"ok", ..., "data":{"number":"12","displayName":"Rain","isRunning":true,"actionElapsed":3.2}}
```

`valuesForKeysWithArguments` takes a JSON object instead: each word with the list of what it is asked with.
It never changes anything.

```
/cue/12/valuesForKeysWithArguments '{"level":[0,2],"displayName":[]}'
    replies {"status":"ok", ..., "data":{"displayName":"Rain","level":-10.0}}
```

A value of the wrong type, out of range, or a property the cue does not have (a duration on an
Audio cue, an opacity on a Fade cue) gets an `error` reply and changes nothing. A
Load cue's load time has no OSC address (as in QLab 5); set it in the app. A picture's
rotation and anchor have no OSC address yet; set them in the app.
Every change is one step in the workspace's undo history, as if made in the app.

Examples:

```
/cue/12/duration 4.5          sets Wait cue 12 to 4.5 seconds (no reply)
/cue/12/duration              replies {"status":"ok", ..., "data":4.5}
/cue/12/duration -1           replies {"status":"error", ...} and leaves the cue alone
```

## Your own addresses for workspace actions

A device that cannot send the addresses above (a button box with fixed messages, say) can still
run the main workspace actions: in **Workspace Settings > Controls > OSC** give an action an
address of your own, by typing it or by ticking **Capture** and sending one message from the
device. A message to that address then runs the action exactly as its address above does, with
the same right needed (Control) and the same replies:

| Action | Runs as |
|---|---|
| GO | `/go` |
| Preview Selected | `/cue/selected/preview` |
| Load | `/cue/selected/load` |
| Panic Selected | `/cue/selected/panic` |
| Pause or Resume Selected | `/cue/selected/resume` when that cue is paused, else `/cue/selected/pause` (nothing when it is not running) |
| Playhead Previous | `/playhead/previous` |
| Playhead Next | `/playhead/next` |
| Panic All | `/panic` |
| Pause All | `/pause` |
| Resume All | `/resume` |
| Reset All | `/reset` |

- Matching is exact and case-sensitive. The message's arguments are ignored. Like the addresses
  above it may be sent with a `/workspace/{id}` prefix, and without one it reaches every open
  workspace (one without that address answers `error`).
- The workspace must allow OSC (**Workspace Settings > Network > OSC Access**), and the remote
  needs the Control right, as for any action. A remote that has not connected has the No
  Passcode rights, so a device that cannot send `/connect` needs Control there.
- An address is refused when it is empty, does not start with `/`, holds a space or one of
  `# * , ? [ ] { }`, is longer than 255 bytes, has `//` or ends with `/`, has more than 8 parts,
  is one of the addresses above (or starts `/workspace/`), or is another action's already.
- **Capture** takes the next message that reaches the workspace (on its own OSC or plain-text
  port, or the shared ones) from any remote, whatever its rights, as long as the workspace allows
  OSC; `/connect` is not taken. That message only fills the field: it does nothing else in that
  workspace.

## Updates

After `/updates 1`, openLab tells the remote when something changed, so it can ask again for
what it shows. Updates carry no values themselves (`{ws}` is the workspace id):

| Message | Sent when |
|---|---|
| `/update/workspace/{ws}/cue_id/{id}` | that cue changed: a property, its state (started, paused, stopped, finished, auditioned), the length or time to the next that the cue list shows for it, or it was added, moved or removed. Its groups and list are named too, except for a shown time |
| `/update/workspace/{ws}/cue_id/__root__` | the cue lists changed shape, or too many cues changed at once to name them: ask for everything again |
| `/update/workspace/{ws}/cueList/{list}/playbackPosition` | a playhead moved; the argument is the id of the cue it is on (none when it is past the end) |
| `/update/workspace/{ws}/dashboard` | a cue started or a playhead moved |
| `/update/workspace/{ws}/liveFadePreview` | live fade preview was switched, from OSC, the Tools menu or a Preview button: ask `/liveFadePreview` |
| `/update/workspace/{ws}/alwaysAudition` | always audition was switched, from OSC or the app: ask `/alwaysAudition` |
| `/update/workspace/{ws}/auditionMonitors` | the last of the audition windows opened, or one closed when all were open: ask `/auditionMonitors` |

Updates go only to a remote with View. Over UDP they stop after 60 seconds of silence from the
remote (see [Connecting](#passcodes-and-rights)); a remote that falls behind loses updates and
should ask again when it sees `__root__`. None are sent while [network output](#override-controls) to it is off:
ask again once it is on.

## Events

A remote that asks is told of what happens in the show as it happens: every GO, each cue that starts
or stops, each move of the playhead, and what is done to the whole show. The addresses are QLab 5's, so a
remote made for them needs no change. An event says what happened; an [update](#updates) only says
what to ask for again.

### Asking for events

| Address | Arguments | Right | Does |
|---|---|---|---|
| `/listen` | none | View | tells this remote of every event of the workspace, each in every form |
| `/listen/go` | none | View | of every GO that starts or resumes a cue |
| `/listen/auditionGo` | none | View | of every audition GO |
| `/listen/cue/start` | none | View | of every cue that starts by anything but a GO, or is resumed |
| `/listen/cue/stop` | none | View | of every cue that ends or is stopped |
| `/listen/playhead` | none | View | of every move of the current cue list's playhead |
| `/listen/pauseAll` | none | View | of Pause All |
| `/listen/resumeAll` | none | View | of Resume All |
| `/listen/panicAll` | none | View | of Panic |
| `/listen/stopAll` | none | View | of Stop All |
| `/listen/hardStopAll` | none | View | of Hard Stop All |
| `/listen/resetAll` | none | View | of Reset All |
| `/listen/{event}/{detail}` | none | View | of `go`, `auditionGo` or `playhead`, only as the message with that detail: `number`, `name`, `uniqueID` or `type` |
| `/listen/cue/start/{detail}` | none | View | the same for starts |
| `/listen/cue/stop/{detail}` | none | View | the same for stops |
| `/ignore` | none | View | ends all of it |
| `/ignore/{event}` | none | View | ends that event: any that `/listen/` takes, `cue/start` and `cue/stop` too |
| `/ignore/{event}/{detail}` | none | View | ends that one message of it |
| `/ignore/cue/start/{detail}` | none | View | the same for starts |
| `/ignore/cue/stop/{detail}` | none | View | the same for stops |

They add up: `/listen` then `/ignore/playhead` is everything but the playhead. None has a reply; an
argument, or a name that is none of these, is an `error`.

### What is sent

`{event}` is `go`, `auditionGo`, `cue/start`, `cue/stop` or `playhead`:

| Message | Arguments |
|---|---|
| `/qlab/event/workspace/{event}` | the cue's number, name, unique id and type, four strings |
| `/qlab/event/workspace/{event}/number` | its number, empty for none |
| `/qlab/event/workspace/{event}/name` | its name as the cue list shows it |
| `/qlab/event/workspace/{event}/uniqueID` | its unique id |
| `/qlab/event/workspace/{event}/type` | its type |
| `/qlab/event/workspace/pauseAll` | none; likewise `resumeAll`, `panicAll`, `stopAll`, `hardStopAll` and `resetAll` |

- **A GO is no start.** The cue it starts gives `go`, then the playhead's move; what follows from it
  (auto-continues, the cues in a group) gives `cue/start`. A GO that starts nothing gives no event.
- A preview gives `cue/start` as it begins and `cue/stop` as it ends. A pause gives no event for the cue, its
  resume gives `cue/start`.
- A cue with no length gives its start, or its `go`, and its stop at once.
- What is done to the whole show gives one event whoever did it, and then a `cue/stop` for each cue as it
  ends: after a panic, once it has faded.
- A playhead that comes to no cue gives empty strings. A move of another list's playhead gives nothing.
- An edit of a cue gives no event: use [updates](#updates).

### What to count on

- **A remote that must be right reads the state too.** An event is sent once and never again; UDP can
  lose it, and what is over the limits below is left out. Ask `/runningCues` and `/cue/playhead/number` now
  and then.
- **To repeat every GO on a second machine, listen to `go`, not to starts:** the second machine does its
  own auto-continues and auto-follows, and would do them twice.
- A remote is sent at most 200 messages of a workspace's events a second, 1000 at once after a quiet time. The last
  100 are kept for a GO and for what is done to the whole show, so no burst of starts hides
  those. All remotes together are sent 2000 starts, stops and playhead moves a second. What is
  over is left out, and the show log says how many, at most once a minute. Each form is a message:
  a remote that listens only to what it shows gets five times as many events.
- A UDP remote that has not connected with a passcode also shares a budget of bytes with its replies and updates
  (256 KiB at once, then 64 KiB a second). Events other than a GO and what is done to the whole show leave the
  last 8 KiB of it. An event that does not fit is left out in all its forms, and counted with the others.
- Over UDP it ends after 60 seconds of silence from the remote (send something, `/listen` again for example),
  over TCP with the connection. It also ends when the workspace is closed, and for every remote when a
  passcode is removed or changed, or the No Passcode rights are: connect and listen again. Adding a passcode
  ends nothing. A workspace opened later is listened to only when asked again.
- Without View nothing is sent, nor while [network output](#override-controls) to the remote is off; that is judged for each event.
- However slow or many the remotes are, a GO is never held up for them.

## Things to know

- **A repeat within 100 ms is ignored.** The same address with the same arguments from the same
  remote, less than a tenth of a second after the last, is dropped: a double-pressed GO fires
  once. Messages with another between them are never taken for a repeat. A remote polling one value faster than that sees some polls unanswered.
- **A stop of everything comes first.** A GO or a start that still waits for a busy engine when
  everything is stopped (`/panic`, `/stop`, `/hardStop`, `/reset`, or Esc in openLab) is dropped, never
  started later, and answered with an `error`.
- **A stop of one cue keeps its place.** `/cue/5/start` then `/cue/5/stop` does both, in that order. The
  cue's sound and picture do not wait: they go as the stop arrives, however busy openLab is.
- **Late input is dropped.** A message that waited more than 2 seconds (for example while a
  workspace was opening) is thrown away rather than run late, and so is one that comes while too
  many wait. A stop, hard stop, panic or reset is not: it is carried out when its turn comes. (A
  network flooded past what the computer itself takes in can still lose one: send it again.)
- Network cues in a show send OSC too; their settings are in the cue's inspector and in
  **Workspace Settings > Network**.

## Where openLab differs from QLab 5

- **Only what is listed here is answered.** The levels of a Fade cue, slices, most workspace
  settings and many queries of QLab 5 are not there yet. The words under a cue that are left out are
  [below](#cue-words-of-qlab-5-that-are-left-out).
- A value out of range is refused whole with an `error` and changes nothing. QLab 5 sets a
  negative duration to 0 (and answers `error`), and takes a string as 0 without a reply.
- The `continueMode` of a playlist's child reads the one stored in it; QLab 5 answers auto-continue.
- `/panicInTime` takes at most 60 seconds, as the workspace's panic time does; QLab 5 takes any.
- `/go/{number}` and `/go` with a number take no cue list's number: `/cue/{number}/start` starts a list.
- `/currentCueList` cannot make a cart the active list.
- In Show Mode `/new`, `/move`, `/delete`, `/delete_id`, `/renumber`, `/undo` and `/redo` are refused; QLab 5 takes them.
- `/delete/selected` and `/renumber` act on the cue at the playhead, not on the rows highlighted in the app.
- `/new` makes no Light, Camera, Script or MIDI File cue: `error`.
- Wrong passcodes are counted per IP address and across all workspaces, and over TCP as over
  UDP; QLab 5 counts them per connection.
- Updates are sent once (QLab 5 sends each twice). `/updates 1` after a lapse subscribes again.
- [Events](#events) have a limit for each remote, so that a flood of them never holds up the show.
- A reply too big for a datagram is an `error`; QLab 5 sends nothing.
- `/version` is openLab's version. Cue `type` names other than Audio, Group and Cue List are
  openLab's.
- **A level is moved alone**, whatever it is ganged with, and an output is named by its number, not its name.
- [Live values](#live-values) are there for levels, rate, opacity, translation and scale, not for the other
  words. QLab 5 takes any number as a live rate; here it has the limits of `rate`. A live value read from a cue at rest is the saved one; QLab 5 goes on giving the last live one.
- A cue has no OSC trigger address of its own; start it by number or id.
- `defaultName` knows no name for a cue that acts on another (a Fade, a Stop): the app names those after
  their target, in the computer's language.

### Cue words of QLab 5 that are left out

| Words after `/cue/{number}/` | Why |
|---|---|
| `isWarning` | every fault openLab finds in a cue breaks it (`isBroken`); there are no lesser ones |
| `isPanicking`, `isCrossfadingOut` | the engine tells of a cue that is fading out and stopping, not of what asked for it |
| `currentCueTarget`, `currentCueTargetID`, `currentCueTargetNumber`, `tempCueTargetID`, `tempCueTargetNumber`, `tempDuration` | the temporary targets and durations of a run are not told to remotes |
| `go`, `hardPause`, `togglePause`, `panicInTime` (of one cue), `soloCueInTime`, `loadAt`, `loadActionAt`, `loadFileAt`, `loadAndSetPlayhead`, `startAndAutoloadNext` | actions, not values: only the actions [listed above](#acting-on-a-cue) are answered |
| `parent`, `maxTimeInCueSequence` | the lists of cues say what is inside what |
| `secondColorName`, `useSecondColor`, `colorCondition`, `autoLoad`, `skipIfDisarmed`, `secondTriggerAction`, `secondTriggerOnRelease`, `timecodeTrigger`, `fadeAndStopOthers`, `duckOthers` and their settings | openLab has them; not asked for by remotes so far. Set them in the app |
| the words of slices, audio effects, video effects, output patches, stages, maps, objects, gangs, mutes, Network and MIDI messages, fades and timecode | openLab has most of them in a form of its own; set them in the app |
| the words of Light, Camera, Script and MIDI File cues | openLab has no such cues |

