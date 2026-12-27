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
| Processor | AMD EPYC 9V45, 2 cores, 4 logical processors |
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
| Text from a .NET program | 4.9 (slowest 10) | 107.1 (slowest 117) | 6.5 (slowest 9) |
| Plain text | 3.0 (slowest 10) | 107.0 (slowest 124) | 1.2 (slowest 5) |
| Text through OLE | 4.6 (slowest 10) | 107.1 (slowest 123) | 6.5 (slowest 17) |
| Text through OLE that is only promised | 54.2 (slowest 66) | 107.1 (slowest 137) | 3.0 (slowest 5) |
| Text, then HTML at once | 3.0 (slowest 9) | 108.9 (slowest 126) | 30 of 30 without the HTML |
| Text, then HTML 1 to 20 ms later | 9.0 (slowest 29) | 121.0 (slowest 140) | 30 of 30 without the HTML |
| Text that comes 200 ms after it is asked for | 203.6 (slowest 210) | 308.1 (slowest 325) | 203.0 (slowest 207) |
| Picture from a .NET program | 17.6 (slowest 113) | 124.1 (slowest 221) | 25.1 (slowest 117) |
| Plain picture | 9.8 (slowest 49) | 117.9 (slowest 162) | 13.5 (slowest 69) |

These are medians of 30 copies for each kind of text and 15 for each kind of picture. No program
missed a copy. SparkClip recorded the text of the copies with HTML, but the HTML was nowhere in its
history, so those two rows have no time for it.

### Memory, window and disk

Medians of the three rounds, with the lowest and highest in brackets.

| Figure | Hoardling | Ditto | SparkClip |
|---|---|---|---|
| Private working set, idle after start (MB) | 2.9 (2.87 to 3.1) | 2.23 (2.23 to 2.24) | 2.9 (2.88 to 2.91) |
| Commit, idle after start (MB) | 3.97 (3.9 to 4.31) | 3.13 (3.12 to 3.14) | 3.83 (3.81 to 3.88) |
| Private working set, idle after 80 copies (MB) | 9.59 (9.32 to 11.57) | 10.73 (10.64 to 10.8) | 10.92 (10.83 to 11.29) |
| Commit, idle after 80 copies (MB) | 10.82 (10.58 to 13.2) | 11.82 (11.75 to 11.82) | 13.07 (12.82 to 13.08) |
| Private working set, window open (MB) | 13.01 (12.72 to 13.14) | 11.63 (11.62 to 11.71) | 14.25 (14.25 to 14.53) |
| Private working set, 5 s after closing the window (MB) | 11.79 (11.41 to 11.94) | 11.6 (11.54 to 11.61) | 13.38 (13.34 to 13.47) |
| Private working set, 65 s after closing the window (MB) | 1.07 (1.06 to 1.12) | 11.15 (11.09 to 11.16) | 12.97 (12.94 to 13.06) |
| Commit, 65 s after closing the window (MB) | 11.64 (11.58 to 12.17) | 13.03 (12.97 to 13.15) | 15.91 (15.89 to 15.96) |
| Peak working set, start to last copy, shared pages included (MB) | 37.93 (37.7 to 38.71) | 51.11 (51.02 to 51.11) | 64.5 (56.65 to 64.57) |
| Peak commit, start to last copy (MB) | 22.77 (22.76 to 23.43) | 37.62 (37.57 to 37.65) | 46.52 (38.92 to 46.83) |
| Hotkey to window shown, first time (ms) | 22.4 (22.37 to 42.14) | 54.76 (49.82 to 131.73) | 7.03 (6.9 to 8.22) |
| Hotkey to window shown, median of 5 more times (ms) | 2.54 (2.49 to 2.69) | 2.02 (2 to 2.03) | 3.91 (3.67 to 4.05) |
| Hotkey to window shown, 65 s after closing it (ms) | 10.26 (9.89 to 10.83) | 2.09 (2.02 to 2.5) | 3.99 (3.77 to 4) |
| Restart with 80 clips until it takes copies (ms) | 26.5 (26.44 to 26.53) | 65.09 (56.95 to 65.45) | 34.78 (33.4 to 34.97) |
| CPU time in 20 s idle (ms) | 0 (0 to 15.63) | 0 (0 to 0) | 0 (0 to 0) |
| CPU time per text copy (ms) | 2.9 (2.68 to 4.69) | 3.13 (2.23 to 4.91) | 1.79 (0.45 to 2.9) |
| CPU time per picture copy (ms) | 20.31 (18.75 to 20.31) | 15.63 (12.5 to 15.63) | 29.69 (25 to 32.81) |
| Threads | 7 (7 to 7) | 5 (5 to 5) | 9 (9 to 9) |
| Handles | 264 (264 to 266) | 240 (240 to 240) | 321 (321 to 321) |
| History on disk after 80 copies (MB) | 12.01 (12.01 to 12.01) | 27.08 (27.08 to 27.08) | 7.03 (7.02 to 7.03) |
| Program on disk (MB) | 22.7 | 12.95 | 12.47 |

### Where Hoardling is behind

- **First opening of the window:** 22.4 ms, and 42.14 ms in the slowest round. SparkClip needs
  7.03 ms.
- **Opening it again:** 2.54 ms. Ditto needs 2.02 ms.
- **Opening it again after 65 s:** 10.26 ms. Ditto needs 2.09 ms and SparkClip 3.99 ms.
- **Text that is only promised through OLE:** 54.2 ms. SparkClip needs 3.0 ms.
- **Plain text and late text:** 3.0 ms and 203.6 ms. SparkClip needs 1.2 ms and 203.0 ms.
- **Memory right after the start:** a private working set of 2.9 MB, as SparkClip. Ditto uses
  2.23 MB. In commit Ditto and SparkClip are both lower than Hoardling.
- **Memory with the window open:** 13.01 MB. Ditto uses 11.63 MB. 5 s after closing it, it is
  11.79 MB, and 11.6 MB with Ditto.
- **CPU time per copy:** 2.9 ms for a text, 1.79 ms with SparkClip. 20.31 ms for a picture,
  15.63 ms with Ditto.
- **Size of the history on disk:** 12.01 MB. SparkClip uses 7.03 MB.
- **Size of the program:** 22.7 MB. Ditto has 12.95 MB and SparkClip 12.47 MB.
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
