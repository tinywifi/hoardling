# Performance

How Hoardling is measured against other Windows clipboard managers, and what has
been measured so far. Hoardling's app does not run yet, so its column is empty.

## Results

Measured on 2026-12-24 (UTC). Each figure is the median of 3 runs, with the lowest
and highest run in brackets, except the program's size. MB means 1,048,576 bytes.

| Figure | Ditto 3.25.113.0 | SparkClip 0.1.4 | Hoardling |
|---|---|---|---|
| Private working set, idle after start (MB) | 2.18 (2.18 to 2.25) | 2.8 (2.77 to 3.03) | not measured yet |
| Commit, idle after start (MB) | 3.03 (3.02 to 3.11) | 3.73 (3.67 to 3.94) | not measured yet |
| Private working set, idle after 80 copies (MB) | 4.11 (4.09 to 4.21) | 3.15 (3.08 to 3.19) | not measured yet |
| Commit, idle after 80 copies (MB) | 5.93 (5.83 to 6.25) | 5.34 (5.3 to 5.57) | not measured yet |
| Peak working set in use, start to last copy, shared pages included (MB) | 41.64 (41.44 to 42.43) | 52.11 (51.53 to 52.42) | not measured yet |
| Peak commit (private bytes) in use, start to last copy (MB) | 29.71 (29.35 to 29.84) | 34.92 (34.59 to 35.34) | not measured yet |
| Text copy to recorded, median of 64 (ms) | 115 (115 to 115) | 1.2 (1.1 to 1.2) | not measured yet |
| Text copy to recorded, slowest of 64 (ms) | 131 (130 to 193) | 8.1 (7.7 to 14) | not measured yet |
| Image copy to recorded, median of 16 (ms) | 116 (115 to 122) | 27 (22 to 44) | not measured yet |
| Image copy to recorded, slowest of 16 (ms) | 164 (133 to 188) | 103 (95 to 213) | not measured yet |
| CPU time in 60 s idle (ms) | 15.63 (0 to 15.63) | 0 (0 to 0) | not measured yet |
| CPU time per text copy (ms) | 6.84 (6.1 to 7.32) | 0.98 (0.24 to 1.95) | not measured yet |
| CPU time per image copy (ms) | 15.63 (15.63 to 18.55) | 33.2 (31.25 to 35.16) | not measured yet |
| Threads | 5 (5 to 5) | 8 (8 to 8) | not measured yet |
| Handles | 199 (199 to 205) | 292 (292 to 292) | not measured yet |
| Restart with 80 clips to first copy recorded (ms) | 240 (233 to 334) | 122 (117 to 129) | not measured yet |
| History on disk after 80 copies (MB) | 32.32 (32.32 to 32.32) | 7.02 (7.02 to 7.02) | not measured yet |
| Program on disk, measured once (MB) | 12.95 | 10.99 | not measured yet |
| Copies not recorded, 1 s apart | 0 (0 to 0) | 0 (0 to 0) | not measured yet |

## Machine

A GitHub `windows-latest` runner: Windows Server 2025 Datacenter 10.0.26100, AMD
EPYC 7763, 2 logical processors, 8 GB of memory. All three SparkClip runs came first
and then all three Ditto runs, in one job. GitHub does not always give the same
processor.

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
4. Read the peaks. Wait 5 s, then measure CPU time over 60 s of doing nothing.
5. Read memory, threads, handles and the size of the history files.
6. Press the program's hotkey and time its window (see below).
7. End the program, empty the clipboard, start it again and copy a new short text
   every 100 ms or so until one is recorded.

The sign that a copy was taken: the number of rows in the program's history
database went up (`Main` in Ditto's `Ditto.db`, `clips` in SparkClip's
`history.db`). The script reads it through a read-only connection, about every
6 ms for both programs.

- Time to recorded runs from the moment the script has put the copy on the
  clipboard until it first sees the new row. It can be up to one step, about 6 ms,
  too long. It says nothing about work a program does after writing the row.
- Every figure for a process covers the program and those processes it started that
  were still running when the figure was read. CPU time also covers those that had
  ended. Neither program had another process at that moment.
- Private working set is `WorkingSetPrivate` from Windows' process counters.
  Commit is the process's private bytes.
- The two peaks are Windows' own high-water marks since the process started, read
  after the last copy. The working set peak includes pages shared with other
  processes, so it cannot be compared with the private working set rows.
- CPU time per copy is the processor time over all copies of one kind, the pauses
  and 3 s afterwards included, divided by the number of copies.
- History on disk is every file the program created, settings and SQLite's
  write-ahead log included, read while the program was running. SparkClip kept
  32 PNG files for the 16 images beside a small database. Ditto kept one database.

## What the figures do not show

- How fast the window opens. After its hotkey, Ditto showed a window in 147 ms
  (131 to 202) the first time. SparkClip showed no window that the script could see
  within 3 s of Alt+V, and the cause was not examined, so the two are not
  compared. A second opening was not measured for either.
- How fast search is, or how fast a clip is pasted.
- A large history. 80 clips is small, and memory and search may grow differently
  with thousands. These figures cannot be compared with a program's own claims
  made at 1,000 items.
- Copies closer together than 1 s.
- What the programs would do unobserved. Reading the database while a program
  writes to it can delay the write. Ditto's folder showed no write-ahead log and
  SparkClip's did, so the two may not be delayed alike.
- A difference in restart time of the size seen here. The script copies every
  100 ms or so: SparkClip recorded the second copy and Ditto the third or fourth.
  The two medians are about one such step apart, so the true difference may be
  anywhere from near nothing to about two steps. The narrow ranges do not mean
  the times are precise. The programs had just run, so these are not cold starts,
  and a first start was not timed.
- A difference in CPU time below Windows' accounting step of about 15.6 ms.
  Counting in such steps can also miss short bursts altogether, so 0 ms does not
  prove that nothing ran. A per-copy figure is uncertain by about 0.25 ms for
  text and 1 ms for images.
- Why Ditto takes over 100 ms to record a copy. The cause was not examined.
- A real desktop. The runner is a virtual server without a person using it, and
  its antivirus and other services may differ from those on a home machine.
- Installed editions. Ditto was measured in its portable form only.
- Windows' own clipboard history (Win+V), CopyQ, EcoPaste and others, which were
  not measured.

## Running it

On a throwaway Windows account:

    ./scripts/bench.ps1 -Program C:\x\tool\tool.exe `
        -Database '%APPDATA%\tool\history.db' -Table clips

`-Hotkey 0x11,0xC0` (virtual key codes) also times the window. The `bench`
workflow runs the same script by hand once it is on the default branch.

It overwrites the clipboard and deletes the program's data folder between runs. It
refuses to start if that folder already exists or the program is already running.
