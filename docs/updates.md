# Update check

Hoardling can look for a newer release and download it. It never installs or
opens anything. The check is off by default, and a build made without a public
key does not have it at all.

A check makes two small requests to the releases page: one for the manifest,
one for its signature. The download is a third request, made only when the user
asks for it. The file goes to the user's downloads folder.

## The manifest

`hoardling-update.toml`, with its signature beside it as
`hoardling-update.toml.minisig`:

```toml
version = "1.10.0"
date = 2026-12-25

[windows-x86_64]
file = "Hoardling-1.10.0-setup.exe"
size = 3481600
sha256 = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
url = "https://github.com/tinywifi/hoardling/releases/download/v1.10.0/Hoardling-1.10.0-setup.exe"

[windows-aarch64]
file = "Hoardling-1.10.0-setup.exe"
size = 3481600
sha256 = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
url = "https://github.com/tinywifi/hoardling/releases/download/v1.10.0/Hoardling-1.10.0-setup.exe"

[macos]
file = "Hoardling-1.10.0-macos.dmg"
size = 6291456
sha256 = "60303ae22b998861bce3b28f33eec1be758a213c86c93c076dbe9f558c11c752"
url = "https://github.com/tinywifi/hoardling/releases/download/v1.10.0/Hoardling-1.10.0-macos.dmg"
```

- `version` follows [semver](https://semver.org) without a leading `v`. So 1.10
  comes after 1.9, and `1.2.0-rc.1` before `1.2.0`. A pre-release is only offered
  to someone who already runs one.
- `date` is a TOML date, without quotes.
- The platforms are `windows-x86_64`, `windows-aarch64` and `macos`, where one
  file serves both kinds of Mac. Both kinds of Windows get the same setup file,
  but each needs its own entry. A platform that is left out sees no update.
- A portable copy is told about a new version but does not download it, because the
  setup file would put a second copy with an empty history beside it. The notice
  says to extract the new portable zip over the old folder, or for a copy from
  Scoop, which commands update it.
- `file` may use letters, digits, `.`, `-` and `_`, and cannot start or end with
  a dot.
- `size` is in bytes, at most 256 MiB.
- `url` must start with `https://`.
- Unknown keys are ignored.

## Making the key

Once, by the project owner, on a machine of their own:

```
minisign -G -E
```

This needs minisign 2.0 or later, where `-E` asks for an Ed25519 key. The secret
key stays with the owner, with a password and a backup, and is never put in the
repository or in a build service. Use it for nothing except this manifest.

Commit `minisign.pub`, unchanged, as `packaging/update.pub`. Every build reads
the public key from that file.

There is no way to replace the key in copies that are already installed. If it
is lost, they stop seeing updates. If it is stolen, whoever has it can sign an
update they will accept, and users have to be told some other way.

## Signing a release

Every release needs a manifest, except pre-releases. Hoardling reads it from the
release GitHub calls "latest", so once a release without one takes that place,
every check fails.

1. Make the release as a draft and upload the finished files to it.
2. Write the manifest with the size and SHA-256 of the files you built and
   tested (`shasum -a 256`, or `Get-FileHash` in PowerShell), not of whatever
   the releases page hands back. The address uses the tag, as above, because
   files in a draft have a different one.
3. Sign it: `minisign -E -Sm hoardling-update.toml`, or `minisign -s <key file> -Sm hoardling-update.toml`
   if the key is not in the place where minisign looks for it. The two do not go together.
4. Check it as Hoardling will: `minisign -H -Vm hoardling-update.toml -p packaging/update.pub`
   That is the file the builds read the key from. Without `-H`, minisign also accepts its old signature format, which Hoardling
   refuses.
5. Upload the manifest and its signature to the draft. Any later change to the
   manifest, even a line ending, needs a new signature.
6. Publish the draft.

## What is checked

| Check | What it stops |
| --- | --- |
| Signature over the exact bytes of the manifest, before any of it is read | A changed or invented manifest, or one signed with another key |
| Versions older than the running one, or equal to it, are ignored | Being moved back to an older release |
| A version that cannot be read is an error | A broken manifest passing for "up to date" |
| Size and SHA-256 from the signed manifest | A download that was changed, cut short or swapped |
| The download has a temporary name until both match, and is deleted if they do not | Opening a file that failed, or losing the good one it would have replaced |
| `file` is a plain name | Writing outside the chosen folder |
| https only, also after a redirect | Others on the network reading or changing the traffic |
| Limits on size and time while reading | A server that sends without end, or hardly at all |

## What is not

- **Being held back.** Whoever controls the server can keep sending an old
  manifest with its old, valid signature. Someone who runs that version or a
  newer one is then told there is nothing new. Someone on an even older one is
  offered the old release as the update, even if it has a hole that was fixed
  since. Hoardling cannot tell this from a quiet project, so the date of the
  manifest is there to be shown. A date that is months old while the project is
  active is the only sign.
- **Unfinished downloads.** If Hoardling is closed during a download, a file
  ending in `.partial` stays in the folder and can be deleted.
- **The system's own checks.** Browsers mark what they download, which makes
  Windows and macOS look at it more closely when it is first opened. Hoardling
  does not add that mark.
- **Who asks.** The server sees the address the request comes from, as with any
  request. It gets no cookies, no language and no system version, only the
  program's name.

## Requests

They go through WinHTTP on Windows and NSURLSession on macOS, so system proxy
settings and trusted certificates apply. A proxy that asks for a login is not
supported on Windows, because answering could send the user's Windows login.
On macOS the code is part of Foundation, which the app has loaded anyway.

On Windows, `winhttp.dll` is loaded for each request and let go of afterwards.
The system does not give everything back. In a test program on GitHub's Windows
Server 2025 runner, `winhttp.dll` was still in memory a minute after the last of
twelve requests and gone after 130 seconds. Twenty other system libraries for
encryption and networking stayed, and private memory was 2,448 KiB, up from 964
KiB before the first request.
