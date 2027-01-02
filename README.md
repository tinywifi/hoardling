<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/banner-dark.svg">
    <img src="docs/pictures/banner.svg" alt="Hoardling">
  </picture>
</h1>

<p align="center">Hoardling remembers what you copy on Windows and macOS so you can find it and paste it again.</p>

<p align="center">
  <a href="https://hoardling.tinywifi.cc/">Website</a> &nbsp;
  <a href="https://github.com/tinywifi/hoardling/releases"><strong>Download</strong></a> &nbsp;
  <a href="https://hoardling.tinywifi.cc/install/">Install</a> &nbsp;
  <a href="https://hoardling.tinywifi.cc/performance/">Performance</a>&nbsp;&nbsp;&nbsp;<a href="https://hoardling.tinywifi.cc/changelog/">Changelog</a>
</p>

<p align="center">
  <a href="https://github.com/tinywifi/hoardling/releases/latest"><img src="https://img.shields.io/github/v/release/tinywifi/hoardling?label=release&amp;labelColor=182e43&amp;color=315778" height="24" alt="Latest release"></a>
  <a href="#get-hoardling"><img src="https://img.shields.io/badge/Windows%20%26%20macOS-456380" height="24" alt="Windows and macOS"></a>
  <a href="https://github.com/tinywifi/hoardling/actions/workflows/ci.yml"><img src="https://github.com/tinywifi/hoardling/actions/workflows/ci.yml/badge.svg" height="24" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-MIT-315778?labelColor=182e43" height="24" alt="MIT licence"></a>
  <a href="https://rustyard.store/apps/hoardling/"><img src="https://rustyard.store/badge.svg" height="24" alt="Listed on Rustyard"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/menu-dark.png">
    <img src="docs/pictures/menu.png" width="520" alt="Menu with a rehearsal email selected for pasting into Mail, a pinned address, a colour swatch, a mountain picture, a link and a line of code">
  </picture>
</p>

## Get Hoardling

[Download Hoardling](https://github.com/tinywifi/hoardling/releases/latest) or use a package manager.
The downloads have no paid certificate, so Windows and macOS warn you before the first start.
[Installing Hoardling](docs/installing.md) explains how to check a download and get past the warning.

### Windows 10 and 11

Choose the installer or portable ZIP for x64 or ARM64. You can also install with winget.

```powershell
winget install tinywifi.Hoardling
```

Or with Scoop:

```powershell
scoop bucket add hoardling https://github.com/tinywifi/hoardling
scoop install hoardling/hoardling
```

Or with Chocolatey, in a terminal that runs as administrator:

```powershell
choco install hoardling
```

### macOS 11 and later

One disk image works on both Apple silicon and Intel. You can also install with Homebrew.

```sh
brew tap tinywifi/hoardling https://github.com/tinywifi/hoardling
brew install --cask tinywifi/hoardling/hoardling
```

To paste directly into other apps on a Mac, allow Hoardling under System Settings →
Privacy & Security → Accessibility.

### Coming from Ditto

Type `>import from ditto` in the search box. Hoardling reads a copy of the database.
Your groups and titles come across, and “Never Auto Delete” becomes “Keep”.

## Using Hoardling

Find a clip by typing a few letters, paste several clips one after another, and sort the ones you need
into groups. Drag a clip into another app or a folder, or drop files on the window to keep them. You can
also edit or compare clips, and read the text in a picture.

### Finding last week’s email

Choose a shortcut the first time you open Hoardling. To paste last week’s message about the hall,
press that shortcut in Mail, type `rehearsal` and press <kbd>Enter</kbd>. To narrow the list to the
last two weeks in Mail, [filter it](docs/search.md) with `app:mail since:2w`.

Keep the hall address with <kbd>Ctrl</kbd>+<kbd>K</kbd> (<kbd>Cmd</kbd>+<kbd>K</kbd> on a Mac).
It stays even when old clips drop out of history. Put the address, directions and poster in a group
for the next concert.

### Filling in a form

For a form with separate fields for the hall, street and town, give “Paste the next clip” a shortcut.
Select the clips with <kbd>Shift</kbd> and the arrow keys, then choose “Paste one after another”.
Move through the form and press your shortcut once per field.
[The guide](docs/guide.md#several-clips-at-once) also covers joining clips into one paste.

If the times are only on a photo of the poster, turn on “Read text in images” and choose “Read text in this image”.
The words become a separate clip you can search.

### Your own scripts

A small script can change, file or leave out a clip when you copy it, paste it or ask for it.
Scripts are off until you turn them on. They cannot reach files or the network, unless you let them
start programs from a list that you make. [How to write one](docs/scripts.md)

Other programs can use your history through [commands](docs/guide.md#from-the-command-line) such as
`hoardling search`, once you allow that.

### Six looks

Choose a look the first time you open Hoardling. You can change it and the accent colour in Settings.

<details>
<summary>Compare all six looks</summary>

![The same rehearsal email in Sheet and Workbench with side previews, Menu and Inset with numbered rows, Glide with a roomier list and Still with search at the bottom](docs/pictures/looks.png)

</details>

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

Hoardling 0.2.0, Ditto 3.25.113.0 and SparkClip 0.2.0 ran on the same GitHub runner with
Windows Server 2025 on 29 December 2026. Lower is better in every row.
[Compare the charts](https://hoardling.tinywifi.cc/performance/) or read
[all the figures and the method](docs/performance.md).

| Test | Hoardling | Ditto | SparkClip |
|:---|---:|---:|---:|
| Plain text to history | 3.1 ms | 113.3 ms | 2.0 ms |
| Plain picture to history | 14.3 ms | 119.5 ms | 16.4 ms |
| First time the window opens | 26.26 ms | 64.72 ms | 8.60 ms |
| Reopen the window | 3.14 ms | 2.73 ms | 4.60 ms |
| Memory at start | 2.46 MB | 2.25 MB | 2.88 MB |
| Memory with the window open | 12.87 MB | 11.61 MB | 14.24 MB |
| Memory 65 s after closing the window | 1.14 MB | 11.10 MB | 13.29 MB |
| App on disk | 25.29 MB | 12.95 MB | 12.47 MB |

These are medians, except for the size on disk. Memory is the private working set. SparkClip also
uses less processor time per text copy and records text promised through OLE sooner than Hoardling
(3.0 ms against 54.2 ms).

Version 0.1.0 was tried by hand on one Windows PC, but not with every point of the
[list](docs/manual-checks.md). Nobody has used it by hand on a Mac yet.

## Build from source

With [Rust and the platform tools](CONTRIBUTING.md#what-you-need) installed, run this in the repository root.

```sh
cargo build --release --locked -p hoardling
```

## Licence

Hoardling is available under the [MIT licence](LICENSE).

Ditto and SparkClip belong to their owners, and Hoardling has no connection with them.

<a href="https://slint.dev">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/MadeWithSlint-logo-light.svg">
    <img src="docs/pictures/MadeWithSlint-logo-dark.svg" width="160" alt="Made with Slint">
  </picture>
</a>
