# Connect a client

After [install and setup](install.md#first-run), connect one MCP-capable client, verify that a
Fuli tool call actually succeeds, and use the recovery table below if anything fails. A client's
brand or model provider is not an admission requirement. Installation and configuration generation
do not call a model. A model can help configure a client or diagnose an error, but is never
required to run the installer.

Local-first Fuli keeps Graphiti / Neo4j on this machine. Humans retain login, Hook trust, and
manual review. **Settings showing `Connected` (`connected`) only means the current Fuli entry is
present in the client's configuration file — it does not prove that the client loaded the MCP
process, that a Hook delivered context, or that a tool call succeeded.**

## 1. Connect

1. Finish `npm install --global fuli-context` and `fuli setup` (or `fuli setup --skip-agents` if
   you only want local Fuli services without editing any client). Setup can finish even when no
   known client is installed.
2. Prefer automatic setup when Codex, Claude Code, Cursor, or Claude Desktop is detected. For any
   other MCP client, open **Settings → Client connection** in the console and choose **Add client**,
   the last tile of the client grid, or run `fuli connect` and paste the entry yourself.
3. Merge the generated `fuli` entry into the client's MCP settings while keeping its other servers.
   Reload and trust the connection as required by that client. Quit and reopen apps that read MCP
   configuration only at launch, then open a new task so the new MCP process loads.

```bash
fuli connect
fuli connect --format vscode
fuli connect --format server
fuli connect --profile chat --source-application claude
fuli connect --data-dir PATH
```

`fuli connect` prints local MCP JSON only; it neither modifies client settings nor claims that the
client connected successfully. Paths with spaces remain individual JSON arguments (do not paste
them as an unquoted shell command). Regenerate the snippet after moving the installation or
changing the Node location. Use `--data-dir PATH` for a separate Fuli data directory, or
`--runtime-config FILE` for an explicit runtime configuration (not both). `--format vscode` uses
VS Code's `servers` envelope; `--format server` prints only `type`, `command`, and `args`.

Clients that only ask for a command can use `fuli mcp` if `fuli` is on their `PATH`.
`fuli mcp --tools` lists the available tool contract without starting a task.

### Which clients are on this computer

A built-in client counts as being on this computer when
[agent-installer](https://github.com/JevonsCode/agent-installer) finds it — FULI's own `PATH`, or a
configuration file the client has already written — **or** when the client's own command is
installed here (`src/agent-kits/client-presence.js`). The second case exists because the first one
misses a client that has never written its configuration, which on a new computer is most of them:
in rec#145 a new Mac had Cursor and OpenCode installed with no `~/.cursor/mcp.json` and no `mcp`
section in `opencode.json`, so `fuli setup`, `fuli runner join` and 「一键接入」 skipped both and
only Codex was connected. The commands asked for are each client's own documented one —
`cursor-agent` and `cursor`, `claude`, `codex`, `opencode` — and they are asked of the
person's login shell (`src/agent-kits/cli-presence.js`), because FULI may run with a shorter `PATH`
than their terminal. Answers are kept for a few minutes, and only clients agent-installer did not
find are asked about. A status page never waits for that shell: it shows what the last probe found
and starts the next one in the background. A client whose command has not been answered yet is
「检测中」 (`probing`), never 「未发现」, and is not counted among the clients not on this computer; the
page then reads again with `?afterProbe=1`, which answers as soon as the search ends, so the client
shows found or not without waiting for the next 15-second round; `fuli setup` and a connection wait for the answer, because they write. On Windows only a
command Windows itself runs counts: a client found only inside WSL reads its configuration from
the Linux home, so it is never written under `%USERPROFILE%`. Its tile says 「在 WSL 里」 and that FULI
on this Windows cannot reach it, and `fuli setup` names it to be set up inside WSL. DeepSeek
Harness is not looked for by command — Linux has an unrelated `dsh` (distributed shell) — and is
left to agent-installer, which finds it by its own folder; so is Antigravity, for which FULI has no
verified mark. A name alone is not proof: the command must be an executable file (not an alias or
shell function) that answers with its client's own mark — `claude --version` names Claude Code,
`codex --version` starts `codex-cli`, `cursor-agent --help` names the Cursor Agent, `cursor --version`
prints a version, a commit and an architecture, `opencode --help` lists `opencode mcp` (the archived Go
`opencode` has no such command and reads another configuration). A leftover shim that no longer
answers, or another product of the same name, is not counted.

This is FULI's only detection of its own, and it decides nothing else: everything read or written
in a client still goes through agent-installer. Checked with the real agent-installer 0.5.1 in a
temporary home (`test/agent-kits/client-detection.test.js`): asked for a client it did not find, it
writes it in full anyway — `~/.cursor/mcp.json`, `hooks.json` and the Skills; `opencode.jsonc`, the
Skills and the plugin under `~/.config/opencode/` — and then reads it back as connected; a file that
was already there is copied to `backups/agents/<client>/` first and the person's own entries stay;
a file it cannot parse is reported (the connection says partial) and left byte for byte as it was,
though the client's other parts are still written. Its tile then says **配置文件有问题** — which file and
what agent-installer said about it (for example `Invalid JSON.`) — instead of an update that would
only fail again, and offers 「在文件夹中显示」, which selects that file in Finder or Explorer (the
path agent-installer reports for that client, never one a request names). Because it writes for any client it is asked
for, FULI's check that the client is really here is what keeps it from creating a folder for a
client that is not installed. agent-installer does not look for `cursor-agent`, only `cursor`; this
should move upstream once it can find a client by its CLI name.

### Client status in Settings

**Settings → Client connection** is always open. Its summary counts the clients FULI is in (「已接入
4/6 个客户端」), the detected clients and the ones described by hand, in one grid that ends with the
**Add client** tile. Which
clients are on this computer, and whether FULI is in each, is
[agent-installer](https://github.com/JevonsCode/agent-installer)'s `status` for FULI's product manifest
(see [Shared client components](#shared-client-components)); FULI no longer probes clients itself. The
list shows each detected client and whether its Fuli integration configuration is still in place: **Connected** (`connected`, current Fuli entry in
config), **Update needed** (`changed`, Fuli entry present but differs from this version),
**Skills only** (`skills_left`, Fuli MCP entry gone and only skill files remain), **Removed**
(`removed` after an earlier connection), **Not connected** (`not_connected`), **Not found**
(`not_detected`), or **Cannot confirm** (`unknown`) when FULI's MCP entry cannot be read, parsed,
or is a `fuli` entry FULI did not write. Only a missing entry counts as **Removed** (`removed`). The
view re-reads configuration when it shows, on manual refresh, and every 15 seconds while the page is
visible. When agent-installer cannot run (offline before its first download, or a platform without
a release asset), the card says so and lists no client; the doctor reports clients as unchecked
(`client_detection_unavailable`). It describes **configuration files only** — it does not prove that a
client process is running, reachable, or able to invoke tools, and it never reinstalls anything
automatically. Fuli keeps only the latest status and the last five changes per client in
`client-connection-observations.json` in its data directory; if that file is damaged, history
starts over, and if it cannot be saved, the console keeps history until restart with an unsaved
notice.

**Listed is not connected** (rec#90, rec#145). The summary counts the two apart: 「已接入 2/3 个客户端，
另有 1 个这台电脑上没装」, where the second number is the clients that are on this computer and the
last one the built-in clients that are not. A client that is not here keeps no tile — there is
nothing to do on it — but it is never dropped from the count, so the line can never read as "all of
them" while FULI is in none. `fuli setup`'s preview says the same thing as `Not on this computer: …`.

**Cursor's first run in a folder.** `cursor-agent` asks 「trust this folder」 and 「approve MCP」 the
first time it runs in a project folder, and prints nothing at all until they are answered, so a CLI
another process started in the background looks alive and does nothing (rec#145). Checked against
the installed CLI and Cursor's own documentation, which disagree:
[cursor.com/docs/cli/reference/parameters](https://cursor.com/docs/cli/reference/parameters) lists
`--trust`, "Trust the workspace without prompting (headless mode only)", but `cursor-agent`
2026.01.23-916f423 answers `error: unknown option '--trust'` and its `--help` does not list it, so
FULI never passes it. `--approve-mcps` is accepted, and that build's help says it "only works with
--print/headless mode", which the interactive run FULI opens is not. `cursor-agent mcp enable fuli`,
documented as "Add an MCP server to the local approved list", run inside the folder wrote
`~/.cursor/projects/<folder>/mcp-approvals.json` — per folder, not per computer (the documentation
does not say which). No flag therefore answers the folder question for an interactive run, and FULI
passes no flag this CLI would refuse. While Cursor is connected, its CLI is on this computer and no
folder has FULI approved yet, Cursor's tile says what the CLI will ask and offers 「替我在一个目录里批准
FULI」: the person names a project folder, the tile shows `cursor-agent mcp enable fuli` and that
folder, and on 运行 FULI runs exactly that there (it enables FULI's own entry and nothing else;
`POST /api/system/client-connection/first-run`, this computer only). It waits at most 20 seconds and
says how it went: approved, Cursor's CLI not found, failed with the CLI's own last line, or no answer
— most likely the 「trust this folder」 question, which only Cursor's CLI itself can answer. Once FULI
is approved in any folder the tile stops repeating it. The words are only in the console's messages;
the command comes from `src/agents/cursor/first-run.js` through `src/agents/client-first-run.js`.

**Clients that enter a task by themselves.** A client with neither lifecycle hooks nor a plugin
says so on its tile: the model has to enter the task by following FULI's MCP instructions and can
miss it, and its conversations are not recorded. On a runner that is true of every client, because a
runner's hooks load nothing (below).

An outdated tile names the difference: the FULI version (or installation) its entry runs against the
console's. Its one-line **Last change** opens **View details**: every kept change with full times, and
both installation folders (home shown as `~`). When a client entry names a FULI installation other than
the console's that still exists, a notice says the computer has two FULIs and points to the one the
console runs. An entry that goes back, within two hours of an update, to the very installation that
update replaced was written back by the client (rec#106): the tile says so and that the client must be
quit fully, updated, then reopened. On macOS, while Claude Desktop runs, its tile offers **Restart and
update** instead of **Update connection** (and **Connect all** skips it). While it runs, or FULI cannot tell, a
plain connection, **Connect all** and the doctor's repair write nothing (`client_running`): after the person confirms, FULI
asks Claude Desktop to quit (never kills it), writes the entry once it has closed, reopens it and checks
the entry again. If it does not quit, nothing is written. This restart is the person's click on this
computer only (`local_user_only`); the doctor's automatic repair leaves such a client to them.

**Add client** (the large plus that closes the client grid) opens on a prompt to send, as it is, to
the client being added. That client's own Agent finds the file it reads MCP servers from and opens
this console's add link (`/settings?tab=clients&addClient=…&mcpFile=…&format=…`), which only fills
the dialog: the person checks the values and clicks **Add and connect** on this computer, so adding
stays their own step. A client that cannot run a command is filled in by hand behind the dialog's
link. Either way it describes a client agent-installer does
not know, such as a company's own agent client: a name, the MCP configuration file under the home
folder (`~/.acme/mcp.json`, no `..`) and its format; a file a listed client already uses is
refused. Adding one is the person's own step (`local_user_only`), since FULI then writes into that
file. FULI writes it as `<client-id>.json` with only an
`install` section into the shared `agent-clients` extension directory
(`%APPDATA%\agent-clients\extensions` on Windows, `~/.config/agent-clients/extensions` elsewhere), so
agent-installer treats it like a built-in client; the session launcher ignores such a file.
agent-installer checks the file first, and one it cannot read as a client is removed again with its
reason. The client then has a tile of its own, and **Add and connect** connects it at once, as
that tile's **Connect** would: FULI's standard MCP entry (source `other`, chat profile) goes into the
file the person named, creating it when it is not there yet and backing up one that is, and the tile
says how that went (a running client that would write its old entry back, a restart to pick it up).
**Connect** on the tile tries again, and **Update connection** and **Connect all** keep it current
with the other clients. The add link can be opened by any page, so the dialog says only that the link
filled the values, not which client did. `fuli setup` and `fuli clients update` still cover the built-in clients only. Only this
computer can add, connect or remove one, and FULI removes only files of that shape. Connect writes
only a client added here, never another product's extension. Removing one first takes FULI's entry
out of its file (a file agent-installer created for FULI alone goes); when that fails, the client
stays and the reason answers. **Connect by
hand**, further down the page, keeps the configuration to copy into a client FULI should not write.

## 2. First actual tool call and verification

1. Run `fuli status` — the management UI and personal graph should report ready (default
   `http://127.0.0.1:2727`).
2. Confirm that Fuli tools appear in the client's tool list.
3. Inside a project directory, ask the Agent to make an **actual Fuli tool call** (for example,
   load current project collaboration preferences or coordinate a small task) and verify that it
   resolves the right project and asks for missing context instead of inventing it.
4. Optional cross-client handoff: continue the same FLA in another client connected to the same
   accessible data using its continuation instruction, and verify that it recovers the saved result.

Merely saving JSON or seeing **Connected** (`connected`) in Settings is not proof that task entry,
Hook delivery, or completion checkpoints ran.

When a turn receives no valid Hook context, `get_collaboration_preferences` is the task-entry
fallback. Supply the actual native `sessionId` and current `taskPrompt`; it returns a fresh
`taskContextToken` for the final checkpoint and recovers the selected role's latest saved result.
Never guess a native ID or use an MCP process ID. Without the native ID or prompt, preferences
remain available but `task_lifecycle.status=not_started` reports that checkpoint ownership was not
established. An unfinished Provider task is not evidence of Hook delivery.

Claude Code's blocked or unavailable entry output supplies the host's native ID when available and
directs the Agent to this fallback. Transcript ownership guards stay intact: a fallback
task-summary checkpoint does not prove that the native transcript tail was captured or that the
Hook delivered task context. Hook execution, successful Fuli entry, and model receipt require
separate evidence.

## Claude Desktop and other chat apps

`fuli setup` detects Claude Desktop (Windows and macOS) and adds a `fuli` entry to
`claude_desktop_config.json`, keeping its other settings and servers and backing up the file first.
Quit and reopen Claude Desktop afterwards; it only reads the file at launch. It also keeps the file
in memory and writes it back when it saves its settings or quits, so an update made while it runs is
undone; quit it first, or use **Restart and update** on its tile (macOS).

Chat apps load exposed tool schemas into each conversation, so Claude Desktop and newly configured
Claude Code connections get the **chat profile** (`--tool-profile chat`): the task-entry fallback,
project and graph search, the completion checkpoint, tool discovery and `fuli_call`. Everything else
(recording, conversation recovery, the Roundtable, management) is discovered on demand.
`list_agent_interfaces` defaults to a schema-free index; `domain`, `area` or `route` returns one part of it in full.
Request one exact `toolName` to read its complete schema, then run it with
`fuli_call(toolName, input)`: the same validation and permissions as calling it directly. This also
provides management, routing, publishing, and recruitment on demand; discovery grants no permission.
The listed tools and the server instructions never change during a session, so a client's prompt
cache stays valid (rec#76); a client that needs every tool listed under its own name connects with
`fuli connect --profile full`. Generated full configuration keeps the explicit `--tool-profile
full` choice so managed upgrades preserve it. Legacy Claude Code setup entries without an explicit
profile migrate to chat; `alwaysLoad` remains enabled for its initial tools. Claude Desktop
conversations are attributed to `claude`. For another chat-style client, print the same entry with
`fuli connect --profile chat --source-application claude` (or the matching source).

Claude Desktop has no lifecycle hooks, so task entry and the closing attribution line depend on
the Agent following Fuli's instructions, and visible conversations are not captured automatically.

The generated paths go through the active Node location (for example nvm's `C:\nvm4w\nodejs`)
rather than a versioned install folder, so switching Node versions with a version manager does not
break client configuration.

## What a compatible client needs

- MCP **tool discovery and invocation**, using stdio or the remote transport described below. A
  resource-only MCP viewer cannot run Fuli workflows.
- Permission to connect to Fuli and to use the relevant project and Agent.
- An Agent that receives and follows the server's task-entry and completion instructions. If the
  client omits MCP server instructions, add the installed Fuli Skill or equivalent task
  instructions to that client's instruction field.

The generic connection uses the existing `other` client attribution and preserves project, Agent,
and executor permissions. It does not impersonate a supported host. To continue work, select the
same FLA and authorized project against the same accessible Fuli data. Fuli does not copy source
files or native client tool state.

## Optional client integration

| Capability | Generic MCP | Current dedicated adapters |
| --- | --- | --- |
| Tools, authorized preferences and working memory | Available through tool calls | Shared behavior |
| Automatic configuration and bundled instructions | Merge generated configuration | Codex, Claude Code, Cursor, OpenCode 2.x, DeepSeek Harness (plugin bundle and Skills); Claude Desktop, Gemini CLI, Qwen Code, Kiro and Antigravity (MCP configuration only, chat profile) |
| Task entry and completion hooks | Agent follows instructions; no guaranteed hook | Host-specific adapters; Cursor has a limited completion reminder; OpenCode 2.x through a FULI plugin (entry as system text each turn, close after a successful execution); DeepSeek Harness through a FULI bundle (entry as a context message at each turn's first step, close at a completed `turn/end`) |
| Automatic visible conversation capture | No | Supported Codex and Claude Code transcript formats (not OpenCode yet: it keeps no transcript file) |
| Roundtable wake/resume | Messages can wait for the recipient's next task | Codex and Claude Code CLIs |

VS Code/Copilot, Gemini CLI and Cline document compatible local MCP transports. They are
candidates for generic connection, not a claim of completed Fuli end-to-end acceptance. Other MCP
clients and custom Agents can use the same contract. Closed chat interfaces without tools or an
extension interface cannot connect directly.

Capture can be turned off per client (`disabledSources` in the capture policy, or the per-client switches in Settings › 记录 › 自动沉淀). A client that is off keeps its tools and can still read existing memory; it only stops adding new conversations, knowledge candidates and working memory. The global switch still turns capture off for every client.

The switches list the same clients as Settings › 客户端, one per source FULI records them under: Claude Code, Codex, Cursor, OpenCode and DeepSeek Harness, whose conversations FULI reads; Claude (`claude`), Kiro and Antigravity, whose switch covers only what their Agent writes through FULI's tools; and 「其他客户端」 (`other`) for every client without a source of its own (Gemini CLI, Qwen Code, clients added by hand), naming the ones on this computer. The Claude switch covers Claude Desktop and the claude.ai / Cowork remote connector (`fuli remote-mcp`), which records under the same `claude` source, so it is named Claude and its note names both. A client turned off stays listed after it is gone, so it can be turned back on. Turning 「其他客户端」 off adds OpenCode, Antigravity and DeepSeek Harness to `capturedSources` when they are on, and turning it on adds the ones that are off to `disabledSources`, so the legacy alias below never turns them off or on with it.

For compatibility (rec#11 D-64), a stored list containing `other` also covers `opencode` and `antigravity`, which previously used that source, and `dsh` (DeepSeek Harness), which a generic MCP entry reported as `other` before it had its own. Without this, every Agent hired before Antigravity had its own source refused it, so a task in a project with a lead started with no owner. Turning OpenCode capture on keeps `other` in `disabledSources` and adds `opencode` to the optional `capturedSources` list: this overrides the legacy alias for OpenCode alone, leaving Gemini CLI, Qwen Code and generic MCP clients off. Turning OpenCode off removes that override and lists it in `disabledSources`; an explicit disabled entry always wins. Allowed-client profiles use the same legacy coverage rule. Capture policy files remain at format version 1 (or 2 for project modes): older readers build the policy field by field and ignore unknown fields, so they ignore `capturedSources` and keep the legacy capture restriction.

### Pick an FLA with /fla

FULI's MCP server offers the person's FLAs as MCP prompts named `fla-<name>` (a shared name adds
its project, such as `fla-jamie-ash-beta`). Typing `/fla` in the client's / menu lists them, each
as "name — project — role"; choosing one continues that FLA exactly like typing `#FLA <name>`.
Names stay as written; project and role text follow the console language (this computer's language until
the person picks one in Settings). The list changes when FLAs
are recruited, renamed or archived, when the console language changes, or when the setting
「在客户端里用 /fla 选择 FLA」 (Settings › Clients, `flaSlashMenu`, on by default) is turned off;
FULI announces it with `notifications/prompts/list_changed`. Nothing is written into these clients.
The Codex app is the one client that gets files (below); turning the setting off or disconnecting
Codex removes them.

| Client | /fla menu |
| --- | --- |
| Claude Code | Shown as `/fuli:fla-<name> (MCP)`; Tab inserts `/mcp__fuli__fla-<name>`. Type the request after it. The Claude Code hook turns the line into `#FLA fla-<name> <request>`. CJK names work end to end; the menu filters on Latin letters, so pick a CJK name with the arrow keys |
| OpenCode 2.x, Cursor | Listed with their MCP prompts |
| Codex app | Prompt files FULI keeps in `<CODEX_HOME>/prompts` through agent-installer's `prompts` component, listed as `prompts:fla-<name>` with the same description. The app reads the folder when a window starts, so a change shows after reopening the window. Its / menu matches the typed text at word starts anywhere in a command's title (`prompts:fla-<name>`) and ID, ignoring case, so `/fla`, `/FLA` or `/jamie` finds the entries; descriptions are not searched (Codex app 26.1103). A pick sends `#FLA <name>`, a newline and the request. FULI rewrites the files when the list changes, only while Codex is connected and FULI's other Codex parts are current; turning the setting off or disconnecting Codex removes FULI's files and never the person's own prompts. A prompt of the person's with one of these names (also differing only in case) keeps its place and that one FLA is left out. Codex gets at most 200: every built-in role, then the most recent FLAs. The Codex CLI (0.167) reads no prompt files: use `#FLA <name>` there |

The entries carry no avatar: MCP allows `icons` on a prompt, but no checked client shows one (Claude Code's
menu is text and it hands hosts such as the Claude Desktop Code tab only the prompt names; Codex prompt files have no icon field).

New dedicated adapters belong behind the shared client ports. They should add only host-specific
configuration, hooks, transcript parsing, or execution, never a second version of Fuli's knowledge
and role rules. Missing enhancements must remain explicit; a generic connection must not claim
automatic capture or wake.

## Shared client components

Two components FULI shares with other products recognize clients, open their sessions and install
into them (rec#11 D-79): [agent-session-launcher](https://github.com/JevonsCode/agent-session-launcher)
and [agent-installer](https://github.com/JevonsCode/agent-installer). FULI runs each as a pinned
native executable through its own ports (`src/agent-kits/session-launcher.js`,
`src/agent-kits/client-installer.js`); their Node bindings are vendored unchanged under
`src/agent-kits/vendor/`:

- **Session links.** Settings → conversation launchers are written as the launcher's host
  configuration (`agent-kits/launcher.json` in the data directory, one `fuli-<application>` deep-link
  client per template the launcher can express) whenever the settings are read or saved. Before a
  knowledge record shows 「打开会话」, the console asks `GET /api/session-launch/offers`, which uses
  the launcher's `clients` and `inspect`. The link itself is the same href as before. Differences:
  an `any` ID format is the launcher's `safe` format (letters, digits, `.`, `_`, `:`, `-`), so a
  session ID with other characters gets no link. A template the launcher cannot express (for
  example `https://…`), a missing launcher or a failed request keeps FULI's own rules. No route
  resumes a session through the launcher's `open`.
- **New sessions with a prompt.** Where the console hands the person's AI a task (待决策's
  「让 Tonborg 给你解释」, later the `/fla` picker), it asks one helper,
  `web/src/features/client-links/new-session.ts`: a client's documented prompt link from
  [registry/client-links.json](client-links.md) comes first; otherwise, when the client's CLI is
  installed on this computer, the launcher's `openNew` starts it in a new terminal window with the
  prompt sent (`src/agent-kits/new-sessions.js`). FULI maps its clients to the launcher's
  (`claude-code`, `codex` → `codex-cli`, `cursor` → `cursor-cli`, `opencode` → `opencode-cli`,
  `gemini-cli`, `antigravity` → `antigravity-cli`, `qwen-code`) and finds the program on its PATH,
  through the person's login shell, or on Windows inside the default WSL distribution (then the
  launcher runs it through `wsl.exe`); answers are kept for five minutes
  (`src/agent-kits/cli-presence.js`). Both routes accept local POST requests. The Roundtable AI permission controls delegated requests: `POST /api/session-launch/new-session/ways`
  `{ clients }` answers which clients can open (finding out may download the launcher and start
  the person's login shell or WSL, so it never runs from a GET), and
  `POST /api/session-launch/new-session` `{ client, prompt }` opens one on the person's click. The prompt (at most 2,000
  characters) reaches the client as one argument, never shell text; how the launcher keeps it so
  on each platform, and every client's official source, is in agent-session-launcher's
  `docs/protocol.md` and `docs/clients.md`.
- **Hand work to another client / 跨客户端交接.** Use `hand_off_to_client` with `action: open`, a connected client, the registered project or calling session folder, a brief, and a stable request ID. Codex Desktop can open a named conversation in the chosen folder, select a model and put the brief into that conversation. The receiver sees it on the next turn. For supported terminal-only clients the brief stays on the roundtable. The local console starts the CLI when the person clicks Open. A prefilled desktop link still needs a person to send it. An unsupported model or client is reported before launch. FULI checks the desktop’s read-only policy, places the brief in its history and opens the conversation. The receiving client controls its next working turn. FULI 会打开已收到简报的桌面会话，接收方在下一轮处理并确认。
  Check `action: status` with the handoff ID. A terminal-only handoff shows that the brief is waiting for the person to open the client. The named desktop recipient confirms reading with `action: acknowledge`. Roundtable records the task, its sender, target and delivery. After acknowledgement, both parties can use the recorded agent, client and session IDs to follow up through the roundtable message tools. A queued message without a supported wake is read on the recipient's next task. Three new handoffs per sending session per minute are allowed. Reusing a request ID returns the original result.
  在「设置 › AI 权限 › 圆桌」可关闭交接。圆桌保留发起会话、接收客户端、简报和投递结果。桌面会话能确认已读。仅支持终端的客户端会保留简报，等待人在本机控制台打开。消息进入不支持唤醒的客户端时，收件人要到下一轮任务才能读到。
- **Which Claude client.** Claude Code's hooks record, once per session, the raw
  `CLAUDE_CODE_ENTRYPOINT` (`cli`, `claude-desktop`, …) and a source label in `session-clients/`
  in the data directory. A hook starts no process and never waits on the launcher. When the
  console needs the client (the offers route), it asks the launcher's `classify` and keeps the
  answer (`claude-code`, `claude-desktop` or the ambiguous `claude-code-unknown`) in the same
  record. Sessions recorded before this have no record and are classified from their source
  application alone.
- **Client detection and configuration.** agent-installer is the one place FULI reads and writes
  agent client configuration (#11); FULI has no config writer of its own. The client installer port
  (`src/agent-kits/client-installer.js`) answers `status`, `plan`, `apply` and `remove` for FULI's
  product manifest: the MCP-only clients are data in `src/agent-kits/fuli-installer-manifest.json`,
  and Claude Code, Codex, Cursor and OpenCode come from their active descriptor packs
  (`src/agent-kits/pack-manifest.js`: MCP arguments with each client's `--source-application` and
  `--tool-profile`, lifecycle hooks, Claude Code's permission allowlist, the Codex instruction
  block, the Skills, and `fuli` as a Skill where the client takes it as `/fuli`). It is composed
  into `agent-kits/fuli-installer.json` in the data directory. The manifest names OpenCode's
  plugin only for OpenCode 2.x, or an OpenCode whose version cannot be read that already has
  FULI's plugin (`src/agent-kits/opencode-plugin-gate.js`), from a source written beside it
  (`agent-kits/opencode-plugin/`). The DeepSeek Harness bundle (`src/agents/dsh/bundle.js`) is
  written beside it as `agent-kits/dsh-bundle/`, which agent-installer (0.5.0+, client `dsh`) copies
  to `<DSH home>/plugins/fuli` and links into every DSH profile (below); DSH also gets the Skills and
  no MCP file. FULI's client IDs are agent-installer's except `gemini`
  (`gemini-cli`), mapped in the port only. Reads: the console's client list and its history, the
  doctor's `client_outdated`, the client notice of `fuli start`. Writes: `fuli setup` and the
  console's one-click connect (`apply`, then `status` as the self-check), `fuli uninstall`
  (`remove`), and `fuli clients update|rollback` (`plan` shown, then `apply` on consent).
  agent-installer copies every file it changes to `backups/agents/<client>/` in the data directory
  first, keeps the person's own entries and leaves a Skill they changed by hand. Before each
  `apply`, FULI removes the `mcp_tool` hooks an earlier FULI registered in Claude Code and Codex
  (`begin_task_context`, `verify_task_checkpoint`; `src/agent-kits/legacy-hook-cleanup.js`),
  which agent-installer cannot recognize as FULI's, after copying the file to
  `backups/agents/<client>/legacy-hooks/`; nothing is touched where none is left. Two pieces stay
  on FULI's side until agent-installer can express them, each with an upstream issue: this legacy
  hook cleanup (FULI's only write into a client file outside agent-installer;
  [agent-installer#7](https://github.com/JevonsCode/agent-installer/issues/7)) and the OpenCode
  plugin's version gate, which only decides whether the manifest names the plugin
  ([agent-installer#8](https://github.com/JevonsCode/agent-installer/issues/8)). Lifecycle hooks
  for Gemini CLI and Kiro exist on neither side yet
  ([agent-installer#9](https://github.com/JevonsCode/agent-installer/issues/9)). Without the
  installer nothing is written and there is no fallback: setup and one-click connect fail with
  「无法下载客户端组件 agent-installer，请检查网络后重试。」 and its English text, uninstall leaves
  every client as it is and says why, and the console and doctor say detection is unavailable.

**Where the executables come from**, first match wins: the developer override
`FULI_AGENT_SESSION_LAUNCHER` / `FULI_AGENT_INSTALLER` (an absolute path), the Windows portable or
tray bundle (`runtime/agent-kits/*.exe`, listed under `agentKits` in `native-bundle.json` and in the
portable and tray inventories), then a copy downloaded into `native-runtime/agent-kits/` of the data
directory the first time the console needs it (never at import time, never from a hook). Downloads
use the pinned URL and are published only after their SHA-256 matches the pin. `resolve` refuses a
copy that no longer matches; the next download need (`ensure`) moves it aside as `<name>.unverified-<time>`
(only the newest such copy is kept once the new one is published) and downloads again. One FULI process downloads a component at a time: it holds
`<name>.lock`, which records its PID, start time and a token, and writes its own
`<name>.download-<token>` before renaming the verified copy into place. Another process waits and uses
that copy; `fuli setup` prints 「另一个 FULI 正在下载客户端组件 …」 while it waits, with roughly how long and that Ctrl+C stops waiting, and the console does not
wait but says so on the clients card and reads again every 3 seconds. A lock whose process has ended
(its PID gone, or now another program by its start time) is taken over at once; one whose holder cannot
be checked (no `ps`, as on Windows) only after 11 minutes. A take-over moves the lock aside only while it
is still the one judged, and a holder removes only a lock that still carries its token. Windows may refuse
that move for a moment (EPERM, EBUSY or EACCES while another process reads `holder.json`); it is tried a
few times, and a lock still refused stays for a later take-over without failing the finished download. Offline or on a platform without a release asset the component is
unavailable: session links keep FULI's own rules, and clients can be neither detected nor
connected (see above).

**Bumping a component.** Release the component, then in one change: copy the new tag's
`bindings/node/index.mjs`, `index.d.ts` and `LICENSE` into `src/agent-kits/vendor/<component>/` and
update that README's tag and commit; set `version` and every platform's SHA-256 in
`src/agent-kits/pins.js` from the release's `SHA256SUMS`; run `test/agent-kits/` and
`test/windows-installed-client-config.test.js` (the pin, bundle, launcher and client detection tests
download and verify the new assets; the client tests connect and remove every built-in client in a
temporary home). To try an unreleased build first, point `FULI_AGENT_INSTALLER` (or
`AGENT_INSTALLER_BIN`) at it; the tests use it too. Without the executable those tests skip, except
with `FULI_REQUIRE_AGENT_KITS=1`, which CI sets on its three node jobs: there a download that broke
fails the run instead of passing as skipped. A change to what the manifest asks for shows
in `test/fixtures/installer-manifest-snapshot.json` (`test/agent-kits/installer-manifest.test.js`).

## Common failure recovery

| Symptom | What to try |
| --- | --- |
| Node.js below 24.12 | Upgrade Node.js to 24.12+, then rerun `fuli setup` |
| Docker / Compose missing or engine stopped | Start the container runtime, then rerun `fuli setup` |
| Port busy or setup stops early | Resolve the reported port or runtime conflict; setup stops before modifying Agent configs |
| Settings shows **Connected** (`connected`), but tools are missing or a call fails | Reload and trust the MCP server in the client; quit and reopen apps that read config only at launch; open a new task |
| Codex Hooks not running or exit with untrusted notice | Review and trust the Hooks in Codex with `/hooks` (setup never bypasses host trust) |
| Settings shows **Update needed** (`changed`) or **Connected** (`connected`) after an upgrade | Run `fuli setup --yes --connected-only` to refresh clients that still have a Fuli MCP entry in their config |
| One open client loses FULI after an update while another works | Reload the affected client's FULI MCP connection, then list its tools and make a read-only call such as `list_agent_interfaces`. On Windows, if the client's saved command names a `versions` folder, refresh its FULI entry and reload the configuration. The installed command is the `FuliNode.exe` beside `installation.json` |
| A client row says open sessions need a restart | FULI changed that client's Skills or hooks after those sessions started. Restart them; the prompt clears by itself. **Connected** only means the files are current, and a Skill's receipt keeps the version that last changed it, so Skills of one client can show different versions while all are current |
| Settings shows **Skills only** (`skills_left`), **Removed** (`removed`), **Not connected** (`not_connected`), or client is newly installed | Run a full `fuli setup`. `--connected-only` skips clients without a Fuli MCP entry and leaves existing Skills unchanged |
| Unsure whether local UI / graph services are running | Run `fuli status`. An open client session starts an installed FULI by itself (see below); `fuli start` or `fuli restart` if it still is not running |

## FULI starts with your sessions

Each client session's FULI MCP process keeps FULI running (`src/local-runtime/console-autostart.js`):
a new session starts FULI when it is not running, and a session that stays open starts it again within
about 15 seconds after it exits. It runs `fuli start --data-dir <the session's data> --automatic`
detached, so FULI outlives the session, and only from an installed FULI: on Windows the package that
`%LOCALAPPDATA%ProgramsFuliinstallation.json` names (read again at every start, so an update starts
the new version) for that installation's own data, on macOS the package inside FULI.app, or an npm
installation. A source checkout or build folder never starts anything. Sessions share one lock and one
record, `console-autostart.json` in the data directory, so only one of them starts it.

Automatic recovery waits for 5 minutes without a health answer from the same process or about
40 seconds of consecutive connection refusals. A timeout does not count towards those 40 seconds.
It checks again after inspecting the data and before replacing the process. If the console answers
again it keeps running with the same LAN access code. Only a process verified as FULI's server for
this data directory can be ended. The runtime log distinguishes a recovery request, a cancellation,
a shutdown signal, an exit code and a successful start by timestamp and PID. A forced kill can leave
no exit record. The commands `fuli start`
and `fuli restart` replace such a console at once, after giving it 10 more seconds to answer, and say so. The console itself exits within 10 seconds of SIGTERM or SIGINT, even when a request or a
resource would keep a graceful close waiting.

It does not start FULI:

- after `fuli stop` (also the desktop client's stop, an update's or a restore's stop) until FULI is
  started again; the stop is recorded before FULI stops, so no session brings it back meanwhile.
  `fuli restart` is not a stop: it holds the start lock from its stop to the end of its start, so
  sessions wait for it, and one that fails leaves FULI to be started again by them;
- while a start or restart is under way (it holds the start lock);
- while a whole-store restore holds the data, or a local store's format step waits for the person
  (`fuli migrate status`): start FULI yourself and confirm it under 设置 › 数据格式;
- after 3 automatic starts within 10 minutes, until you start FULI yourself; `fuli status` and the
  desktop window say so while FULI is down.

Whenever FULI does not answer, the hooks' "Fuli context is unavailable" text and MCP's
`fuli_not_running` say which case it is and what the AI may do (`src/local-runtime/unavailable-guidance.js`,
one text for every client, at most 600 characters in both languages): busy (do not restart it, carry on;
never said when the caller's connection was refused, since nothing listens then), starting or restarting
(wait, do not start it again), not running (run `fuli start`, confirm with `fuli status`), stopped by the
person (start it only when the task needs it and tell them so), automatic starts given up after it kept
stopping (start it at most once; if it stops again run `fuli status`, and `fuli diagnostics` if needed,
tell the person what you saw and do not start it again), a whole-store restore holding the data (FULI
waits for the person: do not start it), or a data format step waiting for the person. It never lets the AI import, export, migrate, recover or unlock the
graph, delete files or end Neo4j.
When a hook itself fails, the same text names the error code, the rule that refused the call (never
the values it was given) and the FULI version the hook ran, for example
`the hook failed: validation (Task preference scope is immutable; …) in FULI 0.25.2`;
a refusal from the graph service shows only its HTTP status.
`FULI_CONSOLE_AUTOSTART=off` in a client's environment turns it off for that client's sessions.

## Clients on another computer (runners)

Another computer of yours can run Codex, Cursor or any MCP client while FULI and all its
knowledge stay on this one. On this computer run `fuli runner invite`; on the other, with the
`fuli-context` package installed (no `fuli setup` and no graph runtime), run the printed
`fuli runner join <invitation>`. Join pairs the two computers (mutual TLS, both certificates
pinned) and sets up that computer's clients exactly as `fuli setup` would; their FULI tools then
answer through this computer. Lifecycle hooks do nothing on a runner, so its clients enter tasks
through FULI's MCP tools — its own 客户端接入 page says so, with its host's name and which of the two
computers runs the older FULI. See [docs/runner.md](runner.md) for how folders are matched and what a
runner does while this computer is away.

## Remote clients

Fuli includes a project-bound Streamable HTTP MCP upstream via `fuli remote-mcp`. It is separate
from the console at port 2727. Cloud clients cannot reach a user's loopback address. They need a
reachable HTTPS endpoint with authentication and the allowed project scope. The current upstream
binds to loopback and requires an authenticated proxy for cloud use; it is not a turnkey public
service. See the [remote connector setup](agent-tools.md#remote-claude--cowork-connector-upstream).

## References

- [VS Code MCP configuration](https://code.visualstudio.com/docs/agent-customization/mcp-servers)
- [Gemini CLI MCP servers](https://geminicli.com/docs/tools/mcp-server/)
- [Cline MCP connections](https://docs.cline.bot/mcp/mcp-overview)

## 自动发现与一键接入

在设置 → 客户端接入的“本机客户端”中，点击 agent-installer 检测到的客户端的“接入”；列表里没有的客户端（例如公司内部的 Agent 客户端）点列表最后那个大加号“添加客户端”，把里面那段提示词原样发给要接入的客户端：它会自己找到 MCP 配置文件，打开 FULI 已填好的添加窗口，你核对后点“添加并接入”；不能运行命令的客户端点“手动填写”。添加后 FULI 把通用 MCP 配置写进那个文件（没有就新建），以后“更新接入”“一键接入”也带上它。只想自己粘贴配置的，用页面下方的“手动接入”。操作只在运行控制台的本机可用：由 agent-installer 先把要改的配置备份到数据目录的 `backups/agents/`，再安装并自检，成功后需重启客户端。客户端自己的信任/启用步骤仍由客户端提示；配置自检不代表 MCP 已成功运行。失败或部分完成时，可重试或运行 `fuli setup` 查看详细原因。agent-installer 无法下载时（离线，或这个平台没有它的发布版本）不会写入任何客户端，提示“无法下载客户端组件，请检查网络后重试”。

“一键接入”逐个写入还没接好的客户端（包括“需要更新”的），每写完一个就重新读一次状态，摘要行显示正在接入的客户端和进度。接过 FULI 的客户端需要更新时（体检的 `client_outdated`），右上角“设置”按钮有个小红点，点它直接打开“客户端”；都更新后红点消失。

“需要更新”的卡片写明哪里不一致：配置里的 FULI 版本（或安装位置）对比控制台这份。“最近变化”一行点开“查看详情”，列出保存的每次变化和完整时间，以及两边的安装目录。本机有另一份仍存在的 FULI 被客户端配置指着时，卡片上方提示“本机有 2 份 FULI”，指向控制台在用的那份。更新后两小时内配置又回到被替换的那份安装，说明是客户端自己写回的（rec#106）：卡片直接说明，要先完全退出客户端，再更新接入，然后重新打开。macOS 上 Claude Desktop 运行时（或无法确认是否在运行），它的卡片把“更新接入”换成“重启并更新”，普通接入、“一键接入”和体检修复都不写（`client_running`）：确认后 FULI 请它自己退出（不强杀），关闭后写入，再打开并重新检查。没退出就不写。重启只能由本机的人点（`local_user_only`），体检的自动修复也不会替人做。

| 客户端 | 全局配置 | 官方格式 |
| --- | --- | --- |
| Gemini CLI | `~/.gemini/settings.json` | [`mcpServers`，command + args](https://geminicli.com/docs/tools/mcp-server/) |
| Qwen Code | `~/.qwen/settings.json` | [`mcpServers`，command + args](https://qwenlm.github.io/qwen-code-docs/en/users/configuration/settings/) |
| OpenCode | `~/.config/opencode/opencode.json` 或 `.jsonc`（支持 `XDG_CONFIG_HOME`） | [`mcp`，type=local，command 数组](https://opencode.ai/docs/mcp-servers/) |
| Kiro | `~/.kiro/settings/mcp.json` | [`mcpServers`，command + args](https://kiro.dev/docs/mcp/configuration/) |
| Antigravity | `~/.gemini/config/mcp_config.json`（桌面应用和 `agy` CLI 共用） | `mcpServers`，command + args（远程服务用 `url`，按本机实际文件确认） |

新接入使用 chat 工具配置，已有显式 profile 会保留（清单的 `preserveArgs`）；Cursor 不写 profile，除非已有配置里选过。所有客户端都按 FULI 的产品清单由 agent-installer 写入：Codex、Claude Code、Cursor 的生命周期 Hook、Codex 的全局说明块、Claude Code 的权限白名单、Skills 和 OpenCode 2.x 插件，以及 Claude Desktop 的 MCP。Gemini CLI、Qwen Code、Kiro、Antigravity 仅安装 MCP，不导入聊天历史、不安装采集 Hook、不替用户批准工具信任（Gemini CLI、Kiro 的生命周期 Hook 等 agent-installer 内置后再加：[agent-installer#9](https://github.com/JevonsCode/agent-installer/issues/9)）。

Antigravity（rec#11 D-80）在找到 `agy` 命令、上面的配置文件，或 `~/.gemini/antigravity`、`~/.gemini/antigravity-cli` 目录之一时显示为可接入。它用自己的来源名 `antigravity`，不与 Gemini CLI 共用；只改 `mcpServers.fuli`，其他服务（包括 `url` 远程服务）原样保留。FULI 不对 Antigravity 套用 Gemini CLI 的 `GEMINI_CLI_HOME`。和 OpenCode 一样，在它有自己的名字之前记作 `other`：读取时列表里有 `other` 而没有 `antigravity`，就同样算作包含 `antigravity`，所以在这之前招的 Agent（包括项目负责人）在 Antigravity 里照样可用；以前关掉了 `other` 的记录，Antigravity 仍然不记，可在设置里单独打开。

OpenCode 2.x 另装一个 FULI 插件（`<配置目录>/plugins/fuli/index.js`，随 `fuli clients update|rollback` 的客户端包更新），并把 FULI 的 Skills 装进 `<配置目录>/skills/`（OpenCode 会加载这个目录）。OpenCode 用自己的来源名 `opencode`（MCP 入口的 `--source-application` 和插件一致），可在设置里单独关闭记录。在它有自己的名字之前，OpenCode 记作 `other`：已保存的列表不会被改写，读取时只要列表里有 `other` 而没有 `opencode`，就同样算作包含 `opencode`。所以以前关掉了 `other` 的记录，OpenCode 仍然不记；以前允许了 `other` 的 Agent，在 OpenCode 里照样可用。在设置里打开 OpenCode 的记录时，这条旧的 `other` 设置会一并取消。插件在每轮提问时调用 FULI 的任务入口，把入口内容作为本轮的 system 文本交给模型，不改用户原文；在上一轮运行时排队的提问，等 OpenCode 真正送达它时才开始自己的任务。执行成功结束时（或 `opencode run` 退出、插件卸载时）像 Stop hook 一样收尾，每轮只收尾一次；失败或中断不收尾。FULI 慢或不可用时提问照常进行，最多多一行提示。OpenCode 1.x 的插件 API 不兼容，检测到时只接入 MCP 并给出提示；读不到版本（`opencode --version`）时不新装插件。OpenCode 的会话原文只能通过 API 或 `opencode session export` 读取，目前还不自动采集。FULI 在 Windows 上看不到 WSL 里的 OpenCode；WSL 里的 OpenCode 请在 WSL 里运行 `fuli setup`。WSL 里的 OpenCode 接 Windows 上的 FULI 时，插件随每轮提问带上发行版名（`WSL_DISTRO_NAME`），FULI 通过 `\\wsl.localhost\<发行版>\` 打开 WSL 自己文件系统里的项目目录（如 `/home/...`）；`/mnt/<盘符>/` 路径照常换成 Windows 盘符路径。

DeepSeek Harness（DSH，`@deepseek-ai/dsh` 0.2.x 预览版）在找到 `dsh` 命令或 `<DSH 主目录>/profiles`（`DSH_HOME`，默认 `~/.dsh`）时显示为可接入，在控制台一键接入。`fuli setup` 和控制台读取客户端时，FULI 把一个 bundle 写到数据目录的 `agent-kits/dsh-bundle/`（`package.json` 名为 `fuli-dsh`、`index.js`、`cordis.patch.yml`，只绑定这台机器的路径和 FULI 版本号）；agent-installer 把它复制到 `<DSH 主目录>/plugins/fuli`，再登记进每个已有 `package.json` 的 profile（桌面版的是 `desktop`）：一条 `link:` 依赖、一项 `dsh.profile.bundles`，以及 `node_modules/fuli-dsh` 链接（Windows 上是 junction），效果与 `dsh plugin --profile <名字> add link:<目录>` 相同。Skills 装进 `<DSH 主目录>/skills`。没有 bundle 列表的 profile（还没启动过）或已经以别的方式依赖 `fuli-dsh` 的 profile 会被报告并保持原样；之后新建的 profile 要再点一次接入。断开只收回 FULI 自己的条目。DSH 没有 MCP 配置文件，所以控制台按插件组件判断它是否需要更新。重启 DSH 后生效。bundle 往 profile 里加两行：FULI 的生命周期插件（`src/agents/dsh/plugin.js`，只用 Node 内置模块），以及以 `--source-application dsh --tool-profile chat` 启动的 FULI MCP（`@deepseek-ai/dsh-mcp-client`，stdio，工具名为 `mcp__fuli__*`）。插件在每轮第一步（`agent/pre-step`，step 1）调用 FULI 的任务入口，把入口作为一条上下文消息（来源 `fuli-context`）接在用户原话后面，用户原话不改；DSH 会把这条消息留在会话历史里，所以同一轮后面的步骤不再重复。`turn/end` 的原因为 `completed` 时像 Stop hook 一样收尾，每轮一次；出错或取消不收尾。子 Agent 会话（`origin: subagent`）属于父会话的任务，不另开任务。FULI 慢或不可用时这一轮照常进行，最多多一行提示。DSH 用自己的来源名 `dsh`，可在设置里单独关闭记录；按上面的旧列表规则，允许了 `other` 的 Agent 在 DSH 里照样可用。会话原文暂不自动采集。

从 DSH 的插件列表安装的人用 `packages/dsh-connector`（包名 `fuli-dsh-connector`，需要 FULI 0.27.0 及以上，`dsh plugin --profile <名字> add "github:JevonsCode/fuli#path:/packages/dsh-connector"`）：它不带 FULI 的代码，在 FULI 的数据目录（`FULI_DATA_DIR`，否则 FULI 的默认位置）找到上面那个 bundle，加载它的生命周期插件，并按 bundle 里 `fuli-mcp` 那一行通过 DSH 自带的 `@deepseek-ai/dsh-mcp-client` 启动 FULI MCP（等第一次工具列表返回再继续，所以第一轮就有 `mcp__fuli__*`）。如果当前 profile 启动时已经加载了 FULI 控制台接入的 `fuli-dsh`（按 DSH 的 `profileContext.startedBundles` 判断，而不是看共享文件），连接器什么都不做，避免重复；别的 profile 接入了、或 `<DSH 主目录>/plugins/fuli` 里有共享副本，都不影响当前 profile 里的连接器；找不到 FULI 时只记一行日志。Windows 安装时选了别的数据目录、又没设 `FULI_DATA_DIR` 的，请从 FULI 控制台接入。

OpenCode 的 [配置分层](https://opencode.ai/docs/config/) 可覆盖全局配置；设置了配置覆盖环境变量（`OPENCODE_CONFIG`、`OPENCODE_CONFIG_CONTENT`、`OPENCODE_CONFIG_DIR`）时，agent-installer 把它标为手动接入，界面提供官方手动接入指引，不自动写入。已有的 `opencode.json` 或 `opencode.jsonc` 就写进那一份；两份都没有时新建 `opencode.jsonc`（OpenCode 两种都读）。其他项目级配置也可能覆盖全局项。Kiro CLI 的 agent 配置或 `includeMcpJson` 设置可能覆盖/禁用全局 MCP，需按官方说明检查。格式不合法时自动接入会失败并保留原文件。

配置目录遵循客户端官方覆盖变量（由 agent-installer 读取）：Gemini 的 `GEMINI_CLI_HOME` 替代主目录后追加 `.gemini/settings.json`，Codex 的 `CODEX_HOME` 替代 `.codex`，Qwen 的 `QWEN_HOME` 替代 `.qwen`，Kiro 的 `KIRO_HOME` 替代 `.kiro`。后两者分别追加 `settings.json` 和 `settings/mcp.json`。
