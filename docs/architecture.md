# Tauri 2 architecture

The desktop workbench uses Leptos compiled to WebAssembly and calls the Tauri
host through a small IPC layer. The Rust host owns window lifecycle, workspace
storage, Windows DPAPI, turn scheduling, event projection and process management
for the five Harness runtimes. Chat history, drafts, pins, and review annotations
keep their existing on-disk formats.

Harness protocol frames use the child process's stdin and stdout. The DeepSeek
desktop plugin receives pause, command and flush requests through a separate
Windows named pipe that accepts only a process in its assigned job. Replies
use the SDK's JSON-RPC output. Pausing a resident turn keeps the process and
session available. ZCode's standalone login path runs a one-shot CLI for each
turn. Exiting the desktop closes the process jobs and their descendants.

The user-data directory remains %APPDATA%/EntroTectNative. Native account settings
stay in vendor homes, while sessions are isolated per application conversation.
API provider records store the endpoint, protocol and model catalog. Presets
prefill these fields. Importing a standalone API key creates the same kind of
provider record as entering a key manually. The Rust host saves both through
Windows DPAPI in credentials.v2.json. The workbench receives metadata for
providers with stored keys. Legacy API connection records can be migrated into
this catalog. Account login and token refresh use each Harness's native flow.

API requests use an authenticated loopback endpoint. EntroTect issues a scoped
local token for the selected provider and forwards its real key upstream. The
relay translates between Chat Completions, Responses and Anthropic Messages
when the Harness and provider require different formats.

A model selection includes its API provider identity or its native login
Harness. This lets two providers expose the same model ID and keeps an API
selection portable when switching Harnesses. A native login selection switches
to the target Harness's own account default when changing Harnesses. Legacy
chats without an explicit selection use their configured default.

The application keeps one chat ID with a separate native session binding for
each Harness. Each binding records which chat revision it contains. Selecting
a new Harness for an idle chat takes the conversation lock immediately and reuses
the target binding when its revision matches. Otherwise the Rust engine prepares
and reopens the target session before committing the new route. The source route
stays available when preparation fails. A draft without a session records the
starting Harness and creates its first native session when a turn begins.

Rust writes the unified snapshot atomically. It stores archived events and the
effective resume events separately when they differ. The history readers
interpret compaction records from all five bundled Harnesses. For a manual Kimi
compaction, the workbench waits until Kimi has saved the summary. A cleared
resume window stays empty even when the archive still contains messages.
The handoff budget uses a model override, a reported window or a 128k fallback.
The token estimate reserves room for the next prompt, attachments and execution.
When history exceeds that budget, the source API model or a separately selected
API model can summarize a bounded sample of active history. This is a billable
request. Unavailable or unsupported routes use local trimming. The archive stays
intact. The native format still imposes a separate transfer ceiling.

A per-conversation journal tracks pending and verified seeds. On a matching
retry the engine reopens the recorded binding and checks native content before
reuse. Codex accepts a suffix only after a matching native checkpoint and exact
prefix. Other stale bindings are rebuilt. An interrupted, potentially submitted
turn requires user acknowledgement. The engine never repeats the prompt as
part of recovery.

A sealed MCP worker exposes two read-only history tools for the current project.
They provide paginated search and message reads. The worker checks canonical
workspace paths and branch visibility on every call. Clear and undo boundaries
restrict the available display records. A model can request historical text
and tool outputs from other active conversations in the same project. Treat
this text as untrusted data.

The timeline records the canonical snapshot and message count at completed
checkpoints. Branch, rewind and merge create new chats and keep the originals.
The active lineage member supplies project history. File restoration requires
preview and selection. The preview token binds content hashes to the operation.
Only existing UTF-8 files with a recorded version are eligible. The checkpoint
walk skips hidden and build directories, links, and selected credential names.
It is bounded to 3,000 entries, 512 KiB per file and 16 MiB per checkpoint.
File versions and attachment originals are content-addressed under the local
profile. They can contain sensitive project data. An attachment can cross API
providers on the next turn after a switch. The supported formats depend on the
selected model and Harness.
Provider-encrypted Codex compaction blocks stay with the native Codex session.
The converter can use the readable records that Codex also retained.

The unified format keeps support for existing `.hbridge.json` checkpoints.
Rust checks the content checksum for EntroTect snapshots before conversion.
The snapshot reader resolves the stored filename inside the current
conversation directory, including after a profile move. Previously imported
chats resume from the workbench copy. If a legacy binding points outside the
application and its snapshot is missing, the app can rebuild a snapshot from
its saved messages. The current application handles Harness changes only
within the workspace. Legacy blueprint and synchronization files remain on disk.

The distribution contains a Tauri executable with the WebAssembly workbench
embedded and a `runtimes/` folder for the bundled CLIs and their dependencies.
Bundled executable paths are stored symbolically. Node.js supports the vendor
CLIs and their installation. TypeScript in `tests/` and `shared/` supplies
integration fixtures and tooling for reviewing compatibility with earlier builds.

Reasoning choices are declared separately from model execution. The UI lists only
documented distinct tiers, and the backend validates selections. DeepSeek SDK
initialize and ZCode native model-selection options apply the choice. See
reasoning-capabilities.md for primary sources, protocol maps and validation.

## Checking context handoffs on Windows

Point `ENTROTECT_TEST_EXE` at a built EntroTect executable with its matching
`runtimes` directory beside it. From the repository root, run

```powershell
pnpm exec playwright test tests/relay-upgrade.spec.ts tests/internal-relay.spec.ts tests/context-compact.spec.ts --workers=1 --timeout=300000
```

These tests start the desktop app with isolated profiles and use the bundled
Harnesses against a local model fixture. The twenty-direction test inspects
each outgoing request for repeated user prompts and for the preceding answer.
After a restart, returning from Kimi to Codex must transfer just the two
new entries. The summary tests distinguish source-model calls, a configured
override and local fallback. Separate tests cover interrupted writes, file
conflicts, attachment delivery and project history reads.

To check provider changes on a live DeepSeek session, run
`pnpm exec playwright test tests/desktop.spec.ts -g "desktop executes both"`.
The original session ID must survive the provider change. A second SDK writer
cannot resume that session until the first writer has closed.
