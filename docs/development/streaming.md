# Streaming

How a reply streams from the model to the web backend's SSE endpoint, the Telegram bot and the console.

## Stream events

A streamed chat yields `StreamEvent`s, defined in `crates/knik-ai/src/events.rs`.

| Event               | Fields                                                               | Meaning                                                                                                    |
| ------------------- | -------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `ConversationReady` | `conversation_id`                                                    | The conversation the reply belongs to (created if needed). First; never sent without a database            |
| `TextDelta`         | the text                                                             | The next piece of the reply                                                                                |
| `ToolCallStarted`   | `tool_name`, `tool_call_id`, `tool_args`                             | The model called a tool                                                                                    |
| `ToolCallFinished`  | `tool_name`, `tool_call_id`, `result_preview` (first 200 characters) | The tool returned                                                                                          |
| `Error`             | the message (`"Chat streaming error: ..."`)                          | The provider failed mid-stream. Its message is reply text: apps show it and it is saved like a `TextDelta` |
| `Done`              | `conversation_id`, `usage` (or `None`), `full_response`              | Last, after the reply is saved                                                                             |

`AiClient::stream(request)` returns them. With `save` set in the request it also keeps the conversation around the reply:
it loads the history, saves the user message, passes on the provider's events, saves the reply and ends with `Done`. The
chat runs on a task of its own, so a consumer that goes away does not lose the reply. `AiClient::chat(request)` returns
the whole reply at once.

```rust
let mut events = client.stream(request);
while let Some(event) = events.next().await {
    match event? {
        StreamEvent::TextDelta(text) | StreamEvent::Error(text) => show(&text),
        StreamEvent::ToolCallStarted { tool_name, .. } => show_tool(&tool_name),
        StreamEvent::Done { usage, .. } => record(usage),
        _ => {}
    }
}
```

## Web backend: Server-Sent Events

**Endpoint:** `POST /api/chat/stream/` (`crates/knik-backend/src/routes/chat_stream.rs`), body
`{"message": "...", "conversation_id": "optional"}`, response `text/event-stream` with `Cache-Control: no-cache` and
`X-Accel-Buffering: no`. Each event is `event: <name>` and `data: <JSON>`.

| SSE event         | `data`                                                                  | Sent                                                           |
| ----------------- | ----------------------------------------------------------------------- | -------------------------------------------------------------- |
| `conversation_id` | `{"conversation_id": "<uuid>"}`                                         | First, for `ConversationReady`                                 |
| `text`            | `{"text": "<chunk>"}`                                                   | For each `TextDelta`, and for an `Error` (its message as text) |
| `tool_start`      | `{"tool_name": "...", "tool_args": {...}}`                              | For each `ToolCallStarted`                                     |
| `tool_end`        | `{"tool_name": "...", "tool_result_preview": "..."}`                    | For each `ToolCallFinished`                                    |
| `audio`           | `{"audio": "<base64 WAV>", "sample_rate": 24000}`                       | As soon as a sentence's speech is ready                        |
| `usage`           | `{"usage": {"input_tokens": N, "output_tokens": N, "total_tokens": N}}` | After the reply, when the provider reported usage              |
| `compaction`      | `{"summary_message_id": "<id>"}`                                        | After the reply, when this turn compacted the conversation     |
| `done`            | `{"audio_count": N}`                                                    | Last, once all audio is sent                                   |
| `error`           | `{"error": "<message>"}`                                                | Instead of the rest, when the chat itself breaks               |

A tool that needs consent is refused in web chats unless `KNIK_WEB_TOOL_CONSENT=allow`; the model then gets
`Permission denied for <tool>` as the tool's result (see [Tools](../guides/mcp.md#consent)).

### Speech

The text does not wait for speech. As text arrives, each complete sentence (one that ends in `.`, `!` or `?` followed by
whitespace, or in a newline) is queued for a background speech task if it has something to say. The queue holds 10
sentences. If it stays full for 30 seconds, the rest of that reply is not spoken. A sentence that fails is logged and
skipped. After the reply, the route waits up to 30 seconds at a time for the remaining audio and sends it before `usage`,
`compaction` and `done`. The voice model is loaded, and on a new machine downloaded, by the first reply that is spoken.

### Example

```bash
curl -N -X POST http://localhost:8010/api/chat/stream/ \
  -H "Content-Type: application/json" \
  -d '{"message": "Tell me a short joke"}'
```

With the mock provider (`KNIK_AI_PROVIDER=mock`):

```
event: conversation_id
data: {"conversation_id": "1e66fb1f-2ca0-4949-b331-c408dbaf23ce"}

event: text
data: {"text": "Mock "}

event: text
data: {"text": "AI "}

...

event: text
data: {"text": "responses. "}

event: audio
data: {"audio": "UklGRiQAAABXQVZF...", "sample_rate": 24000}

event: audio
data: {"audio": "UklGRiQAAABXQVZF...", "sample_rate": 24000}

event: usage
data: {"usage": {"input_tokens": 10, "output_tokens": 9, "total_tokens": 19}}

event: done
data: {"audio_count": 2}
```

### Without streaming

`POST /api/chat/` takes the same body and answers once, with the whole reply spoken as one
WAV:

```json
{
  "text": "...",
  "audio": "<base64 WAV>",
  "sample_rate": 24000,
  "conversation_id": "<uuid>",
  "usage": { "input_tokens": 10, "output_tokens": 15, "total_tokens": 25 }
}
```

`usage` is left out when the provider reports none, and `audio` is `null` when speech fails.

### Frontend

The React frontend (`apps/web`) currently runs on an in-memory demo session and does not call these
endpoints.

## Telegram bot

The bot (`crates/knik-bot/src/delivery.rs`) writes the reply to the chat as it streams:

- Text goes to the chat one segment at a time: the text between two tool calls is one segment, streamed on its own.
  A segment starts at its first visible text, so whitespace alone (which models often
  send before a tool call) sends nothing.
- A tool call closes the current segment and sends a notice, `🔧 Calling <tool>(<args>)...`, then
  `✓ <tool> completed` (or `✓ <tool> completed (no output)`) when it returns.
- A segment shows as a live draft (`sendMessageDraft`, private chats only,
  updated at most every 0.5 seconds) while it streams, then sends it as permanent messages, split at Telegram's
  4096-character limit.

A tool notice that fails to send is only logged: its tools have already run, and the bot's error reply would have the user
run them again.

## Console

The console streams with its in-memory history and prints the text as it arrives. With voice output on
(`KNIK_VOICE_OUTPUT`) it hands the text to `Speaker` (`crates/knik-services/src/tts/speaker.rs`), which makes the audio on
one thread and plays it on another.

## Related documentation

- [Tools](../guides/mcp.md) - tool calls and consent
- [Environment Variables](../reference/environment-variables.md)
- [API Reference](../reference/api.md)
