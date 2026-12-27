# Conversation History

The assistant remembers earlier turns in two ways: the console keeps its history in memory, and the web
backend and the Telegram bot store conversations in Postgres, where long ones are compacted into a summary.
Each stored conversation records its owner (a `users` row) and its source; a bot user lists and resumes only their
own conversations, and the web and console see the web's and older ones.

## In-memory history (console)

The console keeps up to 50 turns (your message plus the reply) while it runs, and sends the last
`KNIK_HISTORY_CONTEXT_SIZE` turns (5 by default) with each message. `/history` shows them, `/clear` and `/new` empty
them, and `/debug on` prints how many history messages each request sends. Nothing is stored, and `/resume` does not
continue a stored conversation in the console.

## Stored conversations (web backend and bot)

`AiClient::chat()` and `stream()` (`crates/knik-ai/src/conversation.rs`) keep the conversation in Postgres. For each
message they:

1. Create the conversation, or reuse the given one.
2. Load the history: the last `KNIK_HISTORY_CONTEXT_SIZE` turn pairs, or, once the conversation has been
   compacted, every message from the summary on. A stored reply that called tools is replayed as the tool calls,
   their results and the final text.
3. Save the user message.
4. Call the model.
5. Save the reply with its token usage and tool calls in the message metadata, and add the turn's
   `total_tokens` to the conversation's running total.
6. Compact the conversation if this turn crossed the threshold (below).
7. After the conversation's first reply, generate a title in the background.

When Postgres is unreachable each step is skipped with a warning and the chat still answers, without history.

If the model call fails, `chat()` returns the error with the user message saved and no reply; a conversation it created
for that turn is deleted again, since the caller never got its id. `stream()` saves the error text as the reply instead.
Both finish and save the reply even when the caller goes away. A request with `save: None` answers without touching the
database.

### Compaction

After a reply, if the turn's input tokens reach `KNIK_COMPACTION_THRESHOLD` (0.95) of the model's context
window, the reply waits while the conversation is compacted (`crates/knik-ai/src/compaction.rs`):

- The whole conversation is summarised by the model into a structured summary (goal, constraints, progress,
  decisions, tool activity, next steps). If the messages do not fit, the oldest are left out, keeping
  `KNIK_COMPACTION_PROMPT_BUFFER` tokens free for the summary.
- The summary is appended as a message, and the conversation's `summary_message_id` points at it. Later
  requests load history from that message on, sending the summary as a user message. Older messages stay in
  the database.
- A failed compaction increments the conversation's `compacted_count`; at `KNIK_COMPACTION_CIRCUIT_BREAKER`
  (3) consecutive failures it is no longer tried.
- The web backend's stream sends a `compaction` event when a turn compacted the conversation (see
  [Streaming](../development/streaming.md)).

`KNIK_COMPACTION_ENABLED=false` turns it off. See
[Environment Variables](environment-variables.md#context-compaction).

The web API for stored conversations is listed in the [API Reference](api.md#conversations-apiconversations).
