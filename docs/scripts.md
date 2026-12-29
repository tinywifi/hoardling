# Scripts

A script runs on a clip when it is copied, when it is pasted, or when you ask for it.
It is written in Rhai, a small
embedded language whose syntax resembles Rust and JavaScript. Scripts are off until you turn on
"Scripts" in the settings.

## Before you use somebody else's script

Read it first. A new or changed file does not run until you have said yes to it. The list of scripts
shows which ones wait. "Look at it" shows the whole text of the script and whether it calls `run`,
which starts programs. "Leave it off" turns the script off with the switch beside it.

Your yes is for the text that was shown, under this name and on this computer. Hoardling keeps it as
a hash in the file `scripts-agreed` in the data folder. Any change of the file needs another yes,
except back to a text that already had one. A script that calls `run` needs another yes once "Let
scripts start programs" is on, unless it got one while that was on. If other accounts of the computer
could open the data folder, every script waits again. On a drive that keeps no permissions that is
so after each start.

Copies and pastes do not wait for your answer. A script without a yes counts as one that cannot run,
so the clip stays as it is, and a message names the script once.

The question does not protect you from a program that already runs under your account. It could write
the yes itself, or change your settings.

A script sees the text, title, group and app of the one clip that it is given. It cannot read files,
other clips or the clipboard, and it cannot use the network. It can change that clip, or keep a copy
out of the history, without a message, so that something else is pasted than you copied. If you let
scripts start programs, a script can pass the clip to every program on your list, and the program
can do anything you can.

A copy that is marked as private, or that a rule or a pause leaves out, is not given to a script. If
the mark comes only after the copy was made, a script can have had it already, but no program gets
it. Neither an import nor a backup brings scripts or a yes with it, and a settings file does not turn
scripts on.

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

A script for copies runs before the clip is saved. The order is:

1. The rules that keep copies out see the copy as it was made. What they leave out reaches no script.
2. The scripts see the text as it was copied, not cleaned yet.
3. The rules for [cleaning](cleaning.md) and for groups see what the scripts have left. If a rule
   cleans it, "Bring back the original" gives the text as the scripts have left it.

`clip.title` and `clip.group` are `()` in step 2, and what the script puts there counts only where the
clip has none. A group from a rule goes before the one from the script. The group of the script stands
at the top level, and is made if it is not there. If the history already has the text that comes out
of this, that clip moves to the top and keeps its own title and group.

A script alone does not change what is on the system clipboard. If a rule cleans what the script has
left and "Use cleaned text everywhere" is on, that text goes there, with the changes of the script. If
another program copies exactly this text back, no script gets it as long as its clip is there.

A copy that gets its group from a script is saved 1.5 seconds after it was made, and the copies after
it wait too. If its program marks it as private in that time, neither the clip nor the group is kept.

A script for pastes changes only what is pasted, dragged or typed with "Type the clip". The clip in the
history stays as it is, and of several clips each is given to the script on its own. "Copy without
pasting" does not run it. Neither does a template that was filled in with the clipboard, nor a paste
into a window that runs as administrator while Hoardling does too, nor any drag while Hoardling runs
as administrator: what you chose goes there unchanged. For a picture or a copied file that you paste as
a path, a script gets the clip and not the path: `clip.text` is `()`, and the script can drop the paste
but not change the path.

"Copy to buffer 1, 2 or 3" runs no script. "Paste from buffer 1, 2 or 3" runs the scripts for pastes,
and the buffer stays as it is.

On the command line, `hoardling paste` runs the scripts for pastes too. `hoardling copy` and
`hoardling add` run none.

To run a script on demand, mark one clip and choose "Run a script". Hoardling shows what would
change and asks before it changes the clip. There is no undo for a changed clip; a clip that the
script dropped comes back with "Undo delete".

A text that is empty afterwards counts as dropped. A title is cut after 1,000 characters, and the
name of a group after 100.

Before each copy or paste, Hoardling looks at the names, sizes and times of the files
and reads them again if anything differs. So an edited script does not run any more until you have
said yes to it. A
change of permissions alone is seen when you open the list of scripts, or after two
minutes without a copy or paste.

A file may be at most 64 KiB, and only the first 32 files that are switched on run. Files whose name
starts with a dot are ignored. A name that ends in `.rhai.txt`, which some editors make, does not
run; rename the file.

A paste waits only for scripts for pastes. After one second a message says that a script is still at
work, and after 5 seconds the paste is given up. When several clips are pasted one after another, this
time and the message begin again for each clip, so all of them together can take much longer. Clips
that are pasted as one text have the 5 seconds together. A key that uses the last clip waits up to 2
seconds for a copy that a script still has. After that it does nothing and says so.

A copy waits longer with many slow scripts: after 10 seconds no script may start a
program, and a script that has started is stopped only by its own limits. If a script is still
waiting to run after 10 seconds, none of the changes of any script are kept, even if no script
failed. The copies after it wait, so that they keep their order. Once more than 128 MiB wait, all of
them are saved as they were copied. Whatever else changes the history waits behind them for at most
60 seconds. The message that another program locks the history can then mean your scripts. When
Hoardling quits, or you lock the history, it waits one second. Then it saves the copies that are left
as they were copied, and no further script runs.

**A clip is kept when the script that would have dropped it fails.** If a script for
that use fails or cannot run, none of the changes are kept and the message names the
script and the line. The scripts after it still run, so that one of them can still drop
the clip. "Script messages" lists the last 50 messages, and the log has them too. Neither holds text
of a clip.

A file that does not say its use, because of a typo in the first line or because it
cannot be read as text, never runs. It is named in a message at a copy or paste, once
until the files are read again. The other scripts run and their changes are kept.

## With sync

[Sync](sync.md) and scripts are turned on separately, and both are off at first.

With "Send every copy", your other computers get a copy once it is saved here, with the changes of your
scripts. A copy that a script drops is not sent.

A copy is not sent by itself if a script for copies failed on it, could not be read, was not done in time
or waits for your yes. It is kept here unchanged, so it can still hold what the script was to take out.
The message about the script says that the clip was not sent. A script that waits for your yes is named only
once, but no copy is sent until you say yes or switch the script off. You can still send such a clip with
"Send to a computer". A file that does not say its use never runs, so it holds nothing back. A copy that a
[rule for cleaning](cleaning.md#limits) could not finish stays here in the same way.

Do not rely on a script for what must never leave this computer. Put the app under "Never send from these
apps".

Scripts for copies do not run on a clip that arrives from another computer. Scripts for pastes do, when
you paste it.

The scripts themselves, your yes to them and the list of programs stay on this computer. Sync does not
send files from the data folder, also if you copy them yourself. To use a script on another computer too,
send its text, save it there as a file and say yes to it there.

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
such as HTML and RTF, no longer fit and are removed. A clip that had no text, such as a picture or
copied files, keeps its formats on copy and paste when a script gives it one. On demand Hoardling
says before you agree that they go.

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

The Rhai functions for strings, arrays, maps and numbers are available. Not available: `eval`, modules
and `import`, files, network, time and waiting, and any program that is not on the list. `print` and `debug`
do nothing.

Some of Rhai's functions could end Hoardling, hold it up or fill the memory, so they are left out or
work differently:

- `list.sort()` sorts numbers, texts or letters, all of one type, with NaN at the end.
  `list.sort(|a, b| ...)` asks your function about two entries at a time. It answers with a number below,
  at or above 0, or with `true` if `a` stands right before `b`. An error in it is an error of the script,
  and the list stays as it was. The name of a function as text does not work. Not available: `sort_by`,
  `sort_desc`, `order`, `order_by` and `order_desc`. For the other direction call `reverse()` afterwards.
- `split` and `to_chars` fail if the list would get more than 10,000 entries. Not available: `split_rev`.
- `replace` takes texts, not letters in single quotes.
- `dedup()` compares with `==` and takes no function. `pad` is only for texts. Not available: `curry`.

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

- Do not list a program that writes to the clipboard, such as `pbcopy` or `clip.exe`, for a script
  for copies. What it writes is a new copy, which runs the script again, without end.
- Do not list a shell or an interpreter, such as `sh`, `cmd.exe` or `python`, without the file that it
  should run. It would take the text of the clip as commands.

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
- A program starts in the folder `/`, and on Windows in `System32`, wherever Hoardling was started
  from. Give full paths in the arguments too.
- The text goes to standard input as UTF-8. Standard output has to be UTF-8 too; anything else is an
  error. It is returned as it is, with the line end that most programs add. `trim()` removes it.
- What the program writes to standard error is thrown away, because it may contain the clip.
- A program has 5 seconds and may write 4 MiB. Past either limit it is ended, and `run` is an
  error; a cut-off output is never returned. It is also ended when nobody waits for the script any
  more, because the paste was given up or the history was locked.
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
path. Their growth is bounded only by the operation and time limits: with values of 2 MiB each the
peak was 223 MB, release build.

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
