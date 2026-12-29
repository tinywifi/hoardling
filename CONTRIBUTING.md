# Contributing

Reports of faults, translations and changes to the code are welcome. The first section is for
everybody, the rest is for people who want to change something.

## Report a fault

If the fault could let somebody get at the clips of others, do not write it to the public list.
[Security](SECURITY.md) says how to report it privately.

Open Hoardling, type `>status` in the search field and press Enter. The page says what works and
what does not, and often what to do about it. If the fault stays, choose "Copy the facts" and "Open
the folder with the log" there. Then write to the
[list of faults](https://github.com/tinywifi/hoardling/issues) what you did, what you expected and
what happened, and add the facts and the file `log.txt`.

Neither of them holds anything from your clips. Send only `log.txt` and not the folder, because the
folder holds your history. Everybody can read the list, so look through what you send.

If Hoardling does not start, the log is in `%APPDATA%\Hoardling` on Windows, in
`~/Library/Application Support/Hoardling` on a Mac, and in `data` beside a portable copy.

## Clean room

Ditto is under the GPL, and Hoardling is not. Do not open the source, commits, diffs or patches of
Ditto or SparkClip for work on Hoardling, and do not send code if you know theirs in the area it is
about. Their public documentation is fine, and so are databases that Ditto wrote and what you see
when you use the programs.

## What you need

Everywhere you need Rust 1.95 or later from [rustup](https://rustup.rs) and a C compiler, because
SQLCipher is built from `vendor/sqlcipher-src`.

- **Windows:** the C++ build tools of Visual Studio with a Windows SDK.
- **macOS:** the command line tools of Xcode, which `xcode-select --install` fetches.
- **Linux:** a C compiler and `libfontconfig-dev`. Linux is only for building and testing the parts
  that are the same everywhere. A stand-in takes the place of the clipboard and the windows, so
  there is no app to use.

## Build and try

Run Cargo inside the repository. `.cargo/config.toml` has settings that SQLCipher needs, and Cargo
does not find them from another folder.

```sh
cargo run -p hoardling
```

A copy that you build uses the same history as an installed one. Set `HOARDLING_DATA` to an empty
folder to give it a history of its own. The two then also run side by side.

The crate with the window needs about 4 GB of memory to compile. If yours is short, add `-j 1`.

## Test

These are the checks that every change has to pass:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --no-fail-fast -- --test-threads=1
```

**The tests overwrite your clipboard** on Windows and macOS. They also open windows and press keys,
so do not work on the same desktop while they run. One thread is needed because all tests share one
clipboard. On Windows some of them change the entry for Win+V and an entry for programs that start
at login, and put them back at the end.

Fourteen tests hand a file to another account, which an ordinary user may not do. Thirteen are in
`hoardling` and one, `what_belongs_to_another_account_is_told_apart_and_can_be_taken_over`, is in
`hoardling-sys`.

- On Windows they fail with "run it as administrator" unless you are one and User Account Control is
  off. If you are not, check that nothing else failed.
- On Linux they need root. The checks on GitHub do that with
  `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="sudo -E"` in front of the command for the tests.
- On macOS they are left out. `.github/workflows/ci.yml` names all fourteen and runs them with
  `sudo`.

Three tests on Windows do their work only if the variable `CI` is set, since they would disturb your
desktop: `the_chosen_program_opens_the_clip` and `the_default_program_opens_the_clip`, which start
Notepad, and `high_contrast_is_followed`. Without `CI` they pass and have checked nothing.

Tests marked with `#[ignore]` need something special, such as a drive with exFAT, the internet or a
click on the administrator prompt. The mark says what. Some of them measure time and have to run in
a release build.

Some pages are read by tests, so that they stay true: [search.md](docs/search.md),
[cleaning.md](docs/cleaning.md) and [themes.md](docs/themes.md). If
you change what one of them describes, change the page as well.

What no test can see is in [Checks by hand](docs/manual-checks.md).

## How the crates are divided

| Crate | What is in it |
|---|---|
| `crates/core` | Clips, storage, search, groups, text tools, rules and the import from Ditto. It knows nothing about the system or the window. |
| `crates/sync` | Pairing and the encrypted exchange between two computers. It opens no connections itself. |
| `crates/sys` | Everything that asks the system: clipboard, hotkeys, pasting, tray, reading text in pictures. The trait `Platform` in `src/lib.rs` is implemented for Windows, for macOS and by the stand-in. |
| `crates/ui` | The window, made with Slint. |
| `crates/app` | The program `hoardling`: settings, commands, and what joins the others. |
| `crates/setup` | The program `hoardling-setup`: the setup and uninstaller for Windows, with pages in Hoardling's look. It carries the program for both kinds of processor. |

Code that can be written without the system belongs in `core`, where it is tested on every machine.
[Hoardling design](docs/design.md) gives the reasons and says which thread does what.

## Texts and translations

Every command and setting has a name and a description in `crates/app/src/help.rs`. A new feature
needs both. The description says in one or two plain sentences what the feature does and what it
may cost. Do not write a number that nobody has measured.

The English texts are in `crates/app/lang/en.toml`, and each translation is a file beside it. You
can translate without building anything. [Translating Hoardling](docs/translating.md) explains how.

## Dependencies

Take a new one only if the work cannot be done well without it, and look at what it adds to the
memory and the size of the program. It must have one of the licenses in `packaging/notices.py`,
such as MIT, Apache-2.0 or BSD. The GPL is not among them. The build of a release stops at any
other license.

## Send a change

For anything larger than a repair, open an issue first, so that you do not work for nothing. Make
small commits with a plain subject in lower case that says what changes. A repair comes with a test
that fails without it. Say in the pull request on which system you ran the tests, and which you
could not run.

What you send is under the [MIT license](LICENSE), like the rest.
