# Installing Hoardling

Hoardling runs on Windows 10 and 11 and on macOS 11 or later. It is free, and on Windows it
needs no administrator.

It has no paid certificate, so Windows and macOS do not know who made it and warn you before
the first start. [Below](#the-warning-at-the-first-start) is what you see and which click goes
on. You never have to switch off a protection.

## Windows

**With the installer.** Download the file that ends in `-setup.exe` from the
[releases page](https://github.com/tinywifi/hoardling/releases/latest) and open it. It fits
Intel, AMD and ARM processors. It installs Hoardling only for you, into
`%LOCALAPPDATA%\Programs\Hoardling`, and you can choose another folder the first time. An update
goes into the folder that you chose.

**Without installing.** Download the file that ends in `-x64-portable.zip`, or in
`-arm64-portable.zip` if your computer has an ARM processor. Unpack it into a folder of your
own, such as `Documents\Hoardling`, and open `hoardling.exe` there.

**With winget.** Open the Terminal and type the line below. This works as soon as Microsoft
has taken Hoardling into its list. Until then winget says that it found no package.

```
winget install tinywifi.Hoardling
```

**With [Scoop](https://scoop.sh).**

```
scoop bucket add hoardling https://github.com/tinywifi/hoardling
scoop install hoardling/hoardling
```

**With [Chocolatey](https://chocolatey.org).** Type this in a terminal that runs as
administrator. Hoardling is installed for the user who runs Chocolatey, not for all users of the
computer.

```
choco install hoardling
```

After winget, Scoop and Chocolatey, open Hoardling from the Start menu.

**From a script.** With `/S` the installer shows no window and asks nothing, and it does not start
Hoardling at the end. `/DIR="C:\My folder\Hoardling"` picks the folder and `/LOG="C:\log.txt"` writes
down what happened. The exit code is 0 if all went well. The switches of the installer of 0.1,
such as `/VERYSILENT`, still work.

```
Hoardling-<version>-setup.exe /S
```

## macOS

**With the disk image.** Download the file that ends in `-macos.dmg` from the
[releases page](https://github.com/tinywifi/hoardling/releases/latest), open it and drag
Hoardling to Applications. It fits Apple silicon and Intel.

**With [Homebrew](https://brew.sh).**

```
brew tap tinywifi/hoardling https://github.com/tinywifi/hoardling
brew install --cask tinywifi/hoardling/hoardling
```

To paste into other apps, Hoardling needs your permission: System Settings, Privacy &
Security, Accessibility. Without it, Hoardling puts the clip on the clipboard and you paste it
yourself. macOS forgets this permission with every update of an app without a certificate, so
you have to give it again then.

## The warning at the first start

**Windows** says "Windows protected your PC". Click "More info" and then "Run anyway".

If Smart App Control is on, Windows blocks Hoardling and cannot make an exception for one
program. Hoardling does not run on such a computer yet. Please do not switch the protection
off for it.

**macOS 15 or later** says that it could not check Hoardling. Close that window with "Done",
not with "Move to Bin". Then open System Settings, Privacy & Security, scroll down to
Security, click "Open Anyway" and confirm it with your password. The button is there for about
an hour after you tried to open Hoardling.

**macOS 11 to 14:** hold Control while you click Hoardling in the Finder, choose "Open" from
the menu and then "Open" again.

macOS remembers your answer. After an update it may ask again.

## Checking a download

Each release has a file `SHA256SUMS` with the checksum of every other file. If yours is the
same, the download arrived whole. This shows the checksum of your file:

- Windows, in the Terminal: `Get-FileHash` and the name of the file
- macOS, in the Terminal: `shasum -a 256` and the name of the file

Capital and small letters make no difference. If you use GitHub's own program `gh`, it can also
tell you whether GitHub built the file from this source:
`gh attestation verify <file> -R tinywifi/hoardling`

## Updating

Your clips and settings stay in every case.

| Installed with | What to do |
| --- | --- |
| Installer | Open the new installer. It closes Hoardling first |
| Portable zip | Quit Hoardling and unpack the new zip over the old folder |
| winget | `winget upgrade tinywifi.Hoardling`, then open Hoardling again |
| Scoop | `hoardling quit-for-update`, then `scoop update`, `scoop update hoardling`, and open Hoardling again |
| Chocolatey | `choco upgrade hoardling` as administrator, then open Hoardling again |
| Disk image | Quit Hoardling and drag the new one to Applications |
| Homebrew | `brew update`, then `brew upgrade --cask tinywifi/hoardling/hoardling` |

## Removing Hoardling

| Installed with | What to do |
| --- | --- |
| Installer or winget | Settings, Apps, Hoardling, Uninstall. Your history stays unless you tick the box that deletes it |
| Portable zip | Turn off "Start at login" in Hoardling's settings if you use it, quit Hoardling and delete the folder. Your history is in there too |
| Scoop | `scoop uninstall hoardling`. Your history stays. With `-p` at the end it is deleted |
| Chocolatey | `choco uninstall hoardling` as administrator. Your history stays |
| Disk image | Quit Hoardling and move it to the Bin |
| Homebrew | `brew uninstall --cask hoardling`. Your history stays. With `--zap` it goes to the Bin |

The uninstaller closes Hoardling and removes the program, its folder, the entry in the Start menu
and the start at login. Backups in a folder that you chose always stay. To uninstall without a
window, run `uninstall.exe /S` in the folder of the program. That always keeps your history.

If you let the portable copy have Win+V, take that back in the settings before you delete it.
The uninstaller and Scoop do that for you.

## Where your history is

| Installed with | Folder |
| --- | --- |
| Installer, winget or Chocolatey | `%APPDATA%\Hoardling` |
| Portable zip | `data`, beside `hoardling.exe` |
| Scoop | `%USERPROFILE%\scoop\persist\hoardling\data` |
| Disk image or Homebrew | `~/Library/Application Support/Hoardling` |

On Windows you can paste such a path into the address bar of the Explorer. On a Mac use "Go to
Folder" in the Finder's menu "Go". If you delete the folder, your clips and settings are gone.

If Hoardling started with your Mac, also delete
`~/Library/LaunchAgents/cc.tinywifi.hoardling.plist`. Pictures that you pasted as a path
or dragged can still be in `~/Library/Caches/cc.tinywifi.hoardling`, or in `%USERPROFILE%\.hoardling`
on Windows. Backups that Hoardling made for you stay in the folder that you chose for them.
[The data folder](data-folder.md) says more about the files.
