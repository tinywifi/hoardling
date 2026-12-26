# Releasing Hoardling

`.github/workflows/release.yml` builds these files and checks them on real
machines. It makes no release, but in a public repository everybody who is
signed in to GitHub can download the files of a run, before anybody has tried
them. A file with a serious fault therefore needs a new version number, even if
it was never released.

| File | What it is |
| --- | --- |
| `Hoardling-<version>-setup.exe` | Installer for one user on Windows 10 or later, no administrator needed, for x64 and ARM |
| `Hoardling-<version>-x64-portable.zip` | Program for Windows 10 or later that keeps its data in its own folder, for Intel and AMD processors |
| `Hoardling-<version>-arm64-portable.zip` | The same for ARM processors |
| `Hoardling-<version>-macos.dmg` | macOS 11 or later, Apple silicon and Intel |
| `SHA256SUMS` | SHA-256 of each file above |

## Making a release

1. Set `version` in the workspace `Cargo.toml`, build once so `Cargo.lock`
   follows, and commit.
2. Wait until `ci.yml` is green for exactly that commit, start `macos.yml` for it
   by hand, and try the points marked "First" in
   [manual-checks.md](manual-checks.md). The release workflow runs none of the
   tests of the code.
3. Tag that commit `v<version>` and push the tag. The workflow stops if the tag
   and `Cargo.toml` disagree. It can also be started by hand from the Actions
   page, without a tag, to try a build.
4. Download the artifact called `Hoardling-<version>` within 14 days. It holds all
   the files.
5. Install it on a real desktop of each system and try the hotkey, the tray icon
   and pasting. The workflow cannot test those.
6. Create a draft release on GitHub for the tag and upload the files and
   `SHA256SUMS`. Its notes say how to open the app and how to remove it, as
   [below](#what-people-see).
7. Write and sign the update manifest as [updates.md](updates.md) says, and
   upload it and its signature to the same draft. Give `windows-x86_64` and
   `windows-aarch64` the same setup file.
8. Publish the draft.

Every normal release needs that manifest. Copies already installed read it from
whatever GitHub calls the latest release, so a release without one breaks every
update check from the moment it is published. That is why it stays a draft until
the manifest and the signature are both there. A pre-release never becomes the
latest one and gets no manifest.

## Update key

Before the first release, make the key pair as [updates.md](updates.md) says and
commit the public half, the file `minisign.pub`, as `packaging/update.pub`. It is
in the source and not in a setting of the repository, so that a change of it
shows as a commit. The secret key never goes to GitHub.

Without that file the workflow stops. A build of your own still works, but it has
no update check, and people who install it can never be told about a newer
version.

If an antivirus program flags a build, report it to the maker as a false
positive. Microsoft takes reports at
<https://www.microsoft.com/wdsi/filesubmission>.

## Signing

A build without certificates still works, and the log says "Not signed", but
[some people cannot open it](#what-people-see) without help. Signing starts as
soon as these secrets exist in the `release` environment:

| Secret | Contents |
| --- | --- |
| `WINDOWS_CERTIFICATE` | PFX file with the certificate and its key, in base64 |
| `WINDOWS_CERTIFICATE_PASSWORD` | Password of that file |
| `MACOS_CERTIFICATE` | `.p12` file with a Developer ID Application certificate, in base64 |
| `MACOS_CERTIFICATE_PASSWORD` | Password of that file |
| `MACOS_NOTARY_KEY` | App Store Connect API key, the text of the `.p8` file |
| `MACOS_NOTARY_KEY_ID` | Id of that key |
| `MACOS_NOTARY_ISSUER` | Issuer id shown next to it |

Do not store them as ordinary repository secrets. Anyone who can push a branch
can change the workflow on it and read those. The Windows and macOS jobs belong
to an environment called `release`, which the owner sets up once, before the
first run:

1. In the repository, open Settings, Environments, and create `release`. If it
   does not exist, the first run creates it without any protection.
2. Under deployment branches and tags, choose "Selected branches and tags" and
   add the branch `main` and the tag `v*`.
3. Turn on "Required reviewers" and add the owner. Each run then waits until the
   owner approves it. Look at what is being built before approving.
4. Add the secrets above as the environment's own secrets.
5. Under Settings, Rules, add a tag ruleset for `v*`, so that only the owner can
   create those tags.

In a private repository, GitHub offers environments only on paid plans, and
required reviewers only on Enterprise. In a public one everybody has both.

The build runs code from Hoardling's dependencies on the same machine before the
signing step. The certificates are only handed to the signing step, but a
dependency that turned hostile could still wait for them. `Cargo.lock` pins the
versions, so read its changes before approving.

Certificate authorities now keep new Windows signing keys on a hardware token or
in their own cloud service, so there may be no PFX file to upload. In that case
replace the `signtool` options in `packaging/windows/package.ps1` with the ones
the service gives. The program, the installer and the uninstaller all go through
them.

Without a Developer ID certificate the macOS app is signed ad hoc. macOS ties the
Accessibility permission to the signature, so people have to grant it again after
every unsigned update. If the login unlocks an encrypted history, macOS may also ask
again whether Hoardling may read its entry in the keychain. That was not tried.

## What people see

Put this into the notes of every release, as far as it applies.

| System | Without a certificate | With one |
| --- | --- | --- |
| Windows | SmartScreen says "Windows protected your PC". "More info" and then "Run anyway" start the file | The same, until the file has a reputation. An expensive EV certificate no longer changes that |
| Windows with Smart App Control on | The file is blocked, and Windows has no way to allow a single program | Allowed |
| macOS 11 to 14 | A double click does not open the app. Control-click it in the Finder, choose "Open" from the menu and then "Open" again. For about an hour after the first try there is also "Open Anyway": on macOS 11 and 12 in System Preferences, Security & Privacy, General, on 13 and 14 in System Settings, Privacy & Security | The same as on macOS 15 |
| macOS 15 or later | A double click does not open the app. After trying once, "Open Anyway" in System Settings, Privacy & Security, does | Opens after one question, if the app is also notarized |

This follows the pages of [Microsoft](https://learn.microsoft.com/windows/apps/package-and-deploy/smartscreen-reputation)
and [Apple](https://support.apple.com/en-us/102445), for macOS 11 to 14 its guides
for [11](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unidentified-developer-mh40616/11.0/mac/11.0),
[12](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unidentified-developer-mh40616/12.0/mac/12.0),
[13](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unidentified-developer-mh40616/13.0/mac/13.0)
and [14](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unidentified-developer-mh40616/14.0/mac/14.0).
It was not tried with a finished file. Do not advise anybody to switch a protection off.

How to remove Hoardling: on Windows through Settings, Apps; on a Mac as
[described below](#macos). Both leave scheduled backups in the folder that was
chosen for them.

## Windows

| What | Where |
| --- | --- |
| Program | `%LOCALAPPDATA%\Programs\Hoardling`, or the folder picked in Setup |
| Clips and settings | `%APPDATA%\Hoardling` |
| Clips and settings of a portable copy | `data`, beside `hoardling.exe` |
| Start menu entry | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Hoardling.lnk` |
| Login entry, if turned on | `Hoardling` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` |
| Uninstall entry | `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{CBC0E224-E587-409B-9F73-76330F875D70}_is1` |

The uninstall entry holds the version, the publisher (`Hoardling contributors`),
the folder and the size, so Settings and deployment tools can show them.

If the environment variable `HOARDLING_DATA` is set, clips and settings are in the
folder it names instead, for installed and portable copies alike.

Installing over an older version replaces the program and leaves the data folder
alone. The portable copy is any folder with a file called `portable` in it.
Extracting a newer zip over it keeps `data`. Setup refuses to install into such a
folder. Put the portable copy in a folder of your own, not at the root of a drive,
where other accounts of the computer can often read and change it. The same holds
for a folder given to Setup.

If Hoardling is running, Setup and the uninstaller ask first and then close it
with `hoardling quit`. They never end it by force on their own.

Silent use:

```
Hoardling-<version>-setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART
Hoardling-<version>-setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /FORCECLOSEAPPLICATIONS
Hoardling-<version>-setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR="%LOCALAPPDATA%\Hoardling-second"
"%LOCALAPPDATA%\Programs\Hoardling\unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES
```

The first installs or updates, and fails with an exit code other than 0 if
Hoardling does not close. The second ends it by force in that case, and is meant
for silent updates. Hoardling is not running after a silent update, so start
`hoardling.exe` in the program folder afterwards, or it records nothing until the
next login. The third installs into another folder, which later updates
find again. `/LOG="<file>"` writes down what happened. The fourth uninstalls and
always keeps clips and settings. Only the box in the uninstaller's window, which
starts empty, deletes them. The box is only there when they are in the usual
folder. With `HOARDLING_DATA`, in a folder with a `portable` file, or when the
usual folder is a link to another one, the uninstaller says where they are and
leaves them.

Before it removes the program, the uninstaller runs `hoardling give-back-win-v`,
which returns Win+V to Windows if Hoardling had taken it.

## Windows on ARM

The one installer holds the x64 and the ARM program and installs the one that
fits the computer, so nobody has to choose. Only the portable zips are separate.

The workflow builds the ARM program on an x64 machine and then installs, updates
and removes it on a `windows-11-arm` machine, which costs the same per minute as
an x64 Windows one. The `Hoardling-<version>` artifact is not made if that fails.

## Imports

Before packaging, `packaging/windows/check-imports.ps1` reads what each Windows
program imports. It stops the release on `SetWindowsHookEx`, which antivirus and
anti-cheat programs take for spying, and on any DLL that is not on its list of
DLLs every Windows has. That covers a C runtime that was not linked in. When a
new dependency brings in a DLL of Windows, add it to the list. The check does not
see what a program loads by name while it runs.

## macOS

| What | Where |
| --- | --- |
| Bundle identifier | `cc.tinywifi.hoardling` |
| Clips and settings | `~/Library/Application Support/Hoardling` |
| Login entry, if turned on | `~/Library/LaunchAgents/cc.tinywifi.hoardling.plist` |

The identifier must stay the same for good, because macOS files permissions under
it. There is no uninstaller: quit Hoardling, move the app to the Bin, and delete
the two paths above if they should go too. If the history was encrypted and the
login unlocked it, also delete the entry "Hoardling history" in Keychain Access:
with it, an old copy of the history can still be opened. Scheduled backups stay in
the folder that was chosen for them.

## Building the files locally

On Windows, with Rust, the Windows SDK, the MSVC build tools for x64 and ARM64,
Inno Setup 6.6 or later and PowerShell 7.4 or later:

```
python packaging\notices.py THIRD-PARTY-NOTICES.txt
rustup target add aarch64-pc-windows-msvc
packaging\windows\build.ps1 -Version 0.1.0 -Arch x64
packaging\windows\build.ps1 -Version 0.1.0 -Arch arm64
packaging\windows\package.ps1 -Version 0.1.0 -Notices THIRD-PARTY-NOTICES.txt
```

On macOS, with Rust for both targets and the Xcode command line tools:

```
python3 packaging/notices.py THIRD-PARTY-NOTICES.txt
packaging/macos/build.sh
packaging/macos/package.sh 0.1.0 THIRD-PARTY-NOTICES.txt
```

The files end up in `target/dist`. `packaging/windows/test.ps1` installs and
removes Hoardling for real, so it refuses to start where Hoardling is in use.

## Licences

`packaging/notices.py` collects the licence texts of everything linked into the
program. It fails if a dependency is under a licence that is not on its list. The
Rust standard library has a fixed entry, `packaging/licences/rust-std.txt`. Check
it when a new Rust version changes what the library is built from. SQLCipher has one too,
`packaging/licences/SQLCipher.txt`, because cargo counts its source as a build tool.
Slint's royalty-free licence also asks for a visible credit in the app or on the
download page.

## Icon

The icon is a spotted cloth tied into a bundle, with a yellow slip sticking out.
The drawings are the SVG files in `packaging/icon`. The main one is for 32 pixels
and more. 16, 20 and 24 pixels have simpler drawings of their own, because the
main one blurs there, and so has 16 pixels on macOS. After a change, run
`uv run packaging/icon/render.py` and commit what it writes.
