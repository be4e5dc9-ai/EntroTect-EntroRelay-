# Changelog

[简体中文](CHANGELOG.md) · English

## 0.9.2-beta.3

- Resize sidebars in real time and enjoy smoother transitions when expanding or collapsing panels.
- Updated all five bundled harnesses. Compatible Codex models now offer Ultra and Persistent modes.
- Return to the same conversation faster. In API mode, bundled DeepSeek and ZCode can stay ready for up to 90 seconds after switching away. ZCode is recycled when you leave after four warm returns.
- OpenCode now records local process counters and the last execution phase after 15 seconds without events to help diagnose stalls.

## 0.9.2-beta.1

- Reduced memory usage for ZCode and its built-in tools. Document, PDF, presentation, spreadsheet, site, and Node tools remain available.
- When you use a saved API provider, the bundled DeepSeek Harness starts preparing a session as you type. Drafts stay local until you send them. Unused sessions expire 90 seconds after initialization. API-key-only profiles skip redundant account balance checks.
- If you installed the earlier prerelease with this version number, run the new installer or extract the portable ZIP into a new folder. Automatic updates skip matching versions.
- EntroRelay reuses sessions when switching Harnesses in the workspace. Codex can append new turns after verifying the existing history. On restart, EntroRelay reconciles unconfirmed handoffs to avoid duplicate submissions.
- When history exceeds the target context window, EntroRelay tries the source model or a configured summary model. If the summary call is unavailable, it trims context locally. The transcript remains available in the workspace.
- Open Context to inspect handoff details, branch from a checkpoint, rewind, or merge a branch conclusion. Preview and select text files to restore. Models can also search eligible project history with read-only tools.
- Eligible attachments carry forward when switching Harnesses. Missing, unsupported, and damaged attachments are reported. The composer supports pasting images.
- Manage Skills and MCP in Settings. Import standalone configurations, assign extensions globally or per Harness, and override them per project. Review source changes and resolve conflicts in the app.
- Open files from chats and tool activity in right-side tabs, jump to cited lines, and browse project files or Git changes.
- Fixed a session lock when changing the API provider on a live DeepSeek conversation.

## 0.9.0-beta.1

- Migrated the desktop UI and native session backend to Rust on Tauri 2. Both Windows x64 packages include DeepSeek Harness, ZCode, Kimi Code, OpenCode, and Codex CLI.
- EntroRelay carries a chat across Harnesses inside the workspace. Model and Harness selections are independent, and full transcripts are stored separately from compacted resume context. Standalone history sync and its blueprint have been removed.
- The shared API providers page offers 17 presets, custom providers, and import from standalone Harnesses. All five Harnesses can use saved API providers. Native account sign-in is scoped to its own Harness.
- The model picker supports provider filters, search, and favorites. The composer shows Harness-specific permission modes and remembers them per chat. A selection takes effect before the next turn.
- Usage statistics provide date, Harness, provider, and model filters, a trend chart, request details, and provider and model summaries. Missing measurements are left blank. The dashboard does not estimate billing costs.
- Refined the reasoning control, composer focus, collapsible tool activity, accents, and sidebar controls. File and web preview annotations can be brought into the chat.

## 0.8.1-beta.1

- Added the EntroRelay sync blueprint. Connect an entire Harness, a project, or a chat to the EntroTect workspace or a standalone Harness. Project and chat rules can override inherited connections.
- Move sender nodes and open each node's own source card to its right. Keep multiple cards open and browse, search, or review origins in each one independently.
- First launch offers an import entry point. Background sync follows enabled connections. Sync copies are identified by native session IDs, and older chats with uncertain origins can be reviewed by chat, project, or Harness.
- Continue a linked chat from either endpoint. If both endpoints add new turns, compare the branches and choose which to keep. Repeated saves to the same standalone Codex profile reuse the destination thread.
- Codex and Kimi Code can reuse standalone sign-in while keeping workspace chat history in separate runtime directories. A connection can publish those chats to the standalone client.

## 0.8.0-beta.2

- Added an English interface for EntroTect and its EntroRelay workflows. Choose Follow system, Simplified Chinese, or English in Settings and connections → General → Interface language. The change takes effect when you save.
- Localized the workspace, project sidebar, history sync, usage, connection settings, updates, and app messages. Existing chat content, native Harness output, and resume context retain their original language.
- Added a full English README, an English changelog, and bilingual Beta release notes.

## 0.8.0-beta.1

- First public Windows x64 beta of EntroTect and EntroRelay under Apache-2.0. The installer and portable ZIP include DeepSeek Harness, ZCode, Kimi Code, OpenCode, and Codex CLI.
- Switch Harnesses between turns with EntroRelay. Keep full chat archives alongside compacted resume context, and choose sync targets per project or chat.
- Browse project files, Git diffs, and web pages in the sidebar. Open referenced files at their line numbers.
- Reuse warm Harness processes and pause tasks through native cancellation. Reduce project list renders during streaming and skip history scans when there are no selected sync targets.
- The Windows installer supports signed updates from the GitHub Beta channel.
