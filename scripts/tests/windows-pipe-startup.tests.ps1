# Requires PowerShell 7 and an already-built Windows alphacode executable.
param([Parameter(Mandatory)][string]$Executable)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'This regression test requires Windows' }
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
$testRoot = Join-Path ([IO.Path]::GetTempPath()) ('alphacode-pipe-startup-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $testRoot
$mainSocket = Join-Path $testRoot 'alphacode.sock'
$debugSocket = Join-Path $testRoot 'alphacode-debug.sock'
$normalized = [regex]::Replace($debugSocket.Replace('\', '/'), '[A-Z]', [Text.RegularExpressions.MatchEvaluator]{
    param($match)
    $match.Value.ToLowerInvariant()
})
$hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($normalized))).ToLowerInvariant().Substring(0, 16)
$pipeName = "alphacode-debug-$hash"
$readyFile = Join-Path $testRoot 'ready'
$serverScript = Join-Path $testRoot 'peer.ps1'

# Bind first and delay acceptance past the client's three-second busy budget.
# A real client may connect and buffer its request during this delay. A liveness
# probe that opens/drops the instance instead strands the real client behind it.
[IO.File]::WriteAllText($serverScript, @'
param([string]$PipeName, [string]$ReadyFile)
$ErrorActionPreference = 'Stop'
$options = [IO.Pipes.PipeOptions]::Asynchronous -bor [IO.Pipes.PipeOptions]::CurrentUserOnly
$pipe = [IO.Pipes.NamedPipeServerStream]::new($PipeName, [IO.Pipes.PipeDirection]::InOut, 1, [IO.Pipes.PipeTransmissionMode]::Byte, $options)
try {
    [IO.File]::WriteAllText($ReadyFile, 'ready')
    Start-Sleep -Seconds 6
    $pipe.WaitForConnectionAsync().WaitAsync([TimeSpan]::FromSeconds(10)).GetAwaiter().GetResult()
    $reader = [IO.StreamReader]::new($pipe)
    $line = $reader.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(10)).GetAwaiter().GetResult()
    if (-not $line) { throw 'Only an abandoned probe connected; no real client request arrived' }
    $request = $line | ConvertFrom-Json
    if ($request.type -ne 'debug_command' -or $request.command -ne 'help') { throw 'Unexpected request' }
    $writer = [IO.StreamWriter]::new($pipe, [Text.UTF8Encoding]::new($false))
    $writer.AutoFlush = $true
    $writer.WriteLine('{"type":"debug_response","id":1,"ok":true,"output":"PIPE_STARTUP_SMOKE_OK"}')
} finally { $pipe.Dispose() }
'@)

function Start-HiddenProcess([string]$FileName, [string[]]$Arguments) {
    $info = [Diagnostics.ProcessStartInfo]::new($FileName)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    foreach ($argument in $Arguments) { $info.ArgumentList.Add($argument) }
    [Diagnostics.Process]::Start($info)
}

$peer = $null
$client = $null
try {
    $peer = Start-HiddenProcess (Get-Command pwsh).Source @('-NoProfile', '-File', $serverScript, '-PipeName', $pipeName, '-ReadyFile', $readyFile)
    $peerOutput = $peer.StandardOutput.ReadToEndAsync()
    $peerError = $peer.StandardError.ReadToEndAsync()
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    while (-not (Test-Path -LiteralPath $readyFile)) {
        if ($peer.HasExited) { throw "Pipe peer failed: $($peerError.GetAwaiter().GetResult())" }
        if ([DateTime]::UtcNow -ge $deadline) { throw 'Pipe peer did not bind within 10 seconds' }
        Start-Sleep -Milliseconds 25
    }
    $client = Start-HiddenProcess $executablePath @('--no-update', 'debug', 'help', '--socket', $mainSocket)
    $clientOutput = $client.StandardOutput.ReadToEndAsync()
    $clientError = $client.StandardError.ReadToEndAsync()
    if (-not $client.WaitForExit(20000)) { throw 'Client did not complete the delayed-pipe handshake within 20 seconds' }
    $output = $clientOutput.GetAwaiter().GetResult()
    $errors = $clientError.GetAwaiter().GetResult()
    if ($client.ExitCode -ne 0 -or -not $output.Contains('PIPE_STARTUP_SMOKE_OK')) {
        throw "Client failed delayed-pipe startup (exit $($client.ExitCode)): $errors $output"
    }
    if (-not $peer.WaitForExit(5000) -or $peer.ExitCode -ne 0) { throw 'Pipe peer did not finish successfully' }
    Write-Output 'PASS: native client connects without consuming the listening pipe, even when acceptance is delayed six seconds.'
} finally {
    foreach ($process in @($client, $peer)) {
        if ($null -ne $process) {
            if (-not $process.HasExited) { $process.Kill($true); $process.WaitForExit() }
            $process.Dispose()
        }
    }
    # Remove only the two known fixture files in this invocation's unique folder.
    foreach ($file in @($readyFile, $serverScript)) {
        if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
    }
    Remove-Item -LiteralPath $testRoot
}
