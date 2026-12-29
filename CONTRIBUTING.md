# Contributing

Bug reports and ideas are welcome as [issues](https://github.com/babo105/hortobagy-commander/issues), in English or
Hungarian.

Only collaborators, whom the maintainer invites, can open pull requests. If you would like to change something, describe it
in an issue first. The licence lets you change your own copy in any case.

The aim is a program that behaves like the DOS classic. New features must not get in the way of the old keys.

## Building and testing

You need Rust (the version is in `Cargo.toml`), and on Linux the headers of ALSA (`libasound2-dev`).

    cargo run --release --bin hc
    cargo test
    sh scripts/lint.sh

`lint.sh` runs Clippy for Linux, Windows and Mac; its warnings are errors in CI. The [README](README.md#build) says what
is in which directory: nearly everything is in `crates/core`, which draws a screen of characters and knows nothing of
terminals and windows. Its tests press keys and look at that screen (`app_tests.rs`), so a new key can have one, too.

## Easy ways to start

- **A language** for the coloured source view is one small text file: [docs/languages.md](docs/languages.md).
- **A plugin** for another archive or document type is one WebAssembly file: [docs/plugins.md](docs/plugins.md).

After changes in `plugins`, run `scripts/build-plugins.sh` and commit the new `.wasm` files with the sources. The
maintainer builds them again before merging: nobody can see what is in a binary file.

## New versions of the libraries

Nothing updates them automatically. Dependabot only warns the maintainer about vulnerable ones; the rest are updated by
hand with `cargo update`, here and in `plugins`, before a release.

## Pull requests

- One topic in each, with a test if the change can have one.
- CI runs on Linux first, then on Windows and Mac. All of it has to pass.
- The branch has to be up to date with `main`, and is squashed into one commit when it is merged.
- The format of encrypted containers is versioned. A change must still open the old ones; `crates/vault/tests/data` has some.

Contributions are under the licence of the project, GPL version 3 or later.
