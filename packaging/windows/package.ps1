# Makes the setup file and the two portable zips. Builds what is not built yet.
# Signs the programs, the uninstaller and the setup file if WINDOWS_CERTIFICATE
# (a base64 PFX file) and WINDOWS_CERTIFICATE_PASSWORD are set.
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $Notices
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\..\.."

$sign = {}
$certificate = $null
if ($env:WINDOWS_CERTIFICATE) {
    $pfx = "$PWD\target\packaging\signing.pfx"
    $null = New-Item -ItemType Directory -Force (Split-Path $pfx)
    [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:WINDOWS_CERTIFICATE))
    try {
        $password = ConvertTo-SecureString $env:WINDOWS_CERTIFICATE_PASSWORD -AsPlainText -Force
        $certificate = Import-PfxCertificate $pfx -CertStoreLocation Cert:\CurrentUser\My -Password $password
    } finally {
        Remove-Item $pfx
    }
    # The build below runs code of the dependencies, which must not find them.
    Remove-Item Env:WINDOWS_CERTIFICATE, Env:WINDOWS_CERTIFICATE_PASSWORD
    $signtool = Get-Item "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\signtool.exe" | Select-Object -Last 1
    $how = 'sign', '/sha1', $certificate.Thumbprint, '/fd', 'sha256', '/td', 'sha256', '/tr', 'http://timestamp.digicert.com'
    $sign = { param([string] $file) & $signtool @how $file }.GetNewClosure()
} else {
    'Not signed: there is no WINDOWS_CERTIFICATE secret.'
}

try {
    & "$PSScriptRoot\build-setup.ps1" -Version $Version -Notices $Notices -Sign $sign
} finally {
    if ($certificate) { Remove-Item "Cert:\CurrentUser\My\$($certificate.Thumbprint)" -DeleteKey }
}

# What build-setup.ps1 has put into the setup file, signed.
$built = "$PWD\target\packaging\setup"
$dist = "$PWD\target\dist"
& "$PSScriptRoot\check-imports.ps1" "$dist\Hoardling-$Version-setup.exe", "$built\uninstall.exe"

foreach ($arch in 'x64', 'arm64') {
    $stage = "$PWD\target\packaging\$arch\Hoardling"
    if (Test-Path $stage) { Remove-Item -Recurse $stage }
    $null = New-Item -ItemType Directory $stage
    foreach ($name in 'hoardling.exe', 'LICENSE.txt', 'THIRD-PARTY-NOTICES.txt') { Copy-Item "$built\$arch\$name" $stage }
    # The settings code looks for this file.
    Set-Content "$stage\portable" 'While this file is here, Hoardling keeps your clips in the data folder beside it. Put this folder inside your own user folder, not at the root of a drive, where other accounts of the computer can often read and change it.'
    Compress-Archive $stage "$dist\Hoardling-$Version-$arch-portable.zip" -Force
}
