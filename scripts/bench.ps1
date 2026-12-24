# Measures one clipboard history manager on Windows. The method is in docs/performance.md.
#
# It overwrites the clipboard, and between runs it deletes the program's data folder.
# It refuses to start if that folder already exists or the program is already running,
# so use it on a throwaway machine or account.
#
# Example:
#   ./scripts/bench.ps1 -Program C:\x\tool\tool.exe -ProcessName tool -Label Tool `
#       -Database '%APPDATA%\tool\history.db' -Table clips
param(
    # The program, alone in its own folder. Each run starts a fresh copy of that folder.
    [string]$Program,
    [string]$ProcessName,
    # Where its history can be: SQLite files, %VARS% expanded, {app} is the program's folder.
    [string[]]$Database,
    # The table that gets one row per copy. The first name that exists is used.
    [string[]]$Table,
    [string]$Label,
    [string[]]$Arguments = @(),
    [string]$Out = 'bench-out',
    [int]$Runs = 3,
    [int]$Texts = 64,
    [int]$Images = 16,
    [int]$Seed = 20261225,
    [int]$SettleSeconds = 5,
    [int]$IdleSeconds = 60,
    # Pause after each recorded copy. Ditto 3.25.113.0 recorded only about half of the
    # copies that followed each other within milliseconds.
    [int]$GapMilliseconds = 1000,
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

function Get-Spread([double[]]$Values) {
    $s = @($Values | Sort-Object)
    $mid = [int][math]::Floor($s.Count / 2)
    $median = if ($s.Count % 2) { $s[$mid] } else { ($s[$mid - 1] + $s[$mid]) / 2 }
    [ordered]@{ median = $median; min = $s[0]; max = $s[-1] }
}

# The same bytes for every program: only the seed decides them.
function New-ClipSet([int]$Seed, [int]$Texts, [int]$Images) {
    $random = [System.Random]::new($Seed)
    $words = 'the', 'build', 'river', 'note', 'table', 'green', 'copy', 'paste', 'window', 'value',
        'return', 'letter', 'monday', 'invoice', 'server', 'garden', 'quick', 'result', 'page', 'line'
    $clips = [System.Collections.Generic.List[object]]::new()
    for ($i = 0; $i -lt $Texts; $i++) {
        # Mostly short, some a page long, a few large.
        $length = if ($i % 40 -eq 39) { 100000 } elseif ($i % 10 -eq 9) { 4000 } else { $random.Next(20, 300) }
        $text = [System.Text.StringBuilder]::new("clip $i ")
        while ($text.Length -lt $length) { [void]$text.Append($words[$random.Next($words.Count)]).Append(' ') }
        $clips.Add([pscustomobject]@{ Kind = 'text'; Data = [System.Text.Encoding]::Unicode.GetBytes($text.ToString() + "`0") })
    }
    $sizes = @(@(320, 200), @(640, 400), @(800, 450), @(1280, 720), @(1920, 1080))
    for ($i = 0; $i -lt $Images; $i++) {
        $width, $height = $sizes[$i % $sizes.Count]
        $clips.Add([pscustomobject]@{ Kind = 'image'; Data = New-Dib $random $width $height })
    }
    , $clips
}

# A CF_DIB that looks roughly like a screenshot: flat blocks and a band of noise.
function New-Dib([System.Random]$Random, [int]$Width, [int]$Height) {
    $stride = [int]([math]::Floor(($Width * 3 + 3) / 4) * 4)
    $dib = [byte[]]::new(40 + $stride * $Height)
    $header = 40, $Width, $Height
    for ($i = 0; $i -lt 3; $i++) { [BitConverter]::GetBytes([int]$header[$i]).CopyTo($dib, $i * 4) }
    $dib[12] = 1
    $dib[14] = 24
    $row = [byte[]]::new($stride)
    for ($top = 0; $top -lt $Height; $top += 20) {
        for ($left = 0; $left -lt $Width; ) {
            $run = $Random.Next(8, 200)
            $b, $g, $r = $Random.Next(256), $Random.Next(256), $Random.Next(256)
            for ($x = $left; $x -lt [math]::Min($left + $run, $Width); $x++) {
                $row[$x * 3] = $b; $row[$x * 3 + 1] = $g; $row[$x * 3 + 2] = $r
            }
            $left += $run
        }
        for ($y = $top; $y -lt [math]::Min($top + 20, $Height); $y++) { [Array]::Copy($row, 0, $dib, 40 + $y * $stride, $stride) }
    }
    $noise = [byte[]]::new($stride * [int]($Height / 10))
    $Random.NextBytes($noise)
    [Array]::Copy($noise, 0, $dib, 40, $noise.Length)
    , $dib
}

function Get-SetHash($Clips) {
    $hash = [System.Security.Cryptography.IncrementalHash]::CreateHash('SHA256')
    foreach ($clip in $Clips) { $hash.AppendData($clip.Data) }
    [Convert]::ToHexString($hash.GetHashAndReset()).ToLower()
}

if ($SelfTest) {
    $spread = Get-Spread 5, 1, 9
    if ($spread.median -ne 5 -or $spread.min -ne 1 -or $spread.max -ne 9) { throw 'median of 3 is wrong' }
    if ((Get-Spread 4, 2).median -ne 3) { throw 'median of 2 is wrong' }
    $a = New-ClipSet 1 40 5
    if ($a.Count -ne 45) { throw 'wrong number of clips' }
    if ((Get-SetHash $a) -ne (Get-SetHash (New-ClipSet 1 40 5))) { throw 'the same seed gave other bytes' }
    if ((Get-SetHash $a) -eq (Get-SetHash (New-ClipSet 2 40 5))) { throw 'the seed changes nothing' }
    if ($a[40].Data.Length -ne 40 + 960 * 200) { throw 'wrong image size' }
    'self test passed'
    return
}

foreach ($name in 'Program', 'ProcessName', 'Database', 'Table', 'Label') {
    if (-not (Get-Variable $name -ValueOnly)) { throw "-$name is required" }
}

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class Bench {
    [DllImport("user32.dll", SetLastError = true)] static extern bool OpenClipboard(IntPtr owner);
    [DllImport("user32.dll")] static extern bool EmptyClipboard();
    [DllImport("user32.dll")] static extern bool CloseClipboard();
    [DllImport("user32.dll", SetLastError = true)] static extern IntPtr SetClipboardData(uint format, IntPtr memory);
    [DllImport("kernel32.dll")] static extern IntPtr GlobalAlloc(uint flags, UIntPtr bytes);
    [DllImport("kernel32.dll")] static extern IntPtr GlobalLock(IntPtr memory);
    [DllImport("kernel32.dll")] static extern bool GlobalUnlock(IntPtr memory);

    public static void Put(IntPtr owner, uint format, byte[] data) {
        for (int i = 0; !OpenClipboard(owner); i++) {
            if (i == 500) throw new Exception("the clipboard stayed busy");
            Thread.Sleep(5);
        }
        try {
            EmptyClipboard();
            if (data == null) return;
            IntPtr memory = GlobalAlloc(2, (UIntPtr)data.Length);
            Marshal.Copy(data, 0, GlobalLock(memory), data.Length);
            GlobalUnlock(memory);
            if (SetClipboardData(format, memory) == IntPtr.Zero) throw new Exception("SetClipboardData failed");
        } finally { CloseClipboard(); }
    }

    // The SQLite that ships with Windows, only ever opened read-only.
    [DllImport("winsqlite3.dll")] static extern int sqlite3_open_v2(byte[] path, out IntPtr db, int flags, IntPtr vfs);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_prepare_v2(IntPtr db, byte[] sql, int bytes, out IntPtr statement, IntPtr tail);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_step(IntPtr statement);
    [DllImport("winsqlite3.dll")] static extern IntPtr sqlite3_column_text(IntPtr statement, int column);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_finalize(IntPtr statement);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_close(IntPtr db);

    static byte[] Utf8(string text) { return Encoding.UTF8.GetBytes(text + "\0"); }

    // The first column of every row, or null if the database cannot be read right now.
    public static string[] Query(string path, string sql) {
        IntPtr db = IntPtr.Zero, statement = IntPtr.Zero;
        var rows = new List<string>();
        try {
            if (sqlite3_open_v2(Utf8(path), out db, 1, IntPtr.Zero) != 0) return null;
            if (sqlite3_prepare_v2(db, Utf8(sql), -1, out statement, IntPtr.Zero) != 0) return null;
            int step;
            while ((step = sqlite3_step(statement)) == 100) rows.Add(Marshal.PtrToStringUTF8(sqlite3_column_text(statement, 0)));
            return step == 101 ? rows.ToArray() : null;
        } finally {
            sqlite3_finalize(statement);
            sqlite3_close(db);
        }
    }
}
'@
Add-Type -AssemblyName System.Windows.Forms

$history = Get-ItemProperty 'HKCU:\Software\Microsoft\Clipboard' -Name EnableClipboardHistory -ErrorAction Ignore
if ($history -and $history.EnableClipboardHistory -eq 1) { throw 'turn Windows clipboard history off first' }
if (Get-Process -Name $ProcessName -ErrorAction Ignore) { throw "$ProcessName is already running" }

$Program = (Resolve-Path $Program).Path
$source = Split-Path $Program
$Out = (New-Item -ItemType Directory -Force $Out).FullName
$app = Join-Path $Out "work-$Label"
$exe = Join-Path $app (Split-Path $Program -Leaf)
$databases = @($Database | ForEach-Object { [Environment]::ExpandEnvironmentVariables($_).Replace('{app}', $app) })
$external = @($databases | Where-Object { -not $_.StartsWith($app) } | ForEach-Object { Split-Path $_ })
foreach ($folder in $external) {
    if (Test-Path $folder) { throw "$folder already exists; this script would delete it" }
}

$window = [System.Windows.Forms.Form]::new()
$owner = $window.Handle
$clips = New-ClipSet $Seed $Texts $Images
$script:found = $null
$script:names = @()

function Set-Clip($Clip) {
    [Bench]::Put($owner, $(if ($Clip.Kind -eq 'text') { 13 } else { 8 }), $Clip.Data)
}

function Set-Text([string]$Text) {
    [Bench]::Put($owner, 13, [System.Text.Encoding]::Unicode.GetBytes("$Text`0"))
}

# Rows in the history table: the outside sign that a copy was taken. -1: not readable now.
function Get-RowsNow {
    $path = $databases | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (-not $path) { return 0 }
    if (-not $script:found) {
        $script:names = [Bench]::Query($path, "select name from sqlite_master where type='table'")
        $script:found = $Table | Where-Object { $script:names -contains $_ } | Select-Object -First 1
        if (-not $script:found) { return -1 }
    }
    $count = [Bench]::Query($path, "select count(*) from `"$($script:found)`"")
    if ($null -eq $count) { -1 } else { [int]$count[0] }
}

function Get-Rows {
    for ($i = 0; $i -lt 500; $i++) {
        $rows = Get-RowsNow
        if ($rows -ge 0) { return $rows }
        Start-Sleep -Milliseconds 10
    }
    throw "cannot count rows of '$Table' in '$databases'; tables there: $script:names"
}

function Wait-Rows([int]$Above, [int]$Milliseconds) {
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    do {
        if ((Get-RowsNow) -gt $Above) { return $true }
        [System.Windows.Forms.Application]::DoEvents()
        Start-Sleep -Milliseconds 10
    } while ($watch.ElapsedMilliseconds -lt $Milliseconds)
    $false
}

function Start-Program {
    $options = @{ FilePath = $exe; WorkingDirectory = $app; PassThru = $true }
    if ($Arguments) { $options.ArgumentList = $Arguments }
    [void](Start-Process @options)
}

function Stop-Program {
    Get-Process -Name $ProcessName -ErrorAction Ignore | ForEach-Object {
        Stop-Process -InputObject $_ -Force
        $_.WaitForExit()
    }
}

# Summed over every process with the program's name.
function Get-Usage {
    $processes = @(Get-Process -Name $ProcessName -ErrorAction Ignore)
    if (-not $processes) { throw "$ProcessName is not running" }
    $private = 0
    foreach ($process in $processes) {
        $private += (Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$($process.Id)").WorkingSetPrivate
    }
    [pscustomobject]@{
        Private = $private / 1MB
        Commit = ($processes | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB
        Cpu = ($processes | ForEach-Object { $_.TotalProcessorTime.TotalMilliseconds } | Measure-Object -Sum).Sum
        Threads = ($processes | ForEach-Object { $_.Threads.Count } | Measure-Object -Sum).Sum
        Handles = ($processes | Measure-Object HandleCount -Sum).Sum
        Window = [bool]($processes | Where-Object { $_.MainWindowHandle -ne 0 })
    }
}

# Every file the program made: what is new beside it, and its data folders.
function Get-HistoryFiles {
    $shipped = @(Get-ChildItem $source -Recurse -File | ForEach-Object { [System.IO.Path]::GetRelativePath($source, $_.FullName) })
    Get-ChildItem $app -Recurse -File | Where-Object { [System.IO.Path]::GetRelativePath($app, $_.FullName) -notin $shipped }
    $external | Where-Object { Test-Path $_ } | ForEach-Object { Get-ChildItem $_ -Recurse -File }
}

function Show-NewFiles([datetime]$Since) {
    $app, $env:APPDATA, $env:LOCALAPPDATA | ForEach-Object {
        Get-ChildItem $_ -Recurse -File -ErrorAction Ignore | Where-Object { $_.LastWriteTime -gt $Since }
    } | Where-Object { $_.Name -match '\.(db|sqlite|ini|toml|json|dat|log)' } |
        Select-Object -First 20 | ForEach-Object { Write-Host "new file: $($_.FullName) $($_.Length)" }
}

function Invoke-Run {
    Stop-Program
    foreach ($folder in @($app) + $external) {
        for ($i = 0; (Test-Path $folder) -and $i -lt 20; $i++) {
            Remove-Item $folder -Recurse -Force -ErrorAction Ignore
            Start-Sleep -Milliseconds 250
        }
    }
    Copy-Item $source $app -Recurse
    [Bench]::Put($owner, 0, $null)
    $began = Get-Date
    Start-Program
    Start-Sleep -Seconds $SettleSeconds
    $start = Get-Usage

    $missed = 0
    $inARow = 0
    $cpu = @{}
    $copies = @{}
    foreach ($kind in 'text', 'image') {
        $before = (Get-Usage).Cpu
        $mine = @($clips | Where-Object Kind -eq $kind)
        foreach ($clip in $mine) {
            $rows = Get-Rows
            Set-Clip $clip
            if (Wait-Rows $rows 5000) { $inARow = 0 }
            else {
                $missed++
                if (++$inARow -eq 3) {
                    Show-NewFiles $began
                    throw "three copies in a row were not recorded ($kind, $(Get-Rows) rows)"
                }
            }
            if ($missed -gt 10) { throw "$missed copies were not recorded" }
            Start-Sleep -Milliseconds $GapMilliseconds
        }
        # Work a program puts off, such as making a thumbnail, still counts.
        Start-Sleep -Seconds 3
        $copies[$kind] = $mine.Count
        $cpu[$kind] = (Get-Usage).Cpu - $before
    }

    Start-Sleep -Seconds $SettleSeconds
    $quiet = (Get-Usage).Cpu
    Start-Sleep -Seconds $IdleSeconds
    $after = Get-Usage
    $files = @(Get-HistoryFiles)
    $rows = Get-Rows

    Stop-Program
    [Bench]::Put($owner, 0, $null)
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    Start-Program
    $try = 0
    do {
        Set-Text "start $((Get-Date).Ticks) $try"
        $try++
        if ($watch.Elapsed.TotalSeconds -gt 30) { throw 'nothing was recorded within 30 s of a restart' }
    } until (Wait-Rows $rows 100)
    $startTime = $watch.Elapsed.TotalMilliseconds
    Stop-Program

    [ordered]@{
        privateStartMB = $start.Private
        commitStartMB = $start.Commit
        privateAfterMB = $after.Private
        commitAfterMB = $after.Commit
        idleCpuMs = $after.Cpu - $quiet
        textCpuMs = $cpu.text / [math]::Max(1, $copies.text)
        imageCpuMs = $cpu.image / [math]::Max(1, $copies.image)
        threads = $after.Threads
        handles = $after.Handles
        startMs = $startTime
        historyMB = ($files | Measure-Object Length -Sum).Sum / 1MB
        missed = $missed
        rows = $rows
        visibleWindow = $start.Window
        files = @($files | ForEach-Object { "$($_.Name) $($_.Length)" })
    }
}

$os = Get-CimInstance Win32_OperatingSystem
$cpuInfo = @(Get-CimInstance Win32_Processor)[0]
$report = [ordered]@{
    label = $Label
    version = (Get-Item $Program).VersionInfo.ProductVersion
    machine = [ordered]@{
        os = "$($os.Caption) $($os.Version)"
        cpu = $cpuInfo.Name.Trim()
        logicalProcessors = $cpuInfo.NumberOfLogicalProcessors
        ramGB = [math]::Round($os.TotalVisibleMemorySize / 1MB, 1)
    }
    set = [ordered]@{ gapMs = $GapMilliseconds; seed = $Seed; texts = $Texts; images = $Images; sha256 = Get-SetHash $clips }
    programMB = (Get-ChildItem $source -Recurse -File | Measure-Object Length -Sum).Sum / 1MB
    runs = @()
    summary = [ordered]@{}
}

$rowsOf = [ordered]@{
    privateStartMB = 'Private working set, idle after start (MB)'
    commitStartMB = 'Commit, idle after start (MB)'
    privateAfterMB = 'Private working set, idle after the copies (MB)'
    commitAfterMB = 'Commit, idle after the copies (MB)'
    idleCpuMs = "CPU time in $IdleSeconds s idle (ms)"
    textCpuMs = 'CPU time per text copy (ms)'
    imageCpuMs = 'CPU time per image copy (ms)'
    threads = 'Threads'
    handles = 'Handles'
    startMs = 'Start to first copy recorded (ms)'
    historyMB = "History on disk after $($Texts + $Images) copies (MB)"
    missed = 'Copies not recorded'
}

try {
    for ($run = 1; $run -le $Runs; $run++) {
        $report.runs += Invoke-Run
        foreach ($key in $rowsOf.Keys) { $report.summary[$key] = Get-Spread @($report.runs | ForEach-Object { $_[$key] }) }
        # Written after every run, so a job that is cut short still leaves figures.
        $report | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $Out "$Label.json")
        $lines = @("| Figure | $Label, median (lowest to highest) of $run runs |", '|---|---|')
        foreach ($key in $rowsOf.Keys) {
            $s = $report.summary[$key]
            $lines += '| {0} | {1:0.##} ({2:0.##} to {3:0.##}) |' -f $rowsOf[$key], $s.median, $s.min, $s.max
        }
        $lines += '| Program on disk (MB) | {0:0.##} |' -f $report.programMB
        $lines | Set-Content (Join-Path $Out "$Label.md")
        Write-Host "run $run of $Runs done"
        $lines | Write-Host
    }
} finally {
    Stop-Program
}
Get-Content (Join-Path $Out "$Label.md")
