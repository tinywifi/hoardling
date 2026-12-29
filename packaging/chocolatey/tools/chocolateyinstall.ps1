$ErrorActionPreference = 'Stop'

# One setup file holds the x64 and the ARM64 program and installs the one that fits.
$packageArgs = @{
  packageName = $env:ChocolateyPackageName
  fileType = 'exe'
  url64bit = 'https://github.com/tinywifi/hoardling/releases/download/v0.2.0/Hoardling-0.2.0-setup.exe'
  checksum64 = 'dd514ed0f4f66848cfbf3b96e95fb6bbff2f5323b09d9168c7b5bff86a35c8ba'
  checksumType64 = 'sha256'
  silentArgs = '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART'
  validExitCodes = @(0)
}

Install-ChocolateyPackage @packageArgs
