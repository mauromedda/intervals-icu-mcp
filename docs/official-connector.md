# Use the official Intervals.icu connector

For Intervals.icu's own tools, connect your MCP client **directly** to the
[hosted connector](https://www.intervals.icu/connector/#connect). No binary, proxy or API key is
needed for this route. Alternatively, local clients can use the binary's
[personal stdio adapter](../README.md#official-connector-over-stdio) with a
[separate desktop sign-in](connector-login.md). Choose one route for `intervals_official`.
Either can run alongside the [local REST backend](clients.md) as `intervals`.

The setup below is for **direct OAuth**, not the binary's `login` command.

- **Name:** `intervals_official` · **Transport:** Streamable HTTP · **Authentication:** OAuth
- **URL:** `https://mcp.intervals.icu/mcp`
- **Requirements:** Intervals.icu **Supporter**, a client with remote MCP and browser sign-in,
  and permission to add a server. Sign in to Intervals.icu through the client. Review the account,
  data and changes requested before approving. Don't copy tokens, add headers, supply client
  secrets or reuse the local server's credentials or scopes.

## Connect one client

Run the `add` command **or** merge the linked example into the existing file, not both. Complete
OAuth when prompted; use the login command if you're not signed in. We checked public instructions
and tested the files offline, not live sign-in or an account's actual tools. Pi and Open WebUI
support remote OAuth but aren't named in Intervals.icu's setup guide; compatibility is unverified.

### Codex CLI and Desktop

```sh
codex mcp add intervals_official --url https://mcp.intervals.icu/mcp
codex mcp login intervals_official
```

[Codex CLI and the desktop app](https://developers.openai.com/codex/mcp/) share
`~/.codex/config.toml` on the same host ([TOML](../examples/clients/official-codex.toml)).
Alternatively, in the ChatGPT desktop app for Codex use **Settings → MCP servers → Add server**,
enter the details above, **Save → Restart → Authenticate**. Check `/mcp` in a new local thread.
This doesn't install a ChatGPT web plugin.

### Pi

```sh
pi mcp add intervals_official --url https://mcp.intervals.icu/mcp
pi mcp login intervals_official
```

[Pi 1.10.0 native MCP](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/docs/mcp.md)
uses `~/.pi/agent/mcp.json` ([JSON](../examples/clients/official-pi.json)). In a running session use
`/reload`, then `/mcp` to inspect tools or sign in. Default `codemode` tools needn't be listed
individually in the model prompt. Extensions that replace `/mcp` can override native support.

### Claude Code

```sh
claude mcp add --transport http --scope user intervals_official https://mcp.intervals.icu/mcp
claude mcp login intervals_official
```

[Claude Code](https://code.claude.com/docs/en/mcp) also supports sign-in via `/mcp`. Check there
first if you already connected through Claude.ai. For a trusted project **instead of** user scope,
merge [this JSON](../examples/clients/official-claude-code.json) into the project root's `.mcp.json`
and approve the server in Claude Code.

### Claude Desktop and Claude.ai

Use the [account's remote connectors](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp),
not `claude_desktop_config.json`. Open [Connectors](https://claude.ai/customize/connectors) →
**+ Add → Add custom connector**. Enter the URL, continue, check the name and OAuth method, use
supported automatic registration, then **Add → Connect**. Enable via **+ → Connectors** in chat.
Free has one custom connector; on Team or Enterprise an owner or authorized role must add it
for the organization first. Each user signs in separately.

### ChatGPT web

In the [Plugins sidebar](https://chatgpt.com/plugins), choose **+ → Add custom MCP server**.
Enter the name, URL and OAuth, review the warning, **Create as a plugin**, review the tools and
install privately. Sign in when prompted. Select the plugin with `@` in a new chat.
[OpenAI's setup](https://developers.openai.com/plugins/deploy/connect-chatgpt) depends on account
and workspace policy. [Intervals.icu](https://www.intervals.icu/connector/#connect) reports Go,
Plus, Pro and Business; [OpenAI's full workspace support](https://help.openai.com/en/articles/12584461-connecting-custom-mcp-servers-in-chatgpt)
covers Business admins/owners and Enterprise/Edu admins/owners or delegated creators. Don't assume
access on every plan. If **Add** is absent, check permissions or use another client.

### Open WebUI (conditional)

Use a trusted instance with a configured external WebUI URL, persistent OAuth storage and backend
access to the endpoint. As admin open **Settings → Integrations → Tools → Connectors → + → MCP**.
Set the URL and connection ID `intervals_official`; restrict access. Choose per-user
[OAuth 2.1](https://docs.openwebui.com/features/tools/mcp/) with dynamic registration (DCR), or
CIMD only if advertised and your instance is publicly reachable over HTTPS. Plain **OAuth** would
forward the WebUI sign-in token instead. **Check OAuth Discovery → Register Client → Save**.
Enable **+ → Tools → intervals_official** in chat and complete sign-in in the same browser.
If registration is unsupported or asks for static credentials, stop and use another client.

## Personal stdio adapter limits

`--backend official` uses a separate Connector grant and only the hosted endpoint above. It
never serves HTTP, falls back to REST or approves changes. The provider's `tools/list` determines
which tools you can use. Loopback tests cover all 67 documented names with synthetic schemas;
we haven't verified live provider behavior or account permissions.

- **MCP 2025-11-25:** Send `initialize`, answer any `ping` while waiting, then send
  `notifications/initialized` after the reply. Use this handshake for legacy `task` parameters.
  Each legacy POST response, including all its SSE events, is limited to 16 MiB.
- **Stateless MCP 2026-07-28:** Include protocol version and client capabilities in each request's
  `_meta`. If the first request isn't `server/discover`, the adapter runs that read-only probe
  first and waits up to 15 seconds. It won't send the request if negotiation fails.
- **Session limits:** The adapter accepts stdio lines up to 16 MiB and up to 128 pending POSTs.
  It allows 15 seconds to connect and two seconds for session cleanup on exit. POSTs are never
  automatically retried. If a session expires, restart the adapter; **verify any pending change
  before trying again**.

## Verify access before using it

- Inspect the server's actual tool list. If available, try: *Use only `intervals_official` to call
  `get_status` and tell me whether to reconnect. Make no changes.* This contacts Intervals.icu.
  Check which server the client chose: `list_activities` and `get_activity` exist on both.
- Missing tools? Check subscription, role, consent and client filters. See the
  [release log](https://www.intervals.icu/connector/changelog/): refresh tools in ChatGPT
  (**Plugins → … → Settings → Manage app → Refresh tools**), start a new Claude conversation or
  **Refresh tools list**, or reconnect elsewhere. New permissions require fresh consent too.
  Never retry a denied action through the other server.
- **Require human approval** for changes, deletes, disconnects and sending feedback. The local
  `confirm` field doesn't apply here. Some official operations have a connector preview, others
  can act immediately. For example, despite the [overview](https://www.intervals.icu/connector/#trust)
  grouping library saves with confirmations, the [tool reference][library] assigns a workout save
  to the assistant and the [December 4 release](https://www.intervals.icu/connector/changelog/#4-december-2026)
  describes a single step. Review the exact athlete, action and data before proceeding.
- **Coach access** requires a coaching relationship and Supporter status for both parties. Each
  athlete must opt in under **Settings → Apps → Who can access your data using apps** by selecting
  **Your coaches** or **Your followers & coaches**. Private wellness and route visibility still
  apply. The athlete's [coaching rules](https://www.intervals.icu/connector/coaching-rules/) are
  read-only to coaches.
- [Data visibility](https://www.intervals.icu/connector/#data): results go to the connected AI
  provider. Routes are on request, town/region/country are separate opt-ins, and Strava imports
  may count in totals without exposing recordings or details. Missing data isn't zero. Revoke
  access in Intervals.icu **Settings → connected apps**; that doesn't erase previous disclosures.

## Official tool inventory and local alternatives

[Tool reference](https://www.intervals.icu/connector/tools/) dated **2026-12-16**, checked
2026-12-21: **43 athlete** (19 read-only) + **23 additional coach** + **1 separately documented
feedback tool** = **67 distinct names**. The [fixture](../tests/fixtures/official-tools.json)
uses `optional` for that extra entry outside the counted tables. It's a documentation snapshot,
not a live `tools/list` result, schema or permission list. Never hardcode access from these names;
use the server's current discovery, schemas, consent and authorization decisions.

In the last column, `snake_case` names are local Rust tools. `camelCase` names are
[REST operation IDs](coverage.md#operations), not MCP aliases. Inspect them with `describe_operation`;
use `read_operation` or guarded `write_operation` only where allowed. Blocked IDs can't be run.
These are related capabilities, **not** identical inputs, results or safeguards. The local REST
backend doesn't reproduce Intervals.icu's algorithms, coach permissions or approval flows.

| Reference | Official names | Local Rust REST catalog: closest option or gap |
| --- | --- | --- |
| [Reviews][today] | `get_readiness`, `get_week_review`, `get_month_review`, `get_year_review` | `training_summary` aggregates up to 31 days; no readiness or comparative review workflow. |
| [Metrics][today] | `get_fitness`, `get_totals`, `get_wellness` | `list_wellness` includes available fitness fields; `getAthleteTotals` for grouped totals. No matching projection tool. |
| [Sessions][sessions] | `list_activities`, `get_activity`, `get_activity_streams` | `list_activities`, `get_activity`; separate `getActivityStreams` and `getActivityMap` reads. |
| [Analysis][sessions] | `get_best_efforts`, `get_sft_analysis` | `findBestEfforts` per activity, `listAthletePowerCurves` across activities; `getSFTAnalysis` for the provider's fatigue test analysis. |
| [Session edits][sessions] | `update_activity`, `add_activity_comment`, `log_activity` | `updateActivity`, `createManualActivity`, `markEventAsDone`. Posting a message isn't the same as appending to Notes. |
| [Gear and deletion][sessions] | `assign_gear_to_activities`, `delete_activity`, `delete_duplicate_activities` | `updateActivity` or `deleteActivity` per ID; no batch preview or duplicate detection. |
| [Planning][calendar] | `get_plan`, `preview_workout` | `list_events` and `getForecast` separately; no matching preview. |
| [Calendar edits][calendar] | `schedule_workout`, `update_planned_workout`, `schedule_calendar_event`, `update_calendar_event` | `createEvent` and `updateEvent`; no connector-specific race confirmation. |
| [Plans and deletion][calendar] | `apply_calendar_changes`, `apply_training_plan`, `delete_planned_event` | `createMultipleEvents`, `applyPlan`, `deleteEvent` by ID; no combined change review. |
| [Wellness][feel] | `log_wellness` | `updateWellness` by date; don't assume device data is protected from overwrite. |
| [Profile][settings] | `get_orientation`, `get_custom_items` | Minimal `get_athlete`, plus `listSettings`, `listGear`, `listCustomItems`. |
| [Preferences][settings] | `update_sport_settings`, `update_activity_type_settings`, `update_weekly_availability` | `updateSettings` for sport settings; no dedicated activity-type weighting or weekly availability editor. `updateAthlete` is blocked. |
| [Library][library] | `get_workout_library`, `save_workout_to_library`, `update_library_workout`, `delete_library_item` | `listFolders`, `listWorkouts`, `createWorkout`, `updateWorkout`, `deleteWorkout` for workouts only. |
| [Plans and folders][library] | `create_training_plan`, `rename_library_folder` | `createFolder` and `updateFolder` are blocked. |
| [Coaching file][library] | `get_coaching_file`, `save_to_coaching_file` | No dedicated rules or note management workflow. |
| [Connection][connection] | `get_status`, `disconnect` | No official connection management; `disconnectApp` is blocked. |
| [Extra][connection] | `send_feedback` | No equivalent. Sends information to Intervals.icu. |
| [Coach roster][coaches] | `coach_list_athletes`, `coach_roster_overview` | No coach workflow; `listAthletes` is blocked. |
| [Coach profile][coaches] | `coach_get_orientation`, `coach_get_fitness`, `coach_get_wellness`, `coach_get_readiness`, `coach_get_coaching_file` | No selectable coached athlete; local athlete paths are fixed to self (`0`). |
| [Coach reviews][coaches] | `coach_get_week_review`, `coach_get_month_review`, `coach_get_year_review`, `coach_get_totals` | No coached-athlete reviews or totals. |
| [Coach sessions][coaches] | `coach_list_activities`, `coach_get_activity`, `coach_get_activity_streams`, `coach_get_sft_analysis`, `coach_get_best_efforts` | No delegated activity or analysis tools. |
| [Coach planning][coaches] | `coach_get_plan`, `coach_apply_calendar_changes`, `coach_apply_training_plan` | No delegated planning or calendar changes. |
| [Coach edits][coaches] | `coach_update_sport_settings`, `coach_update_weekly_availability`, `coach_add_activity_comment`, `coach_update_athlete_notes` | No coach settings, comments or notes workflow. |

[today]: https://www.intervals.icu/connector/tools/#today-and-your-week
[sessions]: https://www.intervals.icu/connector/tools/#your-sessions
[calendar]: https://www.intervals.icu/connector/tools/#your-calendar
[feel]: https://www.intervals.icu/connector/tools/#how-you-feel
[settings]: https://www.intervals.icu/connector/tools/#your-settings
[library]: https://www.intervals.icu/connector/tools/#your-library-and-coaching-file
[connection]: https://www.intervals.icu/connector/tools/#your-connection
[coaches]: https://www.intervals.icu/connector/tools/#for-coaches
