# API Reference

The HTTP API of the web backend. For the Rust crates, run `cargo doc --no-deps --open`.

## Web API Endpoints (34 under `/api`)

`GET /` and `GET /health` answer without an API key. With `KNIK_WEB_REQUIRE_API_KEY=true` every `/api` route
needs `X-API-Key` (see [API keys](environment-variables.md#api-keys)). A path works with and without a trailing slash.
A database failure answers `503`, a body over 2 MB `413`, and an invalid body or parameter `422` with
`{"detail": [{"loc", "msg", "type"}]}`, naming the first problem. A body must be sent as `application/json` (`415`
otherwise).

### Chat (`/api/chat`)

| Method | Path                | Description                                                                       |
| ------ | ------------------- | --------------------------------------------------------------------------------- |
| POST   | `/api/chat/`        | Send a message; returns the reply text, its speech and usage                      |
| POST   | `/api/chat/stream/` | Stream the reply as Server-Sent Events ([Streaming](../development/streaming.md)) |

### Admin (`/api/admin`)

| Method | Path                           | Description                                                                                                                                                                                                                             |
| ------ | ------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| GET    | `/api/admin/settings`          | Every user setting: `{"settings": [{key, type, nullable, env, default, label, description, group, options, secret, minimum, maximum, value, source}]}`; `source` is `db`, `env` or `default`; a secret reads back as `••••••` when set  |
| POST   | `/api/admin/settings`          | Save and apply `{key: value, ...}`; `null` clears a nullable setting; a secret posted back as its mask is left unchanged; 422 names an unknown key, a wrong type or a value out of range; 415 for a body that is not `application/json` |
| DELETE | `/api/admin/settings/{key}`    | Forget the stored value; the env or built-in default applies again                                                                                                                                                                      |
| GET    | `/api/admin/mcp-tools`         | Tool groups with their tool counts and whether they are enabled                                                                                                                                                                         |
| PUT    | `/api/admin/mcp-tools/{group}` | Enable or disable a tool group for web chats: `{"enabled": false}`                                                                                                                                                                      |
| GET    | `/api/admin/api-keys`          | API keys (never the secrets)                                                                                                                                                                                                            |
| POST   | `/api/admin/api-keys`          | Create a key: `{"label": "...", "scopes": []}`; the key is returned once                                                                                                                                                                |
| DELETE | `/api/admin/api-keys/{key_id}` | Delete a key                                                                                                                                                                                                                            |

### Workflows (`/api/workflows`) and schedules (`/api/cron`)

See [Workflow Scheduler](../guides/scheduler.md#web-api).

### Analytics (`/api/analytics`)

| Method | Path                            | Description                          |
| ------ | ------------------------------- | ------------------------------------ |
| GET    | `/api/analytics/dashboard`      | Get dashboard summary                |
| GET    | `/api/analytics/metrics`        | Get system metrics                   |
| GET    | `/api/analytics/top-workflows`  | Get top workflows by execution count |
| GET    | `/api/analytics/executions`     | Get paginated execution records      |
| GET    | `/api/analytics/workflows/list` | Get workflows list for analytics     |
| GET    | `/api/analytics/activity`       | Get activity timeline                |

### Conversations (`/api/conversations`)

| Method | Path                               | Description                                                     |
| ------ | ---------------------------------- | --------------------------------------------------------------- |
| GET    | `/api/conversations/`              | List conversations (supports `limit` and `offset` query params) |
| POST   | `/api/conversations/`              | Create a new empty conversation (optional `title` in body)      |
| GET    | `/api/conversations/{id}`          | Get a conversation with all its messages                        |
| DELETE | `/api/conversations/{id}`          | Delete a conversation                                           |
| PATCH  | `/api/conversations/{id}`          | Update a conversation's title                                   |
| GET    | `/api/conversations/{id}/messages` | Get messages for a conversation (optional `last_n` query param) |

Each conversation records its owner (`user_id`, a `users` row) and `source` (`web`, `telegram` or `console`); both appear in the
conversation objects. The web lists and opens only the conversations it started (`source` web) and older ones saved before
ownership was recorded. A Telegram user's conversation answers 404 on every `/api/conversations/{id}` route, and on
`/api/chat/` and `/api/chat/stream/` when its id is given as `conversation_id`. If a database error stops that check, the chat
still answers but saves nothing and returns no `conversation_id`.

## File System Tools

### `read_file`

Read the complete contents of a file or a specific line range.

**Parameters:**

- `file_path` (string): Path to the file to read.
- `encoding` (string, optional): File encoding (default: 'utf-8').
- `start_line` (integer, optional): Starting line number.
- `end_line` (integer, optional): Ending line number.

### `list_directory`

List all files and directories in a given path.

**Parameters:**

- `directory_path` (string): Path to the directory to list.
- `recursive` (boolean, optional): Whether to list files recursively.
- `pattern` (string, optional): Glob pattern to filter files.

### `search_in_files`

Search for a pattern across multiple files in a directory.

**Parameters:**

- `directory_path` (string): Directory to search in.
- `pattern` (string): Text or regex pattern to search for.
- `file_pattern` (string, optional): Glob pattern for files to search.
- `is_regex` (boolean, optional): Whether the pattern is a regex.
- `case_sensitive` (boolean, optional): Whether the search is case sensitive.
- `max_results` (integer, optional): Maximum number of matches to return.

### `file_info`

Get detailed information about a file or directory.

**Parameters:**

- `path` (string): Path to the file or directory.

### `write_file`

Write content to a file.

**Parameters:**

- `file_path` (string): Path where the file should be written.
- `content` (string): Content to write to the file.
- `encoding` (string, optional): File encoding (default: 'utf-8').

### `append_to_file`

Append content to an existing file.

**Parameters:**

- `file_path` (string): Path to the file to append to.
- `content` (string): Content to append.
- `encoding` (string, optional): File encoding (default: 'utf-8').

### `find_in_file`

Search for a pattern within a specific file.

**Parameters:**

- `file_path` (string): Path to the file to search in.
- `pattern` (string): Text pattern or regex to search for.
- `is_regex` (boolean, optional): Whether the pattern is a regular expression.
- `case_sensitive` (boolean, optional): Whether the search should be case-sensitive.
- `max_results` (integer, optional): Maximum number of matches to return.
- `show_context` (boolean, optional): Whether to show context lines around matches.
- `context_lines` (integer, optional): Number of context lines to show.

### `count_in_file`

Count how many times a pattern appears in a file.

**Parameters:**

- `file_path` (string): Path to the file to analyze.
- `pattern` (string): Text pattern or regex to count.
- `is_regex` (boolean, optional): Whether the pattern is a regular expression.
- `case_sensitive` (boolean, optional): Whether the count should be case-sensitive.
