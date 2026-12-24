# Hoardling design

Hoardling is a clipboard history manager for Windows and macOS (Intel and Apple
silicon). It should cover what a heavy Ditto user relies on, use less memory at
idle than SparkClip, and have an interface of its own.

## Goals

- Everything in the feature list below, on both platforms unless noted.
- Idle memory under 4 MB on Windows with 1,000 clips, 200 of them images.
- Window visible within 50 ms of the hotkey. Search results within 30 ms.
- No measurable CPU use at idle. Capture is event driven on Windows. macOS has no
  clipboard event, so there it polls a change counter.
- No network traffic unless sync or update checks are turned on.

These are targets. The README only ever quotes measured numbers, together with
the script and machine that produced them.

## Not doing

- Linux, for now. Platform code sits behind one trait so it can be added later.
- Cloud accounts, telemetry, or a hosted sync service.
- Reusing any of Ditto's code. Ditto is GPL-3.0 and Hoardling is MIT. Work from
  its public documentation and observed behaviour, never its source.

## Approaches considered

1. Background process with a window process started on demand. Lowest idle
   memory, slower first open.
2. One process with a hidden window. Slightly more idle memory, opens at once.
   **Chosen**, for the balance between the two.
3. Web view interface. Easy to style, far over the memory budget.

## Structure

A Cargo workspace with three crates.

- `hoardling-core`: clips, storage, search, groups, transforms, rules, scripting,
  sync protocol. No platform or UI code, so all of it is testable anywhere.
- `hoardling-sys`: clipboard, hotkeys, simulated paste, foreground app, tray, OCR
  and autostart, behind a `Platform` trait. One module each for Windows and macOS.
- `hoardling`: the Slint interface, settings, command line and wiring.

The UI thread owns the window. One worker thread owns the database connection and
handles capture, search and expiry through a channel. OCR and sync threads exist
only while there is work for them.

Slint uses its software renderer, so no GPU driver is loaded. Hiding the window
drops thumbnails, list rows and the preview. What stays resident is the listener,
the hotkeys, the tray icon and a small SQLite page cache.

### Optional features

Sync, OCR, scripting and update checks can each be turned off. A feature that is
off starts no thread, opens no socket and loads no library, and its commands are
hidden. Turning one off takes effect at once, without a restart.

Features that are on follow nearly the same rule: they load on first use and are
released after two idle minutes. The exception is receiving over sync, which has
to keep listening. Small tools such as text changes and QR codes have no switch,
because unused code costs no memory worth saving.

## Storage

SQLite in WAL mode. A clip row holds kind, a short preview, source app, times,
content hash, group, pin position and flags. Raw formats live in their own table
and are read only when pasting or previewing. A trigram index covers full text.
Copying something already stored moves it to the top.

Expiry by age and by count runs when idle. Pinned clips, grouped clips, clips
with a hotkey and clips marked "keep" never expire.

## Features

1. **Base.** Capture text, HTML, RTF, images, files and unknown formats. History
   list, live preview, paste to the previous app, paste as plain text, tray, start
   at login, settings.
2. **Search.** Plain, wildcard and regex. Filters for kind, app, group and date.
3. **Organise.** Nested groups, pins at top or bottom, clip titles, multi-select,
   joined paste, undo for deletes.
4. **Keys.** Global hotkeys for the window, single clips and groups. Three copy
   buffers. Rebindable keys. Different copy and paste keystrokes per app.
5. **Text tools.** Case changes, trim, line-break cleanup, slug, ASCII only, path
   slashes, JSON formatting, timestamp, GUID. Clip editor, compare two clips, QR
   code, counts.
6. **Privacy.** Skip clips that password managers mark as private. Include and
   exclude rules by app and by regex. Pause recording. Optional encrypted database.
7. **OCR.** Offline, through Windows.Media.Ocr and Apple Vision.
8. **Sync.** Send to paired machines on the local network. Pairing uses a short
   code and all traffic is encrypted. Off by default.
9. **Extras.** Import from Ditto, import and export, backup and restore, on-copy and on-paste scripts,
   command line control, themes, translations, portable mode, optional Win+V
   replacement, image export.
10. **Release.** Windows installer and portable zip, universal macOS disk image,
    update check with signature verification.

### Moving from Ditto

Hoardling looks for a Ditto database in its usual places and offers to import it.
Any database file can also be picked by hand, which is how it works on macOS.

The import reads a temporary copy, so the original is never opened for writing
and Ditto can stay running. It brings over every stored format, the original
dates, groups and the "never delete" mark. Clips already in Hoardling are merged,
so importing twice adds nothing. At the end it says how many clips were added,
merged and skipped, and why. An encrypted or unknown database version is refused
with a clear message, not half imported.

The file format is worked out by examining databases that Ditto writes.

## Interface

A search field across the top, a list on the left and a live preview on the right.
Every action has a key, and the footer shows the ones that apply right now. Typing
`>` in the search field switches to commands, so there is no toolbar.

Flat neutral surfaces, one accent colour, system font, light and dark. The list
shows age, content and nothing else; source app and size belong to the preview.
Pinned clips sit under a "kept" divider. No tabs, gradients, badges or
decorative icons. Text scales with the system and every control has an
accessible name.

## Platform limits

- macOS needs the Accessibility permission to paste into other apps. Without it,
  Hoardling puts the clip on the clipboard and says so.
- On Windows a normal process cannot paste into an elevated window. An opt-in
  elevated mode covers that.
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
with all of them off. SparkClip gets the same run on the same machine.
