# Performance

How fast Hoardling, Ditto and SparkClip record a copy and open their window on Windows, and how
much memory, processor time and disk space they use. There is one section for each machine.

| Program | Version | Started with |
|---|---|---|
| Hoardling | release build of 27 December 2026, before the first release | `--hidden` |
| Ditto | 3.25.113.0 of 27 September 2025, portable zip | nothing |
| SparkClip | 0.2.0 of 26 December 2026, `sparkclip.exe` | `--minimized` |

All three ran with their default settings. Lower is better in every row of every table. MB means
1,048,576 bytes.

## GitHub runner

Measured on 27 December 2026 (UTC), three rounds for each program, in turns.

| | |
|---|---|
| Processor | AMD EPYC 9V74, 2 cores, 4 logical processors |
| Memory | 16 GB |
| Windows | Windows Server 2025 Datacenter 24H2, build 10.0.26100.34034 |
| Power plan | High performance |
| Windows clipboard history | off |

### Time until a copy is recorded

The clock starts just before the copying program first calls the clipboard, and stops when the
history holds everything that was copied. A copy made in several steps counts from its first step
until its last part is in the history, so the time between the steps is part of the figure.

| What is copied: time until recorded (ms) | Hoardling | Ditto | SparkClip |
|---|---|---|---|
| Text from a .NET program | 4.0 (slowest 11) | 107.1 (slowest 116) | 6.2 (slowest 9) |
| Plain text | 3.0 (slowest 9) | 106.6 (slowest 119) | 2.0 (slowest 5) |
| Text through OLE | 3.1 (slowest 9) | 107.1 (slowest 134) | 6.5 (slowest 14) |
| Text through OLE that is only promised | 53.8 (slowest 66) | 107.1 (slowest 121) | 2.0 (slowest 5) |
| Text, then HTML at once | 3.0 (slowest 10) | 109.1 (slowest 122) | 30 of 30 without the HTML |
| Text, then HTML 1 to 20 ms later | 7.0 (slowest 30) | 121.0 (slowest 143) | 30 of 30 without the HTML |
| Text that comes 200 ms after it is asked for | 203.7 (slowest 210) | 307.2 (slowest 321) | 202.6 (slowest 206) |
| Picture from a .NET program | 20.3 (slowest 119) | 127.6 (slowest 227) | 25.1 (slowest 131) |
| Plain picture | 10.0 (slowest 50) | 117.3 (slowest 158) | 14.5 (slowest 74) |

These are medians of 30 copies for each kind of text and 15 for each kind of picture. No program
missed a copy. SparkClip recorded the text of the copies with HTML, but the HTML was nowhere in its
history, so those two rows have no time for it.

### Memory, window and disk

Medians of the three rounds, with the lowest and highest in brackets.

| Figure | Hoardling | Ditto | SparkClip |
|---|---|---|---|
| Private working set, idle after start (MB) | 2.88 (2.82 to 3.04) | 2.24 (2.23 to 2.25) | 2.9 (2.86 to 2.92) |
| Commit, idle after start (MB) | 3.96 (3.83 to 4.25) | 3.14 (3.12 to 3.14) | 3.84 (3.79 to 3.9) |
| Private working set, idle after 80 copies (MB) | 9.42 (9.35 to 9.43) | 10.61 (10.57 to 10.74) | 10.98 (10.94 to 11.06) |
| Commit, idle after 80 copies (MB) | 10.64 (10.58 to 10.66) | 11.82 (11.78 to 11.93) | 13.05 (12.79 to 13.1) |
| Private working set, window open (MB) | 12.7 (12.52 to 13.36) | 11.68 (11.58 to 11.74) | 14.34 (14.17 to 14.46) |
| Private working set, 5 s after closing the window (MB) | 11.55 (11.24 to 11.91) | 11.66 (11.57 to 11.68) | 13.57 (13.48 to 13.58) |
| Private working set, 65 s after closing the window (MB) | 1.13 (1.03 to 1.16) | 11.17 (11.04 to 11.19) | 13.16 (13.07 to 13.16) |
| Commit, 65 s after closing the window (MB) | 11.59 (11.54 to 12.18) | 13.15 (12.94 to 13.18) | 16.01 (15.98 to 16.01) |
| Peak working set, start to last copy, shared pages included (MB) | 37.62 (37.61 to 37.86) | 51.07 (51.05 to 51.17) | 64.57 (56.6 to 64.66) |
| Peak commit, start to last copy (MB) | 22.82 (22.27 to 22.91) | 37.62 (37.59 to 37.75) | 46.75 (38.57 to 46.8) |
| Hotkey to window shown, first time (ms) | 22.09 (21.97 to 197.65) | 59.84 (55.35 to 118.04) | 6.77 (6.63 to 6.85) |
| Hotkey to window shown, median of 5 more times (ms) | 2.3 (2.3 to 2.38) | 2.01 (1.97 to 2.06) | 3.62 (3.62 to 3.66) |
| Hotkey to window shown, 65 s after closing it (ms) | 10.06 (9.99 to 10.58) | 2.1 (1.87 to 2.16) | 3.77 (3.62 to 3.79) |
| Restart with 80 clips until it takes copies (ms) | 25.94 (25.65 to 26.06) | 65.23 (58.57 to 73.05) | 34.95 (34.71 to 42.85) |
| CPU time in 20 s idle (ms) | 0 (0 to 0) | 0 (0 to 0) | 0 (0 to 0) |
| CPU time per text copy (ms) | 2.46 (2.46 to 3.35) | 3.35 (3.35 to 4.46) | 1.79 (1.79 to 2.68) |
| CPU time per picture copy (ms) | 21.88 (20.31 to 25) | 15.63 (12.5 to 18.75) | 31.25 (31.25 to 34.38) |
| Threads | 7 (7 to 7) | 5 (5 to 5) | 9 (9 to 9) |
| Handles | 264 (264 to 266) | 240 (240 to 240) | 321 (321 to 322) |
| History on disk after 80 copies (MB) | 12.01 (12.01 to 12.01) | 27.08 (27.08 to 27.08) | 7.03 (7.01 to 7.03) |
| Program on disk (MB) | 22.68 | 12.95 | 12.47 |

### Where Hoardling is behind

- **First opening of the window:** 22.09 ms, and 197.65 ms in one round. SparkClip needs 6.77 ms.
- **Opening it again:** 2.3 ms. Ditto needs 2.01 ms.
- **Opening it again after 65 s:** 10.06 ms. Ditto needs 2.1 ms and SparkClip 3.77 ms.
- **Text that is only promised through OLE:** 53.8 ms. SparkClip needs 2.0 ms.
- **Plain text and late text:** 3.0 ms and 203.7 ms. SparkClip needs 2.0 ms and 202.6 ms.
- **Memory right after the start:** a private working set of 2.88 MB. Ditto uses 2.24 MB. In commit
  Ditto and SparkClip are both lower than Hoardling.
- **Memory with the window open:** 12.7 MB. Ditto uses 11.68 MB.
- **CPU time per copy:** 2.46 ms for a text, 1.79 ms with SparkClip. 21.88 ms for a picture,
  15.63 ms with Ditto.
- **Size of the history on disk:** 12.01 MB. SparkClip uses 7.03 MB.
- **Size of the program:** 22.68 MB. Ditto has 12.95 MB and SparkClip 12.47 MB.
- **Threads and handles:** Ditto uses fewer of both.

## Windows 11 PC

An AMD Ryzen 5 5600G with 16 GB of memory, Windows 11 Pro 26H2 and one screen of 1920 × 1080 at
100 %. Only Hoardling was measured here, in an earlier build of 26 December 2026. Ditto and
SparkClip were not measured on this machine.

| Figure | Hoardling |
|---|---|
| Opening the window, first time (ms) | 42 |
| Opening the hidden window (ms) | 9 to 13 |
| Opening the window after a minute hidden (ms) | 17 to 18 |
| Private working set after the start (MB) | 2.5 |
| Private working set, window open with a picture of 1920 × 1080 (MB) | 13.8 |
| Private working set, 70 s after hiding the window (MB) | 1.06 |
| CPU time in 60 s idle (ms) | 0.0 |

## Method

This is how the figures of the GitHub runner were made. Each round starts with an empty history.

1. Start the program, wait 5 s and read its memory.
2. Copy 70 texts and 10 pictures, the same ones for every program. Most texts are short, 7 have
   4,000 characters and 7 have 100,000. The pictures go from 320 × 200 to 1920 × 1080. After each
   copy, wait until it is recorded and 0.7 s more.
3. Read the peaks, wait 5 s and measure the CPU time over 20 s of doing nothing. Then read memory,
   threads, handles and the size of the history.
4. Open the window 6 times with the program's hotkey. Read the memory while it is open the first
   time, and 5 s and 65 s after the last closing. Then open it once more.
5. End the program and find out how soon after a start it takes a copy. Each try is a new start
   with one copy, a little earlier or later than the last, until the answer is known to 10 ms.

The script reads each program's history database about every 2 ms through a read-only connection.
Every text and every HTML part has a mark of its own to look for. A picture counts when its new row
is there. While a window opens, a thread of its own looks for it about four times in a millisecond.

## Limits

- 80 clips is a small history. Searching and pasting were not timed.
- A time until recorded can be about 2 ms too long, because the script looks only that often. Its
  reading can also delay a program that is writing.
- A window counts as shown when Windows says that it is visible. Its contents can come later. In a
  separate test, where the window was opened again and again, Hoardling had finished its first
  drawing 14 ms after the hotkey. The other two were not measured that way.
- Until 27 December 2026 this page gave longer times for opening the window again. The script was held
  up then while its own window lost the front, with all three programs.
- Windows counts CPU time in steps of about 15.6 ms, so 0 does not prove that nothing ran.
- The runner is a virtual server that nobody works on. Times on a PC in use can differ.
- Ditto was measured in its portable form only.

## Running it

    powershell -ExecutionPolicy Bypass -File scripts\bench.ps1 -Hoardling C:\x\hoardling.exe -Out C:\x\bench -Rounds 3

Three rounds take about 30 minutes. The script downloads Ditto and SparkClip and checks their
hashes. It takes over the keyboard and the clipboard, and what is on the clipboard is lost, so close
all three programs first and leave the PC alone. It gives each program a user profile of its own in
the output folder, installs nothing and changes no setting of Windows. The results are in
`bench.json` there, and the script prints the two tables of this page.

The `bench` workflow does the same on a GitHub runner.
