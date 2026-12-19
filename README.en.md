# EntroTect · EntroRelay

[简体中文](README.md) · English

**A Windows workspace for projects, chats, and native coding agents.**

EntroTect is a Tauri 2 desktop app that lets you choose the Harness and model independently for each chat. Its built-in context engine, EntroRelay, stores chat history and prepares the context for resuming a chat with another Harness in the workspace.

**0.9.2 Beta 3** supports **Windows x64** with English and Simplified Chinese interfaces.

[Download the beta](https://github.com/be4e5dc9-ai/EntroTect-EntroRelay-/releases/tag/v0.9.2-beta.3) · [Changelog](CHANGELOG.en.md) · [Report an issue](https://github.com/be4e5dc9-ai/EntroTect-EntroRelay-/issues) · [Apache-2.0](LICENSE)

![EntroTect 0.9.0 Beta 1 demo workspace with chat activity and file preview](docs/images/workspace-0.9.0-beta.1.en.png)

## What you can do

- Choose a Harness and a model separately. Set reasoning effort using the levels supported by the model.
- Group chats by project folder, search recent conversations, and resume a saved chat with another Harness between turns.
- View native tool calls, reasoning, slash commands, and permission requests as the Harness exposes them.
- Open file references at their line numbers. Browse images, Git diffs, and HTTP, HTTPS, or localhost pages in the sidebar.
- Start selected Harnesses with the app, reuse compatible processes between turns, and pause with native cancellation.

### Skills and MCP (development builds)

Open **Skills** or **MCP** in Settings and connections. Right-click a project and select **Manage project extensions** to override its assignments. The [extension guide](docs/extensions.md#skills-and-mcp-in-english) covers installation, updates and source conflicts.

## Supported Harnesses

Both Windows packages include initial runtime versions for all five Harnesses.

| Harness | Models and credentials | Native interface |
| --- | --- | --- |
| DeepSeek Harness | DeepSeek models, native account or API configuration | SDK sessions, tools, and commands |
| ZCode | GLM models, native sign-in or API configuration | Official CLI and agent-server |
| Codex CLI | Available Codex models, ChatGPT sign-in or API configuration | Official App Server |
| Kimi Code | Available Kimi models, native sign-in or API configuration | ACP |
| OpenCode | Models and credentials from configured providers | ACP |

Models, sign-in methods, tools, and reasoning options depend on the Harness and provider. Plan quotas and API balances appear where the provider makes them available.

## Get started

1. Download the Windows x64 installer from Releases, or fully extract the portable ZIP and run `EntroTect.exe`.
2. Add a project in the sidebar and choose a working directory.
3. Open **Settings and connections → API providers** and choose a preset, then save an API key. You can also import a key from a standalone Harness or enter a custom endpoint, protocol and model list. Only providers with saved keys appear in the workspace model picker. Account sign-in is configured on each Harness page.
4. Select a Harness and a model below the composer, then send a task.
5. Let the turn finish, or pause and wait for the save, before switching Harnesses.

Under **Settings and connections → General → Interface language**, select **Follow system**, **简体中文**, or **English**. Follow system uses Simplified Chinese for Chinese Windows display languages and English for other languages. Save settings to apply the change immediately. Chats and native Harness output stay in their original language.

EntroTect uses the system WebView2 Runtime. Keep the `runtimes` directory and license files beside the executable in the portable edition. To reuse a native account, sign in with the official tool first, then verify the data directory in EntroTect.

The installer carries a Tauri signature for in-app updates. Windows Authenticode publisher signing is currently unavailable.

## How EntroRelay resumes a chat

Open **Context** above the composer to inspect the latest handoff or choose **Branch, rewind and merge**. Files stay untouched by default. Preview changes and select individual files to restore. Earlier chats can only use existing checkpoints.

- Choose a summary model under **Settings → General → Context handoff**. Summarization defaults to the source API model and may incur charges. Local trimming takes over when a separate call is unavailable.
- Through read-only MCP tools, models can search other active chats in the same project, including pre-compaction messages and tool outputs. Active attachments may cross providers with the next turn after switching. Consider sensitive data in project history and files.
- Use **+** to attach files or paste an image. The local profile retains originals and a bounded set of project file versions. The composer flags skipped attachments.

```mermaid
flowchart LR
    A[Native session] --> B[EntroRelay]
    B --> C[Unified context]
    C --> D[Full chat archive]
    C --> E[Effective resume context]
    E --> F[Target native session]
    F --> G[Continue chatting]
```

EntroRelay stores the archive and effective resume context separately. After compaction, the workspace can still show saved older messages while the model uses the compacted context. Tool records, reasoning, and environment details are converted according to the target format and its capabilities.

Selecting another Harness starts the switch immediately. EntroRelay reuses a target session if it already contains the current chat revision. If conversion is needed, the composer waits for the target session to be ready before enabling send. Chats stay in the application's session directory when reusing a native sign-in. Previously imported chats can continue from their local snapshots. See the [architecture notes](docs/architecture.md).

## Work with files, Git, and pages

Drag either sidebar divider to resize it. Double-click the divider to reset the width.

| View | What it shows |
| --- | --- |
| Files | On-demand directory browsing, text and image previews, expanded view, and line navigation from chat references |
| Changes | Added, modified, deleted, renamed, and untracked files, including staged and working tree diffs |
| Web | HTTP, HTTPS, and localhost previews with navigation, refresh, and an external browser option |

File previews are limited to the current project. Large text previews are truncated. Supported images include PNG, JPEG, GIF, WebP, and BMP up to 4 MiB. Web previews use a dedicated browser profile, so site sign-in happens within that profile.

Choose a light or dark appearance, follow the system theme, or change the accent color. The composer shows remaining context and available account usage. Balances are rounded to two decimal places.

## Updates and local data

The installed edition checks for signed updates by default. When an update is available, the lower-left corner shows download progress and release notes. Once verified, the update can install when the app closes or restarts. Change this behavior in Settings.

Beta installers use the Beta feed. Stable installers use the stable feed. Portable users can update by downloading a new ZIP from Releases. Harness updates have their own settings and take effect on the next launch.

Projects, chats, settings, and context snapshots are stored under `%APPDATA%/EntroTectNative` by default. Windows DPAPI encrypts saved API keys. Native login credentials stay under the corresponding Harness's control.

## Beta scope and feedback

The beta targets Windows x64. Native protocols and provider services can change, and some context fields may convert differently between Harnesses. Automated regression tests exercise real Harnesses against a local model fixture. Paid accounts and live model responses require separate testing.

When reporting an issue, include the EntroTect version, Windows version, Harness, steps to reproduce, and redacted logs. Open **Harness logs** from the chat menu to find run diagnostics.

## Build from source

The current source builds the desktop workbench and backend in Rust. Tauri embeds the WebAssembly workbench. Use Windows x64, stable Rust, Trunk, MSVC C++ Build Tools, the Windows SDK, and WebView2. Node.js 24 and pnpm 11 prepare the bundled Harnesses, package releases, and run integration tests.

```powershell
git clone https://github.com/be4e5dc9-ai/EntroTect-EntroRelay-.git
cd EntroTect-EntroRelay-
rustup target add wasm32-unknown-unknown
cargo install trunk --locked --version 0.22.2
pnpm install --frozen-lockfile
pnpm runtime:setup
pnpm desktop
```

Run `pnpm desktop:build` for a portable package or `pnpm desktop:installer` for a local installer. See the [release instructions](docs/releasing.md) for signing and feed setup.

```powershell
pnpm build
pnpm test
```

Set `ENTROTECT_TEST_EXE` to a built executable for `pnpm test:e2e`. `pnpm test:native` exercises the native conversations and protocols for all five Harnesses. The suites use isolated data directories and local model fixtures.

## License

EntroTect and EntroRelay are licensed under Apache License 2.0. Bundled Harnesses, dependencies, and brand icons carry their respective licenses and notices. See [LICENSE](LICENSE) and [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
