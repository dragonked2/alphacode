[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [Parameter(Mandatory)][string]$PayloadDir,
    [Parameter(Mandatory)][string]$WorkDir,
    [Parameter(Mandatory)][string]$Compiler,
    [ValidateSet('Prepare', 'Finish', 'UnsignedTest')][string]$Phase = 'Prepare',
    [string]$SignedUninstaller
)
$ErrorActionPreference = 'Stop'
$PayloadDir = (Resolve-Path -LiteralPath $PayloadDir).Path
$WorkDir = [IO.Path]::GetFullPath($WorkDir)
New-Item -ItemType Directory -Path $WorkDir -Force | Out-Null
$arguments = @("/DAppVersion=$Version", "/DPayloadDir=$PayloadDir", "/DOutputDir=$WorkDir\output")
$signDir = Join-Path $WorkDir 'uninstaller'
if ($Phase -ne 'UnsignedTest') {
    foreach ($name in @('alphacode.exe', 'AlphaCode.Desktop.exe')) {
        if ((Get-AuthenticodeSignature -LiteralPath (Join-Path $PayloadDir $name)).Status -ne 'Valid') {
            throw "$name must have a valid production signature"
        }
    }
    $arguments += "/DSignedUninstallerDir=$signDir"
} else {
    $arguments += '/DAppIdSuffix=-SmokeTest'
}
if ($Phase -eq 'Finish') {
    if (-not $SignedUninstaller -or (Get-AuthenticodeSignature -LiteralPath $SignedUninstaller).Status -ne 'Valid') {
        throw 'A trusted signed uninstaller is required'
    }
    $original = Get-Content -LiteralPath (Join-Path $WorkDir 'uninstaller-name.txt') -Raw
    if ([IO.Path]::GetFileName($original) -ne $original) { throw 'Invalid uninstaller filename' }
    Copy-Item -LiteralPath $SignedUninstaller -Destination (Join-Path $signDir $original) -Force
}
& $Compiler @arguments (Join-Path $PSScriptRoot 'alphacode.iss')
$compileExit = $LASTEXITCODE
if ($Phase -eq 'Prepare') {
    $files = @(Get-ChildItem -LiteralPath $signDir -Filter '*.e32')
    if ($compileExit -ne 2 -or $files.Count -ne 1) {
        throw "Expected Inno Setup to emit one uninstaller awaiting signing; exit=$compileExit"
    }
    [IO.File]::WriteAllText((Join-Path $WorkDir 'uninstaller-name.txt'), $files[0].Name)
    $inputDir = Join-Path $WorkDir 'sign-input'
    New-Item -ItemType Directory -Path $inputDir -Force | Out-Null
    Copy-Item -LiteralPath $files[0].FullName -Destination (Join-Path $inputDir 'Alphacode-Setup-Uninstaller.exe')
    # Preparation deliberately stops before producing a distributable installer.
    $global:LASTEXITCODE = 0
} elseif ($compileExit -ne 0) {
    throw "Inno Setup compile failed: $compileExit"
}
