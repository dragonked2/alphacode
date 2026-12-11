[CmdletBinding()]
param([Parameter(Mandatory)][string]$Installer, [switch]$RequireSigned)
$ErrorActionPreference = 'Stop'
$Installer = (Resolve-Path -LiteralPath $Installer).Path
$root = Join-Path ([IO.Path]::GetTempPath()) ('alphacode-setup-smoke-' + [guid]::NewGuid().ToString('N'))
$installDir = Join-Path $root 'installation with spaces'
New-Item -ItemType Directory -Path $root -Force | Out-Null
function Invoke-Bounded([string]$File, [string[]]$Arguments) {
    $p = Start-Process -FilePath $File -ArgumentList $Arguments -WindowStyle Hidden -PassThru
    if (-not $p.WaitForExit(60000)) {
        Stop-Process -Id $p.Id -Force
        throw "Timed out: $File"
    }
    if ($p.ExitCode -ne 0) { throw "$File failed: $($p.ExitCode)" }
}
if ($RequireSigned -and (Get-AuthenticodeSignature -LiteralPath $Installer).Status -ne 'Valid') {
    throw 'Installer signature is invalid'
}
Invoke-Bounded $Installer @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/NOICONS', "/DIR=`"$installDir`"", "/LOG=`"$root\install.log`"")
try {
    foreach ($relative in @('bin\alphacode.exe', 'bin\AlphaCode.Desktop.exe', 'unins000.exe')) {
        $file = Join-Path $installDir $relative
        if (-not (Test-Path -LiteralPath $file)) { throw "Missing installed file: $relative" }
        if ($RequireSigned -and (Get-AuthenticodeSignature -LiteralPath $file).Status -ne 'Valid') {
            throw "Invalid installed signature: $relative"
        }
    }
    & (Join-Path $installDir 'bin\alphacode.exe') --no-update --version
    if ($LASTEXITCODE -ne 0) { throw 'Installed CLI failed' }
} finally {
    $uninstaller = Join-Path $installDir 'unins000.exe'
    if (Test-Path -LiteralPath $uninstaller) {
        Invoke-Bounded $uninstaller @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$root\uninstall.log`"")
    }
}
# The uninstaller starts a temporary child; wait for that child to finish cleanup.
$deadline = [DateTime]::UtcNow.AddSeconds(15)
while ((Test-Path -LiteralPath (Join-Path $installDir 'bin\alphacode.exe')) -and [DateTime]::UtcNow -lt $deadline) {
    Start-Sleep -Milliseconds 200
}
if (Test-Path -LiteralPath (Join-Path $installDir 'bin\alphacode.exe')) { throw 'Uninstall left the application binary behind' }
Write-Host "Silent install, CLI launch, and uninstall passed. Logs: $root"
