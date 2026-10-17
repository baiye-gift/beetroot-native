# Native Refinement Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Repair notes and profile relocation while refining the native settings UI and rounding the window.

**Architecture:** Keep Slint presentation in ui/main.slint and Windows integration in platform/win.rs. Add a small profile_location module; reuse Store snapshots and the existing gated data worker for copying, then restart into the validated location.

**Tech Stack:** Rust 1.95, Slint 1.18.1 software renderer, SQLite, Windows APIs.

**Spec:** docs/superpowers/specs/2026-10-18-native-refinement.md

## Global Constraints

- Retain Rust/Slint, main layout, existing themes, user history and saved settings.
- No AI, WebView, background polling or continuous effects.
- Preserve original data directory during relocation. Never merge into a nonempty target.
- CLI --profile test instances must never alter the default profile pointer.

## Review Focus

- Clicking the middle of the note editor must accept text; saving and reopening must retain it, and clearing must persist.
- Migrating into nonempty or nested directories must fail without modifying source records or unrelated target files.
- A failed image copy or unavailable configured directory must not silently create an empty replacement history.
- Preference controls and Save must remain reachable at 640×360 in light and dark themes.
- Rounded corners must persist across resize without a background timer.

### Task 1: Notes

**Files:** ui/main.slint, src/main.rs UI acceptance.

- [x] Add pointer/key regression for type, save, reopen and clear.
- [x] Run against the old editor and confirm failure.
- [x] Give TextEdit explicit full-size geometry, placeholder and focus; verify regression and frozen identity behavior.

### Task 2: Profile relocation

**Files:** src/profile_location.rs (new), src/store.rs, src/lib.rs, src/main.rs, src/platform/win.rs.

**Interfaces:** Store::copy_profile_to(&Path) -> store::Result<PathBuf>; profile_location::{read,write}(&Path,...); platform::pick_folder_owned(&str,isize) -> Result<Option<PathBuf>,String>.

- [x] Add failing tests for self-contained copying, preserved source, nonempty/nested rejection, pointer round-trip and invalid/unavailable targets.
- [x] Implement snapshot copying, validated pointer selection and restart waiting; use the gated data worker and rollback pointer on spawn failure.
- [x] Verify unit suite and an isolated process restart; do not migrate the user's data without their choosing a destination.

### Task 3: Presentation and delivery

**Files:** ui/main.slint, src/platform/win.rs, DESIGN.md, UX-CONTRACT.md, package version/launcher.

- [x] Replace the long settings form with General / Appearance / Data / About categories and grouped cards; keep controls and explicit Save.
- [x] Apply native round corners, test resize; only use system backdrop if compatible with the current renderer.
- [x] Update pointer acceptance for real controls and inspect rendered main, note, settings categories and small-window views in both themes.
- [x] Run full unit/UI/runtime checks, build/install 0.2.3, preserve data/preferences/rollback, and verify the desktop entry.


