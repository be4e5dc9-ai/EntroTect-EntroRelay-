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

Rust writes the unified snapshot atomically. When a Harness has compacted its
context, the snapshot stores the archived events and the effective resume
events. Equal histories share the archive in the file. Rust reads and writes
DeepSeek session logs and ZCode's SQLite representation directly, including
their compaction boundaries. Rust reads Kimi and Codex logs and OpenCode's
SQLite history. Those adapters use the native CLI or protocol to open the new
runtime session and use the same snapshot format.

The unified format keeps support for existing `.hbridge.json` checkpoints.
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
