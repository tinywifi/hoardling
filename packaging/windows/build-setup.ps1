# Builds Hoardling for x64 and arm64 and the setup file that installs the one that fits the
# computer: target\dist\Hoardling-<version>-setup.exe.
#
# The setup is a 32-bit program, because Windows 10 on ARM runs no others of Intel's kind. The
# folders target\packaging\setup\x64 and arm64 hold what it installs, and Sign has run over them.
param(
    [Parameter(Mandatory)] [string] $Version,
    # What packaging/notices.py wrote.
    [Parameter(Mandatory)] [string] $Notices,
    # Keeps the files in the setup as they are and names it Hoardling-<version>-setup-stored.exe.
    # Only to find out what virus scanners say about both.
    [switch] $Stored,
    # Called with the path of each finished program, before that one goes into another.
    [scriptblock] $Sign = {}
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\..\.."

$target = 'i686-pc-windows-msvc'
$work = "$PWD\target\packaging\setup"
if (Test-Path $work) { Remove-Item -Recurse $work }
$null = New-Item -ItemType Directory $work
$dist = New-Item -ItemType Directory -Force "$PWD\target\dist"
$rc = Get-Item "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\rc.exe" | Select-Object -Last 1

# Builds the setup package with the payload that is in the environment.
function Build([string] $to, [string] $description, [string[]] $options = @()) {
    $name = Split-Path -Leaf $to
    $numbers = ($Version -replace '-.*').Replace('.', ',') + ',0'
    $icon = "$PWD\packaging\icon\hoardling.ico".Replace('\', '\\')
    $manifest = "$PWD\packaging\windows\setup.manifest".Replace('\', '\\')
    @"
1 ICON "$icon"
1 24 "$manifest"
1 VERSIONINFO
FILEVERSION $numbers
PRODUCTVERSION $numbers
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Hoardling contributors"
      VALUE "FileDescription", "$description"
      VALUE "FileVersion", "$Version"
      VALUE "LegalCopyright", "Hoardling contributors, MIT License"
      VALUE "OriginalFilename", "$name"
      VALUE "ProductName", "Hoardling"
      VALUE "ProductVersion", "$Version"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"@ | Set-Content "$work\$name.rc"
    & $rc /nologo /c65001 /fo "$work\$name.res" "$work\$name.rc"

    # The same as in build.ps1, which says why.
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    cargo rustc --release --locked -p hoardling-setup --bin hoardling-setup @options --target $target -- `
        -C "link-arg=$work\$name.res" `
        -C "link-arg=/DEPENDENTLOADFLAG:0x800"
    Copy-Item "target\$target\release\hoardling-setup.exe" $to
    & $Sign $to
}

$payloads = 'HOARDLING_SETUP_PAYLOAD_X64', 'HOARDLING_SETUP_PAYLOAD_ARM64'
foreach ($name in $payloads) { Remove-Item "Env:$name" -ErrorAction Ignore }
Build "$work\uninstall.exe" 'Uninstall Hoardling'

$targets = [ordered]@{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }
foreach ($arch in $targets.Keys) {
    # Does nothing if it was built already.
    & "$PSScriptRoot\build.ps1" -Version $Version -Arch $arch
    $stage = New-Item -ItemType Directory "$work\$arch"
    Copy-Item "target\$($targets[$arch])\release\hoardling.exe" $stage
    & $Sign "$stage\hoardling.exe"
    Copy-Item LICENSE "$stage\LICENSE.txt"
    Copy-Item $Notices "$stage\THIRD-PARTY-NOTICES.txt"
    Copy-Item "$work\uninstall.exe" $stage
}

try {
    $env:HOARDLING_SETUP_PAYLOAD_X64 = "$work\x64"
    $env:HOARDLING_SETUP_PAYLOAD_ARM64 = "$work\arm64"
    if ($Stored) {
        Build "$dist\Hoardling-$Version-setup-stored.exe" 'Hoardling Setup' '--no-default-features'
    } else {
        Build "$dist\Hoardling-$Version-setup.exe" 'Hoardling Setup'
    }
} finally {
    foreach ($name in $payloads) { Remove-Item "Env:$name" }
}
