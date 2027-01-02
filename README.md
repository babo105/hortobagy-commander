# Hortobágy Commander

[Magyarul](README.hu.md)

A two panel file manager in Rust that looks and works like the DOS classic: blue panels, F-keys, a command line
below, and nothing in the way. It runs on Windows, macOS and Linux, in two forms that show the same screen:

- `hc` runs in a terminal;
- `hc-gui` runs in its own window, with bitmap fonts and the VGA colours.

![Copying files, quick view of a picture, Turbo Pascal, COBOL and a PDF, and opening an encrypted container](docs/images/demo.gif)

| | |
|---|---|
| ![Two panels; the right one shows a COBOL source in colours](docs/images/source.png) | ![A photo in the quick view](docs/images/picture.png) |
| ![Two versions of a file side by side](docs/images/compare.png) | ![Choosing the amber monitor theme](docs/images/colors.png) |

## What it does

- Copy, move, rename, delete, select, compare; tree and info panels. The info panel shows and edits a note about the
  directory, the `dirinfo` file.
- Copying goes on in the background while you work: a queue, pause and go on (Ctrl-F10).
- Quick view (Ctrl-Q) of texts, pictures, sounds, archives and directories, also inside archives and on servers.
- Source files in the colours of the old Borland editors, in quick view and in the viewer: 40 languages from Turbo Pascal
  and Turbo C through COBOL, PL/I, JCL, RPG and TAL to Rust, React and Dart. [New ones](docs/languages.md) are small text
  files.
- Search for names and texts on all processor cores, in archives too, with regular expressions. The result opens as a
  panel, and its files can be copied, renamed or deleted together.
- Renaming many files by a pattern, with counters, dates and regular expressions; you see the new names first, and can
  take it back (Shift-F2).
- F8 deletes to the Recycle Bin or Trash, Shift-F8 for good; the Options menu turns the two around.
- Viewer (F3) and editor (F4) for UTF-8, Windows-1250, DOS 852 and 437 and UTF-16 text; hex view.
- Hex editor for files of any size (Shift-F3), and comparison of two files by lines or bytes (Shift-F7).
- F3 shows pictures (svg, ico, png, jpg, gif, bmp, webp) and plays music (mp3, flac, ogg, wav, m4a, aac, aiff) with a
  spectrum. Space in the quick view starts and stops a song, too.
- Pictures are sharp in the terminal as well: with Sixel (Windows Terminal 1.22, iTerm2, WezTerm, foot, xterm) or the
  Kitty protocol, and in the classic Windows console window. Elsewhere they are made of characters. If a terminal gets
  it wrong, set `HC_PICTURES` to `blocks`, `sixel` or `kitty`.
- F3 and the quick view show documents page by page: PDF, Excel (xlsx, xls) and Word (docx). F4 shows their text, also
  that of old Word files (doc, rtf). This is a viewer: charts are missing, and Word pages have a simple layout.
- Color themes, from the classic blue to an amber monitor, and your own 16 colors.
- Commands run in a pseudo terminal; their output stays behind the panels (Ctrl-O).
- Archives open like directories (zip, 7z, tar, tar.gz; gz to read): copy in and out, view, edit, rename, delete.
  Changes go to a new file that replaces the old one only when it is complete.
- Alt-F5 compresses on all processor cores, Alt-F6 decompresses. Zip and 7z can have a password (AES-256).
- [Encrypted containers](#encrypted-containers) open like directories: one file that hides names, sizes, times and even
  the number of the files in it.
- SFTP servers in the panels (Ctrl-F9): copy, move, view and edit as in any directory. See [SFTP](#sftp).
- Ctrl-F8 synchronizes two directories, by time or by content, also with a server. You see every step before it starts.
- File attributes and time, splitting and joining, checksums (SHA-256, SHA-512, SHA-1, MD5, CRC32, BLAKE3).
- [Plugins](docs/plugins.md) in WebAssembly open more archives and show more files. They run in a sandbox: they see the
  bytes of one file, and nothing else.
- User menu (`hc.mnu`) and commands by file extension (`hc.ext`). The old names `nc.mnu` and `nc.ext` work, too.

F1 lists every key. Hold down Alt, Ctrl or Shift to see what F1-F10 do with it.
Without function keys: `Esc 1` ... `Esc 0` stand for F1 ... F10 and `Esc x` for Alt-x.

Not supported: rar files, archives inside archives, and archives on a server (copy them here first).

### SFTP

Type `user@host:port/path`, or a name from `~/.ssh/config`. The program uses the keys and the user name given there,
ssh-agent (on Windows also Pageant), then asks for a password. It shows the fingerprint of an unknown server, keeps
accepted ones in `~/.ssh/known_hosts`, and refuses a server whose key has changed. Passwords stay in memory only.
`ProxyJump` and `ProxyCommand` are not supported.

### Encrypted containers

Ctrl-T (Files, Encrypted container) makes a `.hcv` file or opens one; Enter on it asks for the password and shows the files in the panel.
The drive menu (Alt-F1, Alt-F2) opens containers in either panel, like a drive.

- AES-256-GCM for everything, Argon2id (1 GiB) for the password, optionally with a key file, and a recovery key to
  write down.
- Others can be let in by their public key. That uses X-Wing (ML-KEM-768 with X25519), so recorded containers stay
  closed to a future quantum computer, too.
- Every file has its own key. Deleting destroys it: not even the password brings the file back. Copies of the container
  made earlier still hold it.
- Viewing and editing put nothing readable on the disk, though the system may still swap memory out. The container
  closes when no panel shows it, and after 15 minutes without a key.
- The format has a version and is [described](docs/vault.md); `scripts/vault-read.py` is a second, independent reader.
  No outside expert has audited it yet.

## Install

On Windows, with winget:

    winget install babo105.HortobagyCommander

On a Mac, with [Homebrew](https://brew.sh):

    brew install babo105/tap/hortobagy-commander

Then `hc` starts it in a terminal, and `hc-gui` in its own window. `winget upgrade` and `brew upgrade` bring the new versions.

Or take the archive for your system from the [Releases page](https://github.com/babo105/hortobagy-commander/releases).
The Windows programs are signed by iLocking Kft. If Windows SmartScreen still asks, choose More info, Run anyway. If a
Mac refuses to start the program, allow it under System Settings, Privacy & Security.

The Linux package, available since 1.0f, is for 64-bit Intel and AMD computers with glibc 2.35 or newer (Ubuntu 22.04, Debian 12)
and needs the ALSA library (`libasound2`), and `hc-gui` on X11 also `libxkbcommon-x11-0`.

Keep the `plugins` directory beside the programs: the document viewers are in it. It also has two small examples, for Doom
WAD archives and dBASE tables.

Settings are in `%APPDATA%\Hortobagy Commander`, on a Mac in `~/Library/Application Support/Hortobagy Commander`,
on Linux in `~/.config/hortobagy-commander`.

The [wiki](https://github.com/babo105/hortobagy-commander/wiki) explains how to use it.

## Build

    cargo build --release
    cargo test

On Linux the headers of ALSA are needed (`libasound2-dev`).

`scripts/build-mac.sh` makes universal Mac programs and an application bundle.

| Directory | Content |
|---|---|
| `crates/core` | Panels, file operations, archives, viewer, editor, menus. Handles all keys and draws a character screen. |
| `crates/vault` | The encrypted container, without any user interface. |
| `crates/tui` | Shows that screen in a terminal (crossterm). |
| `crates/gui` | Shows it in a window (winit, softbuffer). |
| `plugins` | The plugins and their Rust library. `scripts/build-plugins.sh` builds them. |

To release: set the version in `Cargo.toml` (1.0.5) and `VERSION` in `crates/core/src/lib.rs` (1.0f), then start
the Release workflow on the Actions page (Run workflow) or push the tag `v1.0f`. It builds the programs for Windows, Mac and
Linux, signs those for Windows and Mac if [signing](docs/signing.md) is set up, and publishes them. With signing set
up, only the button on `main` works. The tests run in the pull request; the release repeats them only if exactly this
code was not tested there.

After a release, the [Homebrew tap](https://github.com/babo105/homebrew-tap) follows by itself within a day. winget needs a
pull request to [winget-pkgs](https://github.com/microsoft/winget-pkgs) with the new version, address and SHA-256.

## Taking part

Bugs and ideas are welcome as [issues](https://github.com/babo105/hortobagy-commander/issues). Pull requests can be opened
by invited collaborators: see [CONTRIBUTING.md](CONTRIBUTING.md). Please report security problems [privately](SECURITY.md).

## Licence

GPL, version 3 or any later version; see [LICENSE](LICENSE). You may use, change and share the program, and whoever
passes it on has to pass on the source under the same terms.

The bitmap fonts were made from Terminus Font (SIL Open Font License 1.1, see
[FONT-LICENSE.txt](crates/gui/assets/FONT-LICENSE.txt)).

Inspired by Norton Commander. This project has no connection with the owner of the Norton trademark.
