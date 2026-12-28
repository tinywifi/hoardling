# Performance

How fast Hoardling, Ditto and SparkClip record a copy and open their window on Windows, and how
much memory, processor time and disk space they use. There is one section for each machine.

| Program | Version | Started with |
|---|---|---|
| Hoardling | release build of 28 December 2026, before the release of 0.2.0 | `--hidden` |
| Ditto | 3.25.113.0 of 27 September 2025, portable zip | nothing |
| SparkClip | 0.2.0 of 26 December 2026, `sparkclip.exe` | `--minimized` |

All three ran with their default settings. Lower is better in every row of every table. MB means
1,048,576 bytes.

## GitHub runner

Measured on 28 December 2026 (UTC), three rounds for each program, in turns.

| | |
|---|---|
| Processor | Intel Xeon Platinum 8573C, 2 cores, 4 logical processors |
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
| Text from a .NET program | 5.1 (slowest 57) | 109.7 (slowest 126) | 6.6 (slowest 9) |
| Plain text | 3.1 (slowest 9) | 109.6 (slowest 123) | 2.0 (slowest 7) |
| Text through OLE | 5.0 (slowest 11) | 118.8 (slowest 125) | 6.5 (slowest 10) |
| Text through OLE that is only promised | 54.1 (slowest 62) | 115.3 (slowest 125) | 3.0 (slowest 5) |
| Text, then HTML at once | 4.1 (slowest 12) | 119.1 (slowest 126) | 30 of 30 without the HTML |
| Text, then HTML 1 to 20 ms later | 9.0 (slowest 32) | 120.6 (slowest 138) | 30 of 30 without the HTML |
| Text that comes 200 ms after it is asked for | 204.6 (slowest 211) | 312.3 (slowest 322) | 203.1 (slowest 207) |
| Picture from a .NET program | 31.3 (slowest 138) | 137.7 (slowest 275) | 27.7 (slowest 180) |
| Plain picture | 12.5 (slowest 61) | 121.7 (slowest 164) | 17.2 (slowest 79) |

These are medians of 30 copies for each kind of text and 15 for each kind of picture. No program
missed a copy. SparkClip recorded the text of the copies with HTML, but the HTML was nowhere in its
history, so those two rows have no time for it.

### Memory, window and disk

Medians of the three rounds, with the lowest and highest in brackets.

| Figure | Hoardling | Ditto | SparkClip |
|---|---|---|---|
| Private working set, idle after start (MB) | 3.15 (3.09 to 3.2) | 2.24 (2.23 to 2.24) | 2.86 (2.84 to 2.86) |
| Commit, idle after start (MB) | 4.3 (4.13 to 4.33) | 3.14 (3.13 to 3.15) | 3.83 (3.8 to 3.83) |
| Private working set, idle after 80 copies (MB) | 9.73 (9.68 to 10.97) | 10.51 (10.5 to 10.79) | 11.63 (10.79 to 12.02) |
| Commit, idle after 80 copies (MB) | 10.97 (10.96 to 12.36) | 11.71 (11.7 to 11.85) | 13.04 (12.86 to 14.78) |
| Private working set, window open (MB) | 13.12 (13.07 to 13.67) | 11.54 (11.52 to 11.72) | 14.16 (14.13 to 15.01) |
| Private working set, 5 s after closing the window (MB) | 11.88 (11.64 to 11.93) | 11.53 (11.51 to 11.64) | 13.64 (13.47 to 14.36) |
| Private working set, 65 s after closing the window (MB) | 1.16 (1.11 to 1.22) | 11.07 (11.05 to 11.16) | 13.1 (13.05 to 13.24) |
| Commit, 65 s after closing the window (MB) | 11.95 (11.74 to 12.4) | 13 (12.95 to 13.55) | 16.02 (15.9 to 16.06) |
| Peak working set, start to last copy, shared pages included (MB) | 38.51 (38.25 to 39.25) | 50.99 (50.98 to 51.09) | 56.66 (56.64 to 56.68) |
| Peak commit, start to last copy (MB) | 23.02 (22.95 to 23.64) | 37.51 (37.47 to 37.68) | 38.8 (38.63 to 38.82) |
| Hotkey to window shown, first time (ms) | 26.13 (25.55 to 57.93) | 62.08 (58.25 to 125.4) | 8.3 (8.22 to 8.46) |
| Hotkey to window shown, median of 5 more times (ms) | 3.08 (3.05 to 3.11) | 2.65 (2.6 to 2.74) | 4.38 (4.37 to 4.62) |
| Hotkey to window shown, 65 s after closing it (ms) | 13.37 (12.9 to 15.03) | 2.7 (2.6 to 3) | 4.78 (4.58 to 4.79) |
| Restart with 80 clips until it takes copies (ms) | 34.98 (34.36 to 49.75) | 72.76 (65.37 to 73.39) | 42.28 (41.85 to 42.56) |
| CPU time in 20 s idle (ms) | 0 (0 to 0) | 0 (0 to 0) | 0 (0 to 0) |
| CPU time per text copy (ms) | 3.57 (3.13 to 4.24) | 6.25 (5.58 to 7.59) | 1.56 (1.34 to 2.01) |
| CPU time per picture copy (ms) | 23.44 (18.75 to 29.69) | 18.75 (17.19 to 20.31) | 32.81 (31.25 to 32.81) |
| Threads | 7 (7 to 7) | 5 (5 to 5) | 9 (9 to 9) |
| Handles | 271 (271 to 273) | 240 (240 to 240) | 321 (321 to 322) |
| History on disk after 80 copies (MB) | 12.01 (12.01 to 12.01) | 27.08 (27.08 to 27.08) | 7.02 (7.02 to 7.02) |
| Program on disk (MB) | 25.15 | 12.95 | 12.47 |

### Where Hoardling is behind

- **First opening of the window:** 26.13 ms, and 57.93 ms in the slowest round. SparkClip needs
  8.3 ms.
- **Opening it again:** 3.08 ms. Ditto needs 2.65 ms.
- **Opening it again after 65 s:** 13.37 ms. Ditto needs 2.7 ms and SparkClip 4.78 ms.
- **Text that is only promised through OLE:** 54.1 ms. SparkClip needs 3.0 ms.
- **Plain text and late text:** 3.1 ms and 204.6 ms. SparkClip needs 2.0 ms and 203.1 ms.
- **Picture from a .NET program:** 31.3 ms. SparkClip needs 27.7 ms.
- **Memory right after the start:** a private working set of 3.15 MB. Ditto uses 2.24 MB and
  SparkClip 2.86 MB. In commit both are lower than Hoardling too.
- **Memory with the window open:** 13.12 MB. Ditto uses 11.54 MB. 5 s after closing it, it is
  11.88 MB, and 11.53 MB with Ditto.
- **CPU time per copy:** 3.57 ms for a text, 1.56 ms with SparkClip. 23.44 ms for a picture,
  18.75 ms with Ditto.
- **Size of the history on disk:** 12.01 MB. SparkClip uses 7.02 MB.
- **Size of the program:** 25.15 MB. Ditto has 12.95 MB and SparkClip 12.47 MB.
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
