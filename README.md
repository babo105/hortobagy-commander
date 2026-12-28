# Hortobágy Commander

[Magyarul](README.hu.md)

A two panel file manager in Rust that looks and works like the DOS classic: blue panels, F-keys, a command line
below, and nothing in the way. It runs on Windows and macOS, in two forms that show the same screen:

- `hc` runs in a terminal;
- `hc-gui` runs in its own window, with bitmap fonts and the VGA colours.

## What it does

- Copy, move, rename, delete, select, compare, find; quick view, tree and info panels.
- Viewer (F3) and editor (F4) for UTF-8, Windows-1250, DOS 852 and 437 and UTF-16 text; hex view.
- Commands run in a pseudo terminal; their output stays behind the panels (Ctrl-O).
- Archives open like directories (zip, 7z, tar, tar.gz; gz to read): copy in and out, view, edit, rename, delete.
  Changes go to a new file that replaces the old one only when it is complete.
- Alt-F5 compresses on all processor cores, Alt-F6 decompresses.
- User menu (`nc.mnu`) and commands by file extension (`nc.ext`).

F1 lists every key. Hold down Alt, Ctrl or Shift to see what F1-F10 do with it.
Without function keys: `Esc 1` ... `Esc 0` stand for F1 ... F10 and `Esc x` for Alt-x.

Deleting is final; nothing goes to the recycle bin. Archives with passwords and rar files are not supported.

## Install

Take the archive for your system from the Releases page. If Windows SmartScreen asks, choose
More info, Run anyway; if a Mac refuses to start the program, allow it under System Settings, Privacy & Security.

Settings are in `%APPDATA%\Hortobagy Commander`, on a Mac in `~/Library/Application Support/Hortobagy Commander`.

## Build

    cargo build --release
    cargo test

`scripts/build-mac.sh` makes universal Mac programs and an application bundle.

| Directory | Content |
|---|---|
| `crates/core` | Panels, file operations, archives, viewer, editor, menus. Handles all keys and draws a character screen. |
| `crates/tui` | Shows that screen in a terminal (crossterm). |
| `crates/gui` | Shows it in a window (winit, softbuffer). |

To release: set the version in `Cargo.toml` (1.0.0) and `VERSION` in `crates/core/src/lib.rs` (1.0a), then start
the Release workflow on the Actions page (Run workflow) or push the tag `v1.0a`. It builds the Windows and Mac programs,
signs them if [signing](docs/signing.md) is set up, and publishes them. With signing set up, only the button on `main`
works.

## Licence

GPL, version 3 or any later version; see [LICENSE](LICENSE). You may use, change and share the program, and whoever
passes it on has to pass on the source under the same terms.

The bitmap fonts were made from Terminus Font (SIL Open Font License 1.1, see
[FONT-LICENSE.txt](crates/gui/assets/FONT-LICENSE.txt)).

Inspired by Norton Commander. This project has no connection with the owner of the Norton trademark.
