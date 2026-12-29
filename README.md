# XML/JSON Viewer

A standalone XML and JSON editor written in Rust with
[egui](https://github.com/emilk/egui). It runs on **Windows, Linux and
macOS** from a single code base and needs no GTK, Qt or browser runtime:
the executable is self-contained. Python is only needed for the Linux
installer and the fixture generator, not to run the editor.

## Download (Windows, Linux, macOS)

Every tagged release (`v*`) is built by GitHub Actions and published on the
repository's **Releases** page:

- **Windows**: download `xmljson-viewer-windows-x86_64.zip`, extract it
  and run `xmljson-viewer.exe`. Nothing else has to be installed: the
  C runtime is linked statically (`.cargo/config.toml`), so the Visual C++
  Redistributable (`VCRUNTIME140.dll`) is not needed.
  Files can be opened from the menu, by drag-and-drop, or with
  _Open with…_ in Explorer.
- **Linux**: download `xmljson-viewer-linux-x86_64.tar.gz`, extract it
  and run `sh install.sh` from the extracted directory (see
  [Linux installation](#linux-installation)).
- **macOS** (Apple silicon): download
  `xmljson-viewer-macos-arm64.tar.gz` and run `bin/xmljson-viewer`.

Builds for every push and pull request are available as workflow artifacts.

## Building from source

Install Rust with [rustup](https://rustup.rs/), then:

```sh
cargo build --release --locked
./target/release/xmljson-viewer
./target/release/xmljson-viewer example.xml example.json
```

- **Windows**: use the default MSVC toolchain that rustup installs (it
  asks for the Visual Studio C++ Build Tools). No MSYS2 or GTK is needed.
  If you use the GNU toolchain instead, `dlltool.exe` from a MinGW-w64
  distribution must be on `PATH`.
- **Linux**: a C toolchain plus fontconfig headers are needed to build
  (`sudo apt install build-essential pkg-config libfontconfig1-dev` on
  Debian/Ubuntu, `sudo pacman -S --needed base-devel fontconfig` on Arch).
  At runtime the usual desktop libraries (X11 or Wayland, xkbcommon and a
  Vulkan or OpenGL driver) are used.
- **macOS**: Xcode command line tools.

Release builds on Windows do not open a console window.

## Updates

At startup, at most once a day, the viewer asks GitHub in the background
for the latest release (`api.github.com`, nothing else is sent). If a newer
version exists, a bar under the tabs offers **Download…** (opens the release
page), **Skip this version** or **Later**. Network errors are silent.
**Help › Check for updates** checks immediately and reports the result in
the status bar; **Options › Check for updates at startup** turns the
automatic check off. HTTPS uses the operating system's certificate store,
and proxies are taken from the `HTTPS_PROXY`/`ALL_PROXY` environment
variables.

## Startup diagnostics

Every process appends to the shared `startup.log` file in
`%LOCALAPPDATA%\xmljson-viewer\logs` on Windows; each line carries the
process ID, so entries from several windows can be told apart. When the log
grows beyond 1 MiB it is renamed to `startup.old.log` on the next launch.
If that directory is unavailable on Windows, and always on macOS, the
application uses `xmljson-viewer/logs` inside the per-user temporary
directory. On Linux the log goes to `$XDG_STATE_HOME/xmljson-viewer/logs`
(or `~/.local/state/xmljson-viewer/logs`), falling back to
`$XDG_RUNTIME_DIR/xmljson-viewer/logs`; the shared `/tmp` is never used.
On Linux and macOS the log directory is created readable only by its owner.

The log records the application version, OS, architecture, process ID and
startup stages, including single-instance communication, graphics/window
initialization, renderer warnings/errors and (on Windows) unhandled native
exceptions. Startup errors and Rust panics automatically open the log
in Notepad on Windows (the default file viewer on Linux and macOS) and
display an error dialog with the error and log path. If opening the log
fails, the dialog reports that too. Panic logs also include a backtrace.
When reporting a launch failure, attach `startup.log` and the dialog text.
Older `startup-*.log` files from previous versions can be deleted
manually.

### Graphics backend compatibility (Windows & older PCs)

Automatic startup tries a GPU first (DirectX 12 on Windows, the native `wgpu`
backends elsewhere), then OpenGL (`glow`), then a software adapter such as
Microsoft WARP. A temporary software fallback, for example during a remote
desktop session, does not become the default. Older saved renderer preferences
are ignored without requiring any log history or manual cleanup.

If a driver interrupts startup before the graphics context is ready, the next
launch skips that backend. These exclusions are stored in `graphics-renderer`
next to `startup.log`. After a driver update, a successful manual retry clears
the corresponding exclusion. To reset all exclusions, close every viewer
window and rename `graphics-renderer` to `graphics-renderer.bak`.

**Help › About** shows the active graphics backend and, for wgpu, the
adapter and device type. `Cpu` means software rendering even if the backend
says `Dx12`. `IntegratedGpu` and `DiscreteGpu` indicate hardware rendering.
Windows opened together wait only for graphics initialization, not for the
other window to close.

You can also force a specific backend via command-line flag or
`XMLJSON_RENDERER` (`auto`, `wgpu`, `dx12`, `software`, `gl`). Forced
backends are not remembered:

```sh
xmljson-viewer --gl        # Force OpenGL (glow)
xmljson-viewer --dx12      # Force DirectX 12 (prefers a GPU, allows WARP)
xmljson-viewer --software  # Force software rendering (WARP)
```

File contents and command-line paths are not logged routinely, but error or
panic messages can contain paths or other diagnostic details; review logs
before sharing.

If Windows blocks execution before the application starts, or a required
DLL cannot be loaded, no application log or dialog may be produced. Check
Windows Security protection history and Reliability Monitor (`perfmon /rel`)
in that case. These diagnostics do not sign the executable or remove
SmartScreen warnings. Benchmark mode does not create startup logs or dialogs.

## Features

- Independent tabs, undo/redo, line numbers, syntax colors (JSON and XML),
  cursor position, and a resizable tree panel. Drag the divider to set its
  width (160–1200 points, default 400). The viewer remembers it across
  restarts and temporarily narrows the tree to keep the editor visible.
  Middle-click a tab's name to close it, like **Close tab** (a tab with
  unsaved edits asks first).
- Hover over a main-menu command or a bottom-bar button for a description and
  its keyboard shortcut (Ctrl on Windows/Linux, Cmd on macOS). Commands
  without a shortcut say so; search-field-only shortcuts include that context.
- Code folding, as in VS Code: JSON objects and arrays and XML elements,
  comments and CDATA that span several lines show an arrow in the gutter
  (the arrow of a folded block is always visible; the others appear when the
  pointer is over the gutter). Clicking it folds the block into its first
  line followed by a `…` marker; clicking the arrow or the marker unfolds it.
  **Edit › Fold / Unfold / Fold all / Unfold all** (also in the editor's
  context menu) work on the block around the caret. Searching, selecting a
  tree item and moving the caret into hidden text unfold what hides it.
  Blocks are found by the same pause-then-analyze pass as the tree, so after
  an edit they follow their lines at once and are refreshed shortly after.
  Folds are not saved with the file.
- Autoscroll: middle-click in the editor or the tree and move the pointer
  away from the marker; the farther it is, the faster the view scrolls
  (vertically and, in the editor, horizontally). Click again or press
  `Escape` to stop. Holding the middle button while dragging also works and
  stops when it is released.
- Several windows: **File › New window**, or right-click a saved tab and
  choose **Move to new window**, to compare documents side by side
  (for example with Win+← / Win+→).
- The first window opens centered. The last window closed saves its normal
  size, position and maximized state in `settings.json`. Closing a minimized
  window keeps its last visible state. On Windows the viewer fits the window
  to the available work area after monitor or scaling changes. On Wayland the
  compositor controls placement.
- Open multiple files through the menu, command-line arguments, or
  drag-and-drop.
- Open a `.zip` the same way: the viewer counts its text documents and asks
  whether to open all of them (up to 200) or only the ones you pick. Each
  opens in its own tab. Entries are read in memory and never extracted to
  disk; binary, encrypted and oversized entries (over 32 MB each, 128 MB in
  total) are skipped and reported in the status bar.
- Click a tree item to select its source text. `Ctrl+E` selects the element
  at the cursor and reveals its tree path. `Ctrl+L` also expands that node
  and scrolls it into view. Clicking the node's text toggles expansion,
  as does its arrow. Clicking the empty space below the tree selects its
  last row. The tree also supports arrow keys and Enter.
- Right-click a field in the editor or a node in the tree and choose
  **Copy Path** for JSONPath (`$.rooms[0]["nightly.price"]`) or XPath
  (`/Hotels/Hotel[2]/@id`). Array indices start at zero; repeated XML
  elements start at one. Click the attribute name or value for its path.
  Namespaced XML uses `name()` tests so no external prefix bindings are
  needed. Copy Path requires a valid, up-to-date parse.
- **Expand all** / **Collapse all** (status bar) open every branch of the
  tree, or close everything except the roots and their direct children.
- Source ranges handle repeated keys, repeated XML names, array indices,
  numeric object keys, Unicode, CRLF line endings and a UTF-8 byte order
  mark.
- Tree labels distinguish keys, strings, numbers, literals, and XML
  attributes with a high-contrast palette.
- **Options › Theme**: Dark (default), Light, Dracula, Monokai, Nord and
  Solarized Light. Colors are adjusted to keep WCAG contrast for code text,
  and the choice is remembered. On Windows the title bar follows the theme.
- Two-space formatting via **Edit › Format document**, the editor's right-click
  menu or `Ctrl+I`, and explicit XML/JSON parsing.
- **Options › Format on paste** (off by default, remembered between sessions)
  formats JSON or XML pasted into an empty tab or over the entire document.
  Partial pastes and documents that fail to parse are left as pasted.
  If formatting changes the text, `Ctrl+Z` undoes the formatting first,
  then the paste.
- Decode selected escaped content, including XML/JSON `auditData` wrappers,
  HTML entities, and escaped JSON strings. With **Options › Decode files on
  open**, every opened file is decoded and structured automatically; the tab
  is not marked as modified and `Ctrl+Z` restores the original text.
- Right-click a JSON string and choose **Open as XML**, or right-click an XML
  text or CDATA node and choose **Open as JSON** for embedded objects and arrays.
  The decoded payload opens in a new tab without changing the source document.
- Literal search, highlighted matches, a match count, and next/previous
  navigation with wraparound. The **Aa** button next to the search box
  (`Alt+C`) matches case and is on by default; **ab** (`Alt+W`) matches whole
  words only, so `123` does not find `1234` or `A123` (letters, digits and `_`
  are word characters). Both choices are remembered. `Ctrl+F` fills the box
  with the selected text when it fits on one line or, with nothing selected,
  with the word at the caret, and selects it so typing replaces it.
- Replace (`Ctrl+H` or **Edit › Replace**): **Replace** selects the next
  match and replaces it on the next press; **Replace all** changes every
  match as a single undoable edit.
- Save/Save as, dirty indicators, and confirmation before discarding edits.
  When quitting with unsaved tabs, **Save all and quit** saves every modified
  tab (asking for a name for untitled ones) and closes once all saves finish.
  Saving writes a temporary file next to the target and renames it over
  the original in the background. Edits made after a save starts remain
  marked as unsaved.

## Keyboard and mouse shortcuts

On macOS, Cmd replaces Ctrl except where noted. In the application's
confirmation and ZIP-selection dialogs, `Escape` or a click outside the
dialog cancels it.

**Files, tabs and windows**

| Shortcut                                    | Action                                           |
| ------------------------------------------- | ------------------------------------------------ |
| Ctrl+T                                      | New tab                                          |
| Ctrl+W                                      | Close tab (asks first if it has unsaved edits)   |
| Ctrl+Shift+N                                | New window                                       |
| Ctrl+O                                      | Open                                             |
| Ctrl+S / Ctrl+Shift+S                       | Save / Save as                                   |
| Ctrl+Q                                      | Quit                                             |
| Ctrl+Plus (or Ctrl+=) / Ctrl+Minus / Ctrl+0 | Zoom in / zoom out / reset zoom (not remembered) |

**Document and tree**

| Shortcut                    | Action                                                    |
| --------------------------- | --------------------------------------------------------- |
| Ctrl+I                      | Format document                                           |
| Ctrl+E                      | Select the element at the cursor and reveal its tree path |
| Ctrl+L                      | Locate, select, and expand the cursor's node              |
| Ctrl+Shift+[ / Ctrl+Shift+] | Fold / unfold the block at the caret                      |

**Fold all / Unfold all** are available in **Edit** and the editor's
context menu; they have no dedicated keyboard shortcut.

**Search and replace**

| Shortcut                                     | Action                                                                                 |
| -------------------------------------------- | -------------------------------------------------------------------------------------- |
| Ctrl+F                                       | Show search filled with the selection or the word at the caret (in the box: close it)  |
| Ctrl+H or Ctrl+Alt+F (Cmd+Option+F on macOS) | Show search and replace, filled the same way (in the boxes: close them)                |
| Enter in the search box, F3                  | Next match                                                                             |
| Shift+F3                                     | Previous match                                                                         |
| Alt+C (Option+C on macOS)                    | Toggle **Aa**, match case, while search is open                                        |
| Alt+W (Option+W on macOS)                    | Toggle **ab**, match whole word, while search is open                                  |
| Enter in the replace box                     | Replace (same as the **Replace** button)                                               |
| Escape                                       | Close search                                                                           |

While the search or replace box has focus, Ctrl+A, Ctrl+Z and Ctrl+Y act on
that box, and the fold shortcuts do nothing.

**Editor**

| Shortcut                                                 | Action                                                                       |
| -------------------------------------------------------- | ---------------------------------------------------------------------------- |
| Ctrl+A / Ctrl+C / Ctrl+X / Ctrl+V                        | Select all / copy / cut / paste                                              |
| Ctrl+Z / Ctrl+Shift+Z (or Ctrl+Y)                        | Undo / redo                                                                  |
| Arrow keys                                               | Move the caret (with a selection, ← / → go to its start / end)               |
| Ctrl+← / Ctrl+→ (also Alt; Option on macOS)              | Move by word                                                                 |
| Home / End                                               | Start / end of the line                                                      |
| Ctrl+Home / Ctrl+End                                     | Start / end of the document                                                  |
| Page Up / Page Down                                      | Move one page                                                                |
| Shift + any of the moves above                           | Extend the selection                                                         |
| Backspace / Delete                                       | Delete the previous / next character, or the selection                       |
| Ctrl+Backspace / Ctrl+Delete (also Alt; Option on macOS) | Delete the previous / next word                                              |
| Enter                                                    | New line that keeps the current indentation and the line's CRLF or LF ending |
| Tab                                                      | Insert two spaces                                                            |

For word movement and deletion, Ctrl remains Ctrl on macOS; Option also
works. Unlike those actions, document start/end uses Cmd+Home / Cmd+End.

**Tree** (after clicking a row)

| Shortcut | Action                                |
| -------- | ------------------------------------- |
| ↑ / ↓    | Previous / next row                   |
| →        | Expand the row                        |
| ←        | Collapse the row, or go to its parent |
| Enter    | Expand or collapse the row            |

**Mouse**

| Gesture                                    | Action                                                  |
| ------------------------------------------ | ------------------------------------------------------- |
| Click **+** on the tab bar                 | Open a new empty tab (`Ctrl+T`)                         |
| Middle-click a tab's name                  | Close it (asks first if it has unsaved edits)           |
| Right-click a tab                          | Tab menu (**Move to new window**)                       |
| Middle-click in the editor or the tree     | Autoscroll; click again or press `Escape` to stop       |
| Middle-drag in the editor or the tree      | Autoscroll until the button is released                 |
| Click a gutter arrow or a `…` marker       | Fold / unfold that block                                |
| Double-click / triple-click in the editor  | Select the word / the line                              |
| Shift+click in the editor                  | Extend the selection to the click                       |
| Right-click in the editor                  | Undo, clipboard, **Format document** and folding         |
| Right-click a JSON string or XML text node | **Open as XML** / **Open as JSON** (embedded documents) |
| Click a tree row                           | Select its source text and expand or collapse it        |
| Click a tree row's arrow                   | Expand or collapse it only                              |

Some keyboard layouts cannot type `[` or `]` with Shift; the gutter arrows
and the **Edit** menu work on every layout.

## Large documents and limitations

Documents must be UTF-8 and are held in memory in full, in a rope so that
edits do not copy the document. Keystrokes do not parse the document.
After **350 ms** without edits, a snapshot is analyzed by a single
background worker. Obsolete results are cancelled or discarded using each
tab's revision. This is a **full parse after a pause**, not an incremental
parser.

The editor only lays out and colors the lines that are visible. Lines
longer than **4,096 characters** are additionally laid out in horizontal
windows around the viewport, so extremely long single-line JSON can be
opened, scrolled and edited without reformatting it or hiding any text.
XML highlighting carries its lexer state across lines (comments, CDATA,
multi-line tags) and recomputes it only from the edited line onwards.
Folding works on rows: folded lines are skipped, not drawn, and the
foldable blocks come from a lightweight scan of the same snapshot that the
worker analyzes (it is tolerant, so it also finds blocks in text that does
not parse yet).

The tree creates rows on demand. Branches with more than **512 children**
are grouped into expandable blocks. Selection shortcuts open the relevant
block automatically. Only the first root is expanded on initial load.

XML supports multiple-root fragments and undeclared prefixes. If an element
repeats an attribute with the same raw value, the tree shows it once and
warns about the duplicates. Formatting preserves all copies, so the XML
is still not well-formed. Conflicting values remain an error.

The viewer does not validate schemas or resolve custom/external DTD entities.
JSON uses `serde_json`'s depth limit (128); XML is limited to 512 levels. The safety
limit is two million nodes. Parse errors appear in the status bar and at
the top of the tree panel; a stale tree is disabled until it matches the
current text.

XML formatting preserves comments, CDATA, declarations, and prefixes.
When text and elements are mixed, `Ctrl+I` preserves the spaces around
inline tags while indenting the rest of the document. This also works
after decoding and editing XML inside `auditData`. Decode handles
common escaping layers without Python's `unicode_escape` transformation,
which can corrupt Unicode.

Files opened from the file explorer or the command line go to a new tab in
the first window that was opened. Enable **Options › Open files in new
windows** to give each of them its own window instead, or pass
`--new-window` on the command line. Launching the viewer without files
(for example middle-click or Shift+click on its taskbar icon) always opens
a new window. If that first window is closed while
others remain, the next file opens in a new window. Settings are stored in
`settings.json` under `%LOCALAPPDATA%\xmljson-viewer` on Windows,
`~/Library/Application Support/xmljson-viewer` on macOS, and
`$XDG_CONFIG_HOME/xmljson-viewer` (or `~/.config/xmljson-viewer`) on Linux.

## Linux installation

```sh
sh install.sh
```

For a prebuilt Linux archive, extract it and run the same command from the
extracted directory. The installer accepts either a source build in
`target/release` or a prebuilt executable in `bin`.

The default destination is `$XDG_DATA_HOME/xmljson-viewer`, or
`$HOME/.local/share/xmljson-viewer` when `XDG_DATA_HOME` is unset.
An absolute destination may be supplied explicitly:

```sh
sh install.sh "$PWD/dist"
```

Spaces are supported in installation paths. Percent signs, backslashes,
double quotes, dollar signs, backticks, and control characters are rejected
explicitly because they do not work reliably in desktop launcher executable
paths. Use a different absolute destination if needed.

The installer copies the release to `bin/xmljson-viewer`, installs the
README and icon, and generates a `.desktop` file with absolute `Exec` and
`Icon` paths for that destination. It refuses to overwrite an already
installed binary. It does not register MIME defaults or change existing
applications. The source `.desktop` is a path-independent template; use
the generated one for launching an installation.

Copy the generated `xmljson-viewer.desktop` to your desktop or
`$XDG_DATA_HOME/applications` (default `$HOME/.local/share/applications`)
to make it discoverable.

The application ID is **`io.github.xmljsonviewer.Viewer`**. The icon is
embedded in the Windows executable and also installed as a PNG for desktop
launchers. A project license has not been selected yet.

## Validation

```sh
cargo test --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
```

The tests need no display. Besides the parser, lexer and editor unit
tests, they drive the application logic headlessly: tabs, Unicode source
ranges, lazy groups, search, coalescing 100 edits into one parse, Decode,
undo/redo, safe saving, close confirmation, folding, middle-click on tabs and
autoscroll, and rendering complete frames of a large XML document with a long
line.

## Reproducible measurements

```sh
python3 tools/benchmark.py --generate bench-data --rows 20000
./target/release/xmljson-viewer --benchmark bench-data/sample.json 5
```

The parse-only helper reports a mean over the requested iterations and,
on Linux, the peak resident memory. On Windows, run it from a debug build
(`cargo run -- --benchmark …`) because release builds have no console.
Synthetic fixtures can be generated locally; no user documents are
included. Results depend on hardware, document shape and expansion state.
