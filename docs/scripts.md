# Scripts

A script runs on a clip when it is copied, when it is pasted, or when you ask for it.
It is written in Rhai, a small
embedded language whose syntax resembles Rust and JavaScript. Scripts are off until you turn on
"Scripts" in the settings.

## Before you use somebody else's script

Read it first. Once scripts are on, a file in the folder below runs at the next copy or paste
that it is for, and Hoardling does not ask before it runs for the first time. The switch beside it
in the list of scripts turns it off.

A script sees the text, title, group and app of the one clip that it is given. It cannot read files,
other clips or the clipboard, and it cannot use the network. It can change that clip, or keep a copy
out of the history, without a message, so that something else is pasted than you copied. If you let
scripts start programs, a script can pass the clip to every program on your list, and the program
can do anything you can.

A copy that is marked as private, or that a rule or a pause leaves out, is not given to a script.
Neither an import nor a backup brings scripts with it, and a settings file does not turn them on.

## Files

Each script is one file whose name ends in `.rhai`, in the `scripts` folder inside
Hoardling's data folder. "Open the folder" in the list of scripts shows it. The file name without
`.rhai` is the name of the script. The first line says when it runs:

| first line       | the script runs            |
|------------------|----------------------------|
| `// use: copy`   | on every copy              |
| `// use: paste`  | on every paste             |
| `// use: demand` | only when you ask for it   |

Scripts for the same use run one after another in the order of their names, ignoring
case. Each one sees what the one before it changed. To set the order, start the names
with numbers, such as `10-links.rhai` and `20-trim.rhai`.

A script for copies runs before the clip is saved. `clip.title` and `clip.group` are `()` then, and
what the script puts there counts only where the clip has none, for example from a rule. The group
stands at the top level, and is made if it is not there. The system clipboard keeps what was copied.

A script for pastes changes only what is pasted, or typed with "Type the clip". The clip in the
history stays as it is, and of several clips each is given to the script on its own. "Copy without
pasting" does not run it. Neither does a template that was filled in with the clipboard, nor a paste
into a window that runs as administrator while Hoardling does too: what you chose goes there
unchanged.

To run a script on demand, mark one clip and choose "Run a script". Hoardling shows what would
change and asks before it changes the clip. There is no undo for a changed clip; a clip that the
script dropped comes back with "Undo delete".

A text that is empty afterwards counts as dropped.

Before each copy or paste, Hoardling looks at the names, sizes and times of the files
and reads them again if anything differs. So a new or edited script counts at once. A
change of permissions alone is seen when you open the list of scripts, or after two
minutes without a copy or paste.

A file may be at most 64 KiB, and only the first 32 files that are switched on run. Files whose name
starts with a dot are ignored. A name that ends in `.rhai.txt`, which some editors make, does not
run; rename the file. A paste that waits more than 15 seconds for its scripts is given up, and you
are told. A copy waits longer with many slow scripts: after 10 seconds no script may start a
program, and a script that has started is stopped only by its own limits. If a script is still
waiting to run after 10 seconds, none of the changes of any script are kept, even if no script
failed. The copies after it wait, so that they keep their order. When Hoardling quits it waits one
second, and then saves the copies that are left as they were copied.

**A clip is kept when the script that would have dropped it fails.** If a script for
that use fails or cannot run, none of the changes are kept and the message names the
script and the line. The scripts after it still run, so that one of them can still drop
the clip. "Script messages" lists the last 50 messages, and the log has them too. Neither holds text
of a clip.

A file that does not say its use, because of a typo in the first line or because it
cannot be read as text, never runs. It is named in a message at a copy or paste, once
until the files are read again. The other scripts run and their changes are kept.

## The clip

The script has one variable, `clip`:

| field         | type            | writable |
|---------------|-----------------|----------|
| `clip.text`   | string or `()`  | yes      |
| `clip.title`  | string or `()`  | yes      |
| `clip.group`  | string or `()`  | yes      |
| `clip.app`    | string or `()`  | no       |

`clip.app` is the program the clip was copied from: its file name on Windows, such as `notepad.exe`,
and its bundle identifier on macOS, such as `com.apple.TextEdit`. To find the identifier of an app
on a Mac, run `osascript -e 'id of app "1Password"'` in Terminal with the name of the app.

`()` means the value is absent, for example `clip.text` on an image. Assigning `()`
clears a field. Assigning any other type (a number, say) is an error that names the
line.

A script sees only the plain text. When it changes the text, the other formats of the clip,
such as HTML and RTF, no longer fit and are removed.

## Functions

- `skip()` drops the clip and stops the script. On copy the clip is not saved, on paste nothing
  is pasted and the clip stays, on demand Hoardling asks and then deletes it.
- `matches(text, pattern)` is true when the regular expression matches anywhere in text.
- `replace(text, pattern, with)` replaces every match; `$1` style references work in `with`.
- `run(name, text)` gives text to a program from your list and returns what the program wrote.
  See [Programs](#programs).

Patterns use the Rust `regex` syntax, which never backtracks. A pattern may be at most
1,000 bytes and must compile to a program of at most 64 KiB. The text searched may be at
most 64 KiB; longer text is an error, not a partial match. A `replace` text may be at most
1 KiB, and the result at most 4 MiB. Worst pattern found within these caps, on 64 KiB of
`a`, release build: 3.3 ms for `matches` (`(a|aa|aaa|aaaa){1,100}b`). `replace` is slower because it
needs capture groups, so a pattern may have at most 16 groups and the run is checked against
the 250 ms limit between matches. Some patterns make `replace` search the rest of the text
again after every match, for example `a*b|a` on a long run of `a`. On text near the size
limit those end with the time limit error.

The usual Rhai string, array, map and math functions are available. Not available: `eval`, modules
and `import`, files, network, timers, and any program that is not on the list. `print` and `debug`
do nothing.

## Programs

A script can start a program only when "Let scripts start programs" is on, and only one from the
list in the settings. The script says the name of an entry. The path and the arguments come from
the settings, so a script cannot change them. Without the switch, `run` is an error, and also while
Hoardling runs as administrator.

An entry is one line with a name, an equals sign, the path and the arguments. What contains a space
goes in double quotes, and a double quote inside them is written twice:

```text
sort = /usr/bin/sort -u
tidy = "C:\Program Files\Tidy\tidy.exe" --quiet
```

A listed program can do anything you can, including reading files and using the network, so list
only what you trust.

A script that you run on demand starts its programs at once. Hoardling asks only before it changes
or drops the clip. On copy a program gets the clip 1.5 seconds after it was copied, because some
password managers mark a copy as private only after it was made. This wait counts as waiting for
the program.

- There is no shell. Each argument reaches the program as it is written, so `*`, `$HOME`, `%PATH%`,
  `|` and `>` have no special meaning. A Windows batch file is the exception, since Windows runs it
  with `cmd.exe`: its arguments are escaped, and one that cannot be is an error.
- Give the full path. A name alone is looked up in `PATH`, which is often shorter for an app than
  in a terminal, above all on macOS. Windows looks in Hoardling's own folder and its system folders
  first, so another program of the same name may run.
- The text goes to standard input as UTF-8. Standard output has to be UTF-8 too; anything else is an
  error. It is returned as it is, with the line end that most programs add. `trim()` removes it.
- What the program writes to standard error is thrown away, because it may contain the clip.
- A program has 5 seconds and may write 4 MiB. Past either limit it is ended, and `run` is an
  error; a cut-off output is never returned.
- An exit code other than 0 is an error that shows the code.
- `run` waits until the program and everything it started have closed the output. On Windows a
  process that was started in the background usually keeps the output open until it ends, even if
  its own output goes elsewhere, so there `run` waits for it too. When `run` returns, whatever is
  still running of them is ended. A process on macOS that moves to another process group or session
  gets away from this.

Time spent waiting for programs does not count against the 250 ms below. It has a limit of its own:
once a script has waited 5 seconds in total, the next `run` is an error. The script and its programs
together therefore take up to about 10 seconds at worst.

An error from `run` stops the script and leaves the clip as it was, unless the script catches it
with `try { ... } catch { ... }`.

## Limits

A run stops with an error, and the clip stays unchanged, when it exceeds any of:

- 1,000,000 operations
- 250 ms of wall time, without the time spent waiting for programs
- strings of 4 MiB, arrays of 10,000 items
- function call depth of 32

A clip with any field over 4 MiB is not given to scripts: the run fails with an error and
the clip is kept as it was.

Maps have no item cap when filled with `m[key] = value`, because Rhai cannot enforce one on that
path. Their growth is bounded only by the operation and time limits: with distinct values of almost
4 MiB each the peak was about 30 MB.

Errors carry the line number of the failing statement.

## Examples

On copy, drop clips from a password manager (on a Mac, check the two identifiers with
`osascript -e 'id of app "1Password"'` and `osascript -e 'id of app "KeePassXC"'`):

```rust
// use: copy
if clip.app == "KeePassXC.exe" || clip.app == "1Password.exe"
    || clip.app == "org.keepassxc.keepassxc" || clip.app == "com.1password.1password" {
    skip();
}
```

On copy, strip tracking parameters from links and file them in a group. It also removes a
`?` or `&` at the end of a link that had no such parameter:

```rust
// use: copy
if clip.text != () && clip.text.bytes <= 65536 && matches(clip.text, "^https?://\\S+$") {
    let link = replace(clip.text, "([?&])(utm_[a-z_]+=[^&#]*&?)+", "$1");
    clip.text = replace(link, "[?&]($|#)", "$1");
    clip.group = "links";
}
```

On paste, leave out the spaces and empty lines at the end:

```rust
// use: paste
// Patterns search at most 64 KiB, so a longer text is left as it is.
if clip.text != () && clip.text.bytes <= 65536 {
    clip.text = replace(clip.text, "\\s+$", "");
}
```

On demand, sort the lines with a program listed as `sort`:

```rust
// use: demand
if clip.text != () {
    clip.text = run("sort", clip.text);
}
```
