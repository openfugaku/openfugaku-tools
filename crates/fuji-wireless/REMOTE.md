# Remote shooting sessions

`remote_session::Shooting` owns an already-open command `Session`. Establish
that session with `connect_camera_remote`, including its Camera Remote timing;
leave TCP's Nagle setting at its default. Supply `Entry::LegacyDirect` for the
older direct remote entry, `LegacyGallery` for a gallery-to-remote transition,
or `XApp` for that protocol. The caller must first obtain camera access using
the corresponding connection/profile negotiation. Entry selection is explicit;
there is no trial-and-error sequence against the camera.

Implement `Connector::connect(port)` using your runtime and the command
connection's camera address. `start` performs the selected negotiation, obtains
remote descriptors, initiates open capture, polls status, waits 50 ms, and opens
the event socket (55741) before video (55742). Pass a total setup deadline and
a cancellation future; `futures_lite::future::pending()` disables cancellation.
The frame limit bounds each allocation. The connector must release an abandoned
connection attempt when its future is dropped.

Keep the returned `Streams` separately from `Shooting`: poll `streams.video`
and `streams.events` independently while issuing commands. The convenience
`frame` and `event` methods also accept deadlines/cancellation. For simultaneous
reads borrow the two fields separately and use `bounded` on each future. An
interrupted or failed read poisons only that reader; do not reuse its framing.
Call `stop` on the command owner after reader failure as well as normal exit.
Then drop both readers to release their sockets. `stop` uses the original
open-capture transaction ID, not the current command transaction.

The first post-capture D212 poll is available in `streams.initial_changes`.
Use `Shooting::poll_changes` for subsequent property changes on the command
connection. These lists preserve duplicate codes and camera order. They are
independent of notifications on the event socket.

On legacy sessions, `Shooting::step` adjusts shutter speed, aperture or exposure
compensation by one camera step. Use `remote::StepDirection::Increment` or
`Decrement` and observe the actual value with a property read or status poll.
The [operation codes](https://github.com/hkr/fuji-cam-wifi-tool/blob/c597fc42151f0e4c726714e63dd13552b9fad3aa/lib/include/message.hpp)
and [direction argument](https://github.com/hkr/fuji-cam-wifi-tool/blob/c597fc42151f0e4c726714e63dd13552b9fad3aa/lib/src/commands.cpp#L289-L308)
come from the legacy Camera Remote protocol. The owner rejects these commands
on XApp sessions before any I/O.

`property` retrieves the current standard descriptor; `set` retrieves it again,
validates type, writability and allowed values, writes and reads back the accepted
value. Bulk descriptor bytes remain available through `capture`; an unfamiliar
bulk layout does not prevent live view. The `shutter` method acknowledges
the request only. Use `capture_photo` for the documented event/preview
handshake. XApp uses the same calls with [extra steps](#xapp-still-capture).

A setup failure after open capture retains its termination token. Always attempt
bounded `stop`, then recover command ownership with `into_session`; close that
session normally if healthy. Cancellation or failure during a command leaves
the underlying PTP session poisoned and requires reconnecting. If the camera
accepted open capture but its reply was lost, no successful start token exists;
the connection must be released. Dropping the owner never runs asynchronous I/O.
A failed start cannot be retried on the same owner. Cancellation futures should
be newly subscribed for each operation; give cleanup its own deadline rather
than passing an already-triggered cancellation signal.

Protocol evidence is public source inspection, with scripted tests rather than
hardware validation. The [libfuji remote lifecycle](https://github.com/petabyt/libfuji/blob/59034fb7aa26a7a62f9c20e2f5f9442454753c1f/lib/fuji.c#L779-L850)
establishes the XApp/gallery entry differences, status poll, 50 ms settling,
event-before-video connection order and termination transaction. The direct
legacy entry remains the existing `remote::start_legacy` sequence documented in
[GALLERY.md](GALLERY.md). No socket options or PC AUTO SAVE paths are changed.

Legacy sessions also expose bounded `focus` (with an explicit camera grid),
`unlock_focus`, `last_preview`, `start_movie` and `stop_movie`. These reuse the
existing public-source-backed primitives in `remote.rs`; XApp rejects these
legacy commands. The owner retains the movie start transaction, refuses a
second start, and stops an active movie before terminating live view. A failed
movie stop retains both tokens and prevents premature live-view termination;
retry cleanup only if the command session remains healthy. `stop` bounds the
entire cleanup sequence. A cancellation already ready when an operation starts
wins before that operation is polled and cannot send a command.

## Legacy still capture and preview

`Shooting::capture_photo(&mut streams.events, max_preview, timeout, canceled)`
requests one legacy exposure. The sequence is
`0x100E(0,0)` → `0xC004` ObjectAdded → `0xC001` PreviewAvailable →
`0x9022` preview data → `0x400D` CaptureComplete. The preview notification's
second parameter gives the expected payload size, which must be nonzero, within
`max_preview`, and equal to the received data length. The command transport must
implement `StreamingTransport`. The bounded download rejects an oversized data
header before allocating payload storage.
Completion is matched to the preview request transaction. The first two events
are matched to the exposure transaction. Out-of-order matching capture events
fail closed.

The entire operation has one deadline and cancellation future. After an exposure
request begins, any failure leaves `capture_pending()` true and blocks another
exposure on this owner. Reconnect and reconcile camera state rather than retrying
a possibly successful shutter. A cancellation already ready sends no command.

For a separate trigger and preview, call `Shooting::shutter`, then
`finish_photo(&mut streams.events, max_preview, timeout, canceled)` on the same
owner after acknowledgment. Each phase has its own deadline. The second call
continues the original transaction and never fires the shutter. It refuses an
unacknowledged or already consumed request. Once preview processing starts,
a failure or cancellation leaves the capture pending until disconnect.

`take_capture_notifications()` returns every consumed notification in wire order,
including unknown or unrelated events, after either success or failure. Drain
these before another capture. Collection stops before consuming a 65th event,
so unrelated event traffic cannot grow memory without bound. Do not concurrently
consume the same event stream while capture owns it. Notifications already
consumed by another reader cannot be reconstructed.

Legacy notifications use **28-byte frames** with a length at offset 0, `0x0004` at 4, event code at 6, an opaque word at
8, transaction at 12 and three parameters at 16/20/24. `Notification` preserves
the opaque word. `EventStream::next_notification` validates this layout.
`EventSource::next_event` also decodes these frames, exposing the standard event
fields. Shorter PTP event containers remain supported. Failed,
truncated or canceled reads poison the reader and require reconnecting.

## XApp still capture

With `Entry::XApp`, `shutter` and `capture_photo` send, in order:

1. `D207` = 2, host priority. Under camera priority an X-T5 accepts the shutter
   and takes no picture.
2. `0x9026` without parameters, a half press, then 400 ms for autofocus.
3. `0x100E(0,0)`, then `0x9027` to release the half press.

The preview handshake is the legacy one, except for the transaction in `C004` and
`C001`. An X-T5 stamps them with the latest command. That was `0x9027` for `C001` and
either `0x9027` or `0x100E` for `C004`, so both transactions are accepted. `0x9022` takes no parameters: with one,
the X-T5 answers OK and returns no data. `stop` releases a half press left by a
canceled request, ends live view and sets `D207` back to 1. A session that takes
no photo never writes `D207`.

**Keep reading the video socket during a capture.** On an X-T5 an unread event or
video socket stalls the command channel. `examples/wifi.rs` shows both at once.

### Protocol sources

- [malc0mn/ptp-ip packets_fuji.go, pinned 992d64b](https://github.com/malc0mn/ptp-ip/blob/992d64b242028a5370c879514ea9623943652195/ip/packets_fuji.go#L374-L428)
  records the legacy bytes and extra opaque word. The same file documents
  event codes and `FujiInitiateCapture` ordering. Protocol facts were used for
  this independent implementation. The source project uses the MIT license.
- [The pinned responder test](https://github.com/malc0mn/ptp-ip/blob/992d64b242028a5370c879514ea9623943652195/ip/mockresponder_fuji_test.go#L95-L124)
  associates completion with the preview transaction.
- [hkr's pinned shutter workflow](https://github.com/hkr/fuji-cam-wifi-tool/blob/c597fc42151f0e4c726714e63dd13552b9fad3aa/lib/src/commands.cpp#L403-L449)
  confirms two notifications before preview and one afterward.
  [The maintainer's observation](https://github.com/hkr/fuji-cam-wifi-tool/issues/8#issuecomment-306177321)
  explains why waiting for CaptureComplete before fetching the preview stalls.

- XApp still capture: [measurements on an X-T5 4.31](https://github.com/openfugaku/openfugaku-tools/issues/1947),
  taken with a separate client, then `examples/wifi.rs` on the same camera.

The other sources cover legacy Camera Remote.
Tests use synthetic frames and include a loopback session with separate
command, event and video sockets.
