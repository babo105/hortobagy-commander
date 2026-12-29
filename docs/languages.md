# Languages of the coloured view

Quick view (Ctrl-Q) and the viewer (F3) colour source files. Each language is a small text file. The built-in ones are
in [`crates/core/languages`](../crates/core/languages). To add a language or change one, put a file with the extension
`.lang` into a `languages` directory beside the program, or next to `hc.ini`, and start the program again. The latter is:

- Windows: `%APPDATA%\Hortobagy Commander\languages`
- macOS: `~/Library/Application Support/Hortobagy Commander/languages`

Your files win over the built-in ones for the same file names, and those beside the program win over all. A file with a mistake is left out.

```
# My Pascal knows two more words.
name = My Pascal
like = Pascal
files = *.pas *.turtle
words = forward turtle
```

Each line is `setting = values`, with blanks between the values. Lines that start with `#` are notes. A setting can stand
in several lines.

| Setting | Meaning |
|---|---|
| `name` | Name of the language, shown by the viewer. Needed. |
| `like` | Takes over the settings of another language. Stands before the other settings except `name` and `files`. |
| `files` | `*.ext` or whole names, in any case. |
| `scripts` | Programs in the `#!` line of files without a known name. |
| `case = any` | Capital and small letters are the same in words. |
| `words` | Reserved words. |
| `comment`, `string`, `directive`, `title` | Beginning and end, see below. |
| `letters` | More characters that belong to words, such as `-` in COBOL. |
| `numbers` | Characters in front of numbers, such as `$` in Pascal. |
| `digits` | Characters inside of numbers. |
| `character` | Quote and escape of a single character, for languages where the quote has another use, too (Rust). |
| `keys` | A word in front of this character is a key (`:` in YAML). |
| `assembler` | Words that begin and end a part in assembler. |
| `margins = 6 72` | Only what is behind column 6 and up to column 72 is code. Lines with letters in the first 6 columns are free format. |
| `commands = yes` | Words count only if they stand alone (MUMPS). |
| `tags = yes` | Tags in the code, as in React. |
| `markup = yes` | The file is a page with tags. |
| `inside` | Another language in a page: `script JavaScript` for a tag, `<?php ?> PHP code` for marks. |

`comment`, `string`, `directive` and `title` take the beginning and the end. Without an end they go to the end of the
line. A third character is the escape. These words can follow:

| Word | Meaning |
|---|---|
| `lines` | Goes on in the next line. Comments with an end always do. |
| `line` | A comment that ends with its line at the latest. |
| `nested` | Can stand inside itself. |
| `first` | Only as the first thing in a line. |
| `blank` | Only after a blank. |
| `@7` | Only in column 7. |
| `escape` | A `\` at the end of the line takes the next line along. |
| `word` | Only the beginning is coloured. |
