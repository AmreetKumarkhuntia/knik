# Tools

Tools are functions the AI can call during a chat. They live in `crates/knik-tools` and run inside the Knik process;
it is not a Model Context Protocol server. The "MCP" in some names (the admin endpoints under
`/api/admin/mcp-tools`, the console's `/tools` heading) is historical.

A tool group is one module that implements the `ToolGroup` trait: `definitions()` returns one JSON Schema definition
per tool, `execute()` runs a tool by name, `needs_consent()` says whether the user is asked first, and `cleanup()`
releases what the group holds (the browser group closes its browser). `ToolRegistry` holds the groups of one AI client
and the approvals its user gave.

## Built-in tools (30)

| Group (`name`) | Tools                                                                                                                          | Need consent |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------ | ------------ |
| `file` (8)     | `read_file`, `list_directory`, `search_in_files`, `file_info`, `write_file`, `append_to_file`, `find_in_file`, `count_in_file` | all          |
| `shell` (1)    | `run_shell_command`                                                                                                            | all          |
| `text` (5)     | `word_count`, `find_and_replace`, `extract_emails`, `extract_urls`, `text_case_convert`                                        | none         |
| `utils` (4)    | `calculate`, `get_current_time`, `get_current_date`, `reverse_string`                                                          | none         |
| `cron` (3)     | `list_cron_schedules`, `add_cron_schedule`, `remove_cron_schedule`                                                             | all          |
| `workflow` (4) | `create_workflow`, `remove_workflow`, `list_workflows`, `get_workflow_templates`                                               | all          |
| `browser` (5)  | `browser_navigate`, `browser_get_text`, `browser_get_links`, `browser_click`, `browser_type`                                   | all          |

The browser group also defines `browser_screenshot`, but the AI never gets it. Lists built from the definitions (the console's `/tools`, the tool counts in
`GET /api/admin/mcp-tools`) still include it, as 31 tools and a browser group of 6.

`run_shell_command` refuses commands containing a blocked pattern (`rm -rf`, `mkfs`, `dd if=`, `sudo rm`, and a
few more in `crates/knik-services/src/shell.rs`) and stops a command after at most 30 seconds. The browser tools
drive one Chrome, Edge or Chromium per tool registry (see `KNIK_BROWSER_*` in
[Environment Variables](../reference/environment-variables.md#browser-automation)). The cron and
workflow tools use the same services as the web routes (see
[Workflow Scheduler](scheduler.md)).

## How an app gets tools

Each app builds a registry and hands it to the AI client:

```rust
let tools = knik_tools::create_tool_registry(Some(gate), &disabled);
let client = AiClient::new(ClientSettings::from_config(&config), Some(tools)).await;
```

- A tool named in `disabled` is left out, and so is a group with no tool left, so it holds no resources.
- The client knows the registry only as the `ToolProvider` trait of `knik-ai`, which does not depend on `knik-tools`.
- `cleanup()` on a registry releases what its groups hold and drops its "yes all" approvals; `knik_tools::cleanup_all()`
  does that for every live registry when an app stops.

| App               | Registry                                                    | Who answers a consent request                    |
| ----------------- | ----------------------------------------------------------- | ------------------------------------------------ |
| Console           | one                                                         | the user, at the prompt                          |
| Telegram bot      | one per user, so tool state never crosses users             | the user, in the chat                            |
| Web backend       | one per conversation, without the disabled groups           | `KNIK_WEB_TOOL_CONSENT`                          |
| Workflow AI nodes | a fresh one per node run, when the node's `use_tools` is on | nobody: tools run without asking                 |

### How a call runs

1. The provider sends the tool definitions with each request.
2. When the model answers with tool calls, all calls of that round run at the same time through `ToolRegistry::execute`.
   It checks the arguments against the schema, fills in defaults and asks for consent when the group needs it.
3. The results go back to the model, which answers or calls more tools. A turn ends with an error after 100 rounds.

## Consent

The registry asks its consent gate before it runs a tool of a group that needs consent. The gate answers yes (this
call), yes to all (this tool, until the approvals are revoked) or no. On a no the tool does not run and the model gets
`{"error": "Permission denied for <tool>"}` as its result. A registry without a gate runs every tool unasked.

- **Console:** prints `Allow <tool>(<args>)? [yes (y) / yes all (ya) / no]` and blocks on your answer.
- **Telegram bot:** sends `Allow <tool>(<args>)? Reply yes (y) / yes all (ya) / no` to the chat the user last
  wrote from and takes that user's next message there as the answer. No answer within 30 seconds, or anything
  that is not one of those replies, is a no. `/revoke` drops the user's "yes all" approvals.
- **Web backend:** web chats cannot ask yet, so `KNIK_WEB_TOOL_CONSENT` answers for every request: `deny` (the
  default, and what any other value means) refuses, `allow` runs the tool without asking anyone. The backend
  logs a warning at startup when it is `allow`. Workflows run through `POST /api/workflows/{id}/execute` are not
  covered by this setting.

## Switching tool groups off (web backend)

The admin API switches whole tool groups off for every web chat. The choice is stored in Postgres
and applies from each conversation's next message on (cached clients are dropped). It does not affect the
console, the bot or workflow AI nodes.

```bash
curl http://localhost:8010/api/admin/mcp-tools
# {"tools": [{"name": "file", "category": "System", "count": 8, "enabled": true}, ...]}

curl -X PUT http://localhost:8010/api/admin/mcp-tools/browser \
  -H 'Content-Type: application/json' -d '{"enabled": false}'
# {"status": "success", "tool_name": "browser", "enabled": false}
```

## Adding a tool

See [Patterns](../../contribution-guidelines/patterns.md#adding-a-tool).

## Debugging

- `/tools` in the console lists every built-in tool with its description.
- Logs show `Tool Input: <name>(<args>)` and `Tool Output: <name> -> <result>` for each call
  (`KNIK_SHOW_LOGS=true`, `KNIK_LOG_LEVEL=INFO`). They hold full arguments and results, including text typed into pages.

## See also

- [Workflow Scheduler](scheduler.md) - workflow AI nodes and the cron/workflow tools
- [Environment Variables](../reference/environment-variables.md) - `KNIK_WEB_TOOL_CONSENT`, `KNIK_BROWSER_*`
