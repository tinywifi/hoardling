# Releasing Hoardling

`.github/workflows/release.yml` builds these files, checks them on real machines
and puts them into a draft release. Only people who may change the repository see
the draft, and the owner publishes it. But in a public repository everybody who is
signed in to GitHub can download what the jobs of a run hand to each other, for a
day, before anybody has tried it. A file with a serious fault therefore needs a new
version number, even if it was never released.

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
2. Open Actions, "checks", "Run workflow" and start it for `main`. Started by hand
   it also runs on a Mac with an Intel processor. Wait until it is green for exactly
   that commit: the release workflow runs none of the tests of the code.
3. Open Actions, "release files", "Run workflow". This is a dry run: it makes no
   release and keeps the files with the run for 14 days, at the bottom of its page
   as `Hoardling-<version>`.
4. Install these files on a real desktop of each system and try the points marked
   "First" in [manual-checks.md](manual-checks.md), and the hotkey, the tray icon
   and pasting. The workflow cannot test those.
5. Tag the same commit and push the tag. The workflow stops if the tag and
   `Cargo.toml` disagree.

   ```
   git tag v0.1.0
   git push origin v0.1.0
   ```

6. When the run is green, get the files from the draft and open them once more. They
   are a new build, not the files of the dry run.

   ```
   gh release download v0.1.0 -R tinywifi/hoardling -D target/release-files
   ```

7. Write version and hashes into the manifests of the
   [package managers](#package-managers). Look at the change and commit it, but do
   not push it yet: the addresses in it work only after step 9.

   ```
   python3 packaging/managers.py 0.1.0 target/release-files
   git diff
   git commit -am "point the package managers to 0.1.0"
   ```

8. If `packaging/update.pub` exists, sign the update manifest that the script has
   written, `target/release-files/hoardling-update.toml`, as
   [updates.md](updates.md#signing-a-release) says, and upload it and its signature
   to the draft.
9. Open Releases, the draft, the pencil. Write what is new at the top, look at the
   five files, and click "Publish release".
10. Push the commit of step 7, and hand the new version to
    [winget](#winget).

For a version such as `1.2.0-rc.1`, tick "Set as a pre-release" in step 9 and leave
out steps 7, 8 and 10. A pre-release never becomes the one GitHub calls the latest.

If a job fails because of the machine and not of the code, "Re-run failed jobs"
goes on from there. The last job refuses to work while there is already a draft or
a release for the tag, so delete the draft before you run it again.

Everybody can check that a file was built by this workflow, because GitHub signs
that for every run in a public repository:

```
gh attestation verify Hoardling-0.1.0-setup.exe -R tinywifi/hoardling
```

## Package managers

`packaging/managers.py` writes the version, the addresses and the hashes into the
manifests, so nobody copies a hash by hand. It reads them from the files of the
release and stops if a file is not the one in `SHA256SUMS`. Until the first
release the manifests hold zeros in place of the hashes, and nothing can be
installed with them.

| Manager | Manifest | Who can install after the push |
| --- | --- | --- |
| Scoop | `bucket/hoardling.json` | Everybody who added this repository as a bucket |
| Homebrew | `Casks/hoardling.rb` | Everybody who added this repository as a tap |
| winget | `packaging/winget` | Everybody, but only once Microsoft has taken over the copy in its own repository |
| Chocolatey | `packaging/chocolatey` | Everybody, but only once a moderator of Chocolatey has approved the package |

### winget

The manifests have to get into
[microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs). The owner opens
the pull request from their own account, because Microsoft asks that person to
accept its [contributor licence agreement](https://cla.opensource.microsoft.com/microsoft/winget-pkgs).
On Windows, after the release is published:

```
winget validate --manifest packaging\winget
winget settings --enable LocalManifestFiles
winget install --manifest packaging\winget
winget install wingetcreate
wingetcreate submit --prtitle "New package: tinywifi.Hoardling version 0.1.0" packaging\winget
```

The first line needs winget 1.28 or later, which `winget --version` shows. An older
one warns that the schema header does not match, because it does not know this version
of the manifest. The second line needs a terminal that runs as administrator. The third
takes the manifest from this computer and not from Microsoft's list, so Windows can show
its [warning](installing.md#the-warning-at-the-first-start) for the setup file, and winget
waits until you answer it. The last line asks for the login to GitHub, makes the fork and
opens the pull request. For later versions
the title is `Update: tinywifi.Hoardling to 0.2.0`. Without Windows the four files go
into `manifests/t/tinywifi/Hoardling/0.1.0/` of a fork. A pull request holds one
version of one program and nothing else.

What happens then, following the
[rules](https://github.com/microsoft/winget-pkgs/blob/master/doc/Policies.md) and the
[checks](https://github.com/microsoft/winget-pkgs/blob/master/doc/Validation.md) of
that repository, read on 26 December 2026:

- A bot asks for the licence agreement in a comment. Answer it as it says.
- Machines install Hoardling without a click, start it and scan it, and then a
  person looks at the pull request. That can take days.
- The rules ask for no signature on an installer like ours. They ask that the file
  passes several virus scanners and that its address has no bad reputation with
  SmartScreen. Programs without a signature are flagged by mistake more often.
- If the label `Binary-Validation-Error` or `Validation-Defender-Error` appears, no
  moderator can wave it through. Report the setup file as a false positive at
  <https://www.microsoft.com/wdsi/filesubmission>, with the address of the pull
  request, and write there when Microsoft has answered. A moderator then starts the
  checks again.

An installed Hoardling is closed by an update with winget and not started again. The
manifest says so after each installation.

### Chocolatey

The owner sends the package from their own account at
[community.chocolatey.org](https://community.chocolatey.org/), whose page shows the API key.
On Windows, after the release is published, in a terminal that runs as administrator:

```
cd packaging\chocolatey
choco pack
choco install hoardling --source . -y
choco uninstall hoardling -y
choco apikey add --source https://push.chocolatey.org/ --key <the key>
choco push hoardling.0.2.0.nupkg --source https://push.chocolatey.org/
```

Every version is sent and looked at anew. Chocolatey asks VirusTotal about the package and
the setup file. By its [rules](https://docs.chocolatey.org/en-us/community-repository/moderation/package-scanner/),
read on 29 December 2026, up to 5 scanners that flag a file are only a note, 6 to 10 need an
exemption by a moderator, and with 11 or more the package comes back.

### Scoop

Hoardling is the portable copy there. Scoop keeps its folder `data` outside the
folder of the version, in `persist\hoardling\data`, so the clips stay at an update
and at `scoop uninstall`. Only `scoop uninstall -p` deletes them.

Scoop does not update a program while it runs, and looks for that before it runs
anything of the manifest. So people have to type `hoardling quit-for-update` first, which the
manifest says after the installation. An uninstall closes Hoardling by itself, gives
Win+V back to Windows and removes the start at login.

`checkver` and `autoupdate` in the manifest are for Scoop's own tools, which can
also write a new version into it.

### Homebrew

The cask can only live in this repository. The
[rules](https://docs.brew.sh/Acceptable-Casks) of Homebrew's own collection ask that an
app passes Gatekeeper, and Hoardling does not without a certificate from Apple.

It has no `auto_updates`, because that word is for apps that install new versions by
themselves, and `brew upgrade` would then pass Hoardling over. An upgrade quits
Hoardling and opens it again. `brew uninstall --zap` also moves the clips to the Bin.

## Update key

The key is what lets installed copies trust the news about a new version. To have
that, make the key pair as [updates.md](updates.md) says before the first release and
commit the public half, the file `minisign.pub`, as `packaging/update.pub`. It is in
the source and not in a setting of the repository, so that a change of it shows as a
commit. The secret key never goes to GitHub.

Without that file the workflow still makes a release, with a warning. Its programs
do not look for new versions at all, and nobody who installed one can be told about
them later by the program itself.

With that file every normal release needs the signed manifest. Installed copies read
it from whatever GitHub calls the latest release, so a release without one breaks
every update check from the moment it is published. That is why it stays a draft
until the manifest and the signature are both there.

Before the draft is made, Microsoft Defender scans the four files, and one that it
flags stops the release. Other scanners are not asked. If any antivirus program flags
a build, find out why, and if it is a false positive, report it to the maker.
Microsoft takes reports at <https://www.microsoft.com/wdsi/filesubmission>, and
[VirusTotal](https://docs.virustotal.com/docs/false-positive-contacts) lists the
addresses of the others.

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
to an environment called `release`. The first run creates it without any
protection, and as long as it holds no secrets that is enough. Protect it before
you add one:

1. In the repository, open Settings, Environments, and open or create `release`.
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
the service gives. The uninstaller, the programs and the setup file all go through
them, the setup file last, because it holds the others.

That is also why the setup is built in the signing step. The script takes both secrets
out of the environment before it starts the compiler, but the certificate stays in the
store of the machine until the setup file is signed.

Without a Developer ID certificate the macOS app is signed ad hoc. macOS ties the
Accessibility permission to the signature, so people have to grant it again after
every unsigned update.

## What people see

[installing.md](installing.md) says this to the people who install Hoardling, and the
draft links to it. Change both together.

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
| Files for other programs | `%USERPROFILE%\.hoardling` |
| Start menu entry | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Hoardling.lnk` |
| Login entry, if turned on | `Hoardling` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` |
| Uninstall entry | `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{CBC0E224-E587-409B-9F73-76330F875D70}_is1` |

The setup is a program of our own, `crates/setup`, and `packaging/windows/build-setup.ps1`
builds it. The uninstaller, `uninstall.exe` in the program folder, is the same program
without the files to install. 0.1.x used Inno Setup. The uninstall entry keeps the name
that Inno Setup gave it, because copies of 0.1.x and the `ProductCode` for winget have
it. Never change it. An update of 0.1.x stays in its folder, and the setup removes
`unins000.exe` and `unins000.dat` there.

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
with `hoardling quit-for-update`. That one leaves the history alone, also if the
person wants it cleared when quitting. They never end it by force.

Silent use:

```
Hoardling-<version>-setup.exe /S
Hoardling-<version>-setup.exe /S /DIR="%LOCALAPPDATA%\Hoardling-second"
"%LOCALAPPDATA%\Programs\Hoardling\uninstall.exe" /S
```

The first installs or updates, and fails if Hoardling does not close. Hoardling is
not running after a silent update, so start `hoardling.exe` in the program folder
afterwards, or it records nothing until the next login. The second installs into
another folder, which later updates find again. The third uninstalls and
always keeps clips and settings. Only the box in the uninstaller's window, which
starts empty, deletes them. The box is only there when they are in the usual
folder. With `HOARDLING_DATA`, in a folder with a `portable` file, or when the
usual folder is a link to another one, the uninstaller says where they are and
leaves them.

The uninstaller cannot delete itself while it runs, so a copy of it in the
temporary folder removes `uninstall.exe` and the program folder once it has ended.
That copy, `Hoardling-uninstall-<number>.exe`, stays in `%TEMP%` until the next
run of Setup or of an uninstaller removes it, or Windows empties the folder.

| Switch | What it does |
| --- | --- |
| `/S`, `/SILENT`, `/VERYSILENT` | No window and no questions. All three are the same |
| `/DIR="<folder>"`, `/D=<folder>` | Installs into this folder, given with its drive. `/D=` needs no quotation marks |
| `/LOG="<file>"` | Writes down what happened. Without a file name it goes to `%TEMP%\Hoardling-setup.log` |
| `/UNINSTALL` | Uninstalls, as `uninstall.exe` does |
| `/SUPPRESSMSGBOXES`, `/NORESTART`, `/FORCECLOSEAPPLICATIONS`, `/NOCANCEL`, `/SP-` | Nothing. They are for scripts that were written for 0.1.x. No switch ends Hoardling by force any more |

Capital and small letters are the same, and `-` works in place of `/`. The exit code
is 0 if all went well, 1 if something failed, 2 for a switch that is not in this table
and 5 if the person cancelled.

Before it removes the program, the uninstaller runs `hoardling give-back-win-v`,
which returns Win+V to Windows if Hoardling had taken it.

## Windows on ARM

The one installer holds the x64 and the ARM program and installs the one that
fits the computer, so nobody has to choose. Only the portable zips are separate.
The installer itself is a 32-bit program, because Windows 10 on ARM runs those and
no x64 ones.

The workflow builds the ARM program on an x64 machine and then installs, updates
and removes it on a `windows-11-arm` machine, which costs the same per minute as
an x64 Windows one. If that fails, there is no draft.

## Imports

`packaging/windows/check-imports.ps1` reads what each Windows program imports,
also the setup and the uninstaller as soon as they are built. It stops the
release on `SetWindowsHookEx`, which antivirus and anti-cheat programs take for
spying, and on any DLL that is not on its list of DLLs every Windows has. That
covers a C runtime that was not linked in. When a new dependency brings in a DLL
of Windows, add it to the list. The check does not see what a program loads by
name while it runs.

## macOS

| What | Where |
| --- | --- |
| Bundle identifier | `cc.tinywifi.hoardling` |
| Clips and settings | `~/Library/Application Support/Hoardling` |
| Pictures pasted as a path or dragged | `~/Library/Caches/cc.tinywifi.hoardling` |
| Login entry, if turned on | `~/Library/LaunchAgents/cc.tinywifi.hoardling.plist` |

The identifier must stay the same for good, because macOS files permissions under
it. There is no uninstaller: quit Hoardling, move the app to the Bin, and delete
the three paths above if they should go too. Scheduled backups stay in
the folder that was chosen for them.

## Building the files locally

On Windows, with Rust, the Windows SDK, the MSVC build tools for x64 and ARM64 and
PowerShell 7.4 or later:

```
python packaging\notices.py THIRD-PARTY-NOTICES.txt
rustup target add aarch64-pc-windows-msvc i686-pc-windows-msvc
packaging\windows\package.ps1 -Version 0.1.0 -Notices THIRD-PARTY-NOTICES.txt
```

On macOS, with Rust for both targets and the Xcode command line tools:

```
python3 packaging/notices.py THIRD-PARTY-NOTICES.txt
packaging/macos/build.sh
packaging/macos/package.sh 0.1.0 THIRD-PARTY-NOTICES.txt
```

The files end up in `target/dist`. `packaging/windows/test.ps1` installs and
removes Hoardling for real, so it refuses to start where Hoardling is in use. It also
downloads the setup file of 0.1.1, to update from it.

## Licences

`packaging/notices.py` collects the licence texts of everything linked into the
program and the setup. It fails if a dependency is under a licence that is not on its list. The
Rust standard library has a fixed entry, `packaging/licences/rust-std.txt`. Check
it when a new Rust version changes what the library is built from. SQLCipher has one too,
`packaging/licences/SQLCipher.txt`, because cargo counts its source as a build tool.
Slint's royalty-free licence asks for its badge on the page with the downloads. The
draft has it at the end of its notes, so leave it there.

## Icon

The icon is a spotted cloth tied into a bundle, with a yellow slip sticking out.
The drawings are the SVG files in `packaging/icon`. The main one is for 32 pixels
and more. 16, 20 and 24 pixels have simpler drawings of their own, because the
main one blurs there, and so has 16 pixels on macOS. After a change, run
`uv run packaging/icon/render.py` and commit what it writes.
