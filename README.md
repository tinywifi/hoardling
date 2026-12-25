# Hoardling

Hoardling keeps a history of what you copy on Windows and macOS, so that you can find it again
and paste it. It is free, and its source is open under the MIT license.

<!-- One picture of the window goes here, once its new look is decided. -->

## What it does

**Paste something you copied earlier.** Press Alt+Shift+V (Option+Shift+V on a Mac), type a part
of what you remember and press Enter. Hoardling keeps text, formatted text, pictures and copied
files. It can also paste only the text, without fonts and colours.

**Keep what you use again and again.** You can mark a clip so that it stays, give it a title, put
it into a group, or paste it from any app with a key of its own. A clip can be a template that
fills in the date or asks you for a name.

**Paste several things.** Pick some clips and paste them as one text, or one after another with
one key.

**Change text on the way.** There are tools for capital and small letters, line breaks, JSON,
links and more, an editor, and scripts for what is missing. Hoardling can read the text in a
picture, with the reader that is built into Windows and macOS.

**Decide what is recorded.** You can leave out apps, windows, web pages and patterns of text,
pause the recording, and lock the history with a password.

**Use it on two computers.** Clips can go to another computer of yours over your own network, and
the history can be backed up every day.

The [guide](docs/guide.md) says how to do each of these.

## What it costs

These figures compare Hoardling with two other clipboard managers for Windows. Lower is better in
every row.

| | Hoardling | Ditto 3.25.113.0 | SparkClip 0.1.4 |
|---|---|---|---|
| Memory after 80 copies, window not opened yet | 3.1 MB | 4.8 MB | 3.2 MB |
| Memory with the window open | 6.1 MB | 5.9 MB | 6.9 MB |
| Memory 75 seconds after closing the window | 1.1 MB | 4.1 MB | 5.0 MB |
| From copying a text until it is in the history | 62 ms | 112 ms | 1.4 ms |
| From copying a picture until it is in the history | 74 ms | 117 ms | 28 ms |
| From the hotkey to the window, first time | 63 ms | 117 ms | 13 ms |
| From the hotkey to the window, after that | 2.7 ms | 4.3 ms | 5.3 ms |
| The history on the disk after 80 copies | 8.1 MB | 32.3 MB | 7.0 MB |
| The program on the disk | 11.0 MB | 13.0 MB | 11.0 MB |

SparkClip records a copy sooner and shows its window sooner the first time. Hoardling waits about
50 ms before it reads a copy, because some programs need the clipboard a second time right after
they have copied. It builds its window only when you open it, and gives that memory back a minute
after you close it. Ditto needs a little less memory while the window is open, and less at its
highest point while large pictures are copied.

The figures are medians of six runs on two rented Windows servers on 25 December 2026, with a
development build of Hoardling and 80 clips in the history. A long history was not measured, and
neither was macOS. [Performance](docs/performance.md) has all figures and says how they were
measured.

## Installing it

Take the file for your computer from the
[releases page](https://github.com/tinywifi/hoardling/releases). The files are not signed with a
certificate yet, so Windows and macOS warn you before they open one. To see if a download arrived
whole, compare its checksum with the one in `SHA256SUMS`. In PowerShell `Get-FileHash` and the
name of the file show it, and on a Mac `shasum -a 256` and the name of the file in Terminal.

### Windows

You need Windows 10 or 11. Run `Hoardling-<version>-setup.exe`. It is made for one user, needs no
administrator, and fits Intel, AMD and ARM processors.

Windows says "Windows protected your PC". Choose "More info" and then "Run anyway". If Smart App
Control is turned on, Windows blocks the file and has no way to allow a single program. Hoardling
cannot be used on such a computer until its files are signed. Do not turn the protection off for
it.

If you do not want to install anything, take `Hoardling-<version>-x64-portable.zip`, or
`Hoardling-<version>-arm64-portable.zip` for an ARM processor. Unpack it into a folder inside your
own profile, such as `Documents\Hoardling`. It keeps its clips in `data`, beside the program.
[The data folder](docs/data-folder.md) says why the place matters.

### macOS

You need macOS 11 or later, on Apple silicon or Intel. Open `Hoardling-<version>-macos.dmg`, drag
Hoardling to Applications and start it there.

A double click does not open it the first time. On macOS 11 to 14, hold Control while you click
Hoardling in the Finder, choose "Open" from the menu and then "Open" again. On macOS 15 or later, try
a double click once, then open System Settings, Privacy & Security, scroll down and choose "Open
Anyway".

To paste into other apps, Hoardling needs your permission under System Settings, Privacy &
Security, Accessibility. Without it, Hoardling puts the clip on the clipboard and you paste it
yourself. As long as the app is not signed, macOS forgets this permission with every update, and
you have to give it again. If nothing is recorded on macOS 15.4 or later, look under Privacy &
Security, Paste from Other Apps, and set Hoardling to Allow.

### After installing

Hoardling records only while it runs, and it does not start by itself at first. To change that,
open its window, type `>start at login`, press Enter and turn the setting on.

It does not look for new versions unless you turn on "Look for updates", and it never installs one
by itself. To update it, run the new installer, or extract the new portable zip over the old
folder. Your clips stay.

### Removing it

On Windows, use Settings, Apps. Your clips and settings stay unless you tick the box that deletes
them. A portable copy is gone when you quit it and delete its folder. On a Mac, quit Hoardling and
move the app to the Bin. Then delete `~/Library/Application Support/Hoardling`, which holds your
clips and settings, and `~/Library/LaunchAgents/cc.tinywifi.hoardling.plist`, if it is there.
Regular backups stay in the folder that you chose for them.

## Coming from Ditto

If Ditto is on the same computer, Hoardling finds its history and offers to import it. You can
also do that later: type `>import from ditto` in the search field. A portable Ditto, or one with
its database in another folder, has to be picked by hand, and so has a file that you bring to a
Mac.

Your clips come along with their formats, dates and titles, the groups with the groups inside
them, and the mark "Never Auto Delete", which becomes "Keep". A quick paste text becomes the title
of a clip that has no title. Ditto can keep running, since Hoardling only reads a copy of its
database. Importing twice adds nothing.

Hotkeys, copy buffers, the places of sticky clips and Ditto's settings do not come along. Clips
that are damaged, empty or larger than 64 MB are left out, and Hoardling says how many. Lists of
files on other computers are left out too, unless you turn them on for the import. An encrypted
Ditto database cannot be read, so turn its encryption off in Ditto first.

Hoardling keeps 1,000 clips unless you change that. If your Ditto history is longer, raise "Number
of clips" before you import it. Clips that are kept or in a group are not counted.

## Privacy

**Where your clips are.** Everything is in one folder on your computer: `%APPDATA%\Hoardling` on
Windows, `~/Library/Application Support/Hoardling` on a Mac, and `data` beside a portable copy.
Hoardling closes this folder to the other accounts of the computer, or tells you if it cannot. An
administrator can still get in, and so can somebody who takes the drive, because the history is
not encrypted unless you turn that on.

**What is stored.** With each clip Hoardling stores the time and the app that it came from. The
title of the window and the address of the web page are stored only if you turn that on. A deleted
clip can be brought back for 10 minutes or until you quit Hoardling. After that it is removed from
the history file, apart from the small rest that the [design page](docs/design.md#storage)
describes. Backups and exports that you made before still hold it.

**What is never recorded.** Hoardling skips every copy that a password manager or a browser marks
as private. Not all of them do that, so copy a password from yours once and look if it shows up.
If it does, add the app to "Apps to leave out". Nothing is recorded while you pause. Hoardling
reads the clipboard and does not record what you type.

**What goes to the network.** There is no account, and nothing about you or your use is collected.
Hoardling itself uses the network for two things only, and both are off at first. Sync sends clips
to computers that you have paired, encrypted, and only on a local or private network. The check
for updates asks GitHub once a day for two small files. GitHub then sees your internet address and
the name Hoardling, but no clips. A script can use the network only through a program that you
allowed it to start. A backup goes to the folder that you choose, also if that is on a network
drive.

What Hoardling pastes goes through the clipboard of the system, where other programs can read it.
If you share the clipboard between devices with Windows or with an Apple account, that sharing
works for these clips as for any other copy.

## More

- [Guide](docs/guide.md): how to do things
- [Searching](docs/search.md), [templates](docs/templates.md), [scripts](docs/scripts.md),
  [cleaning copied text](docs/cleaning.md) and [themes](docs/themes.md)
- [The data folder](docs/data-folder.md) and [backups](docs/data-folder.md#backups)
- [How sync works](docs/sync.md) and [how updates are checked](docs/updates.md)
- [Contributing](CONTRIBUTING.md), also if you only want to report a fault or translate

## License

Hoardling is under the [MIT license](LICENSE). Its window is made with [Slint](https://slint.dev).
The licenses of everything else that is in the program are in `THIRD-PARTY-NOTICES.txt`, which
comes with every copy.
