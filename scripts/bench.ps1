# Measures the speed and the memory of Hoardling, Ditto and SparkClip on one Windows PC. The method
# and results are in docs/performance.md. Works with the PowerShell that comes with Windows:
#
#   powershell -ExecutionPolicy Bypass -File scripts\bench.ps1 -Hoardling C:\x\hoardling.exe -Out C:\x\bench
#
# It takes over the keyboard and the clipboard, and what is on the clipboard is lost. Close Hoardling,
# Ditto and SparkClip first, and leave the PC alone until it is done: about 20 minutes with 2 rounds.
#
# It is safe on a PC in use. It measures copies of the programs in its own folder, with a user profile
# of their own there. It installs nothing, changes no setting of Windows, needs no administrator, and
# ends only what it has started. A program that would use the data of its owner is left out.
param(
    # A release build of hoardling.exe. Without it only the other two are measured.
    [string]$Hoardling,
    # Gets bench.json, the programs and, while it runs, their data.
    [string]$Out = 'bench-out',
    # How often each program is measured. They take turns. With 0 it only looks whether each one keeps
    # to its own folder.
    [int]$Rounds = 2,
    # Which ones, separated by commas.
    [string]$Programs = 'Hoardling,Ditto,SparkClip',
    # Goes on although Windows keeps a clipboard history, which then fills with the copies of this test.
    [switch]$WithWindowsHistory,
    # Saves a picture of each program's window.
    [switch]$Pictures,
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Set-StrictMode -Version 3

$settleSeconds = 5
$idleSeconds = 20
# Longer than a program may wait before it gives back what its window used.
$restSeconds = 65
$openings = 6
# After each copy. Ditto leaves out copies that come much closer together.
$gap = 700
$textWays = 'net', 'plain', 'ole', 'promise', 'html-now', 'html-later', 'late'
$pictureWays = 'net-picture', 'plain-picture'
$twoSteps = 'html-now', 'html-later'
$laterBy = 1, 2, 5, 10, 20
$sizes = @(@(320, 200), @(640, 400), @(800, 450), @(1280, 720), @(1920, 1080))

$wayNames = [ordered]@{
    'net' = 'Text from a .NET program'
    'plain' = 'Plain text'
    'ole' = 'Text through OLE'
    'promise' = 'Text through OLE that is only promised'
    'html-now' = 'Text, then HTML at once'
    'html-later' = 'Text, then HTML 1 to 20 ms later'
    'late' = 'Text that comes 200 ms after it is asked for'
    'net-picture' = 'Picture from a .NET program'
    'plain-picture' = 'Plain picture'
}
$figures = [ordered]@{
    privateStartMB = 'Private working set, idle after start (MB)'
    commitStartMB = 'Commit, idle after start (MB)'
    privateAfterMB = 'Private working set, idle after 80 copies (MB)'
    commitAfterMB = 'Commit, idle after 80 copies (MB)'
    privateOpenMB = 'Private working set, window open (MB)'
    privateClosedMB = "Private working set, $settleSeconds s after closing the window (MB)"
    privateRestedMB = "Private working set, $restSeconds s after closing the window (MB)"
    commitRestedMB = "Commit, $restSeconds s after closing the window (MB)"
    peakWorkingSetMB = 'Peak working set, start to last copy, shared pages included (MB)'
    peakCommitMB = 'Peak commit, start to last copy (MB)'
    windowFirstMs = 'Hotkey to window shown, first time (ms)'
    windowLaterMs = "Hotkey to window shown, median of $($openings - 1) more times (ms)"
    windowRestedMs = "Hotkey to window shown, $restSeconds s after closing it (ms)"
    startMs = 'Restart with 80 clips until it takes copies (ms)'
    idleCpuMs = "CPU time in $idleSeconds s idle (ms)"
    textCpuMs = 'CPU time per text copy (ms)'
    pictureCpuMs = 'CPU time per picture copy (ms)'
    threads = 'Threads'
    handles = 'Handles'
    historyMB = 'History on disk after 80 copies (MB)'
}

# The others come from their release pages, pinned by version and hash.
# Db: the file of its history. Rows: the tables that get a row with every clip. Alone: it keeps its data apart by itself, whatever
# folders Windows names. Real: where the installed program keeps the data of its owner.
$all = @(
    @{
        Label = 'Hoardling'; Exe = 'hoardling.exe'; Arguments = '--hidden'; Hotkey = 0x12, 0x10, 0x56 # Alt+Shift+V
        Db = 'hoardling.db'; Rows = 'clips', 'formats'; Alone = $true
    }
    @{
        Label = 'Ditto'; Exe = 'Ditto/Ditto.exe'; Arguments = ''; Hotkey = 0x11, 0xC0 # Ctrl+`
        Db = 'Ditto.db'; Rows = 'Main', 'Data'; Alone = $true
        Url = 'https://github.com/sabrogden/Ditto/releases/download/3.25.113.0/DittoPortable_3_25_113_0.zip'
        Sha256 = 'c21dc05f27f744813e0f19d2d20842546baea160ab366382548aa283e2636216'
    }
    @{
        Label = 'SparkClip'; Exe = 'sparkclip.exe'; Arguments = '--minimized'; Hotkey = 0x5B, 0x56 # Win+V
        Db = 'history.db'; Rows = @('clips'); Alone = $false
        Url = 'https://github.com/rostikowb/sparkclip/releases/download/v0.2.0/sparkclip.exe'
        Sha256 = '99aefea82c021733942adcaa465f96ad42767007e003b06c4c50c997f3834e4c'
    }
)

function Get-Spread([double[]]$Values) {
    $s = @($Values | Sort-Object)
    $mid = [int][math]::Floor($s.Count / 2)
    $median = if ($s.Count % 2) { $s[$mid] } else { ($s[$mid - 1] + $s[$mid]) / 2 }
    [ordered]@{ median = $median; min = $s[0]; max = $s[-1] }
}

# Every clip has a mark that no other has, in its text and, unlike that one, in its HTML. The capital
# letter keeps a copy of the text in small letters, made for a search, from counting as the text.
function Get-Mark([string]$Kind, $Number) { "$Kind $Number " }

# The same copies for every program and on every machine: only the seed decides them.
function New-ClipSet([int]$Seed) {
    $random = New-Object System.Random $Seed
    $words = 'the', 'build', 'river', 'note', 'table', 'green', 'copy', 'paste', 'window', 'value',
        'return', 'letter', 'monday', 'invoice', 'server', 'garden', 'quick', 'result', 'page', 'line'
    $number = 0
    # Each way gets eight short texts, a page and a long one, and each size of picture once.
    for ($i = 0; $i -lt 10; $i++) {
        foreach ($way in $textWays) {
            $length = if ($i -eq 9) { 100000 } elseif ($i -eq 4) { 4000 } else { $random.Next(20, 300) }
            $text = New-Object System.Text.StringBuilder
            while ($text.Length -lt $length) { [void]$text.Append($words[$random.Next($words.Count)]).Append(' ') }
            $number++
            [pscustomobject]@{
                Number = $number; Way = $way; Dib = $null
                Text = (Get-Mark 'Clip' $number) + $text
                Html = if ($twoSteps -contains $way) { (Get-Mark 'Html' $number) + $text } else { '' }
                Gap = if ($way -eq 'html-later') { $laterBy[$i % $laterBy.Count] } else { 0 }
            }
        }
    }
    foreach ($size in $sizes) {
        foreach ($way in $pictureWays) {
            $number++
            [pscustomobject]@{ Number = $number; Way = $way; Dib = [Bench]::Dib($random, $size[0], $size[1]); Text = ''; Html = ''; Gap = 0 }
        }
    }
}

function Get-SetHash($Clips) {
    $hash = [System.Security.Cryptography.SHA256]::Create()
    foreach ($clip in $Clips) {
        $bytes = if ($clip.Dib) { $clip.Dib } else { [System.Text.Encoding]::UTF8.GetBytes($clip.Text + $clip.Html) }
        [void]$hash.TransformBlock($bytes, 0, $bytes.Length, $null, 0)
    }
    [void]$hash.TransformFinalBlock((New-Object byte[] 0), 0, 0)
    [BitConverter]::ToString($hash.Hash).Replace('-', '').ToLower()
}

# The cell of one way of copying for one program: a program that keeps less than the copy held shows
# that in the place of a time.
function Get-Cell($Way) {
    $lost = @()
    if ($Way.failed) { $lost += "$($Way.failed) of $($Way.copies) not copied" }
    if ($Way.missed) { $lost += "$($Way.missed) of $($Way.copies) not recorded" }
    if ($Way.withoutHtml) { $lost += "$($Way.withoutHtml) of $($Way.copies) without the HTML" }
    $time = if ($null -ne $Way.median) { '{0:0.0} (slowest {1:0})' -f $Way.median, $Way.slowest }
    (@($time) + $lost | Where-Object { $_ }) -join '; '
}

# All rounds of one way together. A time counts only if the history got all of the copy.
function Get-Way($Runs, [string]$Way) {
    $mine = @($Runs | ForEach-Object { $_.copies } | Where-Object { $_.way -eq $Way })
    $whole = @($mine | Where-Object { $null -ne $_.ms } | ForEach-Object { $_.ms })
    $medians = @($Runs | ForEach-Object {
        $times = @($_.copies | Where-Object { $_.way -eq $Way -and $null -ne $_.ms } | ForEach-Object { $_.ms })
        if ($times.Count) { (Get-Spread $times).median }
    })
    [ordered]@{
        copies = $mine.Count
        median = if ($whole.Count) { [math]::Round((Get-Spread $whole).median, 2) } else { $null }
        slowest = if ($whole.Count) { (Get-Spread $whole).max } else { $null }
        medianOfRounds = @($medians | ForEach-Object { [math]::Round($_, 2) })
        withoutHtml = @($mine | Where-Object { $_.outcome -eq 'without html' }).Count
        missed = @($mine | Where-Object { $_.outcome -eq 'not recorded' }).Count
        failed = @($mine | Where-Object { $_.outcome -eq 'not copied' }).Count
    }
}

if (-not ('Bench' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'bench.cs') }

if ($SelfTest) {
    function Assert([bool]$Good, [string]$What) { if (-not $Good) { throw "self test: $What" } }
    $spread = Get-Spread 5, 1, 9
    Assert ($spread.median -eq 5 -and $spread.min -eq 1 -and $spread.max -eq 9) 'median of 3'
    Assert ((Get-Spread 4, 2).median -eq 3) 'median of 2'
    $a = @(New-ClipSet 1)
    Assert ($a.Count -eq 80 -and @($a | Where-Object { $_.Dib }).Count -eq 10) 'number of clips'
    Assert ((Get-SetHash $a) -eq (Get-SetHash @(New-ClipSet 1))) 'the same seed gave other bytes'
    Assert ((Get-SetHash $a) -ne (Get-SetHash @(New-ClipSet 2))) 'the seed changes nothing'
    Assert ($a[70].Dib.Length -eq 40 + 960 * 200) 'size of a picture'
    $html = [System.Text.Encoding]::UTF8.GetString([Bench]::Html("caf$([char]0xE9)"))
    $bytes = [Bench]::Html("caf$([char]0xE9)")
    $from, $to = [regex]::Matches($html, 'Fragment:(\d+)') | ForEach-Object { [int]$_.Groups[1].Value }
    Assert ([System.Text.Encoding]::UTF8.GetString($bytes, $from, $to - $from) -eq "<b>caf$([char]0xE9)</b>") 'places in the HTML'
    $runs = @(
        @{ copies = @(@{ way = 'x'; ms = 2.0; outcome = 'whole' }, @{ way = 'x'; ms = $null; outcome = 'without html' }) }
        @{ copies = @(@{ way = 'x'; ms = 4.0; outcome = 'whole' }, @{ way = 'y'; ms = $null; outcome = 'not recorded' }) }
    )
    Assert ((Get-Cell (Get-Way $runs 'x')) -eq ('{0:0.0} (slowest 4); 1 of 3 without the HTML' -f 3)) 'a clip without its HTML is not a fast time'
    Assert ((Get-Cell (Get-Way $runs 'y')) -eq '1 of 1 not recorded') 'a clip that was not recorded'
    'self test passed'
    return
}

# ---- What belongs to the owner of this PC

$roaming, $local = $env:APPDATA, $env:LOCALAPPDATA

# What must stay as it is: the names, sizes and times of the files of the installed programs, and the
# places in the registry where such programs enter themselves. No file is opened.
function Get-Traces {
    'start' # An empty list could not be compared.
    foreach ($folder in $all | ForEach-Object { "$roaming/$($_.Label)", "$local/$($_.Label)" }) {
        if (-not (Test-Path $folder)) { continue }
        Get-ChildItem $folder -Recurse -Force -File | ForEach-Object { "file $($_.FullName)|$($_.Length) $($_.LastWriteTimeUtc.Ticks)" }
    }
    $explorer = 'HKCU:\Software\Microsoft\Windows\CurrentVersion'
    $keys = @("$explorer\Run", "$explorer\Explorer\StartupApproved\Run") + @($all | ForEach-Object { "HKCU:\Software\$($_.Label)" })
    foreach ($key in $keys) {
        if (-not (Test-Path $key)) { continue }
        foreach ($item in @(Get-Item $key) + @(Get-ChildItem $key -Recurse)) {
            foreach ($name in $item.GetValueNames()) { "registry $($item.Name)\$name|$($item.GetValue($name) -join ' ')" }
        }
    }
    foreach ($one in @("$explorer\Explorer\Advanced", 'DisabledHotkeys'), @('HKCU:\Software\Microsoft\Clipboard', 'EnableClipboardHistory')) {
        # Windows itself can make the key meanwhile, without the value.
        "registry $($one[0])\$($one[1])|$(if (Test-Path $one[0]) { (Get-Item $one[0]).GetValue($one[1]) })"
    }
}

# Throws if anything of that changed. Names what, but not its content.
function Assert-Untouched([string]$Who) {
    $changed = @(Compare-Object $traces @(Get-Traces) | ForEach-Object { $_.InputObject.Split('|')[0] } | Sort-Object -Unique)
    if ($changed) { throw "$Who changed something outside its own folder: $(($changed | Select-Object -First 10) -join ', ')" }
}

foreach ($label in $all | ForEach-Object { $_.Label }) {
    if (Get-Process -Name $label -ErrorAction SilentlyContinue) { throw "$label is running. Close it first; this script ends only what it has started." }
}
$windowsHistory = $false
if (Test-Path 'HKCU:\Software\Microsoft\Clipboard') {
    $windowsHistory = (Get-Item 'HKCU:\Software\Microsoft\Clipboard').GetValue('EnableClipboardHistory') -eq 1
}
if ($windowsHistory -and -not $WithWindowsHistory) {
    throw 'The clipboard history of Windows is on. The copies of this test would push out what it holds. Turn it off in the settings of Windows, or add -WithWindowsHistory.'
}
$traces = @(Get-Traces)

# ---- The programs

$chosen = @($Programs -split ',' | ForEach-Object { $_.Trim() })
$measured = @($all | Where-Object { $chosen -contains $_.Label -and ($_.Label -ne 'Hoardling' -or $Hoardling) })
if (-not $measured) { throw "nothing to measure in '$Programs'" }
$Out = (New-Item -ItemType Directory -Force $Out).FullName
$work = Join-Path $Out "work-$PID"
[void](New-Item -ItemType Directory $work)

# The release files of the others, with a hash that is checked every time.
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
foreach ($program in $measured) {
    $program.Source = (New-Item -ItemType Directory -Force (Join-Path $work "programs/$($program.Label)")).FullName
    $program.Reason = $null
    # Where in its folder the history is. `Test-Program` finds it.
    $program.DbPlace = ''
    if ($program.Label -eq 'Hoardling') { Copy-Item $Hoardling (Join-Path $program.Source $program.Exe) } else {
        $file = Join-Path $Out (Split-Path $program.Url -Leaf)
        if (-not (Test-Path $file)) { Invoke-WebRequest $program.Url -OutFile $file -UseBasicParsing }
        if ((Get-FileHash $file).Hash -ne $program.Sha256) { throw "$file has another hash than the release" }
        if ($file.EndsWith('.zip')) { Expand-Archive $file $program.Source } else { Copy-Item $file (Join-Path $program.Source $program.Exe) }
    }
}

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$clipboard = [System.Windows.Forms.Clipboard]
[Bench]::Start($clipboard.GetMethod('SetText', [type[]]@([string])), $clipboard.GetMethod('SetImage'))
$clips = @(New-ClipSet 20261226)

$script:job = [IntPtr]::Zero
$script:place = $null

function Wait-Seconds([double]$Seconds) { [Bench]::Pump($Seconds * 1000) }

# Starts a program with a user profile of its own, in this process and nowhere else.
function Start-Own([string]$Exe, [string]$Arguments, $Variables, [switch]$Read) {
    $info = New-Object System.Diagnostics.ProcessStartInfo $Exe, $Arguments
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = [bool]$Read
    $info.WorkingDirectory = Split-Path $Exe
    foreach ($name in $Variables.Keys) { $info.EnvironmentVariables[$name] = $Variables[$name] }
    [System.Diagnostics.Process]::Start($info)
}

# A fresh copy of the program and an empty profile for it.
function New-Place($Program, [string]$Name) {
    $root = (New-Item -ItemType Directory (Join-Path $work $Name)).FullName
    $app = Join-Path $root 'app'
    $userProfile = Join-Path $root 'home'
    Copy-Item $Program.Source $app -Recurse
    # Windows names no folder that is not there.
    foreach ($folder in 'AppData/Roaming', 'AppData/Local/Temp', 'AppData/LocalLow', 'Documents', 'Desktop', 'Downloads') {
        [void](New-Item -ItemType Directory -Force (Join-Path $userProfile $folder))
    }
    $userProfile = (Get-Item $userProfile).FullName
    $place = @{
        Root = $root; App = $app
        Exe = [System.IO.Path]::GetFullPath((Join-Path $app $Program.Exe))
        Db = $root + $Program.DbPlace
        Variables = @{
            USERPROFILE = $userProfile
            HOMEDRIVE = [System.IO.Path]::GetPathRoot($userProfile).TrimEnd('\')
            HOMEPATH = '\' + $userProfile.Substring([System.IO.Path]::GetPathRoot($userProfile).Length)
            APPDATA = (Get-Item (Join-Path $userProfile 'AppData/Roaming')).FullName
            LOCALAPPDATA = (Get-Item (Join-Path $userProfile 'AppData/Local')).FullName
            TEMP = (Get-Item (Join-Path $userProfile 'AppData/Local/Temp')).FullName
        }
    }
    $place.Variables.TMP = $place.Variables.TEMP
    if ($Program.Label -eq 'Hoardling') {
        $place.Variables.HOARDLING_DATA = Join-Path $place.Variables.APPDATA 'Hoardling'
        # A file of settings, here with nothing in it, stands for a first start that is over.
        [void](New-Item -ItemType File -Force (Join-Path $place.Variables.HOARDLING_DATA 'settings.toml'))
    }
    $place
}

# Does Windows itself name the folders of this profile to a program that asks for them? Then it does
# not matter how the program looks for its data. A small program asks, before the real one is started.
function Test-Folders($Place) {
    $shell = Join-Path $env:SystemRoot 'System32/WindowsPowerShell/v1.0/powershell.exe'
    $question = '[Environment]::GetFolderPath(''ApplicationData'') -eq $env:APPDATA -and [Environment]::GetFolderPath(''LocalApplicationData'') -eq $env:LOCALAPPDATA'
    $asked = Start-Own $shell "-NoProfile -NonInteractive -Command `"$question`"" $Place.Variables -Read
    $said = $asked.StandardOutput.ReadToEnd().Trim()
    $asked.WaitForExit()
    $said -eq 'True'
}

function Start-Program($Program) {
    foreach ($label in $all | ForEach-Object { $_.Label }) {
        if (Get-Process -Name $label -ErrorAction SilentlyContinue) { throw "$label was started by somebody else" }
    }
    $began = [Bench]::Now()
    $process = Start-Own $script:place.Exe $Program.Arguments $script:place.Variables
    # A helper started in the microseconds before it goes into the job would be missed.
    try { $script:job = [Bench]::NewJob($process.Handle) } catch { $process.Kill(); throw }
    $began
}

# Ends the program and everything it started.
function Stop-Program {
    if ($script:job -eq [IntPtr]::Zero) { return }
    $processes = @(Get-TreeProcesses)
    [Bench]::EndJob($script:job)
    $script:job = [IntPtr]::Zero
    foreach ($process in $processes) { [void]$process.WaitForExit(10000) }
}

function Remove-Folder([string]$Folder) {
    for ($i = 0; (Test-Path $Folder) -and $i -lt 20; $i++) {
        Remove-Item $Folder -Recurse -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
    }
}

function Get-TreeProcesses {
    [Bench]::JobProcesses($script:job) | ForEach-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue }
}

# Summed over the program and everything it started.
function Get-Usage {
    $processes = @(Get-TreeProcesses)
    if (-not $processes) { throw 'the program has ended' }
    $private = 0
    foreach ($process in $processes) {
        $private += (Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$($process.Id)").WorkingSetPrivate
    }
    [pscustomobject]@{
        Private = $private / 1MB
        Commit = ($processes | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB
        # Each process's own high-water marks since it started, added up.
        PeakWorkingSet = ($processes | Measure-Object PeakWorkingSet64 -Sum).Sum / 1MB
        PeakCommit = ($processes | Measure-Object PeakPagedMemorySize64 -Sum).Sum / 1MB
        Cpu = [Bench]::JobCpuMilliseconds($script:job)
        Processes = $processes.Count
        Threads = ($processes | ForEach-Object { $_.Threads.Count } | Measure-Object -Sum).Sum
        Handles = ($processes | Measure-Object HandleCount -Sum).Sum
    }
}

# Every file the program made.
function Get-OwnFiles($Program) {
    $shipped = @(Get-ChildItem $Program.Source -Recurse -File | ForEach-Object { $_.FullName.Substring($Program.Source.Length) })
    Get-ChildItem $script:place.App -Recurse -File | Where-Object { $shipped -notcontains $_.FullName.Substring($script:place.App.Length) }
    foreach ($folder in 'APPDATA', 'LOCALAPPDATA' | ForEach-Object { Join-Path $script:place.Variables[$_] $Program.Label }) {
        if (Test-Path $folder) { Get-ChildItem $folder -Recurse -File | Where-Object { $_.Length } }
    }
}

# ---- The history of a program

function Get-Hex([byte[]]$Bytes) { "x'" + [BitConverter]::ToString($Bytes).Replace('-', '') + "'" }

# Is the mark in the first part of this column, in one of the newest rows?
function Get-Test($Place, [string]$Mark) {
    $utf8 = Get-Hex ([System.Text.Encoding]::UTF8.GetBytes($Mark))
    $utf16 = Get-Hex ([System.Text.Encoding]::Unicode.GetBytes($Mark))
    "exists(select 1 from (select substr(cast(`"$($Place.Column)`" as blob), 1, 1500) as c from `"$($Place.Table)`" order by rowid desc limit 8) where instr(c, $utf8) or instr(c, $utf16))"
}

# Every column of the history that has the mark. An index for a search is no place for a clip.
function Find-Places([string]$Mark) {
    $db = $script:place.Db
    $indexes = @([Bench]::Query($db, "select name from sqlite_master where sql like 'create virtual%'"))
    foreach ($table in [Bench]::Query($db, "select name from sqlite_master where type = 'table' and sql not like 'create virtual%' and name not like 'sqlite%'")) {
        if ($indexes | Where-Object { $table.StartsWith("$($_)_") }) { continue }
        foreach ($column in [Bench]::Query($db, "select name from pragma_table_info('$table')")) {
            $one = [pscustomobject]@{ Table = $table; Column = $column }
            if (@([Bench]::Query($db, "select $(Get-Test $one $Mark)")) -contains '1') { $one }
        }
    }
}

# Gives one row for the history as it is: is a part of the copy there, and is all of it there.
function Get-Sql($Program, $Clip) {
    if ($Clip.Text) {
        $part = @($Program.Texts | ForEach-Object { Get-Test $_ (Get-Mark 'Clip' $Clip.Number) }) -join ' and '
        $rest = @(if ($Clip.Html) { $Program.Htmls | ForEach-Object { Get-Test $_ (Get-Mark 'Html' $Clip.Number) } })
        # A history that never keeps HTML never has all of such a copy.
        if ($Clip.Html -and -not $rest) { $rest = @('0') }
        return "select $part, $((@($part) + $rest) -join ' and ')"
    }
    Get-NewRowSql $Program
}

# The same question about a clip that has no mark: did every table get a row since now?
function Get-NewRowSql($Program) {
    $more = @(foreach ($table in $Program.Rows) {
        $count = @([Bench]::Query($script:place.Db, "select count(*) from `"$table`"")) + '0'
        "(select count(*) from `"$table`") > $($count[0])"
    }) -join ' and '
    "select $more, $more"
}

function Copy-Clip($Program, $Clip) {
    [System.Drawing.Image]$image = $null
    if ($Clip.Way -eq 'net-picture') {
        $stream = New-Object System.IO.MemoryStream (, [Bench]::Bmp($Clip.Dib))
        $image = New-Object System.Drawing.Bitmap $stream
    }
    [Bench]::Copied($Clip.Way, $Clip.Text, $Clip.Html, $Clip.Dib, $image, $Clip.Gap, $script:place.Db, (Get-Sql $Program $Clip), 10000)
}

# Before anything is measured: is this program really apart from the data of its owner, and where in
# its history do a text and an HTML go? Nothing is copied before the first question is answered.
function Test-Program($Program) {
    $script:place = New-Place $Program "$($Program.Label)-check"
    $follows = Test-Folders $script:place
    $owned = @("$roaming/$($Program.Label)", "$local/$($Program.Label)" | Where-Object { Test-Path $_ })
    if (-not $follows -and -not $Program.Alone -and $owned) { throw 'Windows does not give it a profile of its own, and the data of its owner is on this PC. It was not started.' }
    [void](Start-Program $Program)
    for ($i = 0; $i -lt 30 -and -not @(Get-OwnFiles $Program).Count; $i++) { Wait-Seconds 0.5 }
    $files = @(Get-OwnFiles $Program | ForEach-Object { $_.Name })
    Assert-Untouched $Program.Label
    if (-not $files) { throw 'it made no file in the folder that it was given. Nothing was copied.' }
    Wait-Seconds $settleSeconds
    $texts = @()
    for ($i = 1; $i -le 8 -and -not $texts; $i++) {
        [void][Bench]::Copied('html-now', (Get-Mark 'Clip' "check $i") + 'text', (Get-Mark 'Html' "check $i") + 'text', $null, $null, 0, $script:place.Db, 'select 0, 0', 2000)
        # It may come only with the first clip.
        $db = Get-OwnFiles $Program | Where-Object { $_.Name -eq $Program.Db } | Select-Object -First 1
        if (-not $db) { continue }
        $script:place.Db = $db.FullName
        $Program.DbPlace = $db.FullName.Substring($script:place.Root.Length)
        $texts = @(Find-Places (Get-Mark 'Clip' "check $i"))
        $htmls = @(Find-Places (Get-Mark 'Html' "check $i"))
    }
    if (-not $texts) { throw "a text that was copied was not found in its history. Its files: $(@(Get-OwnFiles $Program | ForEach-Object { $_.FullName.Substring($script:place.Root.Length) }) -join ', ')" }
    $Program.Texts, $Program.Htmls = $texts, $htmls
    [void](Get-Usage)
    Stop-Program
    Assert-Untouched $Program.Label
    $names = { param($places) @($places | ForEach-Object { "$($_.Table).$($_.Column)" }) }
    $exe = Get-Item $script:place.Exe
    $report.programs[$Program.Label] = [ordered]@{
        version = "$($exe.VersionInfo.ProductVersion)".Trim()
        exeBytes = $exe.Length
        exeSha256 = (Get-FileHash $exe.FullName).Hash.ToLower()
        programMB = (Get-ChildItem $Program.Source -Recurse -File | Measure-Object Length -Sum).Sum / 1MB
        windowsNamesItsFolders = $follows
        textIn = @(& $names $texts)
        htmlIn = @(& $names $htmls)
        historyIn = $Program.DbPlace
        firstFiles = $files
        runs = @()
    }
    Write-Host "$($Program.Label) keeps to its own folder (named by Windows: $follows). Text in $((& $names $texts) -join ', '); HTML in $(if ($htmls) { (& $names $htmls) -join ', ' } else { 'no place' })"
}

# ---- The window

# Waits until the window is shown, or until it is gone. False after $Milliseconds.
function Wait-Window([bool]$Shown, [int]$Milliseconds) {
    $until = [Bench]::Now() + $Milliseconds
    while (($null -ne [Bench]::Window($script:job)) -ne $Shown) {
        if ([Bench]::Now() -ge $until) { return $false }
        [Bench]::Pump(1)
    }
    $true
}

# Milliseconds from the hotkey until the window is shown.
function Open-Window($Program) {
    $began = [Bench]::Now()
    if (-not [Bench]::Press($Program.Hotkey)) { throw 'the keys were not sent' }
    if (-not (Wait-Window $true 3000)) { throw 'its window did not come within 3 s' }
    [Bench]::Now() - $began
}

# Some close with Esc, some with the hotkey.
function Close-Window($Program) {
    Wait-Seconds 0.5
    [void][Bench]::Press(@(0x1B))
    if (-not (Wait-Window $false 1000)) { [void][Bench]::Press($Program.Hotkey) }
    if (-not (Wait-Window $false 1000)) { throw 'its window did not close' }
}

function Save-Window([string]$Name) {
    $left, $top, $width, $height = [Bench]::Window($script:job)
    $picture = New-Object System.Drawing.Bitmap $width, $height
    $graphics = [System.Drawing.Graphics]::FromImage($picture)
    $graphics.CopyFromScreen($left, $top, 0, 0, $picture.Size)
    $picture.Save((Join-Path $Out "$Name.png"))
    $graphics.Dispose()
    $picture.Dispose()
}

# ---- The start

# Milliseconds from the start until a copy is recorded that is made then, found by halving. Each try is a
# start of its own with one copy, because Ditto leaves out copies that follow each other closely.
function Measure-Restart($Program) {
    $tooEarly, $enough = 0, $null
    while ($null -eq $enough -or $enough - $tooEarly -gt 10) {
        $wait = if ($null -eq $enough) { 2000 } else { ($tooEarly + $enough) / 2 }
        [Bench]::Clear()
        $newRow = Get-NewRowSql $Program
        $began = Start-Program $Program
        [Bench]::Pump($began + $wait - [Bench]::Now())
        $copy = [Bench]::Copied('plain', "after $wait ms", '', $null, $null, 0, $script:place.Db, $newRow, 1000)
        Stop-Program
        if ($copy.Whole -ge 0) { $enough, $taken = $wait, ($copy.Began - $began) } elseif ($wait -eq 2000) { throw 'it recorded nothing 2 s after a restart' } else { $tooEarly = $wait }
    }
    $taken
}

# ---- One run

function Invoke-Run($Program, [int]$Round) {
    $script:place = New-Place $Program "$($Program.Label)-$Round"
    [Bench]::Clear()
    [Bench]::Busy = 0
    [void](Start-Program $Program)
    Wait-Seconds $settleSeconds
    $start = Get-Usage

    $copies = @()
    $steps = @()
    $cpu = @{}
    $inARow = 0
    foreach ($kind in 'text', 'picture') {
        $before = (Get-Usage).Cpu
        $mine = @($clips | Where-Object { [bool]$_.Dib -eq ($kind -eq 'picture') })
        foreach ($clip in $mine) {
            $record = Copy-Clip $Program $clip
            $outcome = if ($record.Problem) { 'not copied' } elseif ($record.Whole -ge 0) { 'whole' } elseif ($record.Part -ge 0) { 'without html' } else { 'not recorded' }
            $copies += [ordered]@{
                way = $clip.Way; outcome = $outcome
                ms = if ($outcome -eq 'whole') { [math]::Round($record.Whole, 2) } else { $null }
                textMs = if ($record.Part -ge 0) { [math]::Round($record.Part, 2) } else { $null }
                unread = $record.Unread
            }
            $steps += $record.Step
            if ($record.Problem) { Write-Host "  $($clip.Way): $($record.Problem)" }
            $inARow = if ('not copied', 'not recorded' -contains $outcome) { $inARow + 1 } else { 0 }
            if ($inARow -eq 5) { throw 'five copies in a row were not recorded' }
            [Bench]::Pump($gap)
        }
        # Work that a program puts off, such as making a thumbnail, still counts.
        Wait-Seconds 2
        $cpu[$kind] = ((Get-Usage).Cpu - $before) / $mine.Count
    }
    $peak = Get-Usage

    Wait-Seconds $settleSeconds
    $quiet = (Get-Usage).Cpu
    Wait-Seconds $idleSeconds
    $after = Get-Usage
    $files = @(Get-OwnFiles $Program)

    # Last, because opening the window changes the figures above.
    if ($null -ne [Bench]::Window($script:job)) { throw 'a window of it was open already' }
    $times = @()
    for ($i = 0; $i -lt $openings; $i++) {
        $times += Open-Window $Program
        Wait-Seconds 0.5
        if ($i -eq 0) {
            $open = Get-Usage
            if ($Pictures) { Save-Window $Program.Label }
        }
        Close-Window $Program
        Wait-Seconds 0.5
    }
    Wait-Seconds $settleSeconds
    $closed = Get-Usage
    Wait-Seconds ($restSeconds - $settleSeconds)
    $rested = Get-Usage
    $reopened = Open-Window $Program
    Close-Window $Program

    Stop-Program
    $restart = Measure-Restart $Program

    [ordered]@{
        round = $Round
        privateStartMB = $start.Private
        commitStartMB = $start.Commit
        privateAfterMB = $after.Private
        commitAfterMB = $after.Commit
        privateOpenMB = $open.Private
        privateClosedMB = $closed.Private
        privateRestedMB = $rested.Private
        commitRestedMB = $rested.Commit
        peakWorkingSetMB = $peak.PeakWorkingSet
        peakCommitMB = $peak.PeakCommit
        windowFirstMs = $times[0]
        windowLaterMs = (Get-Spread $times[1..($times.Count - 1)]).median
        windowRestedMs = $reopened
        startMs = $restart
        idleCpuMs = $after.Cpu - $quiet
        textCpuMs = $cpu.text
        pictureCpuMs = $cpu.picture
        threads = $after.Threads
        handles = $after.Handles
        historyMB = ($files | Measure-Object Length -Sum).Sum / 1MB
        processes = $after.Processes
        lookEveryMs = (Get-Spread $steps).median
        clipboardInUse = [Bench]::Busy
        copies = $copies
    }
}

# ---- All of it

function Get-Machine {
    $os = Get-CimInstance Win32_OperatingSystem
    $cpu = @(Get-CimInstance Win32_Processor)
    $version = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
    $plan = "$(powercfg /getactivescheme)"
    [ordered]@{
        processor = $cpu[0].Name.Trim()
        cores = [int]($cpu | Measure-Object NumberOfCores -Sum).Sum
        logicalProcessors = [int]($cpu | Measure-Object NumberOfLogicalProcessors -Sum).Sum
        memoryGB = [math]::Round($os.TotalVisibleMemorySize / 1MB, 1)
        windows = $os.Caption.Replace('Microsoft ', '').Trim()
        release = "$($version.DisplayVersion)"
        build = "$($os.Version).$($version.UBR)"
        powerPlan = if ($plan -match '\(([^)]+)\)\s*$') { $Matches[1] } else { 'unknown' }
        power = "$([System.Windows.Forms.SystemInformation]::PowerStatus.PowerLineStatus)"
        windowsClipboardHistory = $windowsHistory
    }
}

function Save-Report {
    foreach ($program in $report.programs.Values) {
        $program.figures = [ordered]@{}
        $program.recording = [ordered]@{}
        if (-not $program.runs.Count) { continue }
        foreach ($key in $figures.Keys) { $program.figures[$key] = Get-Spread @($program.runs | ForEach-Object { $_[$key] }) }
        foreach ($way in $wayNames.Keys) { $program.recording[$way] = Get-Way $program.runs $way }
    }
    [System.IO.File]::WriteAllText((Join-Path $Out 'bench.json'), (ConvertTo-Json $report -Depth 8))
}

# The two tables of docs/performance.md.
function Write-Tables {
    $done = @($report.programs.Keys | Where-Object { $report.programs[$_].runs.Count })
    if (-not $done) { return }
    "| Figure | $($done -join ' | ') |"
    "|---|$('---|' * $done.Count)"
    foreach ($key in $figures.Keys) {
        $cells = $done | ForEach-Object { $s = $report.programs[$_].figures[$key]; '{0:0.##} ({1:0.##} to {2:0.##})' -f $s.median, $s.min, $s.max }
        "| $($figures[$key]) | $($cells -join ' | ') |"
    }
    "| Program on disk (MB) | $(($done | ForEach-Object { '{0:0.##}' -f $report.programs[$_].programMB }) -join ' | ') |"
    ''
    "| What is copied: time until recorded (ms) | $($done -join ' | ') |"
    "|---|$('---|' * $done.Count)"
    foreach ($way in $wayNames.Keys) {
        "| $($wayNames[$way]) | $(($done | ForEach-Object { Get-Cell $report.programs[$_].recording[$way] }) -join ' | ') |"
    }
}

# What goes wrong is told without the path to the folder, which can hold the name of a person.
function Get-Said($Problem) { "$Problem".Replace($Out, '<out>').Replace($env:USERPROFILE, '<profile>') }

$minutes = [math]::Ceiling($measured.Count * ($Rounds * 3.3 + 0.5))
$report = [ordered]@{
    date = (Get-Date).ToUniversalTime().ToString('yyyy-MM-dd')
    machine = Get-Machine
    rounds = $Rounds
    copies = [ordered]@{ texts = 70; pictures = 10; gapMs = $gap; sha256 = Get-SetHash $clips }
    minutes = 0
    programs = [ordered]@{}
    problems = @()
}
Write-Host (ConvertTo-Json $report.machine)
Write-Host "About $minutes minutes, until $((Get-Date).AddMinutes($minutes).ToString('HH:mm')). Leave keyboard, mouse and clipboard alone."

# A window of this script takes the keys that no program wants, so that they reach nothing of the owner.
$form = New-Object System.Windows.Forms.Form
$form.Text = 'Measuring. Please leave keyboard, mouse and clipboard alone.'
$form.Width, $form.Height, $form.StartPosition, $form.Left, $form.Top = 520, 90, 'Manual', 0, 0
$form.TopMost = $true
$box = New-Object System.Windows.Forms.TextBox
$form.Controls.Add($box)

$clock = [System.Diagnostics.Stopwatch]::StartNew()
try {
    $form.Show()
    $middle = $box.PointToScreen([System.Drawing.Point]::new(20, 8))
    # Before the first key is pressed, so that none can go to a window of the owner.
    if (-not [Bench]::ToFront($form.Handle, $box.Handle, $middle.X, $middle.Y)) { throw 'The window of this script does not come to the front. Is the PC locked?' }
    [void]$box.Focus()
    [void][Bench]::Press(@(0x41))
    [Bench]::Pump(500)
    if (-not $box.Text) { throw 'This desktop takes no keys from a program.' }
    $form.TopMost = $false

    foreach ($program in $measured) {
        try { Test-Program $program } catch {
            $program.Reason = "$($program.Label) is left out: $(Get-Said $_)"
            $report.problems += $program.Reason
            # So that the next one is not blamed for it.
            $traces = @(Get-Traces)
            Write-Host $program.Reason
        } finally {
            Stop-Program
            if ($script:place) { Remove-Folder $script:place.Root }
        }
    }
    $measured = @($measured | Where-Object { -not $_.Reason })
    for ($round = 1; $round -le $Rounds; $round++) {
        # Another program goes first in every round.
        for ($i = 0; $i -lt $measured.Count; $i++) {
            $program = $measured[($round - 1 + $i) % $measured.Count]
            Write-Host "$(Get-Date -Format HH:mm:ss) round $round of $Rounds, $($program.Label)"
            try { $report.programs[$program.Label].runs += Invoke-Run $program $round } catch {
                $report.problems += "$($program.Label), round ${round}: $(Get-Said $_)"
                Write-Host "  $($report.problems[-1])"
                Write-Host (Get-Said $_.ScriptStackTrace)
            } finally {
                Stop-Program
                Remove-Folder $script:place.Root
            }
            # Ends everything at once if it should ever fail.
            Assert-Untouched $program.Label
            # Written after every run, so that one cut short still leaves figures.
            $report.minutes = [math]::Round($clock.Elapsed.TotalMinutes, 1)
            Save-Report
        }
    }
} finally {
    Stop-Program
    [Bench]::Clear()
    $form.Close()
    Remove-Folder $work
}
Save-Report
Write-Tables
Write-Host "$($report.minutes) minutes. All of it is in bench.json, in the folder that was given."
if ($report.problems) { throw "not all was measured: $($report.problems -join '; ')" }
