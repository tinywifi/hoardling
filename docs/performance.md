# Performance

How Hoardling is measured against other Windows clipboard managers, and what has
been measured so far. Hoardling is still being built: these figures are from a
development build with an early, simpler window, and they will be measured again
before the first release.

## Results

Measured on 2026-12-25 (UTC). Each figure is the median of 6 runs, with the lowest
and highest run in brackets, except the program's size. MB means 1,048,576 bytes.
Lower is better in every row.

| Figure | Hoardling | Ditto 3.25.113.0 | SparkClip 0.1.4 |
|---|---|---|---|
| Private working set, idle after start (MB) | 2.16 (2.06 to 2.19) | 2.20 (2.18 to 2.24) | 2.88 (2.80 to 3.12) |
| Commit, idle after start (MB) | 3.00 (2.90 to 3.06) | 3.10 (3.05 to 3.11) | 3.83 (3.73 to 4.06) |
| Private working set, idle after 80 copies (MB) | 3.09 (2.99 to 3.14) | 4.84 (4.54 to 5.09) | 3.15 (3.12 to 3.25) |
| Commit, idle after 80 copies (MB) | 4.37 (3.81 to 4.89) | 6.11 (5.68 to 6.17) | 5.40 (5.27 to 5.61) |
| Private working set, window open (MB) | 6.11 (5.99 to 6.61) | 5.89 (5.67 to 5.97) | 6.92 (6.86 to 7.00) |
| Private working set, 5 s after closing the window (MB) | 5.94 (5.87 to 6.38) | 5.71 (5.50 to 5.78) | 5.99 (5.71 to 6.05) |
| Private working set, 75 s after closing the window (MB) | 1.05 (1.01 to 1.11) | 4.08 (3.88 to 5.36) | 4.96 (4.86 to 5.12) |
| Commit, 75 s after closing the window (MB) | 4.81 (4.78 to 5.41) | 7.55 (7.00 to 7.77) | 8.55 (8.05 to 8.76) |
| Peak working set in use, start to last copy, shared pages included (MB) | 44.7 (44.3 to 46.0) | 41.5 (41.4 to 42.6) | 51.8 (50.8 to 52.3) |
| Peak commit (private bytes) in use, start to last copy (MB) | 35.3 (34.3 to 36.1) | 29.8 (29.7 to 30.4) | 34.3 (33.2 to 35.4) |
| Text copy to recorded, median of 64 (ms) | 61.8 (61.8 to 63.7) | 112 (110 to 119) | 1.4 (1.1 to 1.7) |
| Text copy to recorded, slowest of 64 (ms) | 68 (68 to 78) | 131 (124 to 166) | 9.1 (7.5 to 10) |
| Image copy to recorded, median of 16 (ms) | 74 (73 to 82) | 117 (114 to 123) | 28 (20 to 37) |
| Image copy to recorded, slowest of 16 (ms) | 171 (130 to 195) | 145 (133 to 159) | 111 (80 to 167) |
| Hotkey to window shown, first time (ms) | 63 (42 to 248) | 117 (66 to 214) | 13 (12 to 24) |
| Hotkey to window shown, median of 5 more times (ms) | 2.7 (2.4 to 3.0) | 4.3 (3.4 to 4.7) | 5.3 (3.4 to 7.1) |
| CPU time in 60 s idle (ms) | 0 (0 to 0) | 0 (0 to 0) | 0 (0 to 0) |
| CPU time per text copy (ms) | 2.4 (1.5 to 3.9) | 5.0 (3.7 to 7.1) | 1.7 (0.7 to 2.4) |
| CPU time per image copy (ms) | 25 (22 to 39) | 16 (12 to 19) | 35 (25 to 50) |
| Threads | 6 (6 to 6) | 5 (5 to 5) | 8 (8 to 8) |
| Handles | 188 (188 to 194) | 199 (199 to 205) | 296 (296 to 296) |
| Restart with 80 clips to first copy recorded (ms) | 184 (174 to 189) | 434 (223 to 934) | 118 (114 to 126) |
| History on disk after 80 copies (MB) | 8.11 (8.11 to 8.11) | 32.32 (32.32 to 32.32) | 7.02 (7.02 to 7.02) |
| Program on disk, measured once (MB) | 10.99 | 12.95 | 10.99 |
| Copies not recorded, 1 s apart | 0 (0 to 0) | 0 (0 to 0) | 0 (0 to 0) |

### Where Hoardling is behind

- **Recording a copy.** SparkClip records a text in 1.4 ms and Hoardling in 62 ms
  in the table above. That build paused for at least 50 ms before it read the
  clipboard. **The pause is gone since then**, and the times below are from a
  measurement of its own. Hoardling still waits about 50 ms for a program that only
  promises its data and never fills it in by itself; there SparkClip is faster. The
  Mac still has the pause.
- **The first opening of the window.** SparkClip needs 13 ms and Hoardling 63,
  because Hoardling builds its window only when it is needed. It also gives the
  window back a minute after it was closed, so the next opening builds it again;
  that one was not timed here. The openings in between take 3 ms.
- **Peak memory while copying large images**, and the memory with the window open,
  where Ditto needs a little less.
- **Restarting**, where SparkClip recorded a copy sooner. The step of this
  measurement is coarse, see below.

### Recording a copy without the pause

Also measured on 2026-12-25 on GitHub's Windows runners, with another method: programs
that copy in different ways, two rounds, the time from the end of the copy until the
clip is in the history. Medians of both rounds in ms.

| What is copied | Hoardling with the pause | Hoardling now | Ditto | SparkClip |
|---|---|---|---|---|
| Text from a .NET program | 52.1 / 52.2 | 2.7 / 2.8 | 113.6 / 114.3 | 7.2 / 6.3 |
| Plain text | 53.1 / 53.0 | 2.4 / 2.8 | 116.0 / 112.5 | 3.4 / 3.8 |
| Text through OLE | 52.4 / 52.5 | 2.4 / 2.6 | 113.8 / 114.5 | 7.1 / 7.2 |
| Text through OLE that is only promised | 53.0 / 53.0 | 53.3 / 53.2 | 112.6 / 113.5 | 3.5 / 4.5 |
| Text, then HTML at once | 53.1 / 53.0 | 2.6 / 2.6 | 112.2 / 112.6 | 7.3 / 6.5 |
| Text, HTML 1 to 20 ms later | 48.3 / 48.3 | 2.7 / 2.7 | 109.8 / 116.7 | -1.2 / -2.3 |
| Picture from a .NET program | 55.5 / 54.1 | 9.3 / 9.5 | 125.3 / 119.5 | 18.5 / 18.4 |
| Plain picture | 74.2 / 73.3 | 23.6 / 23.6 | 116.7 / 111.8 | 32.7 / 31.5 |
| Data that comes 200 ms late | 253.9 / 253.4 | 203.4 / 203.0 | 313.9 / 314.9 | 204.0 / 205.9 |

A time below zero means that the clip was in the history before the copy was
complete. The pause was there for programs that need the clipboard a second time
right after a copy. No copy failed for such a program with either Hoardling or with
Ditto. With SparkClip 110 of 820 failed.

## Machines

Two GitHub runners, 3 runs of each program on each: Windows Server 2025 Datacenter
10.0.26100, 4 logical processors and 16 GB of memory, one with an AMD EPYC 7763
and one with an Intel Xeon Platinum 8573C. The programs took turns, and the two
machines began with a different one. The Intel machine was faster in most times, by
up to 40 %. In every row but one the programs came in the same order on both: for
the later openings of the window Hoardling was first on both, and Ditto and
SparkClip changed places.

## Programs

- Hoardling, a development build of 2026-12-25, started with `--hidden`, default
  settings.
- Ditto 3.25.113.0, the portable zip from its release page, default settings.
- SparkClip 0.1.4, `sparkclip.exe` from its release page, started with
  `--minimized`, default settings. SparkClip is made for Windows 11; this is the
  server edition of the same build number. An earlier version of this page said
  that it showed no window. That was a mistake of the test, which pressed Alt+V;
  SparkClip opens with Win+V.

Hoardling and SparkClip have the same size to the byte, 11,522,048. The hashes of
the two files differ, so this is chance.

The workflow downloads the other two and checks their hashes. Neither is stored in
this repository.

## Method

`scripts/bench.ps1` does the measuring, `scripts/compare.ps1` lets the programs take
turns and `.github/workflows/bench.yml` runs both. Windows clipboard history was
turned off.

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
6. Press the program's hotkey 6 times, time its window and close it with Esc each
   time. Read memory while it is open, and 5 s and 75 s after the last closing.
7. End the program, empty the clipboard, start it again and copy a new short text
   every 100 ms or so until one is recorded.

The sign that a copy was taken: the number of rows in the program's history
database went up (`clips` in Hoardling's `hoardling.db`, `Main` in Ditto's
`Ditto.db`, `clips` in SparkClip's `history.db`). The script reads it through a
read-only connection, about every 6 ms for all programs.

- Time to recorded runs from the moment the script has put the copy on the
  clipboard until it first sees the new row. It can be up to one step, about 6 ms,
  too long. It says nothing about work a program does after writing the row.
- A window counts as shown when Windows says that it is visible. Its contents can
  come a moment later.
- Every figure for a process covers the program and those processes it started that
  were still running when the figure was read. CPU time also covers those that had
  ended. No program had another process at that moment.
- Private working set is `WorkingSetPrivate` from Windows' process counters.
  Commit is the process's private bytes. Hoardling hands memory back to Windows a
  minute after its window was closed, which lowers the first more than the second.
- The two peaks are Windows' own high-water marks since the process started, read
  after the last copy. The working set peak includes pages shared with other
  processes, so it cannot be compared with the private working set rows.
- CPU time per copy is the processor time over all copies of one kind, the pauses
  and 3 s afterwards included, divided by the number of copies.
- History on disk is every file the program created, settings and SQLite's
  write-ahead log included, read while the program was running. Half of
  Hoardling's is that log. SparkClip kept 32 PNG files for the 16 images beside a
  small database. Ditto kept one database.

## What the figures do not show

- How fast search is, or how fast a clip is pasted.
- A large history. 80 clips is small, and memory and search may grow differently
  with thousands. These figures cannot be compared with a program's own claims
  made at 1,000 items.
- Copies closer together than 1 s.
- One slow image. In an earlier comparison the same day, with 3 runs of each
  program, Hoardling took 4.9 s to record one of its 48 images. The cause is not
  known. In the 96 images of the 6 runs above the slowest took 195 ms.
- What the programs would do unobserved. Reading the database while a program
  writes to it can delay the write. Ditto's folder showed no write-ahead log and
  the other two did, so they may not be delayed alike.
- A difference in restart time of about 100 ms. The script copies every 100 ms or
  so: Hoardling and SparkClip recorded the second copy and Ditto the third to
  tenth, most often the fifth. The narrow ranges do not mean the times are precise.
  The programs had just run, so these are not cold starts, and a first start was
  not timed.
- A difference in CPU time below Windows' accounting step of about 15.6 ms.
  Counting in such steps can also miss short bursts altogether, so 0 ms does not
  prove that nothing ran. A per-copy figure is uncertain by about 0.25 ms for
  text and 1 ms for images.
- Why Ditto takes over 100 ms to record a copy. The cause was not examined.
- A real desktop. The runner is a virtual server without a person using it, and
  its antivirus and other services may differ from those on a home machine.
- Installed editions. Ditto was measured in its portable form only.
- Windows' own clipboard history, CopyQ, EcoPaste and others, which were not
  measured.
- macOS. Neither Ditto nor SparkClip runs there.

## Running it

On a throwaway Windows account, one program:

    ./scripts/bench.ps1 -Program C:\x\tool\tool.exe `
        -Database '%APPDATA%\tool\history.db' -Table clips

`-Hotkey 0x11,0xC0` (virtual key codes) also times the window. All three in turns:

    ./scripts/compare.ps1 -Hoardling target\release\hoardling.exe -Out results

The `bench` workflow runs the same script by hand once it is on the default branch.

It overwrites the clipboard and deletes the program's data folder between runs. It
refuses to start if that folder already exists or the program is already running.
