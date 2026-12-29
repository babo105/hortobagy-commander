# Plugins

A plugin is one WebAssembly file. It can do three things:

- open files as **archives**: Enter shows their contents in the panel, and F3 and F5 take files out (read only);
- **show** files: F3 displays the text that the plugin makes of them. Alt-F3 shows the file as it is;
- show the **pages** of documents: F3 and the quick view display the drawings that the plugin makes of them.

The plugins that come with the program are in the `plugins` directory beside it and work at once. To add one, copy its
`.wasm` file there, or to the `plugins` directory next to `hc.ini`; there is no need to restart. If both have a file of the
same name, the one beside the program counts. On a Mac the plugins are inside the application, too. The menu item Commands,
Plugins shows these directories, the plugins, and what is wrong with those that cannot be used.

| Plugin | |
|---|---|
| `pdf.wasm` | PDF: the pages as they are, and their text. The work is done by [hayro](https://github.com/LaurenzV/hayro). A document with a password is not opened. |
| `excel.wasm` | xlsx, xls: the sheets as tables, with number formats, colours and merged cells, and as text. No charts and pictures. Large sheets are cut into pages of 200 rows. |
| `word.wasm` | docx: pages with styles, lists, tables and pictures, in a simple layout, so pages do not end where they do in Word. docx, doc (since Word 6) and rtf as text. |
| `wad.wasm` | Opens the WAD files of Doom as archives. |
| `dbf.wasm` | Shows dBASE tables. |

Zip, 7z, tar and gz files always stay with the program. `hc.ext` rules come before archive plugins.

## What a plugin can reach

It gets the length and the bytes of the one file it is asked about, and gives bytes back. It has no access to other
files, the network, the clock or the environment, and its memory is limited to 1 GB. Esc stops it at any time. The
program checks the names that it gives: nothing is unpacked outside the target directory.

A plugin can still lie about what is in a file, so take plugins from people you trust.

## The interface (version 1)

All functions that the program offers are in the import module `hc`. Addresses and lengths are in bytes, in the memory
that the plugin exports.

| Import | |
|---|---|
| `size() -> i64` | Length of the file. |
| `read(offset: i64, to: i32, len: i32) -> i32` | Reads up to `len` bytes; gives how many were read. Fewer only at the end of the file. |
| `write(from: i32, len: i32)` | The next part of the output. |
| `fail(text: i32, len: i32)` | Stops the plugin with a message (UTF-8) for the user. It does not return. |

| Export | |
|---|---|
| `memory` | |
| `hc_abi() -> i32` | Gives 1. |
| `hc_info()` | Writes lines of `key=value`: `name`, and masks separated by `;` in one or more of `archives`, `views` and `pages`. There is no file yet: its size is 0. |
| `hc_list()` | For `archives`. Writes a line for every file: `size time kind name`. |
| `hc_extract(index: i32)` | For `archives`. Writes the contents of the file in line `index` of the list, counted from 0. |
| `hc_view()` | For `views`. Writes the text to show, in UTF-8. |
| `hc_pages()` | For `pages`. Writes a line for every page: its title, or nothing. |
| `hc_page(index: i32)` | For `pages`. Writes one page, counted from 0: an SVG drawing, or a PNG, JPEG, GIF, BMP or WebP picture. |

In the list, the time is in seconds since 1970, or 0 if it is not known; the kind is `-` for a file and `d` for a
directory; the name may contain spaces, and `/` between directories. Directories need no line of their own unless they
are empty.

    1234 0 - PLAYPAL.lmp
    20 1700000000 - docs/read me.txt
    0 0 d empty

The program keeps the memory of a plugin while it works on one file, so `hc_extract` may use what `hc_list` has found.
`hc_extract` and `hc_page` can be called many times, for any index.

In drawings, a unit should be a point (1/72 inch) with letters of about 11 units: the program chooses the first size by
that. Text can use the fonts of the computer; a drawing cannot reach files or addresses, so pictures have to be in it as
`data:` addresses. What stays transparent is white. Terminals without real pixels show the text of `hc_view` instead, so a
plugin with `pages` should have `views`, too.

## An example in Rust

[plugins/sdk](../plugins/sdk/src/lib.rs) wraps the interface. This is a whole plugin:

```rust
hc_plugin::plugin!("name=Backwards\nviews=*.rev\n");

#[unsafe(no_mangle)]
extern "C" fn hc_view() {
    let mut b = hc_plugin::read(0, 1 << 20);
    b.reverse();
    hc_plugin::write(b);
}
```

[plugins/wad](../plugins/wad/src/lib.rs) is a small example for archives, [plugins/dbf](../plugins/dbf/src/lib.rs) for text,
and [plugins/excel](../plugins/excel/src/lib.rs) for pages. `scripts/build-plugins.sh` builds them all; it needs `rustup target add wasm32-unknown-unknown`. Any language that
makes WebAssembly without WASI will do.
