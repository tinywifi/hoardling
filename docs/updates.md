# Update check

Hoardling can look for a newer release and download it. It never installs or
opens anything. The check is off by default, and a build made without a public
key does not have it at all.

A check makes two small requests to the releases page: one for the manifest,
one for its signature. The download is a third request, made only when the user
asks for it.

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

[macos]
file = "Hoardling-1.10.0.dmg"
size = 6291456
sha256 = "60303ae22b998861bce3b28f33eec1be758a213c86c93c076dbe9f558c11c752"
url = "https://github.com/tinywifi/hoardling/releases/download/v1.10.0/Hoardling-1.10.0.dmg"
```

- `version` follows [semver](https://semver.org) without a leading `v`. So 1.10
  comes after 1.9, and `1.2.0-rc.1` before `1.2.0`.
- `date` is a TOML date, without quotes.
- The platforms are `windows-x86_64`, `windows-aarch64` and `macos`, where one
  file serves both kinds of Mac. A platform that is left out sees no update.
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

`-E` asks for an Ed25519 key. The secret key stays with the owner, with a
password and a backup, and is never put in the repository or in a build service.
Use it for nothing except this manifest.

The public key is the second line of `minisign.pub`. Release builds get it from
the environment:

```
HOARDLING_UPDATE_KEY=RW... cargo build --release
```

There is no way to replace the key in copies that are already installed. If it
is lost, they stop seeing updates. If it is stolen, whoever has it can sign an
update they will accept, and users have to be told some other way.

## Signing a release

1. Upload the finished files to the release.
2. Write the manifest with the size and SHA-256 of the files you built and
   tested (`shasum -a 256`, or `Get-FileHash` in PowerShell), not of whatever
   the releases page hands back.
3. Sign it: `minisign -E -Sm hoardling-update.toml`
4. Check it as users will: `minisign -Vm hoardling-update.toml -P RW...`
5. Upload the manifest and its signature together, last. Any later change to the
   manifest, even a line ending, needs a new signature.

Hoardling reads both from the release GitHub calls "latest", which leaves out
drafts and pre-releases. In the moment between the two uploads a check can fail.
The next one works.

## What is checked

| Check | What it stops |
| --- | --- |
| Signature over the exact bytes of the manifest, before any of it is read | A changed or invented manifest, or one signed with another key |
| Older and equal versions are ignored | Being moved back to an old release with a known hole |
| A version that cannot be read is an error | A broken manifest passing for "up to date" |
| Size and SHA-256 from the signed manifest | A download that was changed, cut short or swapped |
| The download has a temporary name until both match, and is deleted if they do not | Opening a file that failed, or losing the good one it would have replaced |
| `file` is a plain name | Writing outside the chosen folder |
| https only, also after a redirect | Others on the network reading or changing the traffic |
| Limits on size and time while reading | A server that sends without end, or hardly at all |

## What is not

- **Being held back.** Whoever controls the server can keep sending an old
  manifest with its old, valid signature. Hoardling then finds nothing newer.
  It cannot tell this from a quiet project, so the date of the manifest is there
  to be shown. A date that is months old while the project is active is the only
  sign.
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
