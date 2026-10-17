# Native design contract

The approved direction preserves Beetroot's existing style and layout. `ui/main.slint` is the canonical presentation source; its `Theme` global and `ui/themes.json` define all colors. The default uses warm near-black surfaces, muted cream text and pink accents. Body text is 13 logical pixels and user configurable. Main window prefers 760 × 560, minimum 640 × 360; Windows scaling remains enabled.

Search occupies the first row, filters and source selector the second, history the flexible center, and actions the footer. History rows are virtualized. Full images exist only while previewing, and are released when closing or hiding. Hidden windows disable text focus and caret activity. Images and OCR are loaded on demand; there are no decorative animations or background rendering timers.

The existing SVG icons and nine themes are retained. Standard Slint inputs supply editable text, IME and accessible widget semantics. All actions have labels; selected state uses background plus accent. Settings stay in the same window, with a scrolling form and native owned file dialogs.
