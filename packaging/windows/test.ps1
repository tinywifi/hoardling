# Installs, updates and removes Hoardling for real, pressing the buttons of the
# setup's window. Needs the internet, and a machine and a desktop without Hoardling.
# Arch is the processor of that machine.
param(
    [Parameter(Mandatory)] [string] $Version,
    [ValidateSet('x64', 'arm64')] [string] $Arch = 'x64'
)
$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\..\.."

$setup = "$PWD\target\dist\Hoardling-$Version-setup.exe"
$work = "$PWD\target\packaging\test"
$app = "$env:LOCALAPPDATA\Programs\Hoardling"
$exe = "$app\hoardling.exe"
$data = "$env:APPDATA\Hoardling"
$editing = "$env:USERPROFILE\.hoardling"
$menu = "$([Environment]::GetFolderPath('Programs'))\Hoardling.lnk"
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$approved = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$entries = 'Software\Microsoft\Windows\CurrentVersion\Uninstall'
# The name that Inno Setup gave the entry of 0.1.x. winget looks for it.
$id = '{CBC0E224-E587-409B-9F73-76330F875D70}_is1'
# What the buttons and the box of the setup are called.
$words = @{ install = 'Install'; uninstall = 'Uninstall'; close = 'Close'; box = 'Delete my clips and settings too' }

foreach ($key in $run, $approved) {
    if (-not (Test-Path $key)) { $null = New-Item -Force $key }
}
if ((Test-Path $app) -or (Test-Path $data) -or (Test-Path $editing) -or $env:HOARDLING_DATA -or (Get-ItemProperty $run).Hoardling) {
    throw 'Hoardling is installed here, and this test would delete its clips.'
}
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
$null = New-Item -ItemType Directory $work

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes

# Everything that the setup's window shows.
function Shown {
    $all = [Windows.Automation.Condition]::TrueCondition
    foreach ($window in [Windows.Automation.AutomationElement]::RootElement.FindAll('Children', $all)) {
        try {
            if ($window.Current.Name -notin 'Hoardling Setup', 'Uninstall Hoardling') { continue }
            foreach ($part in $window.FindAll('Descendants', $all)) {
                # The title bar has a "Close" of its own, and an id, which nothing in the window has.
                if ($part.Current.AutomationId) { continue }
                [pscustomobject]@{ Kind = $part.Current.ControlType.ProgrammaticName; Name = $part.Current.Name; Part = $part }
            }
        } catch {
            # It closed while we looked. Whoever waits for something looks again.
        }
    }
}

function Find([string] $kind, [string] $name) {
    (Shown | Where-Object { $_.Kind -eq "ControlType.$kind" -and $_.Name -eq $name } | Select-Object -First 1).Part
}

function WaitFor([string] $kind, [string] $name) {
    foreach ($try in 1..150) {
        $found = Find $kind $name
        if ($found) { return $found }
        Start-Sleep -Milliseconds 200
    }
    GiveUp "$kind '$name'"
}

# Says what was wanted and what the window has in its place.
function GiveUp([string] $wanted) {
    "no $wanted in the window, which has:" | Out-Host
    foreach ($one in Shown) {
        $does = try { $one.Part.GetSupportedPatterns().ProgrammaticName -replace 'PatternIdentifiers.Pattern' } catch { 'gone' }
        "  $($one.Kind) '$($one.Name)' ($does)" | Out-Host
    }
    throw "no $wanted in the window"
}

# What a control can do, such as Invoke or Toggle.
function Able($part, $pattern) {
    $able = $null
    if (-not $part.TryGetCurrentPattern($pattern, [ref] $able)) { GiveUp "$($pattern.ProgrammaticName) of '$($part.Current.Name)'" }
    $able
}

function Said { (Shown).Name -join ' ' }

function Press($button) { (Able $button ([Windows.Automation.InvokePattern]::Pattern)).Invoke() }

# Stands in for a running Hoardling. It quits when told to, unless it is stubborn.
# It writes down what it was asked and refuses commands it does not know.
$asked = "$work\asked.txt"
$env:STAND_IN_LOG = $asked
Set-Content "$work\stand-in.cs" @'
using System;
using System.IO;
using System.Threading;
static class StandIn {
    static int Main(string[] args) {
        File.AppendAllText(Environment.GetEnvironmentVariable("STAND_IN_LOG"), args[0] + "\n");
        var quit = new EventWaitHandle(false, EventResetMode.ManualReset, "HoardlingStandIn");
        if (args[0] == "quit-for-update") quit.Set();
        else if (args[0] == "stubborn") Thread.Sleep(300000);
        else if (args[0] == "patient") quit.WaitOne(300000);
        else return 2;
        return 0;
    }
}
'@
& "$env:windir\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:winexe "/out:$work\stand-in.exe" "$work\stand-in.cs"

$failed = 0
function Check([string] $what, [bool] $passed) {
    if ($passed) { "ok: $what" } else { "FAILED: $what"; $script:failed++ }
}

function Run([string] $program, [string[]] $options) {
    $process = Start-Process $program $options -PassThru
    $null = $process.Handle
    if (-not $process.WaitForExit(180000)) { throw "$program did not finish" }
    $process.ExitCode
}

# A program that does nothing also ends with 0, so what it says counts.
# Leaves in $script:ended how it ended, with what it complained about.
function Answer([string] $program, [string[]] $options) {
    $process = Start-Process $program $options -PassThru -RedirectStandardOutput "$work\said.txt" -RedirectStandardError "$work\complaint.txt"
    $null = $process.Handle
    if (-not $process.WaitForExit(180000)) { throw "$program did not finish" }
    $script:ended = "ended with $($process.ExitCode) and said: $(Get-Content "$work\said.txt", "$work\complaint.txt")"
    "$(Get-Content "$work\said.txt")"
}

function WaitUntil([scriptblock] $done) {
    foreach ($try in 1..150) {
        if (& $done) { return $true }
        Start-Sleep -Milliseconds 200
    }
    $false
}

function Install([string[]] $more = @()) {
    Run $setup (@('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$work\setup.log`"") + $more)
}

function Entry { Get-Item "HKCU:\$entries\$id" }

# A copy of the uninstaller removes the uninstaller itself, and outlives it.
function WaitForCopy { Get-Process 'Hoardling-uninstall-*' | Wait-Process -Timeout 60 }

# As Settings, winget and Chocolatey do it. cmd takes the outer quotation marks away.
function Uninstall {
    Run "$env:windir\System32\cmd.exe" "/d /c `"$((Entry).GetValue('QuietUninstallString'))`""
    WaitForCopy
}

function StartStandIn([string] $mood = 'patient') {
    Copy-Item "$work\stand-in.exe" $exe -Force
    Start-Process $exe $mood -PassThru
    # Asked to quit before it listens, it would never hear of it.
    $listens = $null
    foreach ($try in 1..300) {
        if ([Threading.EventWaitHandle]::TryOpenExisting('HoardlingStandIn', [ref] $listens)) {
            $listens.Dispose()
            return
        }
        Start-Sleep -Milliseconds 100
    }
    throw 'the stand-in did not start'
}

# Leaves in $script:said what the window said before and after the work.
function UninstallByHand([bool] $tick) {
    $process = Start-Process "$app\uninstall.exe" -PassThru
    $go = WaitFor Button $words.uninstall
    $script:said = Said
    $box = Find CheckBox $words.box
    if ($box) {
        $mark = Able $box ([Windows.Automation.TogglePattern]::Pattern)
        Check 'the box starts empty' ($mark.Current.ToggleState -eq 'Off')
        if ($tick) {
            $mark.Toggle()
            Check 'the box can be ticked' (WaitUntil { $mark.Current.ToggleState -eq 'On' })
        }
    } else {
        $script:said += ' (no box)'
    }
    Press $go
    $close = WaitFor Button $words.close
    $script:said += Said
    Press $close
    Check 'the uninstaller ends' ($process.WaitForExit(30000))
    WaitForCopy
}

# For clips the uninstaller must not delete: it says where they are, without a box.
function UninstallWithoutBox([string] $folder) {
    UninstallByHand $true
    Check 'it says where the clips are' ($said.Contains($folder))
    Check 'it shows no box' ($said.Contains('(no box)'))
}

function MakeClips([string] $folder) {
    $null = New-Item -ItemType Directory "$folder\backups"
    Set-Content "$folder\hoardling.db" 'clips'
    Set-Content "$folder\backups\old.db" 'older clips'
}

function Hashes { (Get-ChildItem -Recurse -File $data | Get-FileHash | ForEach-Object { "$($_.Path) $($_.Hash)" }) -join "`n" }

# Starts the program itself, which had a stand-in in other parts of this test.
function StartHoardling {
    $process = Start-Process $exe '--hidden' -PassThru
    $null = $process.Handle
    Start-Sleep 10
    Check 'Hoardling starts and stays' (-not $process.HasExited) | Out-Host
    $process
}

function MenuTarget {
    $folder = (New-Object -ComObject Shell.Application).NameSpace((Split-Path $menu))
    $folder.ParseName((Split-Path -Leaf $menu)).GetLink.Path
}

function LoginEntry { (Get-ItemProperty $run).Hoardling }

# The processor a program was built for, as its header says.
function BuiltFor([string] $program) {
    $bytes = [IO.File]::ReadAllBytes($program)
    $machine = [BitConverter]::ToUInt16($bytes, [BitConverter]::ToInt32($bytes, 0x3C) + 4)
    @{ 0x8664 = 'x64'; 0xAA64 = 'arm64' }[[int] $machine]
}

function CheckRemoved {
    Check 'the program folder is gone' (-not (Test-Path $app))
    Check 'the Start menu entry is gone' (-not (Test-Path $menu))
    Check 'the uninstall entry is gone' (-not (Get-ChildItem "HKCU:\$entries" -ErrorAction Ignore | Where-Object { $_.GetValue('DisplayName') -like 'Hoardling*' }))
}

function CheckInstalled {
    # An uninstall leaves its copy in the temporary folder; the next setup removes it.
    Check 'no copy of an earlier uninstaller is left' (-not (Test-Path "$env:TEMP\Hoardling-uninstall-*"))
    Check 'exactly the four files are there' (((Get-ChildItem $app).Name | Sort-Object) -join ' ' -eq 'hoardling.exe LICENSE.txt THIRD-PARTY-NOTICES.txt uninstall.exe')
    Check "it is the $Arch program" ((BuiltFor $exe) -eq $Arch)
    Check 'the Start menu entry opens it' ((MenuTarget) -eq $exe)
    $entry = @(Get-ChildItem "HKCU:\$entries" | Where-Object { $_.GetValue('DisplayName') -like 'Hoardling*' })
    Check 'there is one uninstall entry, with the name from Inno Setup' ($entry.Count -eq 1 -and $entry[0].PSChildName -eq $id)
    $entry = Entry
    $kilobytes = (Get-ChildItem $app | Measure-Object Length -Sum).Sum / 1KB
    $wanted = [ordered]@{
        DisplayName = { $_ -eq 'Hoardling' }
        DisplayVersion = { $_ -eq $Version }
        Publisher = { $_ -eq 'Hoardling contributors' }
        InstallLocation = { "$_".TrimEnd('\') -eq $app }
        DisplayIcon = { "$_".Contains($exe) }
        EstimatedSize = { [math]::Abs($_ - $kilobytes) -lt 100 }
        UninstallString = { $_ -eq "`"$app\uninstall.exe`"" }
        QuietUninstallString = { $_ -eq "`"$app\uninstall.exe`" /S" }
        NoModify = { $_ -eq 1 }
        NoRepair = { $_ -eq 1 }
        InstallDate = { $_ -in $today, (Get-Date -Format yyyyMMdd) }
    }
    foreach ($name in $wanted.Keys) {
        $value = $entry.GetValue($name)
        Check "the entry has the right $name ($value)" ($value | ForEach-Object $wanted[$name])
    }
    Check 'the entry holds nothing from Inno Setup' (-not ($entry.GetValueNames() -like 'Inno Setup*'))
    Check 'nothing is registered for the whole machine' (-not (Get-ChildItem "HKLM:\$entries", "HKLM:\$($entries -replace 'Software', 'Software\WOW6432Node')" | Where-Object { $_.GetValue('DisplayName') -like 'Hoardling*' }))
}

$today = Get-Date -Format yyyyMMdd
'== a first install by hand'
Check 'the setup has its version details' ((Get-Item $setup).VersionInfo.ProductVersion -eq $Version)
$process = Start-Process $setup -PassThru
Press (WaitFor Button $words.install)
$close = WaitFor Button $words.close
CheckInstalled
Press $close
Check 'the setup ends' ($process.WaitForExit(30000))
Check 'Hoardling was started' (WaitUntil { (Get-Process hoardling -ErrorAction Ignore).Path -eq $exe })
Check 'the program has its version details' ((Get-Item $exe).VersionInfo.ProductVersion -eq $Version)
Check 'the program needs no separate C runtime' (-not [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exe)).ToLower().Contains('vcruntime140'))
Check 'the program says its version' ((Answer $exe '--version') -eq "hoardling $Version")
Check 'it keeps its clips in the usual folder' (WaitUntil { Test-Path "$data\hoardling.db" })
$packaged = (Get-FileHash $exe).Hash
Check 'the uninstaller closes Hoardling and succeeds' ((Uninstall) -eq 0)
CheckRemoved
Check 'the clips were kept' (Test-Path "$data\hoardling.db")
Remove-Item -Recurse -Force $data

'== over 0.1.1, which Inno Setup installed into a folder of its own, while it runs'
$usual = $app
$app = "$work\Another place\Hoardling"
$exe = "$app\hoardling.exe"
$old = "$work\Hoardling-0.1.1-setup.exe"
Invoke-WebRequest https://github.com/tinywifi/hoardling/releases/download/v0.1.1/Hoardling-0.1.1-setup.exe -OutFile $old
if ((Get-FileHash $old).Hash -ne 'A2C6B8937F78459D65DD8E20CD6438BE7F2EF130F85E074AAA18C37EA8CB2E3A') { throw 'this is not the setup file of 0.1.1' }
Check 'the old setup succeeds' ((Run $old '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=`"$app`"") -eq 0)
Check 'it is the old program' ((Answer $exe '--version') -eq 'hoardling 0.1.1')
# Lets the new version list its clips. The old one has no command for clips, so it gets one from the
# clipboard, and its files say when it has it.
$null = New-Item -ItemType Directory $data
Set-Content "$data\settings.toml" 'command_line = true'
$process = StartHoardling
Set-Clipboard 'kept-over-the-update'
Check 'it takes a clip' (WaitUntil { Get-ChildItem "$data\*" -Include hoardling.db, hoardling.db-wal | Select-String 'kept-over-the-update' -SimpleMatch -List -ErrorAction Ignore })
Check 'setup succeeds' ((Install) -eq 0)
Check 'the old program quit' ($process.WaitForExit(5000))
Check 'nothing went into the usual folder' (-not (Test-Path $usual))
# This also finds an uninstaller of Inno Setup that was left.
CheckInstalled
Check 'the program was replaced' ((Get-FileHash $exe).Hash -eq $packaged)
$process = StartHoardling
$list = Answer $exe 'list'
Check "the clip is still there (list $ended)" ($list.Contains('kept-over-the-update'))
Check 'the uninstaller closes Hoardling and succeeds' ((Uninstall) -eq 0)
Check 'it has quit' ($process.WaitForExit(5000))
CheckRemoved
Remove-Item -Recurse -Force $data
$app = $usual
$exe = "$app\hoardling.exe"

'== a silent install'
MakeClips $data
$before = Hashes
Check 'setup succeeds' ((Install) -eq 0)
CheckInstalled
Check 'it wrote down what it did' ((Get-Item "$work\setup.log").Length -gt 0)
Check 'it did not start Hoardling' (-not (Get-Process hoardling -ErrorAction Ignore))

'== updating a running copy'
$process = StartStandIn
Check 'setup succeeds' ((Install) -eq 0)
Check 'the running copy quit' $process.HasExited
Check 'the program was replaced' ((Get-FileHash $exe).Hash -eq $packaged)

'== updating a copy that will not quit'
$process = StartStandIn 'stubborn'
Check 'setup gives up' ((Install) -ne 0)
Check 'the running copy was left alone' (-not $process.HasExited)
Check 'uninstalling gives up' ((Uninstall) -ne 0)
Check 'the running copy was left alone' (-not $process.HasExited)
Check 'the program is still there' ((Test-Path $exe) -and (Test-Path $menu))
Check 'a switch of Inno Setup does not make it use force' ((Install '/FORCECLOSEAPPLICATIONS') -ne 0 -and -not $process.HasExited)
$process.Kill()
$process.WaitForExit()
Check 'setup succeeds after that' ((Install) -eq 0)
Check 'the program was replaced' ((Get-FileHash $exe).Hash -eq $packaged)
Check 'no update touched the clips' ((Hashes) -eq $before)

'== a silent uninstall'
Set-ItemProperty $run Hoardling "`"$exe`" --hidden"
Set-ItemProperty $approved Hoardling ([byte[]](3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0))
$process = StartStandIn
Check 'the uninstaller succeeds' ((Uninstall) -eq 0)
Check 'the running copy quit' $process.HasExited
Check 'it was asked to give Win+V back after it quit' (((Get-Content $asked | Select-Object -Last 2) -join ' ') -eq 'quit-for-update give-back-win-v')
CheckRemoved
Check 'the login entry is gone' (-not (LoginEntry) -and -not (Get-ItemProperty $approved).Hoardling)
Check 'the clips were kept' ((Hashes) -eq $before)

'== uninstalling by hand, box left empty'
$null = Install
Set-ItemProperty $run Hoardling '"D:\Portable\hoardling.exe" --hidden'
$null = New-Item -ItemType Directory "$editing\editing\one"
Set-Content "$editing\editing\one\clip.txt" 'changed in another program'
UninstallByHand $false
CheckRemoved
Check 'the clips were kept' ((Hashes) -eq $before)
Check 'a clip changed in another program was kept' (Test-Path "$editing\editing\one\clip.txt")
Check "a portable copy's login entry was kept" ([bool](LoginEntry))
Remove-ItemProperty $run Hoardling

'== uninstalling by hand, box ticked, one file in use'
$null = Install
$inUse = [IO.File]::Open("$data\hoardling.db", 'Open', 'Read', 'None')
UninstallByHand $true
Check 'it says that clips are left' ($said.Contains($data))
CheckRemoved
Check 'the file in use is still there' (Test-Path "$data\hoardling.db")
Check 'a clip changed in another program is gone' (-not (Test-Path $editing))
$inUse.Close()

'== uninstalling by hand, box ticked'
$null = Install
$elsewhere = "$work\elsewhere"
MakeClips $elsewhere
$null = New-Item -ItemType Junction "$data\link" -Target $elsewhere
UninstallByHand $true
Check 'it says that linked files are left' ($said.Contains('link'))
CheckRemoved
Check 'the clips are gone' (-not (Test-Path $data))
Check 'a folder linked from there was not emptied' ((Test-Path "$elsewhere\hoardling.db") -and (Test-Path "$elsewhere\backups\old.db"))

'== the clips folder is a link to another folder'
$null = Install
$null = New-Item -ItemType Junction $data -Target $elsewhere
$before = Hashes
UninstallWithoutBox $data
CheckRemoved
Check 'the link and the clips were kept' ($before -and (Hashes) -eq $before)
[IO.Directory]::Delete($data)

'== the clips are where HOARDLING_DATA says'
$null = Install
MakeClips $data
$before = Hashes
$env:HOARDLING_DATA = $elsewhere
UninstallWithoutBox $elsewhere
$env:HOARDLING_DATA = $null
CheckRemoved
Check 'the clips there were kept' (Test-Path "$elsewhere\hoardling.db")
Check 'the usual folder was kept' ((Hashes) -eq $before)

'== a portable marker in the program folder'
$null = Install
Set-Content "$app\portable" ''
MakeClips "$app\data"
Check 'setup refuses to install over it' ((Install) -ne 0)
UninstallWithoutBox "$app\data"
Check 'the program is gone' (-not (Test-Path $exe))
Check 'its clips were kept' (Test-Path "$app\data\hoardling.db")
Check 'the usual folder was kept' ((Hashes) -eq $before)
Remove-Item -Recurse $app

'== setup pointed at a portable copy'
$portable = "$work\portable copy"
$null = New-Item -ItemType Directory $portable
Set-Content "$portable\portable" ''
Check 'setup refuses' ((Install "/DIR=`"$portable`"") -ne 0)
Check 'it says why' ([bool](Select-String 'There is a portable copy of Hoardling in' "$work\setup.log"))
Check 'nothing was added' (((Get-ChildItem $portable).Name -join ' ') -eq 'portable')
CheckRemoved

'== a folder with spaces and other letters'
$app = "$work\Zoë Müller's 東京\Hoardling"
$exe = "$app\hoardling.exe"
Check 'setup succeeds' ((Install "/DIR=`"$app`"") -eq 0)
Check 'the Start menu entry opens it' ((MenuTarget) -eq $exe)
Set-ItemProperty $run Hoardling "`"$exe`" --hidden"
$process = StartStandIn
Check 'an update finds it again' ((Install) -eq 0)
Check 'the running copy quit' $process.HasExited
Check 'the program was replaced' ((Get-FileHash $exe).Hash -eq $packaged)
Check 'the short switches work' ((Run $setup '/S', "/D=$app") -eq 0)
CheckInstalled
Check 'the uninstaller succeeds' ((Uninstall) -eq 0)
CheckRemoved
Check 'the login entry is gone' (-not (LoginEntry))
Remove-Item -Recurse $data

'== the portable zip'
Expand-Archive "target\dist\Hoardling-$Version-$Arch-portable.zip" "$work\bärbar"
$files = (Get-ChildItem -Recurse -File "$work\bärbar\Hoardling").Name | Sort-Object
Check 'it has the program, both licence files and the marker' (($files -join ' ') -eq 'hoardling.exe LICENSE.txt portable THIRD-PARTY-NOTICES.txt')
Check "its program is the $Arch one" ((BuiltFor "$work\bärbar\Hoardling\hoardling.exe") -eq $Arch)
Check 'its program says its version' ((Answer "$work\bärbar\Hoardling\hoardling.exe" '--version') -eq "hoardling $Version")

'== the program itself, from the portable zip'
$exe = "$work\bärbar\Hoardling\hoardling.exe"
$process = StartHoardling
Check 'the portable copy keeps its clips beside itself' (Test-Path "$work\bärbar\Hoardling\data\hoardling.db")
Check 'it takes the command to quit' ((Run $exe 'quit') -eq 0)
Check 'it has quit' ($process.WaitForExit(10000))
if (-not $process.HasExited) { $process.Kill() }

if ($failed) { throw "$failed checks failed" }
