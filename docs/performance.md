# Performance

How fast Hoardling, Ditto and SparkClip record a copy and open their window on Windows, and how
much memory, processor time and disk space they use. There is one section for each machine.

| Program | Version | Started with |
|---|---|---|
| Hoardling | release build of 26 December 2026, before the first release | `--hidden` |
| Ditto | 3.25.113.0 of 27 September 2025, portable zip | nothing |
| SparkClip | 0.2.0 of 26 December 2026, `sparkclip.exe` | `--minimized` |

All three ran with their default settings. Lower is better in every row of every table. MB means
1,048,576 bytes.

## GitHub runner

Measured on 26 December 2026 (UTC), three rounds for each program, in turns.

| | |
|---|---|
| Processor | Intel Xeon 6973P-C, 2 cores, 4 logical processors |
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
| Text from a .NET program | 5.1 (slowest 11) | 109.2 (slowest 122) | 6.6 (slowest 10) |
| Plain text | 3.0 (slowest 10) | 109.0 (slowest 125) | 2.9 (slowest 5) |
| Text through OLE | 5.1 (slowest 11) | 113.0 (slowest 123) | 6.6 (slowest 10) |
| Text through OLE that is only promised | 55.0 (slowest 61) | 109.4 (slowest 124) | 3.0 (slowest 8) |
| Text, then HTML at once | 5.0 (slowest 12) | 116.2 (slowest 132) | 30 of 30 without the HTML |
| Text, then HTML 1 to 20 ms later | 8.8 (slowest 31) | 122.2 (slowest 143) | 30 of 30 without the HTML |
| Text that comes 200 ms after it is asked for | 205.1 (slowest 211) | 315.7 (slowest 323) | 203.1 (slowest 207) |
| Picture from a .NET program | 23.4 (slowest 169) | 141.1 (slowest 398) | 26.1 (slowest 120) |
| Plain picture | 11.6 (slowest 54) | 122.0 (slowest 168) | 14.9 (slowest 72) |

These are medians of 30 copies for each kind of text and 15 for each kind of picture. No program
missed a copy. SparkClip recorded the text of the copies with HTML, but the HTML was nowhere in its
history, so those two rows have no time for it.

### Memory, window and disk

Medians of the three rounds, with the lowest and highest in brackets.

| Figure | Hoardling | Ditto | SparkClip |
|---|---|---|---|
| Private working set, idle after start (MB) | 2.89 (2.88 to 3.04) | 2.25 (2.24 to 2.3) | 2.89 (2.85 to 2.9) |
| Commit, idle after start (MB) | 3.96 (3.95 to 4.96) | 3.13 (3.13 to 3.19) | 3.82 (3.8 to 3.84) |
| Private working set, idle after 80 copies (MB) | 9.41 (9.37 to 11.11) | 10.55 (10.54 to 10.64) | 11.66 (10.9 to 11.67) |
| Commit, idle after 80 copies (MB) | 10.62 (10.58 to 12.51) | 11.7 (11.68 to 11.8) | 14.13 (13.13 to 14.13) |
| Private working set, window open (MB) | 12.98 (12.76 to 13.49) | 11.55 (11.52 to 11.57) | 14.21 (14.16 to 14.25) |
| Private working set, 5 s after closing the window (MB) | 11.46 (11.29 to 12.13) | 11.55 (11.53 to 11.59) | 13.68 (13.61 to 13.87) |
| Private working set, 65 s after closing the window (MB) | 1.23 (1.09 to 1.24) | 11.06 (11.05 to 11.07) | 13.28 (13.21 to 13.46) |
| Commit, 65 s after closing the window (MB) | 11.62 (11.61 to 12.28) | 12.95 (12.93 to 12.99) | 16.17 (15.98 to 16.31) |
| Peak working set, start to last copy, shared pages included (MB) | 37.77 (37.58 to 37.85) | 51.02 (50.99 to 51.09) | 57.59 (56.7 to 57.6) |
| Peak commit, start to last copy (MB) | 22.68 (22.66 to 22.71) | 37.48 (37.48 to 37.63) | 39.95 (38.84 to 39.96) |
| Hotkey to window shown, first time (ms) | 42.95 (42.28 to 218.87) | 59.28 (56.93 to 123.41) | 8.42 (8.22 to 10.09) |
| Hotkey to window shown, median of 5 more times (ms) | 3.77 (3.57 to 3.92) | 9.76 (9.35 to 9.89) | 4.79 (4.54 to 4.98) |
| Hotkey to window shown, 65 s after closing it (ms) | 11.06 (10.7 to 11.83) | 9.7 (9.6 to 9.78) | 4.77 (4.73 to 5.01) |
| Restart with 80 clips until it takes copies (ms) | 34.53 (33.37 to 34.81) | 66.42 (65.35 to 66.45) | 42.42 (41.61 to 42.88) |
| CPU time in 20 s idle (ms) | 0 (0 to 0) | 0 (0 to 15.63) | 0 (0 to 0) |
| CPU time per text copy (ms) | 4.46 (3.13 to 6.03) | 5.58 (4.69 to 6.25) | 2.01 (1.79 to 2.46) |
| CPU time per picture copy (ms) | 23.44 (21.88 to 25) | 18.75 (18.75 to 23.44) | 29.69 (26.56 to 31.25) |
| Threads | 7 (7 to 7) | 5 (5 to 5) | 9 (9 to 9) |
| Handles | 264 (264 to 266) | 240 (240 to 240) | 321 (321 to 321) |
| History on disk after 80 copies (MB) | 12.01 (12.01 to 12.01) | 27.08 (27.08 to 27.08) | 7.02 (7.02 to 7.02) |
| Program on disk (MB) | 22.25 | 12.95 | 12.47 |

### Where Hoardling is behind

- **First opening of the window:** 42.95 ms, and 218.87 ms in one round. SparkClip needs 8.42 ms.
- **Opening it again after 65 s:** 11.06 ms. SparkClip needs 4.77 ms and Ditto 9.7 ms.
- **Text that is only promised through OLE:** 55.0 ms. SparkClip needs 3.0 ms.
- **Plain text and late text:** 3.0 ms and 205.1 ms. SparkClip needs 2.9 ms and 203.1 ms.
- **The slowest picture:** 169 ms. SparkClip needed 120 ms for its slowest.
- **Memory right after the start:** a private working set of 2.89 MB, the same as SparkClip. Ditto
  uses 2.25 MB. In commit both are lower than Hoardling.
- **Memory with the window open:** 12.98 MB. Ditto uses 11.55 MB.
- **CPU time per copy:** 4.46 ms for a text, 2.01 ms with SparkClip. 23.44 ms for a picture,
  18.75 ms with Ditto.
- **Size of the history on disk:** 12.01 MB. SparkClip uses 7.02 MB.
- **Size of the program:** 22.25 MB. Ditto has 12.95 MB and SparkClip 12.47 MB.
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
is there.

## Limits

- 80 clips is a small history. Searching and pasting were not timed.
- A time until recorded can be about 2 ms too long, because the script looks only that often. Its
  reading can also delay a program that is writing.
- A window counts as shown when Windows says that it is visible. Its contents can come later.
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
