<p align="center"><img src="packaging/icon/hoardling.iconset/icon_128x128.png" width="72" alt="A spotted cloth bundle tied at the top"></p>
<h1 align="center">Hoardling</h1>

<p align="center">Hoardling remembers what you copy on Windows and macOS so you can paste it again.</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/menu-dark.png">
    <img src="docs/pictures/menu.png" width="520" alt="Menu with a rehearsal email selected for pasting into Mail, a pinned address, a colour swatch, a mountain picture, a link and a line of code">
  </picture>
</p>

Find a clip by typing a few letters, paste several clips one after another, and sort the ones you need
into groups. Drag a clip into another app or a folder, or drop files on the window to keep them. You can
also edit or compare clips, and read the text in a picture.

## Get Hoardling

[Download Hoardling](https://github.com/tinywifi/hoardling/releases/latest) for Windows 10 and 11
(installer or portable ZIP, x64 and ARM64) or for macOS 11 and later (one disk image for Intel and
Apple silicon). Or let a package manager do it:

| | |
|---|---|
| Scoop | `scoop bucket add hoardling https://github.com/tinywifi/hoardling`<br>`scoop install hoardling/hoardling` |
| Homebrew | `brew tap tinywifi/hoardling https://github.com/tinywifi/hoardling`<br>`brew install --cask tinywifi/hoardling/hoardling` |

winget follows as soon as Microsoft has taken Hoardling into its list. The downloads have no paid
certificate, so Windows and macOS warn you before the first start.
[Installing Hoardling](docs/installing.md) says which click goes on and how to check a download.

To paste directly into other apps on a Mac, allow Hoardling under System Settings →
Privacy & Security → Accessibility.

## Finding last week’s email

Choose a shortcut the first time you open Hoardling. To paste last week’s message about the hall,
press that shortcut in Mail, type `rehearsal` and press Enter. To narrow the list to the last two weeks
in Mail, [filter it](docs/search.md) with `app:mail since:2w`.

Keep the hall address with Ctrl+K (Cmd+K on a Mac). It stays even when old clips drop out of
history. Put the address, directions and poster in a group for the next concert.

## Filling in a form

For a form with separate fields for the hall, street and town, give “Paste the next clip” a shortcut. Select the clips with Shift and the
arrow keys, then choose “Paste one after another”. Move through the form and press your shortcut
once per field. [The guide](docs/guide.md#several-clips-at-once) also covers joining clips into one paste.

If the times are only on a photo of the poster, turn on “Read text in images” and choose “Read text in this image”.
The words become a separate clip you can search.

## Your own scripts

A small script can change, file or leave out a clip when you copy it, paste it or ask for it.
Scripts are off until you turn them on. They cannot reach files or the network, unless you let them
start programs from a list that you make. [How to write one](docs/scripts.md)

Other programs can use your history through [commands](docs/guide.md#from-the-command-line) such as
`hoardling search`, once you allow that.

## Coming from Ditto

Type `>import from ditto` in the search box. Hoardling reads a copy of the database.
Your groups and titles come across, and “Never Auto Delete” becomes “Keep”.

## Six looks

Choose a look the first time you open Hoardling. You can change it and the accent colour in Settings.

![The same rehearsal email in Sheet and Workbench with side previews, Menu and Inset with numbered rows, Glide with a roomier list and Still with search at the bottom](docs/pictures/looks.png)

## What stays on your computer

Hoardling needs no account and no server. It sends clips only if you pair your own computers for
[sync](docs/guide.md#sync), which is off by default, as are [update checks](docs/updates.md).
System clipboard sharing and backups to a shared folder can still put copies elsewhere.

Your [history](docs/data-folder.md) is not encrypted at first. “Encrypt the history” in the settings
[locks it with a password](docs/guide.md#lock-the-history-with-a-password), and Touch ID or Windows
Hello can open it then if you turn that on. Nobody can open it without the password, so write it down.

Hoardling skips copies marked private. Some password managers leave that mark out.
Add yours to “Apps to leave out” and [test the rule](docs/guide.md#what-is-not-recorded) with dummy text.

## Size and speed

Measured on 29 December 2026 on a GitHub runner with Windows Server 2025. Lower is better.

| | Hoardling 0.2.0 | Ditto 3.25.113.0 | SparkClip 0.2.0 |
|---|---|---|---|
| Plain text copied until recorded | 3.1 ms | 113.3 ms | 2.0 ms |
| Plain picture copied until recorded | 14.3 ms | 119.5 ms | 16.4 ms |
| Window, first opening | 26.26 ms | 64.72 ms | 8.60 ms |
| Window, next openings | 3.14 ms | 2.73 ms | 4.60 ms |
| Memory after the start | 2.46 MB | 2.25 MB | 2.88 MB |
| Memory with the window open | 12.87 MB | 11.61 MB | 14.24 MB |
| Memory 65 s after closing the window | 1.14 MB | 11.10 MB | 13.29 MB |
| Program on disk | 25.29 MB | 12.95 MB | 12.47 MB |

These are medians, except for the size on disk. Memory is the private working set. SparkClip also
needs less processor time for a text, and is much sooner with text that a program only promises
through OLE (3.0 ms against 54.2 ms). [All figures and the method](docs/performance.md) are on a
page of their own.

Version 0.1.0 was tried by hand on one Windows PC, but not with every point of the
[list](docs/manual-checks.md). Nobody has used it by hand on a Mac yet.

## Build from source

With [Rust and the platform tools](CONTRIBUTING.md#what-you-need) installed, run this in the repository root.

```sh
cargo build --release --locked -p hoardling
```

[MIT licence](LICENSE)

Ditto and SparkClip belong to their owners, and Hoardling has no connection with them.

<a href="https://slint.dev">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/MadeWithSlint-logo-light.svg">
    <img src="docs/pictures/MadeWithSlint-logo-dark.svg" width="160" alt="Made with Slint">
  </picture>
</a>
