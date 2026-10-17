# Interaction contract

- Opening via the registered global hotkey saves the target window, clears search/filter and selects the newest item. Opening from the tray allows copy; it does not invent a paste target.
- Enter/double-click writes the selected record and attempts paste only to the saved, validated target. Explicit Copy never injects input. Esc/close hides; the tray Quit action exits.
- Background capture preserves an active selection. Preview, note and tool dialogs freeze the record identity; asynchronous OCR also checks the modal generation before changing a preview.
- Data import/export/backup pause capture, drain pending writes and gate all mutations. Quit is deferred while the data operation is active; final shutdown joins its worker.
- Errors appear in the modal/footer; failed hotkey replacement retains the previous registration. Failed imports preserve existing rows and clean newly staged owned images.
- HotkeyInput owns shortcut entry: pointer activation or Enter starts focused key capture, modifier-only input waits, Esc cancels the recording without closing settings, and Tab leaves it. Capture updates only the settings draft; Save validates through platform::parse_hotkey and atomically replaces the native registration. It never pastes clipboard text or installs a keyboard hook. The already-registered chord is recorded through its native hotkey event while the recorder owns foreground focus.
- Imports read the legacy database without writing to it. New history and settings use an independent marked native profile. Backups include owned images; portable archives embed image bytes.
- Notes use the full visible editor area. Save persists against the frozen record, including clearing the note; Cancel discards the draft.
- Settings expose General / Appearance / Data / About with a fixed Save/Cancel footer. Preferences remain drafts until saved. Data relocation copies saved preferences, not an unsaved settings draft.
- The Data page accepts an existing empty local folder, pauses and drains capture, copies and validates history/images/settings, writes the default-location pointer atomically and restarts after the old process exits. The original directory remains intact. A failed child launch restores the previous pointer. Explicit --profile instances cannot alter the default location; an unavailable selected directory produces an error rather than silently creating empty history.
- Clipboard tests must preserve all original formats before mutation and send input only after verifying an owned child process and its current foreground window.

Automated checks cover backend policy and owned-window input flows. Visual snapshots cover main, settings and about. Chinese IME composition, alternate-monitor scaling, accessibility readers and third-party elevated target applications require interactive acceptance on those surfaces.
