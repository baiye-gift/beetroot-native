# Native refinement

Keep Rust/Slint and the existing main-window layout, history and themes. Repair the unusable note editor, let users change their data directory, and refine settings and window shape. Resource use remains a priority; glass is optional, not required.

Notes must offer an obvious full-size editable area, save against the frozen record, reopen the saved text and support clearing it. Preserve the existing draft/save/cancel behavior.

Settings use four categories: General, Appearance, Data and About. Reuse theme colors and standard native widgets, with clear headings, descriptions, spacing and card groups. Keep explicit Save for preferences. Current Chinese locale remains authoritative.

Changing data directory copies SQLite history, owned images and saved settings into a selected empty local folder, validates the copy, then switches the default profile pointer and restarts. Preserve the original directory. Failed copying or switching must retain the working source and binding. Explicit --profile instances cannot change the default location. Data operations reuse capture pause, drain and mutation gates.

Round the native main window using Windows support and preserve the shape after resizing. Explore a system backdrop only if it works with the software renderer without adding continuous rendering or changing the renderer. A polished solid surface is acceptable.
