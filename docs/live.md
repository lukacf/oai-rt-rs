# Public GPT-Live

`oai_rt_rs::live` connects to the public Live API using your server-side API key.
New sessions default to [GPT-Live 1.2](https://developers.openai.com/api/docs/models/gpt-live-1.2).
Use a primary WebSocket for raw audio, or WebRTC for voice with optional H.264
video. Instant Connect lets you exchange WebRTC signaling before anyone starts
a call. Both transports support interruptions.

## Primary WebSocket

```rust,no_run
use oai_rt_rs::live::{ClientEvent, Command, Field, LiveClient, Nullable, SessionConfig};

# async fn example(key: &str) -> oai_rt_rs::live::Result<()> {
let client = LiveClient::new(key)?;
let mut connection = client.connect(SessionConfig {
    instructions: Field::Value(
        "Keep spoken answers short. If interrupted, stop and listen.".into(),
    ),
    ..SessionConfig::default()
}).await?;

// connect waits for session.started; that event remains in the event stream.
connection.send(ClientEvent::new(Command::ThinkingAppend {
    content: "The application is ready.".into(),
    delegation_id: Nullable(None), // required JSON null, not an omitted field
})).await?;

let sender = connection.sender();
sender.send_audio(&[0, 0]).await?; // one raw PCM16 sample, NOT a WAV file

while let Some(frame) = connection.next_event().await? {
    // Consume typed frame.event. frame.raw retains unknown fields/events.
    // Do not log raw audio, transcripts, instructions, or tool arguments.
    if matches!(frame.event, oai_rt_rs::live::ServerEvent::Closed { .. }) {
        break;
    }
}
# Ok(())
# }
```

The primary endpoint is `wss://api.openai.com/v1/live/sessions`.
`LiveClient::connect` sends `session.start` with `session.model` in the
request body, then waits for `session.started`. The same
`SessionConfig::default()` selects `GPT_LIVE_1_2` for WebRTC creation and SIP
acceptance. Pin `GPT_LIVE_1_1` or `GPT_LIVE_1` to keep using an earlier model.

```rust
use oai_rt_rs::live::{GPT_LIVE_1_1, SessionConfig};

let config = SessionConfig {
    model: GPT_LIVE_1_1.into(),
    ..SessionConfig::default()
};
```

Use `ClientOptions` for standard organization/project headers and explicit
timeouts, event-size limits, and queue bounds. API keys stay on trusted servers.
Redirects are disabled. The client never retries a request automatically.

## WebRTC voice and video

Run `cargo run --example webrtc_server` from the repository root, then visit
[the Live demo](http://127.0.0.1:3000/live.html) in a browser with H.264
support. The demo uses Instant Connect. The server chooses the model, prompts
and client permissions. Only run this unauthenticated example on loopback.
Production applications should authorize each call and limit requests.

1. **Prepare call** creates the `oai-events` data channel, a two-way audio
   transceiver and a send-only video transceiver. Wait for ICE gathering and
   send the local SDP to your server. Both devices stay off.
2. **Start call** applies the saved answer to the same peer and requests
   microphone access concurrently. Attach the track with `replaceTrack`.
   Audio stays on during assistant speech and camera changes.
3. After `session.started`, **Share camera** requests video on a user action.
   Verify the negotiated video direction is `sendonly` and attach the track
   with `video.sender.replaceTrack(track)`. Denying video leaves voice usable.
4. **Stop sharing** calls `replaceTrack(null)` and stops the local camera
   track. The same sender can accept another camera, screen or canvas track.
   Send a quiet `session.thinking.append` on changes. Earlier images remain in
   context and recent frames can still reach a delegation. If using standby,
   report the current state again on `session.resumed`.
5. **End call** releases local devices, sends `session.close` and waits for
   matching `session.closed` usage before releasing the peer.

Include audio and H.264 video in the initial offer for either signaling path.
An audio-only offer needs a new session to add video. The model samples and
resizes frames, so short movements and tiny text can be missed. Send video
through the WebRTC track. There is no `session.video` field or primary WebSocket
video command. Omit `audio.format` and let WebRTC negotiate the codecs.

### Instant Connect

Use `POST /v1/live/connections` on your server. The 201 response contains
a connection ticket. Keep its ID and Unix expiry on the server. Return only
the answer SDP to the originating peer with `Cache-Control: private, no-store`.
The ticket has no session ID.

```rust,no_run
use oai_rt_rs::live::{ConnectionRequest, ConnectionRefresh, LiveClient, SessionConfig,
                      SpeechEagerness, WebRtcTransport};
# async fn prepare(client: &LiveClient, offer: String, fresh_offer: String) -> oai_rt_rs::live::Result<()> {
let mut request = ConnectionRequest {
    transport: WebRtcTransport::WebRtc { sdp: offer },
    session: Some(SessionConfig {
        speech_eagerness: Some(SpeechEagerness::Medium),
        ..SessionConfig::default()
    }),
    app: None,
};
let mut ticket = client.create_connection(&request).await?;
// Only refresh an unused ticket nearing expiry. Keep both peers until the reply.
request.transport = WebRtcTransport::WebRtc { sdp: fresh_offer };
match client.refresh_connection(&ticket.id, &request).await? {
    ConnectionRefresh::Refreshed { expires_at } => {
        ticket.expires_at = expires_at; // 200. Keep the original peer and answer.
    }
    ConnectionRefresh::Replaced(new) => {
        ticket = new; // 201. Use the peer that made fresh_offer.
    }
}
let answer_sdp = ticket.transport.sdp();
# let _ = answer_sdp;
# Ok(())
# }
```

Refresh with the same project and resend all desired settings. Omitting `app`
clears the metadata. Omitting `session` selects server startup for a project
ticket. For a pre-negotiated channel use `WebRtcTransport::Negotiated { sdp,
dcid }` with the peer's channel ID (0–65534) on both requests.

On user activation, call `setRemoteDescription` with the saved answer. ICE
checks activate the ticket without another HTTP request. Cancellation before
activation just closes the peer. With `session: Some(...)`, wait for
`session.started` and take `session.id` from it. Never send a second start.
By default the browser can see startup instructions and history. The demo
prepares a fresh ticket per attempt and keeps no refresh state.

### Private startup over a sideband

Use a project key, subscribe to `live.transport.connected` and prepare with
`session: None`. Include an opaque, unique attempt reference in `app`. Verify
the webhook signature over the original bytes, deduplicate deliveries, then
decode with `Codec::decode_webhook`. For `IncomingWebhookEvent::Connected`,
match `data.app` against an authorized, pending server-start attempt. Direct
WebRTC creation and automatic activation can also trigger this event.

Attach using `data.session_id`. If history is available, send
`WebRtcStartup::Start { session }` once. If history is loading, warm the model
without `input` (even an empty array), then send only optional `instructions`
and `input` after `session.warmed`. Finish within the original 30-second
initialization window. Warming does not reset that deadline.

```rust,no_run
use oai_rt_rs::live::{Error, LiveClient, LiveConnection, Result, ServerEvent,
                      SessionConfig, WarmedSessionConfig, WebRtcStartup};

async fn start_private(client: &LiveClient, session_id: &str,
                       history: WarmedSessionConfig) -> Result<LiveConnection> {
    let mut connection = client.attach_pending(session_id).await?;
    let sender = connection.sender();
    sender.send_startup(WebRtcStartup::Warm {
        session: SessionConfig::default(),
    }).await?;
    while let Some(frame) = connection.next_event().await? {
        match frame.event {
            ServerEvent::Warmed { .. } => sender.send_startup(WebRtcStartup::StartWarmed {
                session: history.clone(),
            }).await?,
            ServerEvent::Started { .. } => return Ok(connection),
            ServerEvent::Error { error, .. } => return Err(Error::Provider(error)),
            ServerEvent::Closed { .. } => break,
            _ => {}
        }
    }
    Err(Error::UnconfirmedClose)
}
```

Bound the whole operation by the remaining initialization time. In this mode
only the trusted sideband receives `session.started` and `session.closed`.
Relay readiness and shutdown to your application without forwarding private
history. Ordinary sidebands reject startup commands. Use
`Codec::encode_webrtc_startup` and `Codec::decode_webrtc_startup` for strict
wire handling outside the driver.

### Direct WebRTC, sideband, forks, and calls

Use `POST /v1/live/sessions` to create the session immediately through the
trusted Rust backend.

```rust,no_run
use oai_rt_rs::live::{CreateRequest, LiveClient, SessionConfig, WebRtcTransport};
# async fn signal(key: &str, offer: String) -> oai_rt_rs::live::Result<()> {
let client = LiveClient::new(key)?;
let created = client.create_webrtc(&CreateRequest {
    session: SessionConfig::default(),
    transport: WebRtcTransport::WebRtc { sdp: offer },
}).await?;
let sideband = client.attach(&created.session.id).await?;
let answer_sdp = created.transport.sdp();
# let _ = (sideband, answer_sdp);
# Ok(())
# }
```

Creation/fork responses are HTTP 201 JSON with **only `session.id`** plus
`transport: {type: "webrtc", sdp: ...}`. They are not full `SessionSnapshot`s.
Apply the answer in the media peer and wait for `session.started`.

Attach early at `/v1/live/sessions/{id}/attach`. On each attach the server replays
the preceding three seconds of events, including reflected audio. Deduplicate
events by `event_id` before taking actions. Reflected audio lacks IDs, so use
its timing fields and keep your own history for anything older.
`session.started` on sideband can precede peer/media readiness. Neither it nor a
context ACK proves audio playback is ready. `SidebandOptions::graceful_close`
only opts into the WebSocket closing handshake **when the session ends**. Its
default `None` omits the query; the server may enable the behavior itself.
Dropping a sideband disconnects that observer, not an implicit `session.close`;
the underlying call can continue.

Attach binds the exact requested session ID before the driver starts. Sideband
control remains available immediately after attach: a `session.started` replay
is not required, and is not a media-readiness receipt. A primary binds its first
valid, nonempty `session.started` ID after sending start; a fork must also differ
from its source ID. Subsequent `session.started`, `session.updated`, and
`session.closed` snapshots must use that same ID. Same-ID started replays remain
visible and do not reopen a closing session. The first valid same-ID closed event
ends the stream; later wire frames are not read or counted again.

`client.data_channel` permission lists distinguish omitted defaults, `"all"`,
and `[]` (deny all). Lists are bounded to 256 entries. Named client events must
match the schema's lowercase dotted-name pattern (or `error`/`info`). A
`response.event` server selector requires a nested `response_event` selector.
Trusted sidebands are not restricted by frontend permissions. Browser permission
rejections may appear only on the data channel, not the sideband.

`LiveClient::fork(source, ForkSessionConfig)` connects to the fork WebSocket and
sends its distinct first `session.start {session: ...}`. Empty overrides are
valid; new model, original instructions/input, voice changes and mode switches
are not. WS forks reset the codec to PCM16/24k unless overridden and discard
frontend permissions. `fork_webrtc(source, &ForkRequest)` posts a new SDP offer;
its optional session overrides preserve permissions when absent, and forbid
audio overrides. Both return a **new** session, not resumed application work.

`download_content(id)` streams a completed stored recording without persisting
it. `read_all(max_bytes)` is an explicitly bounded convenience. The endpoint
requires `live_` followed by 1-128 URL-safe identifier characters. Other control
IDs remain opaque and are encoded as one path segment.

Call controls use `accept_call`, `reject_call`, `refer_call`, and `hangup`.
SIP acceptance deliberately uses `AcceptRequest`/`SipAcceptSession`, whose
required `type: "live"` is confirmed by the full `OpenAPI`; this field is **not**
valid on primary/RTC startup. SIP negotiates audio and has no frontend data
channel permissions. Rejection status is an integer from 300 through 699.
Refer takes a nonblank destination string; hangup has no request body. All four
expect HTTP 200 with an empty body, not JSON. A hangup receipt is not final usage.

`IncomingWebhook` retains current `live.transport.incoming` and deprecated
`live.call.incoming` bodies. Verify signatures against the **original raw body**
and deduplicate deliveries in the application before accepting/rejecting.
`Codec::decode_webhook` is JSON validation, not authentication. SIP header names,
values, repetition, and order are untrusted metadata. This crate exposes the
inbound call controls described above. The provider also documents outbound calling.
[SIP guide](https://developers.openai.com/api/docs/guides/voice-sip?api=live#place-an-outbound-call)

### WebRTC standby

Configure a WebRTC call to wait for speech before
starting inference. A 10-second idle timeout returns the session to standby
after 10 seconds without an input or output transcript.

```rust
use oai_rt_rs::live::{SessionConfig, WakePolicy};

let config = SessionConfig {
    wake_policy: Some(WakePolicy::Speech { vad_threshold: None }),
    idle_timeout_s: Some(10),
    ..SessionConfig::default()
};
```

Use this configuration at WebRTC startup. Keep the microphone
track active and listen for `ServerEvent::Resumed` on first wake and after
each pause. `ServerEvent::Paused` indicates that inference has stopped. Both
events refer to the same connected session. The timeout accepts whole seconds
from 5 through 60. Omitting it keeps inference active after the first wake.
The optional speech threshold ranges from 0 to 1 and defaults to 0.5.
[Managing idle sessions](https://developers.openai.com/api/docs/guides/live-conversations#configure-standby)

### Audio and captions

One immutable `session.audio.format` controls both primary input and output:

| Format | Rate | Encoding |
| --- | --- | --- |
| `audio/pcm` | 24,000 Hz (default) or 16,000 Hz | Mono signed PCM16, little-endian |
| `audio/pcmu` | 8,000 Hz | Mono G.711 mu-law |
| `audio/pcma` | 8,000 Hz | Mono G.711 A-law |

Send raw bytes in order, paced at the configured sample rate, including silence.
No WAV/container headers, manual commits, audio-buffer clearing, voice
`response.create`, cancel, or truncate commands exist on this API. The library
validates complete PCM samples but does not resample or convert codecs.
`send_audio_paced` is useful for bounded prerecorded/synthetic samples; real media
capture/playback and their buffering belong to the application.

`ServerFrame::audio` decodes consumable raw audio without throwing away other
events. Supply the connection role and primary format. **Sideband reflected audio
is always PCM16LE at 24 kHz**, regardless of negotiated media or primary format.
Reflected input is before model-input muting; receiving it is not permission to
send audio over sideband.

Primary output audio deltas have no authoritative timestamp, event ID, response
ID, item ID, or audio-done event. Sideband output has `start_ms` and `end_ms`. One
shared reference example shows timestamps on primary output; the transport guide
and optional schema fields are the boundary used here. Raw fields remain available,
but the primary audio helper does not invent playback timing from them.

Transcript `delta` strings retain whitespace. Their numeric (possibly fractional)
`start_ms`/`end_ms` describe session-relative half-open intervals. Input and output
can overlap. There are **no authoritative turn IDs or completed-turn events**.
Neither transcript boundaries nor audio generation prove that playback completed.

### Barge-in

Live listens while it speaks. Continue sending paced microphone audio and
draining events during assistant speech, including when a camera is attached.
Use echo cancellation or headphones to avoid feeding the assistant's own voice
back into the microphone. Keep local playback buffers short. Give the model
a direct instruction such as “When interrupted, stop speaking, listen, and
follow the new request.” The Realtime helpers `auto_barge_in` and `barge_in()`
remain available on the separate Realtime API. If an interruption cancels
a request, handle any pending tool work separately in your application.

Set `SessionConfig::speech_eagerness` at startup to adjust how the model
responds to pauses. `Low` gives the caller more time, `Medium` is the default
and `High` may reply sooner. This setting does not turn off interruptions.
See `live_barge_in_smoke` below for a synthetic overlap test.

### Full-duplex operation and close

`connection.split()` returns a cloneable `LiveSender` and one `LiveReceiver`.
Queues are bounded. A single driver owns the wire order and continues servicing
commands under event backpressure. No success acknowledgment is awaited for
audio append or backend item creation.

Each command is serialized into a byte-budgeted buffer **before queue admission**;
oversized input is rejected even when the writer and command queue are blocked.
Only the bounded wire string and small validation metadata enter the queue,
not a second retained copy of the original command. Serialization itself stops
at the byte budget, including JSON escaping. The driver rechecks current session
mode, identity, and lifecycle when dequeuing; a prequeue check never substitutes for that
race-sensitive validation. The byte budget is not a guessed 500-token limit.

Send completion confirms a transport write, not provider acceptance or exactly-once
delivery. Cancelling a send after enqueueing may race with a write. An I/O failure
during writing returns `AmbiguousWrite`; **do not blindly retry**. Event IDs are
correlation identifiers, not idempotency keys.

A conflicting snapshot fails closed in the single driver, before changing session
mode, readiness, or final usage. The transport latches
`Error::SessionIdentityMismatch(Arc<SessionIdentityMismatch>)`, with the expected
ID, observed ID, and original parsed JSON available explicitly. Display/Debug
redact this evidence. A primary snapshot before valid startup (including an empty
started ID), or a fork reusing its source ID, also fails this way; the expected ID
is `None` until bound. Identifiable conflicts in malformed known snapshots cannot
bypass the fence. Events whose grammar carries no session identity remain legal.

After driver observation of a conflict, no queued application or `session.close`
write can begin. Queued/waiting sends receive the typed identity error; a write
already in flight remains `AmbiguousWrite`, not proof of cancellation or delivery.
Already completed writes cannot be recalled. This fence cannot detect wire events
not yet read because of backpressure, nor does it authenticate identity-less
events. Normal single-reader backpressure and bounded queues are unchanged.
The mismatching transport is released locally even if its error is waiting behind
a full event queue. Its snapshot is never delivered as an accepted Started/Closed
event or final usage. The identity error remains sticky on subsequent sends and
after the event stream drains, rather than becoming successful EOF.

`connection.close(timeout, observe)` requests `session.close`, forwards remaining
events to the callback, and returns the terminal `session.closed` frame with final
usage. New commands are rejected after closing starts. Active backend work may
finish, but a pending function-result continuation cannot be submitted then.
Dropping the receiver aborts the driver and releases the socket; it is not graceful
close. A disconnected transport without a terminal event yields `UnconfirmedClose`,
not successful finalization. A close deadline or cancellation of a polled close
future aborts the remaining transport.

`connection.disconnect().await` (also available on the split `LiveReceiver`)
aborts and joins the local driver without a provider close or event-queue drain.
It is repeatable and cancellation still requests abort. It returns the latched
identity error, or `UnconfirmedClose` unless a valid final snapshot was already
observed; successful local release alone never proves remote hangup. Previously
queued events remain readable, and latched identity evidence survives abort even
if it was still pending inside the driver. Other driver-local pending events may
be lost on deliberate abort; use graceful close to drain them when safe.
After local abort, including cancellation of a polled disconnect or close future,
`next_event` drains buffered data and reports `UnconfirmedClose` once before EOF.
No cleanup retry is needed to obtain this stream outcome. A previously delivered
`UnconfirmedClose` or valid `session.closed` prevents a duplicate terminal result;
sticky identity failure always takes precedence over this abort fallback.

Malformed nonterminal events are surfaced as `Error::MalformedEvent`, including
an explicit-only raw payload, without automatically ending the reader. Use
`close_with_events` to observe `Result<ServerFrame>` values and deliberately
continue draining after a decode error. Ordinary `close` is fail-fast on such
errors. Identity failures are terminal even when the close callback accepts the
error, and cannot be replaced by a later valid-looking final snapshot.
A malformed final event never confirms usage; a later valid final event
can. Queue backpressure does not discard events or grow an unbounded raw-event
buffer. Frame-capacity loss is explicit `ContinuityLost` plus unconfirmed usage.

HTTP failures preserve status, full response headers, request ID, retry hints,
and a bounded body prefix. `HttpBodyIssue` distinguishes truncation from failed
body reads, without losing known HTTP metadata. Request/event/error Debug output
redacts content and credentials; raw bodies require explicit access.

Public Live WebSocket connections perform authenticated HTTP/1.1 upgrade through `reqwest`,
validate the upgrade/connection tokens and accept key, and reject unoffered
subprotocols/extensions before handing raw upgraded IO to `tungstenite`. This
avoids the upstream authenticated-handshake TRACE path, which logs raw headers;
application logging levels are not overridden. Redirects and protocol retries
are disabled. Synthetic-key TRACE fixtures cover primary, fork and sideband
success and failure.

Rejected HTTP upgrades use the same bounded body reader as REST errors, never a
second request. EOF/chunked completion is verified by the HTTP parser; truncated
or timed-out bodies retain status, headers and their prefix as `ReadFailed`.
The original handshake deadline also bounds rejection-body reading without
erasing known HTTP evidence. Invalid 101 upgrade responses remain `Unconfirmed`;
their bytes are not treated as a proven HTTP entity or valid WebSocket data.
Delegation validation retains only the immutable mode,
not an unbounded history of delegation IDs; the provider validates unknown IDs.

`session.closed` reasons are `close_requested`, `expired`, `content`,
`remote_hangup`, and `connection_lost`. **The snapshot still says `status: "active"`**:
the event, not that snapshot field, is terminal.

## Configuration and validation

`Field<T>` represents three states: `Absent`, `Null`, and `Value(T)`. This matters
for sparse backend updates. `Nullable<T>` represents a required nullable field,
such as context `delegation_id`. Optional non-nullable fields reject explicit
JSON null.

Model, original instructions, initial input, audio/voice, reply timing, storage,
frontend permissions, safety identifier, delegation mode and the Responses
audio opt-in are startup-only. `VOICES` lists the 48 built-in voices. Use a
stable pseudonymous `safety_identifier` of at most 128 characters. `session.update` changes only
supported `delegation.responses` settings. Omitted settings retain their values.
`delegation: null` selects client delegation; it cannot reset a running Responses
session or switch its mode.

Startup history accepts at most 128 messages, with roles `developer`, `user`, or
`assistant` and exactly one text part each. Developer/user messages use
`input_text`; assistant messages use `text` or `output_text`. No `system` role,
images, or audio belongs in this startup history.

The provider imposes token limits of 8,192 rendered startup-history tokens,
16,384 instruction tokens, and 500 tokens per context append. This crate checks
structural constraints, **not a guessed token count**. Provider tokenizer errors
remain visible. It also checks documented numeric bounds and UTF-8 character
counts for correlation IDs/selectors/custom voice IDs.

The full `OpenAPI` requires **integer** backend token limits; the rendered
reference flattens this distinction to “number.” `max_output_tokens` therefore
uses `u64`, while session-relative time and usage retain fractional values.
Provider errors have been observed with `param: null`; the lifecycle guide also
permits `code: null`. These inbound cases are supported narrowly. Required
`code` cannot be omitted, and ACK `client_event_id` remains non-nullable.

`Codec::decode_client` rejects unknown outgoing fields and duplicate JSON keys,
including nested configuration. `decode_request` provides equivalent strict
decoding for typed HTTP/config inputs. Inbound known events are typed; malformed
known events fail instead of being mislabeled unknown. `ServerFrame::raw` retains
future event bodies and extra fields for forward compatibility. The default
16 MiB event-size limit is a configurable local resource bound, not a claimed
provider limit.

## Delegation

With GPT-Live 1.1 and 1.2, describe backend capabilities and handoff conditions in
`SessionConfig::instructions`. For example, "Delegate order status requests
to the backend. Wait for the verified pickup status before answering." Put
the lookup procedure in the backend instructions. Prompts written for
`gpt-live-1` may use the older `<|SpawnThinking|>` marker. Replace that
marker with plain-language handoff instructions when upgrading.
[GPT-Live prompting guide](https://developers.openai.com/api/docs/guides/live-prompting#recommended-prompt-structure)

Client delegation emits `session.delegation.created` with an opaque ID, a numeric
offset, and `target: "client"`. It carries **no task text, arguments, handoff ID,
or completed user turn**. Build a task from application-owned transcripts/state.
Repeated context appends may reuse that client delegation ID.

Use `InstructionsAppend` for trusted steering (which may interrupt),
`ThinkingAppend` for quiet facts/progress, and `CommentaryAppend` for information
to say aloud. All require `delegation_id`: use `Nullable(None)` for unsolicited
context, or a known client delegation ID. A function call ID or Responses
delegation ID cannot substitute for a client delegation ID. The sideband
replay window is short, so unknown IDs are ultimately validated by the provider.

Appended ACKs have optional non-null `client_event_id` and required numeric
`start_ms`/`end_ms`, possibly equal. They have no delegation ID. These are estimated
context-injection intervals, **not consumption, speech, or playback receipts**;
frame stalls may delay the ACK.

Responses delegation configures a separate backend model, instructions, function
or web-search tools, tool choice, parallel tool calls, reasoning, text verbosity,
service tier, and `max_output_tokens` (at least 16). It is not the full standalone
Responses creation API. The schema's MCP tool-choice selector does not authorize
arbitrary MCP tool registration.

`ResponseInputItem` covers the shared input-item schema, including typed text,
images and function outputs. Its additional shared item/tool types describe wire
representations, not permission to register otherwise unsupported Live tools.
`ServerFrame::response_event` decodes nested lifecycle, item, function-argument,
and text events. Other nested events retain their raw maps.

Shared outbound types enforce recursive filters and object-only schemas without
accepting arbitrary JSON as a fallback. File-search result counts are 1-50;
ranking thresholds and result scores are 0-1. Image compression is 0-100 and
partial-image counts 0-3. The full reachable input graph was checked for numeric,
list, record, string, and identifier bounds. No extra range is invented for
hybrid-search weights or fields with no documented bound. Function-result text
has a 10,485,760-character limit; a content array instead applies each part's
own constraints. Nested arbitrary values remain supported inside object schemas.

Listen inside the `response.event` wrapper, preserving its outer delegation ID.
Only completed `response.output_item.done` function items are actionable; partial
argument deltas are not. Track complete `call_id`, `name`, and `arguments`.
Forwarded lifecycle snapshots deliberately clear `output` and `tools`, set
`instructions` to null, and omit input. Consequently,
**`response.completed.output: []` does not mean there were no function calls**.

`FunctionCallTracker::observe(outer_delegation_id, &event)` returns
`ResponseAttribution::Owned(ResponseKey)`, `Unowned`, or `Ambiguous`. Feed the
complete ordered stream, including item-added/item-done and lifecycle events.
The key includes both the nested response ID and available outer delegation.
Previously bound item IDs survive overlapping responses and late duplicates.
An unbound item can use a known scope's sole open response, never an arbitrary
last-active response. Null/omitted scopes are unowned, not a shared catch-all
stream. Unknown and ambiguous facts must be handled explicitly by the caller.

`calls(&key)` exposes finished **items**, possibly an incomplete batch.
`ready_calls(&key)` requires that exact response's creation and successful
completion, all observed items finished, and no uncertainty. `Some(&[])` is a
confirmed empty set; `None` is not. Failed/incomplete responses, missing start,
unresolved ownership and stream loss never become ready. Call `mark_uncertain`
after a dropped/malformed event. Retain errors and explicit unfinished state;
remove tracked responses only when late events no longer need their bindings.
The helper neither executes functions nor sends continuations.

When a lifecycle snapshot supplies `status`, it must agree with its event kind;
contradictions preserve collected facts but permanently invalidate that response's
ready barrier. Omitted status remains supported. Argument/text events establish
unfinished item facts even without an earlier item-added event; arguments-done
or text-done alone cannot finish an output item. Known item bindings remain intact
when a later done item omits its optional ID.

Submit all pending function results with `response.item.create`, then explicitly
send `response.create`. Item creation has no standalone success ACK and does not
automatically continue. `response.create` has no model override, request body, or
delegation ID; it continues configured backend work, not voice speech.

Application-owned tools still require authorization, argument validation, and
appropriate user confirmation. The library never executes a tool automatically.

### Delegated video and audio

With GPT-Live 1.2, a vision-capable Responses backend can receive up to eight
sampled video frames per delegation automatically. These images add input
tokens and may add latency. Independently, set
`ResponsesConfig::include_input_audio` to `Some(true)` at startup to share
up to the last 15 seconds of the caller's latest turn alongside its transcript.
Use an audio-capable backend such as `gpt-6.3-astra`. Omission defaults to off.
Only enable this for audio the caller has agreed to share.

In client mode, plan to supply any media your application requires. When the
provider supplies `Delegation::video_frame_count` and
`ServerEvent::DelegationVideoDelta`, group chunks by delegation ID and frame
index. Deduplicate replays and bound pending groups by time, count and bytes.
Call `decode_video_frame` once you have all chunks for one image. It orders
fragments, checks metadata and decodes the combined base64 under your size
limit. It returns compressed JPEG or PNG bytes. Validate image dimensions and
contents before displaying or forwarding.

```rust,no_run
use oai_rt_rs::live::{ServerEvent, VideoFrame, decode_video_frame};

fn sampled_image(chunks: &[ServerEvent]) -> oai_rt_rs::live::Result<VideoFrame> {
    decode_video_frame(chunks, 2 * 1024 * 1024)
}
```

### GPT-Live-1 continuation observations

In September 2026, synthetic GPT-Live-1 sessions in Rust and Python intermittently
received `invalid_request_error` / “Responses handoff incomplete” correlated to
an explicit continuation, **after a new backend response was already reported
created/in-progress**. The preceding function response was completed and its
output was submitted; the original diagnostic also updated tool choice and
waited for the matching update ACK. Equivalent requests have also succeeded.
This is not a categorical unsupported-configuration claim or a passed scenario.

An error must not be interpreted as proof that no work was admitted. Preserve
response/delegation identity and pending-call state, keep observing later
terminal events, and obtain final session usage. The client adds no hidden
delays, retries, or automatic tool execution to mask this behavior.

## Usage and persistence

`usage.seconds` is cumulative: replace older snapshots instead of summing them.
`context_window.usage_ratio` is optional. The frontend normally has a 128k context;
the provider may roll the internal voice engine above 90% usage while keeping the
**same public session** and up to 8,192 tokens of history. This is not an
application task restart.

GPT-Live 1.2 costs $0.05 per active minute plus $0.02 per minute of shared
video. WebRTC standby costs $0.02 per minute. Active time includes silence
and backend waits while inference runs. Use `usage.active_seconds` and
`usage.paused_seconds` when supplied. Track video sharing separately.
Preparing or refreshing a ticket incurs no voice duration charge. Default
WebRTC startup bills 15 seconds credited against the session's duration.
For `session.warm` this charge applies at `session.started`. Backend models
and tools are billed separately. [Model pricing](https://developers.openai.com/api/docs/models/gpt-live-1.2)
and [WebRTC initialization charges](https://developers.openai.com/api/docs/guides/voice-latency-cost?api=live#webrtc-initialization-charges).

Storage defaults to false, requires project enablement and a non-ZDR project,
and retains recordings for 30 days. A fork from a finished stored session creates
a **new** session ID; it does not resume application jobs or authorize reexecuting
tools. Downloaded content is stereo WAV: input on the left, output on the right.

## Source contract

The December 18, 2026 release added GPT-Live 1.2 video. The
[OpenAPI schema](https://github.com/openai/openai-openapi/blob/master/openapi.json)
checked on December 19 has SHA-256
`86444d413be5a18dbd7e04c81cd476457c7230189f03fcc546a53328864bc8d7`.
For ticket creation and refresh, pre-negotiated channels and server warmup,
follow the WebRTC and server control guides. The schema covers the connected
webhook and delegation video events but omits the ticket endpoints.

- [Changelog](https://developers.openai.com/api/docs/changelog)
- [GPT-Live 1.2 model](https://developers.openai.com/api/docs/models/gpt-live-1.2)
- [Instant Connect](https://developers.openai.com/api/docs/guides/voice-webrtc?api=live#use-instant-connect)
- [Video](https://developers.openai.com/api/docs/guides/voice-webrtc?api=live#share-video)
- [Pre-negotiated channels](https://developers.openai.com/api/docs/guides/realtime-webrtc-warp#connect-to-gpt-live)
- [GPT-Live-1.1 model](https://developers.openai.com/api/docs/models/gpt-live-1.1)
- [GPT-Live-1 model](https://developers.openai.com/api/docs/models/gpt-live-1)
- [Primary WebSocket schema](https://developers.openai.com/api/reference/resources/live/primary-websocket)
- [Sideband WebSocket schema](https://developers.openai.com/api/reference/resources/live/sideband-websocket)
- [Session lifecycle](https://developers.openai.com/api/docs/guides/live-conversations)
- [Delegation and tools](https://developers.openai.com/api/docs/guides/live-delegation)
- [Migration](https://developers.openai.com/api/docs/guides/live-migration)
- [Prompting](https://developers.openai.com/api/docs/guides/live-prompting)
- [Primary audio transport](https://developers.openai.com/api/docs/guides/voice-websockets?api=live)
- [WebRTC](https://developers.openai.com/api/docs/guides/voice-webrtc?api=live)
- [Server controls](https://developers.openai.com/api/docs/guides/voice-server-controls?api=live)
- [SIP](https://developers.openai.com/api/docs/guides/voice-sip?api=live)
- [Latency and cost](https://developers.openai.com/api/docs/guides/voice-latency-cost?api=live)
- [Official documentation MCP / endpoint OpenAPI](https://developers.openai.com/mcp)
- [September 2026 OpenAPI baseline](https://raw.githubusercontent.com/openai/openai-openapi/38170fdddbb6a1813eae6c6587ee17cf2987185b/openapi.json)

The September 11, 2026 qualification used the original public Live model and
`OpenAPI` revision `38170fdddbb6a1813eae6c6587ee17cf2987185b`, SHA-256
`3d6223349eadfd937624b9e6b8abf596ec2f680a1a367889cf6a6f924e568127`.
It resolves components omitted by per-endpoint MCP results. Several rendered
HTTP reference links were unavailable; relative MCP endpoint paths and the full
spec provide the authoritative HTTP shapes. The dedicated sideband union omits
some reflected-audio/DTMF events that its guide and broader schemas document;
the implementation accepts the documented broader event surface.

## Reproducible checks

Deterministic suites are `live_models`, `live_codec`, `live_calls`, `live_fork`,
`live_http`, `live_video`, `live_responses`, `live_ws`, `live_ws_options`, and
`live_ws_adversarial`, plus `live_ws_http_errors`. They cover wire forms, null/absent distinctions, unknown
fields, bounds, HTTP failures, complete function items, ordering, backpressure,
cancellation, malformed-event draining, final usage and credential redaction.
`live_ws_upgrade` covers authenticated TRACE redaction and RFC upgrade checks;
`live_probe_evidence` checks the probes' own false-success boundaries.

| Public contract | Implementation | Deterministic coverage / native probe |
| --- | --- | --- |
| Primary, configuration, context, continuous audio, usage/close | `models`, `events`, `codec`, `ws` | `live_models`, `live_codec`, `live_ws*`; `live_smoke`, `live_formats_smoke` |
| Client delegation | `events`, `ws` | `live_ws`; `live_client_delegation_smoke` |
| Managed Responses, all shared input alternatives/tools, scoped calls | `responses`, `events` | `live_responses`; `live_responses_smoke` |
| WebRTC, sideband and frontend permissions | `rest`, `models`, `ws` | `live_http`, `live_ws_options`; real-peer `live_webrtc_smoke` |
| Instant Connect, startup and H.264 video | `rest`, `sip`, `ws`, `video` | `live_http`, `live_calls`, `live_ws`, `live_video`, `test_live_video_smoke.py`, `live_video_smoke` |
| Barge-in with concurrent input and output | `ws` | `live_ws`, `live_barge_in_smoke` |
| Stored content and both fork transports | `rest`, `fork`, `ws` | `live_http`, `live_fork`; `live_storage_smoke`, real-peer `--fork` |
| SIP controls and incoming webhook bodies | `sip`, `rest`, `codec` | `live_calls`, `live_http`, `live_codec`; carrier live qualification unavailable |

```bash
cargo test --all-features --all-targets
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
RUSTDOCFLAGS=-Dwarnings cargo doc --no-deps --all-features
cargo package --all-features
python3 -B -m unittest discover -s scripts -p 'test_live*.py'
```

For the optional offline H.264 loopback test and WebRTC probes install
`aiortc` and `av` in a Python virtual environment. The other tests use only the
standard library. Live probes require a server-side `OPENAI_API_KEY` and can
incur charges. Use synthetic input only. If your network uses a locally trusted
CA, add `--features reqwest/rustls-tls-native-roots` to the Cargo build or run
command.

```bash
cargo run --example live_smoke
cargo run --example live_formats_smoke
cargo run --example live_client_delegation_smoke -- synthetic-pcm16le-24k.raw
cargo run --example live_responses_smoke
cargo run --example live_responses_smoke -- --include-input-audio
cargo run --example live_storage_smoke
cargo build --example live_webrtc_smoke
python scripts/live_webrtc_smoke.py --binary target/debug/examples/live_webrtc_smoke
python scripts/live_webrtc_smoke.py --binary target/debug/examples/live_webrtc_smoke --restrict-browser
python scripts/live_webrtc_smoke.py --binary target/debug/examples/live_webrtc_smoke --fork
```

Use `ffmpeg` with the Flite filter for the barge-in probe. It starts
counting, waits for voiced output and an early number, then sends synthetic
speech during playback. It checks for concurrent voiced audio at the client,
both parts of the caller's request, a changed spoken answer, and final usage.

```bash
ffmpeg -v error -f lavfi \
  -i "flite=text='Stop. Please stop counting. Instead say only pineapple.':voice=slt" \
  -af "silenceremove=start_periods=1:start_threshold=-38dB:start_silence=0.01" \
  -ar 24000 -ac 1 -f s16le stop.raw
cargo run --example live_barge_in_smoke -- stop.raw
```

The first two video probes negotiate H.264 and refresh real tickets without
activation. Add `--dcid 4` to exercise pre-negotiated channels. The last one
requires outbound WebRTC connectivity and starts a
billable session. It shares two randomly chosen solid colors, checks the
spoken captions and sustained output, keeps the audio track sending while
video is off and requires a matching final usage event.

```bash
cargo build --example live_video_smoke
python3 -B scripts/live_video_smoke.py --binary target/debug/examples/live_video_smoke --signaling-only
python3 -B scripts/live_video_smoke.py --binary target/debug/examples/live_video_smoke --signaling-only --server-start
python3 -B scripts/live_video_smoke.py --binary target/debug/examples/live_video_smoke
```

The managed example's standard workflow uses typed text parts, serial tools,
20 ms audio, and an acknowledged sparse update before work. It collects all
function items until the matching response completes before submitting results.
`--update-during-handoff` preserves the separate intermittent-failure diagnostic
(forced initial tool, parallel tools, a tool-choice update between result and
continuation); `--100ms-audio` preserves its alternate pacing. Neither option is
a retry or a hidden workaround. Reports distinguish continuation sent, response
created, and terminal status, including partial admission after an error.

The peer harness requires `aiortc` and `av`; Rust performs signaling and sideband
control, while the Python peer verifies real media, meaningful voiced energy,
captions and finalization. Packet receipt/comfort noise alone is not a speech
pass. All formats, including 16 kHz PCM and both G.711 encodings, must decode sustained
speech and the expected caption. Local qualification uses 20 ms windows with
RMS at least 300 and at least 10% of samples above amplitude 500, requiring 200 ms
total voiced windows and a contiguous 100 ms run. Stereo/planar media is downmixed
and padding is trimmed before counting frames at the actual sample rate.
Silence, sparse impulses, full-scale negative samples and channel/padding
duration equivalence have deterministic fixtures; these thresholds are probe
criteria, not provider guarantees or a perceptual audio-quality score.

Every probe latches unexpected provider/decode errors through final drain, still
attempts final-usage collection, and exits unsuccessfully even if a valid closed
event follows. Only the restricted-peer probe allows its exact expected
permission-denial type/code/correlation. ACK evidence requires the exact event
type and client ID; unrelated or duplicate IDs cannot satisfy a count.
Recording probes verify stereo PCM data in memory and a distinct WS fork with a
real paced-input/context/decoded-voice/caption exchange. The peer harness
separately exercises HTTP/RTC fork with source-versus-new and created-versus-
attached identity assertions.

### GPT-Live 1.2 checks

On December 19, 2026 the following probes used the public Live API and
synthetic inputs.

| Path | Observed result |
| --- | --- |
| Primary WebSocket | Three correlated context acknowledgments, voiced audio, expected caption and confirmed close. |
| Alternate audio formats | 16 kHz PCM and 8 kHz G.711 µ-law and A-law each returned the requested format, voiced audio, expected caption and final usage. |
| Barge-in | The caller spoke during counting. Live recognized the interruption and answered “pineapple”. The session closed with seven seconds of usage. |
| Client and managed delegation | Client handoff and managed function continuation completed. A separate managed run confirmed `include_input_audio: true` with synthetic silence. |
| Instant Connect | Real tickets with and without automatic startup negotiated H.264 and audio. Both standard and pre-negotiated channels worked for signaling. Refresh exercised both 200 and 201 outcomes. |
| Direct WebRTC | The SDP accepted H.264 and two-way audio. The authenticated sideband confirmed session identity and final usage on cancellation. |

The test network could not establish ICE with the provider. Remote video perception
and end-to-end Instant Connect activation remain unverified. Separate loopback
peers exchanged and decoded H.264 and audio for both views. Webhook parsing
and server warmup were covered with fixtures and a local sideband.

### GPT-Live-1.1 checks

On November 24, 2026, synthetic sessions exercised the public API with the
new default. Both delegation probes also checked the model in the final snapshot.

| Probe | Observed result | Final usage |
| --- | --- | --- |
| Primary WebSocket | Received three context acknowledgments, decoded speech and the expected caption. | 1 second |
| WebRTC | Negotiated a real media peer, decoded speech and matched the data-channel caption. | 15 seconds |
| WebRTC standby | Both the sideband and data channel observed two pauses and two speech-triggered resumes. The sideband confirmed the requested close. | 14 active and 3 paused seconds |
| `live_client_delegation_smoke` | A synthesized order lookup triggered one client delegation. The model acknowledged both scoped updates, returned the pickup caption, and produced 2.1 seconds of voiced audio. | 11 seconds |
| `live_responses_smoke` | The application completed one function call and requested a continuation. The continuation completed with the expected backend result and spoken caption. | 3 seconds |

The managed probe used its standard workflow. The September observations
below cover the separate update-during-handoff diagnostic.

### Historical qualification

The original native and peer probes exercised GPT-Live-1 in September 2026.
The intermittent managed Responses continuation errors described above were
observed with that model. Carrier-backed SIP acceptance, rejection and transfer
had deterministic HTTP coverage only.

The September Realtime regression observed HTTP 404 for
`POST /v1/realtime/sessions`. Its GA client-secret operation and Realtime
WebSocket handshake checks succeeded. For the model shutdown dates and
replacement APIs, see the [crate migration guide](https://github.com/lukacf/oai-rt-rs#migrating-older-realtime-voice-models).

Mixed Live/Realtime guides describe both products; only the Live sections apply.
The private experimental adapter's older names/turn events are not public Live
compatibility aliases.
