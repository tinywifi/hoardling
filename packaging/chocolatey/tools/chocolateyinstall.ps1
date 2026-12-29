$ErrorActionPreference = 'Stop'

# One setup file holds the x64 and the ARM64 program and installs the one that fits.
$packageArgs = @{
  packageName = $env:ChocolateyPackageName
  fileType = 'exe'
  url64bit = 'https://github.com/tinywifi/hoardling/releases/download/v0.1.1/Hoardling-0.1.1-setup.exe'
  checksum64 = 'a2c6b8937f78459d65dd8e20cd6438be7f2ef130f85e074aaa18c37ea8cb2e3a'
  checksumType64 = 'sha256'
  silentArgs = '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART'
  validExitCodes = @(0)
}

Install-ChocolateyPackage @packageArgs
