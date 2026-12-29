# Performance

How fast Hoardling, Ditto and SparkClip record a copy and open their window on Windows, and how
much memory, processor time and disk space they use. There is one section for each machine.

| Program | Version | Started with |
|---|---|---|
| Hoardling | 0.2.0, release build of 29 December 2026 | `--hidden` |
| Ditto | 3.25.113.0 of 27 September 2025, portable zip | nothing |
| SparkClip | 0.2.0 of 26 December 2026, `sparkclip.exe` | `--minimized` |

All three ran with their default settings. Lower is better in every row of every table. MB means
1,048,576 bytes.

## GitHub runner

Measured on 29 December 2026 (UTC), three rounds for each program, in turns.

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
| Text from a .NET program | 5.0 (slowest 54) | 110.8 (slowest 127) | 6.5 (slowest 10) |
| Plain text | 3.1 (slowest 11) | 113.3 (slowest 125) | 2.0 (slowest 6) |
| Text through OLE | 5.0 (slowest 11) | 110.4 (slowest 125) | 6.6 (slowest 21) |
| Text through OLE that is only promised | 54.2 (slowest 60) | 111.7 (slowest 124) | 3.0 (slowest 5) |
| Text, then HTML at once | 4.7 (slowest 12) | 118.1 (slowest 152) | 30 of 30 without the HTML |
| Text, then HTML 1 to 20 ms later | 8.9 (slowest 32) | 121.7 (slowest 141) | 30 of 30 without the HTML |
| Text that comes 200 ms after it is asked for | 204.7 (slowest 211) | 311.6 (slowest 323) | 203.0 (slowest 207) |
| Picture from a .NET program | 31.4 (slowest 126) | 138.4 (slowest 265) | 28.0 (slowest 180) |
| Plain picture | 14.3 (slowest 62) | 119.5 (slowest 175) | 16.4 (slowest 82) |

These are medians of 30 copies for each kind of text and 15 for each kind of picture. No program
missed a copy. SparkClip recorded the text of the copies with HTML, but the HTML was nowhere in its
history, so those two rows have no time for it.

### Memory, window and disk

Medians of the three rounds, with the lowest and highest in brackets.

| Figure | Hoardling | Ditto | SparkClip |
|---|---|---|---|
| Private working set, idle after start (MB) | 2.46 (2.43 to 2.5) | 2.25 (2.23 to 2.26) | 2.88 (2.86 to 2.94) |
| Commit, idle after start (MB) | 3.59 (3.59 to 3.63) | 3.15 (3.14 to 3.16) | 3.83 (3.81 to 3.88) |
| Private working set, idle after 80 copies (MB) | 9.66 (9.08 to 10.77) | 10.64 (10.56 to 10.7) | 10.82 (10.73 to 10.98) |
| Commit, idle after 80 copies (MB) | 11.12 (10.33 to 12.3) | 11.79 (11.77 to 11.88) | 13 (12.91 to 13.09) |
| Private working set, window open (MB) | 12.87 (12.85 to 12.98) | 11.61 (11.6 to 11.7) | 14.24 (14.18 to 14.24) |
| Private working set, 5 s after closing the window (MB) | 11.46 (11.45 to 11.55) | 11.57 (11.53 to 11.69) | 13.72 (13.7 to 13.86) |
| Private working set, 65 s after closing the window (MB) | 1.14 (1.13 to 1.14) | 11.1 (11.06 to 11.23) | 13.29 (13.07 to 13.44) |
| Commit, 65 s after closing the window (MB) | 12.94 (12.87 to 13.47) | 13.55 (12.97 to 13.9) | 16.18 (15.93 to 16.24) |
| Peak working set, start to last copy, shared pages included (MB) | 38.26 (38.02 to 38.88) | 51.04 (50.96 to 51.16) | 56.75 (56.59 to 58.18) |
| Peak commit, start to last copy (MB) | 22.45 (22.28 to 23.09) | 37.61 (37.59 to 37.7) | 38.86 (38.65 to 40.91) |
| Hotkey to window shown, first time (ms) | 26.26 (25.02 to 40.23) | 64.72 (62.46 to 121.34) | 8.6 (8.12 to 8.71) |
| Hotkey to window shown, median of 5 more times (ms) | 3.14 (3.02 to 3.21) | 2.73 (2.57 to 2.77) | 4.6 (4.48 to 4.73) |
| Hotkey to window shown, 65 s after closing it (ms) | 12.92 (12.28 to 12.96) | 2.86 (2.85 to 3.13) | 4.68 (4.66 to 4.75) |
| Restart with 80 clips until it takes copies (ms) | 34.52 (34.2 to 34.57) | 73.29 (72.86 to 74.07) | 42.08 (41.95 to 42.29) |
| CPU time in 20 s idle (ms) | 0 (0 to 0) | 0 (0 to 0) | 0 (0 to 0) |
| CPU time per text copy (ms) | 4.91 (4.02 to 4.91) | 7.37 (6.92 to 7.81) | 2.01 (1.56 to 2.01) |
| CPU time per picture copy (ms) | 26.56 (25 to 29.69) | 23.44 (20.31 to 26.56) | 32.81 (29.69 to 34.38) |
| Threads | 7 (7 to 7) | 5 (5 to 5) | 9 (9 to 9) |
| Handles | 271 (271 to 273) | 240 (240 to 240) | 321 (321 to 322) |
| History on disk after 80 copies (MB) | 12.01 (12.01 to 12.01) | 27.08 (27.08 to 27.08) | 7.02 (7.02 to 7.02) |
| Program on disk (MB) | 25.29 | 12.95 | 12.47 |

### Where Hoardling is behind

- **First opening of the window:** 26.26 ms, and 40.23 ms in the slowest round. SparkClip needs
  8.6 ms.
- **Opening it again:** 3.14 ms. Ditto needs 2.73 ms.
- **Opening it again after 65 s:** 12.92 ms. Ditto needs 2.86 ms and SparkClip 4.68 ms.
- **Text that is only promised through OLE:** 54.2 ms. SparkClip needs 3.0 ms.
- **Plain text and late text:** 3.1 ms and 204.7 ms. SparkClip needs 2.0 ms and 203.0 ms.
- **Picture from a .NET program:** 31.4 ms. SparkClip needs 28.0 ms.
- **Memory right after the start:** a private working set of 2.46 MB. Ditto uses 2.25 MB. In
  commit Ditto is lower too.
- **Memory with the window open:** 12.87 MB. Ditto uses 11.61 MB.
- **CPU time per copy:** 4.91 ms for a text, 2.01 ms with SparkClip. 26.56 ms for a picture,
  23.44 ms with Ditto.
- **Size of the history on disk:** 12.01 MB. SparkClip uses 7.02 MB.
- **Size of the program:** 25.29 MB. Ditto has 12.95 MB and SparkClip 12.47 MB.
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
