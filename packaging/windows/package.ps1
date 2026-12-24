# Makes the installer and the portable zip from what build.ps1 built.
# Signs the program, the installer and the uninstaller if WINDOWS_CERTIFICATE
# (a base64 PFX file) and WINDOWS_CERTIFICATE_PASSWORD are set.
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $Notices,
    [ValidateSet('x64', 'arm64')] [string] $Arch = 'x64'
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\..\.."

$target = @{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }[$Arch]
$dist = New-Item -ItemType Directory -Force 'target\dist'
$stage = "$PWD\target\packaging\$Arch\Hoardling"
if (Test-Path $stage) { Remove-Item -Recurse $stage }
$null = New-Item -ItemType Directory $stage
Copy-Item "target\$target\release\hoardling.exe" $stage
Copy-Item LICENSE "$stage\LICENSE.txt"
Copy-Item $Notices "$stage\THIRD-PARTY-NOTICES.txt"

$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
$options = '/Qp', "/DVersion=$Version", "/DArch=$Arch", "/DStage=$stage", "/O$dist"
if ($env:WINDOWS_CERTIFICATE) {
    $pfx = "$stage.pfx"
    [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:WINDOWS_CERTIFICATE))
    try {
        $password = ConvertTo-SecureString $env:WINDOWS_CERTIFICATE_PASSWORD -AsPlainText -Force
        $certificate = Import-PfxCertificate $pfx -CertStoreLocation Cert:\CurrentUser\My -Password $password
    } finally {
        Remove-Item $pfx
    }
    $signtool = Get-Item "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\signtool.exe" | Select-Object -Last 1
    $how = 'sign', '/sha1', $certificate.Thumbprint, '/fd', 'sha256', '/td', 'sha256', '/tr', 'http://timestamp.digicert.com'
    $options += '/DSign', "/Ssign=`$q$signtool`$q $how `$f"
} else {
    'Not signed: there is no WINDOWS_CERTIFICATE secret.'
}

try {
    if ($env:WINDOWS_CERTIFICATE) { & $signtool @how "$stage\hoardling.exe" }
    & $iscc @options packaging\windows\hoardling.iss
} finally {
    if ($env:WINDOWS_CERTIFICATE) { Remove-Item "Cert:\CurrentUser\My\$($certificate.Thumbprint)" -DeleteKey }
}

# The settings code looks for this file. It must not reach the installer.
Set-Content "$stage\portable" 'While this file is here, Hoardling keeps your clips in the data folder beside it.'
Compress-Archive $stage "$dist\Hoardling-$Version-$Arch-portable.zip" -Force
