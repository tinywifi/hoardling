# Hoardling design

This is the plan. The [guide](guide.md) says what the released version does.

Hoardling is a clipboard history manager for Windows (x64 and ARM64) and macOS
(Intel and Apple silicon). It should cover what a heavy Ditto user relies on, use
less memory at idle than SparkClip, and have an interface of its own.

## Goals

- Everything in the feature list below, on both platforms unless noted.
- Idle memory under 4 MB on Windows with 1,000 clips, 200 of them images.
- Window visible within 50 ms of the hotkey. Search results within 30 ms.
- No measurable CPU use at idle. Capture is event driven on Windows. macOS has no
  clipboard event, so there it polls a change counter.
- No network traffic of its own unless sync or update checks are turned on. A backup goes to the folder
  that was chosen for it, also if that is on a network drive.
- No low-level keyboard or mouse hooks. Hotkeys are registered with the system.

These are targets. The README only ever quotes measured numbers, together with
the script and machine that produced them.

## Not doing

- Linux, for now. Platform code sits behind one trait so it can be added later.
- Cloud accounts, telemetry, or a hosted sync service.
- Reusing any of Ditto's code. Ditto is GPL-3.0 and Hoardling is MIT. Work from
  its public documentation and observed behaviour, never its source.
- Other database engines, a database shared over a network drive, a keystroke log,
  double-tap hotkeys, blocking other programs from reading the clipboard, audio
  clips, visual effects, and import from managers other than Ditto. These need a
  hook or an undocumented interface, cost memory, or put the history at risk.

## Approaches considered

1. Background process with a window process started on demand. Lowest idle
   memory, slower first open.
2. One process with a hidden window. Slightly more idle memory, opens at once.
   **Chosen**, for the balance between the two.
3. Web view interface. Easy to style, far over the memory budget.

## Structure

A Cargo workspace. The main crates:

- `hoardling-core`: clips, storage, search, groups, transforms, rules and
  the import from Ditto. No platform or UI code, so all of it is testable anywhere.
- `hoardling-sync`: the protocol for pairing and for sending clips. It works over any
  stream and opens no sockets.
- `hoardling-sys`: clipboard, hotkeys, simulated paste, foreground app, tray, OCR
  and autostart, behind a `Platform` trait. One module each for Windows and macOS.
- `hoardling-ui`: the window, written in Slint. Compiling it takes long and about
  2 GB of memory. As a crate of its own it is compiled once, and not again after
  every change to the program.
- `hoardling`: settings, commands, the sockets for sync, and the
  wiring between the others.

The UI thread owns the window. One worker thread owns the database connection and
handles capture, search and expiry through a channel. A second thread has a
connection of its own and only copies SQLite's log, because that waits for the
drive. OCR threads and those that send clips exist only while there is work for them.

Slint uses its software renderer, so no GPU driver is loaded. Hiding the window
drops thumbnails, list rows and the preview. What stays resident is the listener,
the hotkeys, the tray icon and a small SQLite page cache.

### Optional features

These start switched off, and each has a switch of its own: sync, OCR, outside programs,
update checks, window titles and page addresses, scheduled backups, the notice on
copy, the sound on copy, Win+V and elevated mode.

A feature that is off starts no thread, opens no socket and loads no library, and
its commands are hidden. Turning one off takes effect at once, without a restart.
SQLite must not be older than 3.55.0, because older ones leave pieces of deleted
clips in the file.

Features that are on follow nearly the same rule: they load on first use and are
released after two idle minutes. The exception is receiving over sync, which has to
keep listening. Small tools such as text changes and QR codes have
no switch, because unused code costs no memory worth saving.

Starting Hoardling a second time on Windows shows the window that is already
running, so the local channel for that is always open. From the command line it
takes showing and hiding the window, and quitting, which an installer needs. A Mac
does not start an app a second time. It tells the one that runs, which then shows its
window. Nothing on the screen says so, so there the menu bar icon can still only be
hidden while a hotkey opens the window.

## Storage

SQLite in WAL mode. A clip row holds kind, a short preview, source app, times,
content hash, title, group, pin position and flags, and the window title and page
address when those are recorded. Raw formats live in their own table and are read
only when pasting or previewing. A trigram index covers full text. Copying
something already stored moves it to the top.

SQLite writes every change into a log first. About one second after the last
change, and before a clean-up, the second thread is to copy the log into the
history, and nothing else waits for that. The app does not do this yet. Until it
does, one change in between copies the log each time it has reached 16 MB.

What is deleted for good leaves the file, the log and the index when idle. There
is one exception: the end of a page, less than 4 KB, can keep a piece of a deleted
clip of more than 1 MB, or of a small one that was stored beside it, for as long as
another clip uses that page.

A damaged history is set aside, and what can be read of it is copied into the new
one. The new one notes which history that is and how far the copy has come, so this
goes on after a restart and leaves alone what a person has changed since.

When a clean-up rule changes a copy, the formats as copied are kept beside the
cleaned text, so the original can be brought back.

History can be limited by age, by count, by total size and by kind, for example
images older than 30 days. Limits are applied when idle. Pinned clips, grouped
clips, clips with a hotkey and clips marked "keep" never expire. A clip can also
have an expiry time of its own, or be marked to be wiped after one paste, and both
of those win over "keep". History can be cleared when Hoardling quits.

An encrypted history is a SQLCipher file with a random key. `<history>.key` beside
it holds that key, wrapped with the password, and with the login or with Touch ID or Windows
Hello as well if one of them is switched on. A new password rewrites only this small file, and those beside it that
have the same key: of a copy from before an update, and of a history that was set
aside. Turning encryption on or off writes a second history, checks it and swaps it
in, so a crash or a full disk leaves the old one in place. The readable file is then
overwritten and deleted, and so is a readable copy from before an update, except
where such a copy has to stay, see below. Solid-state disks, snapshots and backups
can still hold parts of them. So can the free space of the disk, because SQLite
deletes its log without overwriting it. Older files stay readable as they are:
histories that were set aside (`*.damaged-*`, `*.kept-*`, `*.left-*`), backups and
exports.

Locking closes the history and drops its key. What a page has not saved yet is saved
first. Then rows, previews, pictures and undo go from memory, the reading of pictures stops, and
the clipboard is not read until the history is open again. A copy from that time could be the
password itself. A drag that is under way goes on with what it holds, because the same person still
has the button down, and leaves nothing in the history. A clip that is open in another program is
taken over a last time, and its file goes. A text that could not be saved, for example because it is too large, stays in memory and
comes back with its clip. A cleaned text that was still to go on the clipboard is dropped. A script has
one second to finish, and no other one runs after it. Of a copy that its program can still mark as
private, only numbers and the name of its program stay, so that a mark is not lost. For as long as
such a mark is usually waited for, half a second on Windows and 1.5 seconds on macOS after the copy,
the clipboard is still asked for the mark, and for nothing else. That ends early if something else
is copied. An empty clipboard or one that does not answer is asked again. If there is no answer by the
end of that time, the copy stays, and sync sends it only by hand. It is the same with a pause. Quitting
does not wait: it asks once, on Windows only for the marks that can be seen without opening the
clipboard, and what is marked later than that stays in the history. Sync refuses
clips and drops what it was still to send, and the command line answers with an exit code of
its own. Nothing locks if nobody could open the history again, because the key file is gone.

A change that was cut short can leave a readable copy. It stays until the key has
opened the history, because until then it can be the last one that anybody can read.
If the history is set aside before that, the copy goes along as `<new name>.readable`.
Nothing deletes that one but the person, and if they delete the history that was set
aside, the copy goes with it. Both that copy and those from before an update are in one
list, also beside a history that is not encrypted.

Once SQLCipher has met a page that it cannot decrypt, it refuses the whole history on
that connection. So the history is then opened again, and what comes after the damaged
page can still be read.

`<history>.lock` keeps a second Hoardling away while the encryption changes or a
backup is restored. It is empty and stays there. A key file that is already there when encryption is turned
on is kept as `<history>.key.old-<time>`, because it may belong to a history that
was moved away.

The database is checked once after each start, when idle, and copied before its
layout changes. If the copy fails, for example on a full disk, the layout stays as
it is. The copy, `<history>.before-update-<time>`, is deleted by a check that finds no
damage at all, once it is 7 days old or a later change has made another one. So it
stays longer for somebody who copies so often that no check comes to its end. It is
deleted at once when the history is cleared without an undo or the deleted clips are
forgotten. It stays in any case while a history that was set aside later lies beside
it, because what that one has lost may only be in the copy, and while clips are being
copied back from it. Until the layout is changed it is called
`<history>.before-unfinished-update-<time>`. If an update was cut short, that one
stays beside the copy of the next try as long as there is room for both, because the
history can have been damaged in between. No name gets an earlier time than one that is
there already, so the order is right also after the clock was set back. If the history
itself is gone, the new one names the last copy as if it were a damaged history.
Settings show where the database is, how large it is, and a button that compacts it.

## Features

1. **Base.** Capture text, HTML, RTF, images, files and unknown formats. History
   list, live preview, paste to the previous app, paste as plain text, copy without
   pasting, tray, start at login, settings. Pause and resume by key, or skip only
   the next copy.
2. **Search.** Plain, wildcard and regex. Filters for kind, app, group, date and
   time, kept clips, window title and page address. One key clears the search and
   keeps the clip selected in the full history, next to what was copied around it.
3. **Organise.** Nested groups, an active group for new clips, filing by rule, pins
   at top or bottom, kept clips on their own or first, clip titles, multi-select.
   Deletes can be undone, so they ask nothing first. Clear the history in one step,
   except for clips that never expire.
4. **Keys and pasting.** Global hotkeys for the window, single clips, groups and
   any command, such as a text change or the next clip.
   Rebindable keys with a warning for duplicates. Different copy and paste
   keystrokes per app, and apps in which Hoardling's hotkeys are off. Joined paste
   with a separator chosen at the time, or several clips one per key press. Type a
   clip as keystrokes where paste is refused. Templates with date, time, cursor
   position and a prompt. Copied files as paths or names, or open their folder.
   Drag clips into other programs and folders, and drop files, text and pictures on
   the window.
5. **Text tools.** Case changes, trim, line-break cleanup, joining wrapped lines,
   splitting into clips, duplicate lines, slug, ASCII only, path slashes, Windows
   and POSIX paths, JSON, base64 and URL encoding, timestamp, GUID, and chains of
   these. Clean-up rules on copy: regex replace, trackers in links, empty lines. The
   cleaned text can also replace what is on the system clipboard. Clip editor with
   find and replace, editing in an outside program, compare two clips, HTML source,
   fixed-width text, colour swatch, QR code, counts.
6. **Privacy.** Skip clips that password managers mark as private. Include and
   exclude rules by app, program path, window title, page address and regex, judged
   by the program that owns the clipboard. Choose which formats are kept per app.
   Pause recording. Wipe a clip after one paste, and clear the system clipboard after
   some seconds. Hide clip text for screen sharing.
7. **OCR.** Offline, through Windows.Media.Ocr and Apple Vision.
8. **Extras.** Import from Ditto or another Hoardling database, import and export,
   text and CSV export, backup, restore and scheduled backups, settings and keys in
   one file for another machine, a notice or sound on copy, themes, translations,
   portable mode, optional Win+V replacement, image export.
9. **Release.** Windows installer and portable zip, universal macOS disk image,
    update check with signature verification. The Windows installer needs no
    administrator, can run silently, and registers its version for deployment tools.

### Later

- Finding clips despite typos. It has to stay within 30 ms on a large history, and
  that has not been shown.
- Tags and short aliases. Groups, titles and filters come first, and a second way of
  sorting clips needs its own place in the interface.
- Converting or resizing an image while pasting. It needs encoders for more formats,
  and image export covers the most common need.

### Moving from Ditto

Hoardling looks for a Ditto database in its usual places and offers to import it.
Any database file can also be picked by hand, which is how it works on macOS.

The import reads a temporary copy, so the original is never opened for writing
and Ditto can stay running. It brings over every stored format, the original
dates, groups and the "never delete" mark. Clips already in Hoardling are merged,
so importing twice adds nothing. They keep the formats they have. At the end it
says how many clips were added, merged and skipped, and why. An encrypted or
unknown database version is refused with a clear message, not half imported.

An import adds all of its clips or none: if it is cancelled, or the file turns out
to be cut off, the history is as it was. Each clip goes to the place of its own date
in the list. One that is there already keeps the later of its two dates, and gets a
group or a title only if it has none. Undo does not take an import back. It would
have to delete clips that were there before or have been used since.

An export file and the history of another Hoardling are imported in the same way.
Pins, hotkeys and copy buffers belong to one history, so a clip with one of those
arrives as "keep". Clips that were to expire or to be wiped after a paste stay
where they are. A history that holds anything besides Hoardling's own tables is
refused, because a trigger in it could change clips later.

The file format is worked out by examining databases that Ditto writes.

## Interface

A search field across the top, a list on the left and a live preview on the right.
Every action has a key, and the footer shows the ones that apply right now. Typing
`>` in the search field switches to commands, so there is no toolbar.

Flat neutral surfaces, one accent colour, system font, light and dark. The list
shows age, content and nothing else; source app, date, time and size belong to the
preview. Only images get a thumbnail. Pinned clips sit under a "kept" divider. No
tabs, gradients, badges or decorative icons. Text scales with the system and every
control has an accessible name. Emoji, large character sets and right-to-left text
are shown correctly.

The window opens at the text caret, at the pointer, centred, or where it last was
on that monitor. It opens on the newest clip, or on the clip or group used last.
Pasting moves a clip to the top, unless that is switched off to keep the order. The
window can stay open after a paste, which the footer says in words, and that is
separate from staying above other windows. The window hotkey closes it again, or
steps through the clips if that is chosen, with Shift to step back. Row height,
preview size and image zoom can be changed, and so can what Enter, a click and a
double-click do.

### Descriptions and costs

Every feature and setting has a description of one or two plain sentences. It shows
on hover and on keyboard focus, and screen readers read it with the name. In
settings and in the command list it fills the right-hand side, so nothing covers
the choice being read. Elsewhere it is a small flat box beside the control.

Features that use noticeable memory, disk, time or network also show an estimated
cost. An estimate always comes from a measurement in `docs/performance.md` and names
the kind of machine. A feature that has not been measured shows no cost.

## Platform limits

- macOS needs the Accessibility permission to paste into other apps. Without it,
  Hoardling puts the clip on the clipboard and says so. Window titles and the caret
  position need the same permission.
- On Windows a normal process cannot paste into an elevated window. An opt-in
  elevated mode covers that.
- That mode does not work with the data folder on a `subst` drive letter, which an
  elevated program does not see.
- An elevated shell inside an ordinary window, such as `sudo` in Windows Terminal,
  is not noticed, so Hoardling asks nothing before it pastes there.
- The old and the new copy compare accounts only while the old one still runs,
  which it does for at least five seconds.
- An elevated Hoardling takes only show, hide and quit from the command line, so
  that a normal program cannot drive it. With User Account Control turned off,
  Windows elevates every program, and the other commands never work there.
- Page addresses are known only when the browser puts them on the clipboard. Some
  apps do not report their caret, and then the window opens at the pointer.
- A hotkey works with the left and the right modifier key alike. Binding one side
  only would need a low-level hook.
- Unsigned builds trigger SmartScreen and Gatekeeper warnings until there are
  signing certificates.

## Testing

Core logic is developed test first and runs on any machine. Platform code is
tested on GitHub's Windows and macOS runners. macOS minutes are expensive on a
private repository, so those jobs run on request and before a release, not on
every push. Hotkeys, focus handling and paste also need a pass by hand on a real
desktop before each release.

`scripts/bench` fills a database with 1,000 clips, starts the release build, lets
it settle, then records private working set, private bytes, CPU time, time to show
the window and search time. It runs once with every optional feature on and once
with all of them off, and measures each feature that shows a cost. SparkClip gets
the same run on the same machine.
