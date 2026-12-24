# Performance

How Hoardling is measured against other Windows clipboard managers, and what has
been measured so far. Hoardling's app does not run yet, so its column is empty.

## Results

Measured on 2026-12-25. Each figure is the median of 3 runs, with the lowest and
highest run in brackets. MB means 1,048,576 bytes.

| Figure | Ditto 3.25.113.0 | SparkClip 0.1.4 | Hoardling |
|---|---|---|---|
| Private working set, idle after start (MB) | 2.21 (2.2 to 2.24) | 2.8 (2.78 to 3.05) | not measured yet |
| Commit, idle after start (MB) | 3.08 (3.07 to 3.14) | 3.81 (3.7 to 4.04) | not measured yet |
| Private working set, idle after 80 copies (MB) | 4.08 (4.06 to 4.15) | 3.15 (2.85 to 3.23) | not measured yet |
| Commit, idle after 80 copies (MB) | 5.84 (5.79 to 6.09) | 5.39 (5.36 to 5.59) | not measured yet |
| CPU time in 60 s idle (ms) | 0 (0 to 0) | 0 (0 to 0) | not measured yet |
| CPU time per text copy (ms) | 3.66 (2.93 to 3.91) | 1.46 (0.98 to 1.71) | not measured yet |
| CPU time per image copy (ms) | 13.67 (11.72 to 13.67) | 27.34 (24.41 to 30.27) | not measured yet |
| Threads | 5 (5 to 5) | 8 (8 to 8) | not measured yet |
| Handles | 199 (199 to 205) | 292 (292 to 293) | not measured yet |
| Start to first copy recorded (ms) | 240 (237 to 240) | 127 (125 to 133) | not measured yet |
| History on disk after 80 copies (MB) | 32.32 (32.32 to 32.32) | 7.02 (7.02 to 7.02) | not measured yet |
| Program on disk (MB) | 12.95 | 10.99 | not measured yet |
| Copies not recorded, with a 1 s pause between copies | 0 (0 to 0) | 0 (0 to 0) | not measured yet |

Without the pause, Ditto did not record 74 and 75 of 150 copies in two runs, each
copy made within milliseconds of the one before being recorded. That was an earlier
form of the script with 120 texts and 30 images. SparkClip was not run without the
pause, so how it does there is not known.

## Machine

A GitHub `windows-latest` runner: Windows Server 2025 Datacenter 10.0.26100, AMD
EPYC 9V74, 2 logical processors, 8 GB of memory. Both programs ran one after the
other in the same job. GitHub does not always give the same processor.

## Programs

- Ditto 3.25.113.0, the portable zip from its release page, default settings.
- SparkClip 0.1.4, `sparkclip.exe` from its release page, started with
  `--minimized`, default settings. SparkClip is made for Windows 11; this is the
  server edition of the same build number.

The workflow downloads both and checks their hashes. Neither is stored in this
repository.

## Method

`scripts/bench.ps1` does the measuring and `.github/workflows/bench.yml` runs it.
Windows clipboard history was turned off.

Each run starts a fresh copy of the program with no history.

1. Start it and wait 5 s. Read memory.
2. Copy 64 texts, then 16 images, from the script's own process. The bytes come
   from a fixed seed, so every program gets the same ones (SHA-256 `00374eea…`).
   58 texts are 20 to about 300 characters, 5 are about 4,000 and one is about
   100,000. The images are bitmaps of flat blocks with a band of noise, from
   320×200 to 1920×1080, 31.7 MB uncompressed in all.
3. After each copy, wait until the program has recorded it, then pause 1 s.
4. Wait 5 s, then measure CPU time over 60 s of doing nothing.
5. Read memory, threads, handles and the size of the history files.
6. End the process, empty the clipboard, start it again and copy a new short text
   about every 110 ms until one is recorded.

The sign that a copy was taken: the number of rows in the program's history
database went up (`Main` in Ditto's `Ditto.db`, `clips` in SparkClip's
`history.db`). The script reads it every 10 ms through a read-only connection.

- Private working set is `WorkingSetPrivate` from Windows' process counters.
  Commit is the process's private bytes. Both are summed over every process with
  the program's name.
- CPU time per copy is the program's processor time over all copies of one kind,
  the pauses and 3 s afterwards included, divided by the number of copies.
- History on disk is every file the program created, settings and SQLite's
  write-ahead log included, read while the program was running.

## What the figures do not show

- How fast the window opens, how fast search is, or how fast a clip is pasted.
- A large history. 80 clips is small, and memory and search may grow differently
  with thousands. These figures cannot be compared with a program's own claims
  made at 1,000 items.
- Memory after the window has been opened. It was never opened.
- A difference in start time smaller than about 110 ms. The times themselves are
  only good to that step, and they were taken just after the program had run, so
  they are not cold starts.
- A difference in CPU time below Windows' accounting step of about 15.6 ms: 0 ms
  idle means less than that, and a per-copy figure is uncertain by about 0.25 ms
  for text and 1 ms for images.
- A real desktop. The runner is a virtual server without a person using it, and
  its antivirus and other services may differ from those on a home machine.
- Why the histories differ in size. Ditto's is about as large as the uncompressed
  images and SparkClip's is far smaller, but the stored formats were not examined.
- Installed editions. Ditto was measured in its portable form only.
- Windows' own clipboard history (Win+V), CopyQ, EcoPaste and others, which were
  not measured.

## Running it

Start the `bench` workflow by hand, or on a throwaway Windows account:

    ./scripts/bench.ps1 -Program C:\x\tool\tool.exe -ProcessName tool -Label Tool `
        -Database '%APPDATA%\tool\history.db' -Table clips

It overwrites the clipboard and deletes the program's data folder between runs. It
refuses to start if that folder already exists or the program is already running.
