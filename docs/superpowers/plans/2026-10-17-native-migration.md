# Beetroot Native Implementation Plan

> **For agentic workers:** Apply test-driven implementation and independent final review. Continue all tasks without another approval checkpoint: the user explicitly said to continue the selected migration and objected to stopping at the prototype.

**Goal:** A working, low-memory Windows clipboard application retaining Rust and the approved Beetroot layout, with no AI or WebView.

**Architecture:** Native Windows listener/hotkey/tray thread produces typed events; SQLite storage owns an independent profile; Slint owns only presentation and bounded history models. Long OCR and image work run outside the UI event loop. Production history is imported read-only into the new profile with a native backup, never modified in place.

**Tech Stack:** Rust 1.95, Slint 1.18.1/software renderer, Windows 0.58, arboard 3.7, rusqlite 0.31.

**Spec:** User decisions in this chat: retain Rust, native UI, existing style/layout, remove AI, lower memory while retaining performance.

## Global constraints
- New dedicated source repository `native-beetroot`, branch `codex/native-ui`; preserve the prototype and old installation.
- No AI, Tauri, WebView, updater, network synchronization or telemetry.
- Event-driven clipboard listener; no periodic clipboard polling. Lazy image preview/OCR.
- Never send test paste keys into an uncontrolled foreground application.
- Do not write to the old database; import through read-only SQLite and owned image copies.

## Review focus
- Clipboard locks, exclusion markers and capture pause races must fail closed.
- Deduplication must preserve favorites/notes; pruning must preserve favorites and only remove owned image files.
- A stale/invalid foreground target or held modifiers must result in copy-only, never a misplaced paste.
- Settings, hotkey registration failures and corrupt imports must not destroy the previous working state.
- Hidden UI, modal keyboard focus, image release and UI model sizes must not create idle work or unbounded retention.

## Tasks
1. [x] Storage/settings: real empty profile, deduplicated capture, favorites, notes, deletion/pruning, backup/export/import and old-history migration. Interfaces in `src/commands.rs`; tested with independent temporary real SQLite databases.
2. [x] Windows integration: listener, text/HTML/PNG, privacy markers, source metadata, suppression of own writes, hotkey, native tray, single instance, foreground-safe paste and native file pickers. Pure policy tests; runtime tests use only owned windows and reversible clipboard preservation.
3. [x] UI integration: preserve main layout; Enter/double-click paste, explicit preview, keyboard shortcuts, delete/notes, pause and quit; settings for hotkey/history/theme/fonts/paste mode/autostart plus backup/import/export; local text tools and on-demand OCR. Modal focus must not leak into search.
4. [x] Runtime acceptance: controlled end-to-end capture/paste and restart tests; source/history import tests; screenshots and full library tests; default and hidden memory/CPU sampling; fresh independent review and required fixes.
5. [x] Delivery: runnable native build, licenses and source, versioned local installation with rollback; preserve old history and only switch existing startup/shortcut after the runnable replacement passes checks.

## Execution record
Ruling: use a dedicated new Git repository copied from the approved prototype rather than an unrelated empty parent worktree. This preserves both previous deliverables and the old source modifications without resetting or copying unrelated files.
Ruling: independent storage and Windows modules are delegated in parallel under dispatching-parallel-agents; the primary worker owns UI, integration, verification and final packaging. The module contracts are fixed before delegation.

Completed: 99 library tests and 17 explicit owned-window runtime checks passed. Actual Slint capture/hotkey/Enter/paste/hide and process restart persistence passed; Windows OCR returned text from an owned fixture. The independent integration review's four findings were fixed and re-reviewed.
Runtime acceptance additionally caught and fixed background-show focus timing, asynchronous foreground/focus restoration, duplicate clipboard sequence notifications, and Windows format synthesis after CloseClipboard. The final helper preserves native clipboard data formats on a message-pumping thread, validates HGLOBAL payload hashes after restoration, and never injects input without owned-process/foreground checks.
The 500-record software-renderer benchmark measured 35.37-35.46 MiB private working set while visible and 34.18-34.20 MiB hidden, one process. No forced working-set trimming was used.
Installed the verified native executable in a versioned application folder. Imported legacy history read-only; source database hash stayed unchanged. Preserved the old executable by hash, the old data and an independent rollback snapshot. Preserved enabled login startup, switched its entry to the native executable, and selected Ctrl+Alt+V because the prior key is registered by another component.
The public Desktop/Start Menu links are write-protected. Their bytes were preserved; a small, inspectable Rust launcher at the previous EXE path opens the native version. The original EXE is retained separately, and rollback restores it. Both existing launch paths were verified to open a single native process. Rollback syntax and preconditions were checked; it was not executed against the user's live history.
Chinese IME composition, multiple monitor DPI, accessibility readers and third-party elevated applications remain manual acceptance surfaces. Defender is disabled on this host, so no antivirus pass is claimed.
