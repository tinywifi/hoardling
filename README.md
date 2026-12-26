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
into groups. You can also edit or compare clips, and read the text in a picture.

## Get Hoardling

There is no download yet, but you can [build Hoardling yourself](#build-from-source).

[Download Hoardling](https://github.com/tinywifi/hoardling/releases/latest) for Windows 10 or 11
(installer or portable ZIP, x64 and ARM64) or macOS 11 and later (one disk image for Intel and Apple silicon).

<!-- Before publication, verify the release link, SHA256SUMS and package listings. Add published Scoop and Homebrew commands. winget, Scoop and Homebrew are not live yet. -->
Once the winget listing is live, Windows users can run

```powershell
winget install tinywifi.Hoardling
```

Scoop and Homebrew packages are in preparation.

The downloads have no signing certificate, so SmartScreen and Gatekeeper warn you the first time.
Compare the SHA-256 hash of your download with its entry in `SHA256SUMS` on the release page.

### Windows

In PowerShell, type `Get-FileHash` and a space, drag the download in and press Enter.
If the hash matches, run the installer or extract the ZIP. At “Windows protected your PC”, choose **More info**
then **Run anyway**. If Smart App Control blocks it, leave protection on and wait for a signed build.

### macOS

In Terminal, type `shasum -a 256` and a space, drag the download in and press Return.
If the hash matches, open the disk image and drag Hoardling to Applications.
On macOS 15 or later, try opening it once, then choose **Open Anyway** in System Settings →
Privacy & Security. On earlier versions, Control-click Hoardling in Finder and choose **Open** twice.

Allow Hoardling under Privacy & Security → Accessibility to paste directly into other apps.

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

## Coming from Ditto

Type `>import from ditto` in the search box. Hoardling reads a copy of the database.
Your groups and titles come across, and “Never Auto Delete” becomes “Keep”.

## Six looks

Choose a look the first time you open Hoardling. You can change it and the accent colour in Settings.

![The same rehearsal email in Sheet and Workbench with side previews, Menu and Inset with numbered rows, Glide with a roomier list and Still with search at the bottom](docs/pictures/looks.png)

## What stays on your computer

Hoardling needs no account and sends no clips anywhere. [Update checks](docs/updates.md) are off
by default. Your [history](docs/data-folder.md) is stored unencrypted. System clipboard sharing
and backups to a shared folder can still put copies elsewhere.

Hoardling skips copies marked private. Some password managers leave that mark out.
Add yours to “Apps to leave out” and [test the rule](docs/guide.md#what-is-not-recorded) with dummy text.

## Size and speed

Measured on 26 December 2026 on a GitHub runner with Windows Server 2025. Lower is better.

| | Hoardling | Ditto 3.25.113.0 | SparkClip 0.2.0 |
|---|---|---|---|
| Plain text copied until recorded | 3.0 ms | 109.0 ms | 2.9 ms |
| Plain picture copied until recorded | 11.6 ms | 122.0 ms | 14.9 ms |
| Window, first opening | 42.95 ms | 59.28 ms | 8.42 ms |
| Window, next openings | 3.77 ms | 9.76 ms | 4.79 ms |
| Memory after the start | 2.89 MB | 2.25 MB | 2.89 MB |
| Memory with the window open | 12.98 MB | 11.55 MB | 14.21 MB |
| Memory 65 s after closing the window | 1.23 MB | 11.06 MB | 13.28 MB |
| Program on disk | 22.25 MB | 12.95 MB | 12.47 MB |

These are medians, except for the size on disk. Memory is the private working set. SparkClip also
needs less processor time for a text, and is much sooner with text that a program only promises
through OLE (3.0 ms against 55.0 ms). [All figures and the method](docs/performance.md) are on a
page of their own.

The release build still needs a full [test by hand](docs/manual-checks.md) on Windows and macOS.

Planned for later releases, and not part of this one: sync between computers, scripts, a history
locked with a password, Touch ID or Windows Hello, copy buffers, and more control from the command line.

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
