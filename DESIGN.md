# Native design contract

The approved direction preserves Beetroot's existing style and layout. `ui/main.slint` is the canonical presentation source; its `Theme` global and `ui/themes.json` define all colors. The default uses warm near-black surfaces, muted cream text and pink accents. Body text is 13 logical pixels and user configurable. Main window prefers 760 × 560, minimum 640 × 360; Windows scaling remains enabled.

Search occupies the first row, filters and source selector the second, history the flexible center, and actions the footer. History rows are virtualized. Full images exist only while previewing, and are released when closing or hiding. Hidden windows disable text focus and caret activity. Images and OCR are loaded on demand; there are no decorative animations or background rendering timers.

The existing SVG icons and nine themes are retained. Standard Slint inputs supply editable text, IME and accessible widget semantics. All actions have labels; selected state uses background plus accent. Settings stay in the same window, with General / Appearance / Data / About navigation, grouped scrolling cards and a fixed Save/Cancel footer. Notes have an explicitly sized full-area TextEdit and their own Save/Cancel footer. File and folder dialogs are owned by the main native window.

Windows round-corner preference and a native rounded window region shape the frameless window. The region updates on show and resize, with no recurring timer, and is cleared when maximized. This version keeps an opaque software-rendered surface; it does not enable a glass backdrop or change renderers.
