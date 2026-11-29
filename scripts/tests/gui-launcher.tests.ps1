param([Parameter(Mandatory)][string]$Launcher)
$ErrorActionPreference = 'Stop'

$root = Join-Path ([IO.Path]::GetTempPath()) ('alphacode-launcher-test-' + [guid]::NewGuid().ToString('N'))
$workspace = Join-Path $root 'workspace with spaces'
$null = New-Item -ItemType Directory -Path $workspace -Force
$launcherUnderTest = Join-Path $root 'AlphaCode.Desktop.exe'
Copy-Item -LiteralPath (Resolve-Path -LiteralPath $Launcher).Path -Destination $launcherUnderTest

$fixture = Join-Path $root 'Fixture.cs'
[IO.File]::WriteAllText($fixture, @'
using System;
using System.IO;

internal static class Fixture
{
    private static void Main(string[] args)
    {
        var output = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "invocation.txt");
        File.WriteAllLines(output, new[] { string.Join(" ", args), Environment.CurrentDirectory });
    }
}
'@)
$compiler = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
& $compiler /nologo /target:exe "/out:$root/alphacode.exe" $fixture
if ($LASTEXITCODE -ne 0) { throw 'Could not build the desktop launch fixture' }

$process = Start-Process -FilePath $launcherUnderTest -WorkingDirectory $workspace -WindowStyle Hidden -PassThru
if (-not $process.WaitForExit(10000)) {
    Stop-Process -Id $process.Id -Force
    throw 'Desktop launcher did not finish after its adjacent executable exited'
}
if ($process.ExitCode -ne 0) { throw "Desktop launcher exited with $($process.ExitCode)" }
$invocation = [IO.File]::ReadAllLines((Join-Path $root 'invocation.txt'))
if ($invocation[0] -cne '--gui' -or $invocation[1] -ne $workspace) {
    throw 'Desktop launcher failed to pass --gui or the working directory to the adjacent executable'
}
$resources = [Reflection.Assembly]::ReflectionOnlyLoadFrom($launcherUnderTest).GetManifestResourceNames()
if ($resources -contains 'AlphaCode.UI') { throw 'Legacy UI is embedded in the desktop launcher' }
Write-Output 'Desktop launcher starts the adjacent React GUI and preserves the working directory.'
