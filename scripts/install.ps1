#!/usr/bin/env pwsh
# install.ps1 -- PowerShell installer for AlphaCode (Windows)
#
# QUICK INSTALL (default settings):
#   irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.ps1 | iex
#
# INSTALL WITH OPTIONS
#   `iex` cannot take parameters, so either load the script as a script block:
#
#     $i = [scriptblock]::Create((irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.ps1))
#     & $i -Version v1.0.0
#     & $i -Prefix "$env:LOCALAPPDATA\Programs\alphacode"
#     & $i -FromSource                 # skip the release, build locally
#     & $i -FromSource -SourceRef main # build a specific branch/tag
#     & $i -NoPath                     # do not touch PATH
#     & $i -PathDryRun                 # show the PATH change, write nothing
#     & $i -Scope Machine              # all users; needs an elevated PowerShell
#
#   ...or use environment variables, which work with the plain one-liner:
#
#     $env:ALPHACODE_VERSION = 'v1.0.0'; irm <url> | iex
#
#   Variables: ALPHACODE_VERSION, ALPHACODE_REPO, ALPHACODE_PREFIX,
#   Review-28 (supply-chain pinning): ALPHACODE_VERSION defaults to the
#   floating 'latest' tag because this script is fetched from the moving
#   main branch. Pin a version for a reproducible install, e.g.
#   $env:ALPHACODE_VERSION = 'v1.1.26' (Cargo.toml version at review-28).
#   A checksum cannot be pinned in-script (it differs per release/asset);
#   it is fetched from the same release (SHA256SUMS) and verified below.
#   A missing checksum is a hard failure by default, matching the in-app
#   updater. The only opt-out is $env:ALPHACODE_ALLOW_UNVERIFIED = '1'.
#   ALPHACODE_BIN_DIR, ALPHACODE_SCOPE (User|Machine), ALPHACODE_SOURCE_REF,
#   ALPHACODE_ARCH (x86_64|arm64, forces the architecture).
#
# WHAT IT DOES
#   1. Downloads the prebuilt release for your CPU (x64 or ARM64) and verifies
#      its SHA-256 checksum. If there is no release or asset, it falls back to
#      building from source (needs git, cargo, rustc >= 1.91, a C toolchain).
#   2. Installs alphacode.exe (replacing a running copy safely when updating).
#   3. Puts the install directory on PATH so you never have to edit
#      Environment Variables by hand:
#        * persistent  : HKCU\Environment\Path (or HKLM with -Scope Machine);
#        * this window : the current session PATH, so `alphacode` works at once;
#        * running apps: broadcasts WM_SETTINGCHANGE so Explorer and new
#                        terminals pick the change up without signing out;
#        * verification: reads the registry back and launches a fresh process
#                        with the real registry PATH to prove that a NEW
#                        terminal will find this exact alphacode.exe, and warns
#                        if a different alphacode would win.
#
# PATH SAFETY RULES
#   * User scope writes ONLY HKCU\Environment\Path. Machine scope is opt-in and
#     requires administrator rights.
#   * The existing value is appended to, never reordered or rewritten, and the
#     registry value kind (REG_EXPAND_SZ vs REG_SZ) is preserved so %VAR%
#     references keep working.
#   * Idempotent: re-running never adds a duplicate, including when the existing
#     entry uses %LOCALAPPDATA% instead of the expanded path.
#   * A value longer than the 32767-character limit is refused, not truncated.

[CmdletBinding()]
param(
  [string]$Version   = $env:ALPHACODE_VERSION,
  [string]$Repo      = $env:ALPHACODE_REPO,
  [string]$Prefix    = $env:ALPHACODE_PREFIX,
  [string]$BinDir    = $env:ALPHACODE_BIN_DIR,
  [ValidateSet('User', 'Machine')]
  [string]$Scope     = $(if ($env:ALPHACODE_SCOPE) { $env:ALPHACODE_SCOPE } else { 'User' }),
  [switch]$NoPath,
  # No-op compatibility alias: PATH is applied by default, so older
  # instructions and wrappers that still pass -AddPath keep working.
  [switch]$AddPath,
  [switch]$PathDryRun,
  [switch]$FromSource,
  [switch]$SourceOnly,
  [string]$SourceRef = $env:ALPHACODE_SOURCE_REF,
  # Desktop / Start-menu shortcuts for the Windows GUI. On by default: a user
  # who installs an app with a GUI expects to be able to find it the ordinary
  # way, and having to discover `alphacode gui` in a terminal is a worse
  # experience than a double-clickable icon.
  [switch]$NoShortcuts,
  # Create the Desktop shortcut. Skipped in quiet/scripted installs because it
  # writes into the user's visible desktop.
  [switch]$NoDesktopShortcut
)

# NOTE: $ErrorActionPreference and $ProgressPreference are set INSIDE
# Invoke-AlphacodeInstall, never here. This file is normally evaluated with
# `iex`, which runs in the caller's own scope; setting them at the top level
# would leave the user's terminal stuck in 'Stop' mode after the install.

# Windows PowerShell 5.1 negotiates TLS 1.0/1.1 by default, which GitHub
# rejects ("The underlying connection was closed"). Enable TLS 1.2 explicitly.
try {
  [Net.ServicePointManager]::SecurityProtocol =
    [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch { }

# Corporate proxies: send the signed-in user's credentials when one is required.
try {
  [System.Net.WebRequest]::DefaultWebProxy.Credentials =
    [System.Net.CredentialCache]::DefaultNetworkCredentials
} catch { }

$script:AlphacodeMinRustMinor = 91
$script:AlphacodeIsHosted     = [string]::IsNullOrEmpty($PSCommandPath)

# =============================================================================
# Output helpers
# =============================================================================

function Write-AlphacodeInfo([string]$Message) { Write-Host "==> $Message" -ForegroundColor Cyan }
function Write-AlphacodeOk  ([string]$Message) { Write-Host "[ok] $Message" -ForegroundColor Green }
function Write-AlphacodeWarn([string]$Message) { Write-Host "[warn] $Message" -ForegroundColor Yellow }

# Abort the install by THROWING, never by calling `exit`. Under `iex` the text
# runs in the caller's session, and `exit` there closes the user's terminal.
# A plain exception type is used on purpose: Windows PowerShell 5.1 cannot parse
# methods or constructors inside PowerShell classes, and a custom class that
# only carries a field loses its text in `$_.Exception.Message`.
function Stop-AlphacodeInstall([string]$Message) {
  throw [System.InvalidOperationException]::new($Message)
}

# =============================================================================
# Environment detection (pure helpers: no I/O, so they can be unit-tested)
# =============================================================================

# Deliberately NOT `$IsWindows`: it only exists in PowerShell 6+, and the
# documented one-liner runs Windows PowerShell 5.1 where it is $null.
function Test-AlphacodeWindows {
  [CmdletBinding()]
  param()
  return ([System.Environment]::OSVersion.Platform -eq [System.PlatformID]::Win32NT)
}

# True when the script text was evaluated into someone else's session
# (`iex`, script block) instead of being run as a file. `$PSCommandPath` is
# empty in that case. Decides whether a failure may `exit` (file) or must just
# report and return (hosted).
function Test-AlphacodeHost {
  [CmdletBinding()]
  param()
  return $script:AlphacodeIsHosted
}

function Test-AlphacodeAdmin {
  [CmdletBinding()]
  param()
  try {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($id)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
  } catch { return $false }
}

# Map Windows architecture tokens onto the Rust target suffix used by release
# asset names. Inputs are ordered from "describes the machine" to "describes
# the shell":
#   RuntimeArch -- .NET's OSArchitecture ('X64', 'Arm64', ...), when available;
#   OsArch      -- PROCESSOR_ARCHITECTURE_WINDOWS (set under x64 emulation on ARM64);
#   Wow64Arch   -- PROCESSOR_ARCHITEW6432 (set for 32-bit shells on 64-bit Windows);
#   NativeArch  -- PROCESSOR_ARCHITECTURE (correct in the plain 64-bit case).
function Get-AlphacodeWindowsArch {
  [CmdletBinding()]
  param(
    [AllowNull()][AllowEmptyString()][string]$NativeArch,
    [AllowNull()][AllowEmptyString()][string]$Wow64Arch,
    [AllowNull()][AllowEmptyString()][string]$OsArch,
    [AllowNull()][AllowEmptyString()][string]$RuntimeArch
  )

  foreach ($token in @($RuntimeArch, $OsArch, $Wow64Arch, $NativeArch)) {
    if ([string]::IsNullOrWhiteSpace($token)) { continue }
    switch ($token.Trim().ToUpperInvariant()) {
      'ARM64' { return 'arm64' }
      'AMD64' { return 'x86_64' }
      'X64'   { return 'x86_64' }
    }
  }
  return $null
}

function Get-AlphacodeDefaultPrefix {
  [CmdletBinding()]
  param([string]$InstallScope = 'User')

  if (Test-AlphacodeWindows) {
    # Per-user "Program Files" equivalent (what Git, VS Code and ripgrep use).
    # Keeps code apart from the %LOCALAPPDATA%\alphacode data directory so an
    # uninstall that wipes user data does not also wipe the binary.
    if ($InstallScope -eq 'Machine') {
      $pf = if ($env:ProgramFiles) { $env:ProgramFiles } else { 'C:\Program Files' }
      return (Join-Path $pf 'alphacode')
    }
    $lad = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA }
           else { [Environment]::GetFolderPath('LocalApplicationData') }
    return (Join-Path $lad 'Programs\alphacode')
  }
  return "$HOME/.local"
}

# Expand %VARS% and make a path absolute against the PowerShell location (not
# the .NET process directory), so `-Prefix .\tools` ends up as a full path.
function Resolve-AlphacodePath([string]$Path) {
  $expanded = [Environment]::ExpandEnvironmentVariables($Path.Trim().Trim('"'))
  return $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($expanded).TrimEnd('\', '/')
}

# =============================================================================
# PATH planning (pure) and registry access
# =============================================================================
#
# The planner takes the current PATH as a string and touches nothing, so it can
# be tested over a matrix of shapes (empty, trailing separators, case
# differences, %VAR% references, sibling directories) without a registry.

# Normalise one PATH entry for comparison: trimmed, unquoted, %VAR% expanded,
# and without trailing separators. Windows treats `C:\a\bin`, `C:\a\bin\` and
# `%LOCALAPPDATA%\a\bin` as the same directory; without this, every re-run
# would append another duplicate.
function ConvertTo-AlphacodeComparablePathEntry([string]$Entry) {
  if ($null -eq $Entry) { return '' }
  $e = $Entry.Trim().Trim('"')
  $e = [Environment]::ExpandEnvironmentVariables($e)
  return $e.Trim().TrimEnd('\', '/')
}

# Decide what the PATH should become. Appends rather than prepends: appending
# provably cannot change which executable wins for any pre-existing entry.
function Get-AlphacodePathPlan {
  [CmdletBinding()]
  param(
    [AllowNull()][AllowEmptyString()][string]$UserPath,
    [Parameter(Mandatory)][string]$BinDir
  )

  $target = ConvertTo-AlphacodeComparablePathEntry $BinDir
  if ([string]::IsNullOrWhiteSpace($target)) { throw 'BinDir must not be empty.' }

  # Drop empty segments (a doubled ';;' from a hand-edited PATH) but keep each
  # entry's original text so nothing is rewritten on the way out.
  $entries = @()
  if ($null -ne $UserPath) { $entries = @($UserPath -split ';' | Where-Object { $_ -ne '' }) }

  foreach ($entry in $entries) {
    if ((ConvertTo-AlphacodeComparablePathEntry $entry) -ieq $target) {
      # Already there: return the value untouched so a re-run cannot normalise
      # or reorder the stored PATH.
      return [pscustomobject]@{ AlreadyPresent = $true; Original = $UserPath; Value = $UserPath }
    }
  }

  $value = if ($entries.Count -eq 0) { $BinDir.TrimEnd('\', '/') }
           else { ($entries -join ';') + ';' + $BinDir.TrimEnd('\', '/') }
  return [pscustomobject]@{ AlreadyPresent = $false; Original = $UserPath; Value = $value }
}

function Open-AlphacodeEnvironmentKey {
  param([string]$PathScope, [bool]$Writable)
  if ($PathScope -eq 'Machine') {
    return [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
      'SYSTEM\CurrentControlSet\Control\Session Manager\Environment', $Writable)
  }
  return [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $Writable)
}

# Read the registry PATH *raw* (unexpanded) together with its value kind.
# [Environment]::GetEnvironmentVariable would expand REG_EXPAND_SZ, so writing
# its result back would freeze today's %USERPROFILE% into the registry and hide
# the kind needed to write the value back correctly.
function Get-AlphacodeRawPath {
  [CmdletBinding()]
  param([ValidateSet('User', 'Machine')][string]$PathScope = 'User')

  $none = [pscustomobject]@{ Exists = $false; Value = $null; Kind = [Microsoft.Win32.RegistryValueKind]::ExpandString }
  if (-not (Test-AlphacodeWindows)) { return $none }
  $key = Open-AlphacodeEnvironmentKey -PathScope $PathScope -Writable $false
  if ($null -eq $key) { return $none }
  try {
    $exists = $key.GetValueNames() -contains 'Path'
    if (-not $exists) { return $none }
    $kind = $key.GetValueKind('Path')
    $raw  = $key.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    return [pscustomobject]@{ Exists = $true; Value = $raw; Kind = $kind }
  } finally { $key.Close() }
}

# Kept for compatibility with existing tests and callers.
function Get-AlphacodeRawUserPath {
  [CmdletBinding()]
  param()
  return (Get-AlphacodeRawPath -PathScope 'User')
}

# Tell running GUI processes (Explorer, taskbar, anything that caches the
# environment) that `Environment` changed, so NEW terminals started from them
# see the value without a sign-out. Same broadcast `setx` sends. Best-effort.
function Publish-AlphacodeEnvironmentChange {
  [CmdletBinding()]
  param()
  try {
    if (-not ('AlphacodeInstaller.Native' -as [type])) {
      Add-Type -Namespace 'AlphacodeInstaller' -Name 'Native' -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)]
public static extern IntPtr SendMessageTimeout(
    IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam,
    uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@
    }
    $result = [UIntPtr]::Zero
    # HWND_BROADCAST, WM_SETTINGCHANGE, SMTO_ABORTIFHUNG (a hung Explorer must
    # not block the installer for the whole timeout).
    [void][AlphacodeInstaller.Native]::SendMessageTimeout(
      [IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, 'Environment', 0x0002, 5000, [ref]$result)
  } catch {
    Write-AlphacodeWarn "Could not broadcast the environment change: $($_.Exception.Message)"
    Write-AlphacodeWarn 'Close and reopen your terminal for the PATH change to take effect.'
  }
}

# Append BinDir to the persistent PATH of the chosen scope. Returns a result
# object so the caller can report accurately. Never throws for expected
# failures: the binary is already installed, so a PATH problem must degrade to
# clear manual instructions rather than abort the install.
function Add-AlphacodeToPath {
  [CmdletBinding()]
  param(
    [Parameter(Mandatory)][string]$BinDir,
    [ValidateSet('User', 'Machine')][string]$PathScope = 'User',
    [switch]$DryRun
  )

  if (-not (Test-AlphacodeWindows)) {
    Write-AlphacodeWarn 'PATH registration only applies on Windows; use your shell profile elsewhere.'
    return [pscustomobject]@{ Status = 'skipped'; Reason = 'not-windows' }
  }

  $label = if ($PathScope -eq 'Machine') { 'HKLM' } else { 'HKCU' }
  $current = Get-AlphacodeRawPath -PathScope $PathScope
  $plan = Get-AlphacodePathPlan -UserPath $current.Value -BinDir $BinDir

  if ($plan.AlreadyPresent) {
    Write-AlphacodeInfo "Already on your $($PathScope.ToLower()) PATH: $BinDir"
    return [pscustomobject]@{ Status = 'already-present'; Value = $plan.Value }
  }

  # REG_EXPAND_SZ is limited to 32767 characters. Truncating would silently
  # drop whichever entries fell off the end, so refuse instead.
  if ($plan.Value.Length -gt 32767) {
    Write-AlphacodeWarn ("Adding '$BinDir' would make the $($PathScope.ToLower()) PATH $($plan.Value.Length) " +
                         'characters, over the Windows limit of 32767. Not writing it; trim your PATH and re-run.')
    return [pscustomobject]@{ Status = 'failed'; Reason = 'too-long' }
  }

  if ($DryRun) {
    Write-Host "[dry-run] $label\Environment\Path would be set to:"
    Write-Host "[dry-run]   $($plan.Value)"
    Write-Host '[dry-run] (nothing was written; re-run without -PathDryRun to apply)'
    return [pscustomobject]@{ Status = 'dry-run'; Value = $plan.Value }
  }

  $key = $null
  try { $key = Open-AlphacodeEnvironmentKey -PathScope $PathScope -Writable $true } catch { $key = $null }
  if ($null -eq $key) {
    Write-AlphacodeWarn "Could not open $label\Environment for writing; PATH not modified."
    return [pscustomobject]@{ Status = 'failed'; Reason = 'key-unavailable' }
  }
  try {
    # Write back with the kind we read; a missing value defaults to
    # REG_EXPAND_SZ, which is what Windows itself uses for PATH.
    $kind = if (-not $current.Exists -or $current.Kind -eq [Microsoft.Win32.RegistryValueKind]::Unknown) {
      [Microsoft.Win32.RegistryValueKind]::ExpandString
    } else { $current.Kind }
    $key.SetValue('Path', $plan.Value, $kind)
  } catch {
    Write-AlphacodeWarn "Writing $label\Environment\Path failed: $($_.Exception.Message)"
    return [pscustomobject]@{ Status = 'failed'; Reason = 'write-failed' }
  } finally { $key.Close() }

  # Read it back: do not claim success on the strength of SetValue not throwing.
  $after = Get-AlphacodePathPlan -UserPath (Get-AlphacodeRawPath -PathScope $PathScope).Value -BinDir $BinDir
  if (-not $after.AlreadyPresent) {
    Write-AlphacodeWarn 'The PATH write did not persist (policy or security software may be blocking it).'
    return [pscustomobject]@{ Status = 'failed'; Reason = 'readback-mismatch' }
  }

  Publish-AlphacodeEnvironmentChange
  Write-AlphacodeOk "Added to your $($PathScope.ToLower()) PATH: $BinDir"
  return [pscustomobject]@{ Status = 'added'; Value = $plan.Value }
}

# Kept for compatibility with existing tests and callers.
function Add-AlphacodeToUserPath {
  [CmdletBinding()]
  param([Parameter(Mandatory)][string]$BinDir, [switch]$DryRun)
  return (Add-AlphacodeToPath -BinDir $BinDir -PathScope 'User' -DryRun:$DryRun)
}

# Make the binary usable in THIS window right now. The registry write cannot
# help the shell the user is standing in, and a one-line installer's whole point
# is that no second terminal is open yet. Prepends to $env:PATH for this process
# only; never persisted. (Prepending the *session* is safe, whereas prepending
# the *stored* PATH would reorder it for every future shell.)
function Add-AlphacodeToSessionPath {
  [CmdletBinding()]
  param([Parameter(Mandatory)][string]$BinDir)

  $target = ConvertTo-AlphacodeComparablePathEntry $BinDir
  # Choose the separator from the target's syntax as well as the host OS so a
  # simulated `C:\...` install is handled consistently on non-Windows test hosts.
  $usesWindowsSyntax = (Test-AlphacodeWindows) -or ($BinDir -match '^[A-Za-z]:[\\/]')
  $sep = if ($usesWindowsSyntax) { ';' } else { [System.IO.Path]::PathSeparator }
  $entries = @($env:PATH -split [regex]::Escape($sep) | Where-Object { $_ -ne '' })
  foreach ($e in $entries) {
    if ((ConvertTo-AlphacodeComparablePathEntry $e) -ieq $target) {
      return [pscustomobject]@{ Status = 'already-present' }
    }
  }
  $env:PATH = "$BinDir$sep" + $env:PATH
  return [pscustomobject]@{ Status = 'added' }
}

# =============================================================================
# Process helpers and "will a NEW terminal find it?" verification
# =============================================================================

function Invoke-AlphacodeNative {
  [CmdletBinding()]
  param(
    [Parameter(Mandatory)][string]$FilePath,
    [string]$Arguments = '',
    [hashtable]$Environment,
    [string]$WorkingDirectory,
    [int]$TimeoutMs = 20000
  )

  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $FilePath
  $psi.Arguments = $Arguments
  $psi.UseShellExecute = $false
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.CreateNoWindow = $true
  if ($WorkingDirectory) { $psi.WorkingDirectory = $WorkingDirectory }
  if ($Environment) {
    foreach ($k in $Environment.Keys) { $psi.EnvironmentVariables[$k] = [string]$Environment[$k] }
  }

  $proc = New-Object System.Diagnostics.Process
  $proc.StartInfo = $psi
  try {
    [void]$proc.Start()
    # Read both streams asynchronously so a full pipe cannot deadlock the wait.
    $outTask = $proc.StandardOutput.ReadToEndAsync()
    $errTask = $proc.StandardError.ReadToEndAsync()
    if (-not $proc.WaitForExit($TimeoutMs)) {
      try { $proc.Kill() } catch { }
      return [pscustomobject]@{ ExitCode = -1; Stdout = ''; Stderr = 'timed out'; TimedOut = $true }
    }
    $proc.WaitForExit()
    return [pscustomobject]@{ ExitCode = $proc.ExitCode; Stdout = $outTask.Result; Stderr = $errTask.Result; TimedOut = $false }
  } finally { $proc.Dispose() }
}

# The PATH a brand-new process would get: machine PATH, then user PATH, each
# expanded, straight from the registry (not from this session).
function Get-AlphacodeFreshPath {
  [CmdletBinding()]
  param()
  $parts = @()
  foreach ($s in @('Machine', 'User')) {
    $raw = Get-AlphacodeRawPath -PathScope $s
    if ($raw.Value) { $parts += [Environment]::ExpandEnvironmentVariables($raw.Value) }
  }
  return ($parts -join ';')
}

# Launch where.exe with the registry PATH to see which alphacode.exe a new
# terminal would run first. Status: ok | shadowed | not-found | unknown.
function Test-AlphacodeFreshShell {
  [CmdletBinding()]
  param([Parameter(Mandatory)][string]$ExpectedExe)

  try {
    $where = Join-Path $env:SystemRoot 'System32\where.exe'
    if (-not (Test-Path -LiteralPath $where)) { return [pscustomobject]@{ Status = 'unknown'; First = $null } }
    $r = Invoke-AlphacodeNative -FilePath $where -Arguments 'alphacode.exe' `
          -Environment @{ Path = (Get-AlphacodeFreshPath) } -WorkingDirectory $env:SystemRoot
    if ($r.ExitCode -ne 0) { return [pscustomobject]@{ Status = 'not-found'; First = $null } }
    $first = @($r.Stdout -split "`r?`n" | Where-Object { $_.Trim() -ne '' } | Select-Object -First 1)[0]
    if ($first -and ($first.Trim() -ieq $ExpectedExe)) { return [pscustomobject]@{ Status = 'ok'; First = $first.Trim() } }
    return [pscustomobject]@{ Status = 'shadowed'; First = $first }
  } catch {
    return [pscustomobject]@{ Status = 'unknown'; First = $null }
  }
}

# Run `<exe> --version` (handled by clap before any application logic) and pull
# the version out. Returns $null when it cannot be determined.
function Get-AlphacodeInstalledVersion {
  [CmdletBinding()]
  param([Parameter(Mandatory)][string]$Exe)

  # Windows SmartScreen / Defender may need a moment to allow a fresh .exe.
  Start-Sleep -Milliseconds 500
  try {
    $r = Invoke-AlphacodeNative -FilePath $Exe -Arguments '--version' -TimeoutMs 15000
    if ($r.ExitCode -ne 0) {
      $detail = if ($r.Stderr) { $r.Stderr.Trim() } else { "exit code $($r.ExitCode)" }
      Write-AlphacodeWarn "Binary installed but could not verify its version: $detail"
      return $null
    }
    $m = [regex]::Match($r.Stdout, 'alphacode\s+v?(\d[\w.\-+]*)', 'IgnoreCase')
    if ($m.Success) { return $m.Groups[1].Value }
    Write-AlphacodeWarn "Installed, but the version output was not recognised: $($r.Stdout.Trim())"
    return $null
  } catch {
    $msg = $_.Exception.Message
    if ([string]::IsNullOrWhiteSpace($msg)) { $msg = 'process failed to start (check file permissions and antivirus)' }
    Write-AlphacodeWarn "Binary installed but could not verify its version: $msg"
    return $null
  }
}

# =============================================================================
# Getting the binary: release download or source build
# =============================================================================

# A progress bar is only legible on a console. When output is redirected (CI,
# `| Tee-Object`, a captured log) the carriage-return bar would smear hundreds
# of half-written lines into the file, so it is skipped outright.
function Test-AlphacodeConsole {
  [CmdletBinding()]
  param()
  try { return -not [Console]::IsOutputRedirected } catch { return $false }
}

function Format-AlphacodeByteSize {
  [CmdletBinding()]
  param([long]$Bytes)
  if ($Bytes -ge 1GB) { return ('{0:N1} GB' -f ($Bytes / 1GB)) }
  if ($Bytes -ge 1MB) { return ('{0:N1} MB' -f ($Bytes / 1MB)) }
  if ($Bytes -ge 1KB) { return ('{0:N0} KB' -f ($Bytes / 1KB)) }
  return "$Bytes B"
}

# One updating row: [=====---------------]  31%  6.8 MB/21.8 MB  312 KB/s  eta 00:49
function Write-AlphacodeProgressLine {
  [CmdletBinding()]
  param([long]$Received, [long]$Total, [double]$Rate, [switch]$Done)

  if (-not (Test-AlphacodeConsole)) { return }

  $barWidth = 24
  if ($Total -gt 0) {
    $pct = [int][Math]::Min(100, [Math]::Max(0, ($Received * 100) / $Total))
    $bar = ('=' * [int](($pct * $barWidth) / 100)).PadRight($barWidth)
  } else {
    # No Content-Length: an indeterminate travelling marker, not a fake bar.
    $pct = -1
    $pos = [int](($Received / 8192) % $barWidth)
    $bar = (' ' * $pos) + '*' + (' ' * ($barWidth - $pos - 1))
  }

  $have  = Format-AlphacodeByteSize $Received
  $size  = if ($Total -gt 0) { Format-AlphacodeByteSize $Total } else { '?' }
  $speed = if ($Rate -gt 0)   { Format-AlphacodeByteSize ([long]$Rate) } else { '?' }
  $eta   = if ($Total -gt 0 -and $Rate -gt 0) {
             $s = [long][Math]::Max(0, ($Total - $Received) / $Rate)
             '{0:d2}:{1:d2}' -f ([int][Math]::Floor($s / 60)), ($s % 60)
           } else { '--:--' }
  $pctText = if ($pct -ge 0) { '{0,3}% ' -f $pct } else { '  ? ' }

  $line = '[' + $bar + '] ' + $pctText + $have + '/' + $size + '  ' + $speed + '/s  eta ' + $eta
  # Padded to a fixed width so a shorter frame erases the tail of the last one.
  Write-Host ("`r" + $line.PadRight(80)) -NoNewline
  if ($Done) { Write-Host '' }
}

# Stream a URL to disk 64 KB at a time, redrawing the bar as the bytes land.
#
# `Invoke-WebRequest -OutFile` cannot do this, and that is why the installer
# used to show nothing at all while downloading. On Windows PowerShell 5.1 it
# buffers the whole response in memory and writes the file only after the
# transfer completes, so a 20 MB release asset sits invisible until it is
# nearly done and then appears at once. Streaming costs far less memory, shows
# real progress, and (because the body is copied in bulk instead of being
# rendered chunk by chunk through the host) is also faster on 5.1.
#
# Returns the HTTP status code so the caller can tell a 404 (never worth
# retrying) from a transient failure.
function Invoke-AlphacodeStreamingDownload {
  [CmdletBinding()]
  param(
    [Parameter(Mandatory)][string]$Uri,
    [Parameter(Mandatory)][string]$OutFile,
    [switch]$Resume
  )

  # TLS 1.2 is required by github.com and is not in the default protocol set
  # on Windows PowerShell 5.1, where the request would otherwise fail outright.
  try {
    [System.Net.ServicePointManager]::SecurityProtocol = `
      [System.Net.ServicePointManager]::SecurityProtocol -bor [System.Net.SecurityProtocolType]::Tls12
  } catch { }

  $offset = 0L
  if ($Resume -and (Test-Path -LiteralPath $OutFile)) {
    $offset = (Get-Item -LiteralPath $OutFile).Length
  }

  $request = [System.Net.WebRequest]::Create($Uri)
  $request.Method            = 'GET'
  $request.AllowAutoRedirect = $true
  $request.UserAgent         = 'alphacode-installer'
  $request.Timeout           = 60000   # connect + response headers
  # A read that blocks this long means the link died rather than slowed down.
  # Without it a half-open socket stalls the installer forever.
  $request.ReadWriteTimeout  = 90000
  if ($offset -gt 0) { $request.AddRange($offset) }

  $response = $null
  $stream   = $null
  $file     = $null
  try {
    try {
      $response = $request.GetResponse()
    } catch [System.Net.WebException] {
      # GetResponse throws for 4xx/5xx; the status still tells the caller
      # whether retrying can help.
      if ($_.Exception.Response) { return [int]$_.Exception.Response.StatusCode }
      throw
    }

    $status = [int]$response.StatusCode
    # A server that ignores the Range header answers 200 with the whole file.
    # Appending that to the partial would corrupt it, so start over instead.
    $append = ($offset -gt 0 -and $status -eq 206)
    if (-not $append) { $offset = 0L }

    $total = $offset
    if ($response.ContentLength -ge 0) { $total += $response.ContentLength }

    $stream = $response.GetResponseStream()
    $mode   = if ($append) { [System.IO.FileMode]::Append } else { [System.IO.FileMode]::Create }
    $file   = [System.IO.File]::Open($OutFile, $mode, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
    $buffer = New-Object byte[] 65536

    $received = $offset
    $start    = Get-Date
    $render   = [datetime]::MinValue
    while ($true) {
      $read = $stream.Read($buffer, 0, $buffer.Length)
      if ($read -le 0) { break }
      $file.Write($buffer, 0, $read)
      $received += $read
      $now = Get-Date
      # Capped at ~10 fps: redrawing on every 64 KB chunk makes the host call
      # itself the bottleneck on a fast connection.
      if (($now - $render).TotalMilliseconds -ge 100) {
        $rate = ($received - $offset) / [Math]::Max(0.1, ($now - $start).TotalSeconds)
        Write-AlphacodeProgressLine -Received $received -Total $total -Rate $rate
        $render = $now
      }
    }
    $rate = ($received - $offset) / [Math]::Max(0.1, ((Get-Date) - $start).TotalSeconds)
    Write-AlphacodeProgressLine -Received $received -Total $total -Rate $rate -Done
    return $status
  } finally {
    if ($file)     { $file.Dispose() }
    if ($stream)   { $stream.Dispose() }
    if ($response) { $response.Close() }
  }
}

# Fetch a release asset, retrying and RESUMING rather than restarting.
#
# On a slow or flaky link this is the difference between a two-minute update
# and twenty: an asset that dies at 90% continues from there instead of
# beginning again. Resume is only ever attempted against the same URL inside
# one call, so bytes pulled for one candidate asset can never be appended to
# another.
function Invoke-AlphacodeDownload {
  [CmdletBinding()]
  param([string]$Uri, [string]$OutFile, [int]$Attempts = 3)

  # Leftovers from a previous candidate URL must never be resumed into this
  # one; only retries *within* this call continue a partial file.
  Remove-Item -LiteralPath $OutFile -Force -ErrorAction SilentlyContinue

  $lastError = $null
  $status    = 0
  for ($i = 1; $i -le $Attempts; $i++) {
    try {
      $status = Invoke-AlphacodeStreamingDownload -Uri $Uri -OutFile $OutFile -Resume:($i -gt 1)
      if ($status -eq 404) {
        throw [System.InvalidOperationException]::new('server returned HTTP 404 (no such asset in this release)')
      }
      if ($status -ge 400) {
        throw [System.InvalidOperationException]::new("server returned HTTP $status")
      }
      if (-not (Test-Path -LiteralPath $OutFile) -or (Get-Item -LiteralPath $OutFile).Length -le 0) {
        throw [System.InvalidOperationException]::new('the transfer produced no data')
      }
      return
    } catch {
      $lastError = $_
      # A 404 will not fix itself; do not spend the remaining attempts on it.
      # $status survives into the catch, unlike the exception raised above.
      if ($status -eq 404) { break }
      if ($i -lt $Attempts) { Start-Sleep -Seconds (2 * $i) }
    }
  }
  throw $lastError
}

function Expand-AlphacodeZip([string]$ZipPath, [string]$Destination) {
  try {
    Add-Type -AssemblyName System.IO.Compression.FileSystem -ErrorAction Stop
    [System.IO.Compression.ZipFile]::ExtractToDirectory($ZipPath, $Destination)
  } catch {
    # Fall back to the archive cmdlet when the .NET path is unavailable.
    Expand-Archive -Path $ZipPath -DestinationPath $Destination -Force -ErrorAction Stop
  }
}

# Download, verify and unpack a release asset. Returns an object with Ok = $true
# and the staged files, or Ok = $false and a Reason (so the caller can fall back
# to a source build). A checksum MISMATCH is never a soft failure: it throws.
function Get-AlphacodeReleaseStage {
  [CmdletBinding()]
  param(
    [string]$Repo,
    [string]$Version,
    [string]$Asset,
    [string]$WorkDir
  )

  # Work out where to download from. For 'latest' the API gives a concrete tag
  # for nicer messages; if the API is rate limited (60/hour unauthenticated)
  # GitHub's /releases/latest/download redirect needs no API call at all.
  $candidates = @()
  if ($Version -eq 'latest') {
    Write-AlphacodeInfo "Resolving latest release from $Repo ..."
    $tag = $null
    try {
      $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" `
              -UserAgent 'alphacode-installer' -TimeoutSec 20 -ErrorAction Stop
      if ($rel -and $rel.tag_name) { $tag = [string]$rel.tag_name }
    } catch { $tag = $null }
    if ($tag) {
      Write-AlphacodeInfo "Latest release: $tag"
      $candidates += [pscustomobject]@{ Tag = $tag; Base = "https://github.com/$Repo/releases/download/$tag" }
    } else {
      $candidates += [pscustomobject]@{ Tag = 'latest'; Base = "https://github.com/$Repo/releases/latest/download" }
    }
  } else {
    $candidates += [pscustomobject]@{ Tag = $Version; Base = "https://github.com/$Repo/releases/download/$Version" }
    # Accept `1.2.3` as well as `v1.2.3`.
    if ($Version -match '^\d') {
      $candidates += [pscustomobject]@{ Tag = "v$Version"; Base = "https://github.com/$Repo/releases/download/v$Version" }
    }
  }

  New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
  $zipPath = Join-Path $WorkDir $Asset
  $chosen = $null
  $lastErr = 'no candidate URL'
  foreach ($c in $candidates) {
    $url = "$($c.Base)/$Asset"
    Write-AlphacodeInfo "Downloading $url"
    try {
      Invoke-AlphacodeDownload -Uri $url -OutFile $zipPath
      $chosen = $c
      break
    } catch {
      $lastErr = $_.Exception.Message
    }
  }
  if (-not $chosen) {
    return [pscustomobject]@{ Ok = $false; Reason = "download failed: $lastErr" }
  }

  # --- Checksum ---------------------------------------------------------------
  # Only the *fetch* of SHA256SUMS is allowed to fail softly (offline, proxy, a
  # release with no manifest). The comparison sits outside the try/catch, so a
  # mismatch is unconditionally fatal. The manifest is saved to a file and read
  # as text: GitHub serves release assets as application/octet-stream, for which
  # Invoke-WebRequest's .Content is a byte[] that cannot be parsed as lines.
  $expectedHash = $null
  try {
    $sumsPath = Join-Path $WorkDir 'SHA256SUMS'
    Invoke-AlphacodeDownload -Uri "$($chosen.Base)/SHA256SUMS" -OutFile $sumsPath -Attempts 2
    foreach ($line in (Get-Content -LiteralPath $sumsPath -ErrorAction Stop)) {
      # sha256sum format: "<digest>  <name>", name optionally prefixed by "*".
      $parts = @($line -split '\s+' | Where-Object { $_ -ne '' })
      if ($parts.Count -lt 2) { continue }
      $name = ($parts[1] -replace '^\*', '') -replace '^\.[\\/]', ''
      if ($name -eq $Asset) { $expectedHash = $parts[0].ToLowerInvariant(); break }
    }
  } catch {
    if ($env:ALPHACODE_ALLOW_UNVERIFIED -ne '1') {
      Stop-AlphacodeInstall 'Could not fetch SHA256SUMS; refusing to install an unverifiable download (set ALPHACODE_ALLOW_UNVERIFIED=1 to override).'
    }
    Write-AlphacodeWarn 'ALPHACODE_ALLOW_UNVERIFIED=1: could not fetch SHA256SUMS; installing UNVERIFIED.'
  }

  if ($expectedHash) {
    $actualHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($expectedHash -ne $actualHash) {
      Stop-AlphacodeInstall ("Checksum mismatch for $Asset. The download does not match the published " +
        "release and has NOT been installed.`n  expected $expectedHash`n  actual   $actualHash`n" +
        'Re-run the installer. If it persists, the download was corrupted or tampered with; do not run this file.')
    }
    Write-AlphacodeOk 'Checksum verified.'
  } else {
    if ($env:ALPHACODE_ALLOW_UNVERIFIED -ne '1') {
      Stop-AlphacodeInstall "No published checksum found for $Asset; refusing to install an unverified download (set ALPHACODE_ALLOW_UNVERIFIED=1 to override)."
    }
    Write-AlphacodeWarn "ALPHACODE_ALLOW_UNVERIFIED=1: no published checksum for $Asset; installing UNVERIFIED."
  }

  # --- Extract ----------------------------------------------------------------
  Write-AlphacodeInfo 'Extracting ...'
  $extract = Join-Path $WorkDir 'extract'
  New-Item -ItemType Directory -Force -Path $extract | Out-Null
  try { Expand-AlphacodeZip -ZipPath $zipPath -Destination $extract }
  catch { Stop-AlphacodeInstall "Extract failed: $($_.Exception.Message)" }

  $exe = Get-ChildItem -Path $extract -Recurse -Filter 'alphacode.exe' -ErrorAction SilentlyContinue | Select-Object -First 1
  if (-not $exe) { Stop-AlphacodeInstall "The extracted archive did not contain 'alphacode.exe'." }

  # Release wrapper scripts may ship .bin payload files that must sit beside the exe.
  $payload = @(Get-ChildItem -Path $extract -Recurse -Filter '*.bin' -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })

  # The Windows GUI host ships as a sibling file, not embedded in alphacode.exe.
  # An embedded copy meant the main binary contained a second complete PE that it
  # wrote to disk and launched, which generic AV heuristics score as a dropper
  # (BitDefender `Gen:Variant.Barys`). Keep the two files together: the launcher
  # looks for `AlphaCode.Desktop.exe` in its own directory first.
  $desktopHost = Get-ChildItem -Path $extract -Recurse -Filter 'AlphaCode.Desktop.exe' -ErrorAction SilentlyContinue | Select-Object -First 1
  $hostPath = if ($desktopHost) { $desktopHost.FullName } else { $null }

  return [pscustomobject]@{ Ok = $true; ExePath = $exe.FullName; HostPath = $hostPath; Payload = $payload; Tag = $chosen.Tag; Source = 'release' }
}


# A pinned -Version must never silently become a build of current main:
# when a source build is needed, check out the requested release tag
# unless an explicit -SourceRef was given.
function Resolve-AlphacodeSourceRef {
  [CmdletBinding()]
  param([string]$Version, [string]$SourceRef)
  if ($SourceRef) { return $SourceRef }
  if (-not $Version -or $Version -eq 'latest') { return $null }
  if ($Version -match '^\d') { return "v$Version" }
  return $Version
}

# Requested-vs-installed comparison for pinned installs; $null when the
# install was not pinned, otherwise $true/$false.
function Test-AlphacodePinnedVersion {
  [CmdletBinding()]
  param([string]$Version, [string]$InstalledVersion)
  if (-not $Version -or $Version -eq 'latest') { return $null }
  if (-not $InstalledVersion) { return $false }
  $requested = $Version -replace '^v', ''
  $installed = ($InstalledVersion -split '\+')[0]
  return ($installed -eq $requested)
}

# Fallback: clone the repo, build with cargo, and stage the resulting binary.
# Needs git, cargo, rustc >= 1.91 and a C toolchain; a first build can take
# 5-30 minutes.
function Build-FromSource {
  [CmdletBinding()]
  param([string]$Repo, [string]$SourceRef, [string]$WorkDir)

  if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
    Stop-AlphacodeInstall 'git is required to build from source (install Git for Windows from https://git-scm.com).'
  }
  if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Stop-AlphacodeInstall 'cargo is required to build from source (install Rust from https://rustup.rs).'
  }
  if (-not (Get-Command rustc -ErrorAction SilentlyContinue)) {
    Stop-AlphacodeInstall 'rustc was not found on PATH (install Rust from https://rustup.rs).'
  }

  $rv = (& rustc --version 2>$null)
  if ($rv -match 'rustc\s+(\d+)\.(\d+)') {
    $major = [int]$Matches[1]; $minor = [int]$Matches[2]
    if ($major -lt 1 -or ($major -eq 1 -and $minor -lt $script:AlphacodeMinRustMinor)) {
      Stop-AlphacodeInstall "rustc $($Matches[0]) is too old; need >= 1.$($script:AlphacodeMinRustMinor) (run 'rustup update')."
    }
  }

  $srcDir = Join-Path $WorkDir 'src'
  Write-AlphacodeInfo "Cloning $Repo into a temporary build directory ..."
  $cloneUrl = "https://github.com/$Repo.git"
  if ($SourceRef) { & git clone --quiet --depth 1 --branch $SourceRef $cloneUrl $srcDir }
  else            { & git clone --quiet --depth 1 $cloneUrl $srcDir }
  if ($LASTEXITCODE -ne 0) {
    $refNote = if ($SourceRef) { " (ref: $SourceRef)" } else { '' }
    Stop-AlphacodeInstall "git clone failed$refNote"
  }

  Write-AlphacodeInfo 'Compiling alphacode (this can take 5-30 minutes on a first build) ...'
  # No --locked on purpose: the committed Cargo.lock does not list
  # platform-conditional deps for every target triple, and CI builds without it.
  & cargo build --release --manifest-path (Join-Path $srcDir 'Cargo.toml')
  if ($LASTEXITCODE -ne 0) {
    Stop-AlphacodeInstall 'cargo build failed (on Windows this usually needs the Visual Studio C++ Build Tools).'
  }

  $built = Join-Path $srcDir 'target\release\alphacode.exe'
  if (-not (Test-Path -LiteralPath $built)) {
    Stop-AlphacodeInstall 'The build succeeded but target\release\alphacode.exe was not produced.'
  }
  # `build.rs` stages the GUI host beside the binary in the same profile dir.
  $builtHost = Join-Path $srcDir 'target\release\AlphaCode.Desktop.exe'
  $builtHostPath = if (Test-Path -LiteralPath $builtHost) { $builtHost } else { $null }
  return [pscustomobject]@{ Ok = $true; ExePath = $built; HostPath = $builtHostPath; Payload = @(); Tag = 'source'; Source = 'source' }
}

# =============================================================================
# Installing the files
# =============================================================================

# Copy a file over an existing one, even when the existing one is a RUNNING
# executable. Windows refuses to overwrite a running .exe but allows renaming
# it, so an in-place update (`alphacode update`) moves the old file aside first.
function Copy-AlphacodeFileReplacing {
  [CmdletBinding()]
  param([string]$Source, [string]$Destination)

  if (Test-Path -LiteralPath $Destination) {
    try {
      Copy-Item -LiteralPath $Source -Destination $Destination -Force -ErrorAction Stop
      return
    } catch {
      $old = "$Destination.old"
      try {
        if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Force -ErrorAction Stop }
        Move-Item -LiteralPath $Destination -Destination $old -Force -ErrorAction Stop
      } catch {
        Stop-AlphacodeInstall ("Cannot replace $Destination because it is in use. Close every running " +
                               'alphacode window (and any editor terminal using it), then re-run the installer.')
      }
    }
  }
  Copy-Item -LiteralPath $Source -Destination $Destination -Force -ErrorAction Stop
}

# =============================================================================
# Windows GUI integration: shortcuts
#
# What is deliberately NOT attempted: pinning to the taskbar.
# Microsoft removed programmatic taskbar pinning in Windows 10 (the
# `Pin to Taskbar` verb was dropped from the shell's verb set) and actively
# blocks the remaining scripting routes, so no installer can do it. Pretending
# otherwise would mean shipping a verb that silently fails on current Windows.
# What *is* supported, and what makes the app behave like a first-class
# application, is:
#   * a Start-menu shortcut (searchable, appears in "All apps"),
#   * a Desktop shortcut (double-click to launch),
#   * an explicit AppUserModelID so Windows groups the windows, shows the right
#     icon, and lets the user pin it once with the normal "Pin to taskbar"
#     context-menu entry that stays available to the user.
# The Exe itself carries a VersionInfo resource, which is what Explorer and the
# taskbar read for the hover title.

# The AppUserModelID has to agree between the shortcut and the running process.
# Keep it in one place: the GUI host reads `ALPHACODE_APP_USER_MODEL_ID` if it
# is ever changed here.
$script:AlphacodeAppId = 'AlphaCode.Terminal'

# Folder that holds the per-user Start-menu programs tree.
function Get-AlphacodeStartMenuPrograms {
  Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
}

function Get-AlphacodeDesktopDirectory {
  # The user's real Desktop may be redirected into OneDrive. The shell knows;
  # %USERPROFILE%\Desktop is only the default.
  try {
    $value = (Get-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders' -Name 'Desktop' -ErrorAction Stop).Desktop
    if ($value) { return [System.Environment]::ExpandEnvironmentVariables($value) }
  } catch { }
  Join-Path $env:USERPROFILE 'Desktop'
}

# Write one .lnk pointing at the GUI host. Returns the path, or $null on a
# best-effort failure (a shortcut is never allowed to fail the install).
function New-AlphacodeShortcut {
  [CmdletBinding()]
  param(
    [Parameter(Mandatory)][string]$LinkPath,
    [Parameter(Mandatory)][string]$HostPath,
    [Parameter(Mandatory)][string]$CliExe,
    [string]$Description = 'AlphaCode - terminal coding agent'
  )

  try {
    $parent = Split-Path -Parent $LinkPath
    if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($LinkPath)
    $link.TargetPath = $HostPath
    # The host forwards `-Executable` to the CLI, which is how it finds the
    # session/server it should drive. Passing it here means a double-click
    # starts the same stack as `alphacode gui`.
    $link.Arguments = '-Executable "' + $CliExe + '"'
    $link.WorkingDirectory = Split-Path -Parent $CliExe
    $link.Description = $Description
    $link.IconLocation = "$CliExe,0"
    $link.Save()
    return $LinkPath
  } catch {
    Write-AlphacodeWarn "Could not create shortcut '$LinkPath': $($_.Exception.Message)"
    return $null
  }
}

# Record the AppUserModelID on the installed executables so Windows treats them
# as one application (single taskbar group, correct jump list, user-pinnable).
# A per-user registry value under AppUserModelId\... is the supported route and
# needs no elevation.
function Set-AlphacodeAppUserModelId {
  [CmdletBinding()]
  param([Parameter(Mandatory)][string]$ExePath)

  try {
    $key = "HKCU:\Software\Classes\Applications\$([System.IO.Path]::GetFileName($ExePath))\shell\open\command"
    # Keep the shell's Applications entry pointing at the real binary so
    # "Open with", jump lists and taskbar grouping resolve consistently.
    $existing = Get-ItemProperty -Path $key -Name '(default)' -ErrorAction SilentlyContinue
    if (-not $existing) {
      New-Item -Path $key -Force | Out-Null
      Set-ItemProperty -Path $key -Name '(default)' -Value ('"' + $ExePath + '" "%1"')
    }
    # The registered identity used for grouping.
    $appKey = "HKCU:\Software\Classes\Applications\$([System.IO.Path]::GetFileName($ExePath))"
    New-ItemProperty -Path $appKey -Name 'AppUserModelID' -Value $script:AlphacodeAppId -PropertyType String -Force | Out-Null
  } catch { }
}

# Create the Start-menu and Desktop shortcuts. Best effort by design: the
# binaries are already installed, and a shortcut failure must not turn a
# successful install into a failed one.
function Install-AlphacodeShortcuts {
  [CmdletBinding()]
  param(
    [Parameter(Mandatory)][string]$BinDir,
    [switch]$NoDesktop
  )

  if (-not (Test-AlphacodeWindows)) { return }

  $cliExe = Join-Path $BinDir 'alphacode.exe'
  $hostExe = Join-Path $BinDir 'AlphaCode.Desktop.exe'
  if (-not (Test-Path -LiteralPath $hostExe)) {
    # No host means no GUI to launch. Say so once instead of writing a shortcut
    # that opens an error dialog.
    Write-AlphacodeWarn "GUI host not found at $hostExe; skipping shortcuts."
    return
  }

  Set-AlphacodeAppUserModelId -ExePath $hostExe
  Set-AlphacodeAppUserModelId -ExePath $cliExe

  $startMenu = Join-Path (Get-AlphacodeStartMenuPrograms) 'AlphaCode'
  $made = @()
  $lnk = New-AlphacodeShortcut -LinkPath (Join-Path $startMenu 'AlphaCode.lnk') -HostPath $hostExe -CliExe $cliExe
  if ($lnk) { $made += $lnk }

  if (-not $NoDesktop) {
    $desktop = Get-AlphacodeDesktopDirectory
    $lnk = New-AlphacodeShortcut -LinkPath (Join-Path $desktop 'AlphaCode.lnk') -HostPath $hostExe -CliExe $cliExe
    if ($lnk) { $made += $lnk }
  }

  if ($made.Count -gt 0) {
    Write-AlphacodeOk 'Created shortcuts:'
    foreach ($path in $made) { Write-Host "    $path" -ForegroundColor DarkGray }
    Write-Host '  Windows does not allow installers to pin to the taskbar; right-click the' -ForegroundColor DarkGray
    Write-Host '  Start-menu entry and choose "Pin to taskbar" if you want it there.' -ForegroundColor DarkGray
  }
}

function Install-AlphacodeFiles {
  [CmdletBinding()]
  param([Parameter(Mandatory)]$Stage, [Parameter(Mandatory)][string]$BinDir)

  New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
  $installedExe = Join-Path $BinDir 'alphacode.exe'
  Copy-AlphacodeFileReplacing -Source $Stage.ExePath -Destination $installedExe

  # Ship the GUI host next to the binary. `alphacode gui` resolves it as a
  # sibling first, so no extracted copy is written at runtime.
  if ($Stage.HostPath) {
    Copy-AlphacodeFileReplacing -Source $Stage.HostPath -Destination (Join-Path $BinDir 'AlphaCode.Desktop.exe')
  }

  foreach ($p in $Stage.Payload) {
    Copy-AlphacodeFileReplacing -Source $p -Destination (Join-Path $BinDir (Split-Path -Leaf $p))
  }

  # Clear the "downloaded from the internet" mark if present, and tidy any
  # *.old files left behind by a previous in-place update (best effort).
  try { Unblock-File -LiteralPath $installedExe -ErrorAction SilentlyContinue } catch { }
  Get-ChildItem -LiteralPath $BinDir -Filter '*.old' -ErrorAction SilentlyContinue |
    ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue }

  Write-AlphacodeOk "Installed -> $installedExe$(if ($Stage.Source -eq 'source') { ' (built from source)' })"
  return $installedExe
}

# =============================================================================
# Installer entry point
# =============================================================================
#
# Everything runs inside a function invoked through a handler so a failure ends
# the INSTALLER without ending the user's shell. The preferences below are
# function-local, so they cannot leak into an `iex` caller's session.
function Invoke-AlphacodeInstall {
  $ErrorActionPreference = 'Stop'
  # Windows PowerShell 5.1 renders a progress bar for every download chunk,
  # which makes Invoke-WebRequest many times slower. The release asset is no
  # longer fetched with it -- Invoke-AlphacodeStreamingDownload streams it
  # straight to disk with a bar of its own -- so this only silences the small
  # checksum and API fetches, where the rendering cost is pure overhead.
  $ProgressPreference = 'SilentlyContinue'

  if (-not (Test-AlphacodeWindows)) {
    Stop-AlphacodeInstall 'This script is for Windows. On Linux/macOS use scripts/install.sh.'
  }
  if ($Scope -eq 'Machine' -and -not (Test-AlphacodeAdmin)) {
    Stop-AlphacodeInstall ('-Scope Machine writes to Program Files and the machine-wide PATH, which needs ' +
                           'administrator rights. Re-run from an elevated PowerShell, or omit -Scope for a per-user install.')
  }

  $repoName = if ($Repo)    { $Repo }    else { 'dragonked2/alphacode' }
  $wanted   = if ($Version) { $Version } else { 'latest' }

  # --- Architecture: the ALPHACODE_ARCH override is applied BEFORE the
  # "unsupported" check, otherwise the error's own advice could never work.
  $arch = $null
  if ($env:ALPHACODE_ARCH) {
    $forced = $env:ALPHACODE_ARCH.Trim().ToLowerInvariant()
    if ($forced -eq 'x86_64' -or $forced -eq 'arm64') {
      $arch = $forced
      Write-AlphacodeInfo "Architecture forced to $arch via ALPHACODE_ARCH."
    } else {
      Write-AlphacodeWarn "Ignoring ALPHACODE_ARCH='$($env:ALPHACODE_ARCH)' (expected x86_64 or arm64)."
    }
  }
  if (-not $arch) {
    $runtimeArch = $null
    try { $runtimeArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString() } catch { }
    $arch = Get-AlphacodeWindowsArch `
      -NativeArch  $env:PROCESSOR_ARCHITECTURE `
      -Wow64Arch   $env:PROCESSOR_ARCHITEW6432 `
      -OsArch      $env:PROCESSOR_ARCHITECTURE_WINDOWS `
      -RuntimeArch $runtimeArch
  }
  if (-not $arch) {
    Stop-AlphacodeInstall ("Unsupported architecture (PROCESSOR_ARCHITECTURE='$env:PROCESSOR_ARCHITECTURE' " +
      "PROCESSOR_ARCHITEW6432='$env:PROCESSOR_ARCHITEW6432' PROCESSOR_ARCHITECTURE_WINDOWS='$env:PROCESSOR_ARCHITECTURE_WINDOWS'). " +
      'Set $env:ALPHACODE_ARCH = ''x86_64'' (or ''arm64'') and re-run, or download the asset manually.')
  }
  $asset = "alphacode-windows-$arch.zip"

  # --- Locations ---------------------------------------------------------------
  $prefixDir = if ($Prefix) { Resolve-AlphacodePath $Prefix } else { Get-AlphacodeDefaultPrefix -InstallScope $Scope }
  $binDir    = if ($BinDir) { Resolve-AlphacodePath $BinDir } else { Join-Path $prefixDir 'bin' }

  # --- Get the binary ----------------------------------------------------------
  $work = Join-Path ([System.IO.Path]::GetTempPath()) ('alphacode-install-' + [System.Guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Force -Path $work | Out-Null

  try {
    $stage = $null
    if ($FromSource) {
      Write-AlphacodeInfo '-FromSource requested; skipping the release download.'
      $stage = Build-FromSource -Repo $repoName -SourceRef (Resolve-AlphacodeSourceRef -Version $wanted -SourceRef $SourceRef) -WorkDir $work
    } else {
      $stage = Get-AlphacodeReleaseStage -Repo $repoName -Version $wanted -Asset $asset -WorkDir (Join-Path $work 'release')
      if (-not $stage.Ok) {
        if ($SourceOnly) { Stop-AlphacodeInstall "$($stage.Reason) (and -SourceOnly is set)" }
        Write-AlphacodeWarn "No usable prebuilt release for windows/$arch ($($stage.Reason))."
        Write-AlphacodeWarn "Falling back to building from source$(if ($wanted -ne 'latest') { " at pinned ref for $wanted (not main)" })."
        $stage = Build-FromSource -Repo $repoName -SourceRef (Resolve-AlphacodeSourceRef -Version $wanted -SourceRef $SourceRef) -WorkDir $work
      }
    }

    # --- Install ---------------------------------------------------------------
    $installedExe = Install-AlphacodeFiles -Stage $stage -BinDir $binDir
    $installedVersion = Get-AlphacodeInstalledVersion -Exe $installedExe
    if ($installedVersion) { Write-AlphacodeOk "Installed version: $installedVersion" }
    $pinnedOk = Test-AlphacodePinnedVersion -Version $wanted -InstalledVersion $installedVersion
    if ($pinnedOk -eq $false) {
      $got = if ($installedVersion) { $installedVersion } else { '(could not be determined)' }
      Stop-AlphacodeInstall "Pinned install version mismatch: requested $wanted but installed $got. The wrong version was installed; not claiming success."
    }
    if ($pinnedOk -eq $true) {
      Write-AlphacodeOk "Requested version $wanted matches installed version $installedVersion."
    }
  }
  finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
  }

  # --- PATH ----------------------------------------------------------------------
  # Part of a working install by default, not an opt-in flag. See the header for
  # the safety rules. Every step below degrades to a message, never an abort:
  # the binary is already installed.
  $pathResult = $null
  if (-not $NoPath) {
    $pathResult = Add-AlphacodeToPath -BinDir $binDir -PathScope $Scope -DryRun:$PathDryRun
  }

  $sessionOk = $false
  if (-not $PathDryRun) {
    try { [void](Add-AlphacodeToSessionPath -BinDir $binDir); $sessionOk = $true }
    catch { Write-AlphacodeWarn "Could not update this window's PATH: $($_.Exception.Message)" }
  }

  # --- Windows GUI integration ---------------------------------------------------
  # Shortcuts are a convenience, never a gate: a failure here must not fail an
  # install whose binaries are already in place. `-NoShortcuts` opts out for
  # scripted or headless installs (CI, containers, image baking).
  if (-not $PathDryRun -and -not $NoShortcuts -and (Test-AlphacodeWindows)) {
    try {
      Install-AlphacodeShortcuts -BinDir $binDir -NoDesktop:$NoDesktopShortcut
    } catch {
      Write-AlphacodeWarn "Could not create shortcuts: $($_.Exception.Message)"
    }
  }

  # Prove a NEW terminal will resolve to this exact binary.
  $fresh = $null
  $pathReady = $pathResult -and ($pathResult.Status -eq 'added' -or $pathResult.Status -eq 'already-present')
  if ($pathReady) {
    $fresh = Test-AlphacodeFreshShell -ExpectedExe $installedExe
    switch ($fresh.Status) {
      'ok'        { Write-AlphacodeOk 'Verified: a new terminal will find this alphacode.exe.' }
      'shadowed'  {
        Write-AlphacodeWarn "A different alphacode takes priority in new terminals: $($fresh.First)"
        Write-AlphacodeWarn "Delete it or remove its folder from PATH so the one at $installedExe is used."
      }
      'not-found' { Write-AlphacodeWarn 'The PATH entry was written but a fresh process could not find alphacode.exe.' }
      default     { }
    }
  }

  # --- Summary -------------------------------------------------------------------
  Write-Host ''
  Write-Host '  ALPHACODE' -ForegroundColor Cyan
  if ($PathDryRun) {
    Write-Host '  Installation complete - PATH dry run' -ForegroundColor Yellow
  } else {
    Write-Host '  Installation complete' -ForegroundColor Green
  }
  Write-Host ''
  if ($pathResult -and $pathResult.Status -eq 'failed') {
    Write-Host 'Could not update your PATH automatically.' -ForegroundColor Yellow
    Write-Host '  Add this folder by hand: Settings > System > About > Advanced system settings'
    Write-Host '  > Environment Variables > user Path > New:'
    Write-Host "    $binDir"
    if ($sessionOk) { Write-Host '  alphacode already works in THIS window; only new terminals need it.' }
  } elseif ($NoPath) {
    Write-Host "PATH was left alone (-NoPath). Run it by full path: $installedExe" -ForegroundColor Yellow
  } elseif ($sessionOk) {
    Write-Host '  Ready to launch in this terminal.' -ForegroundColor Green
    if ($pathReady) {
      Write-Host '  If another terminal cannot find it, restart that terminal or editor.' -ForegroundColor DarkGray
    }
  }

  if (-not $PathDryRun) {
    Write-Host ''
    Write-Host '  Get started' -ForegroundColor White
    Write-Host ''
    Write-Host '    alphacode' -ForegroundColor Cyan -NoNewline
    Write-Host '          Launch the terminal app'
    Write-Host ''

    if ((Test-AlphacodeWindows) -and (Test-Path -LiteralPath (Join-Path $binDir 'AlphaCode.Desktop.exe'))) {
      Write-Host '  Desktop app' -ForegroundColor White
      Write-Host '    Open "AlphaCode" from the Start menu or the Desktop shortcut.' -ForegroundColor DarkGray
      Write-Host '    Taskbar: right-click that entry and choose "Pin to taskbar"' -ForegroundColor DarkGray
      Write-Host '    (Windows does not let installers pin automatically).' -ForegroundColor DarkGray
      Write-Host ''
    }

    Write-Host '  Useful commands' -ForegroundColor White
    Write-Host '    alphacode login' -ForegroundColor Cyan -NoNewline
    Write-Host '    Connect a model provider'
    Write-Host '    alphacode doctor' -ForegroundColor Cyan -NoNewline
    Write-Host '   Check your setup'
    Write-Host ''
  }
  if ($PathDryRun) { Write-AlphacodeInfo 'PATH dry run complete.' }
}

# Invoke the installer and report failure correctly for BOTH invocation styles:
#   * `pwsh -File scripts/install.ps1`      -> non-zero exit code for CI/callers.
#   * `irm ... | iex` / script block        -> red message and $LASTEXITCODE = 1;
#                                              the user's terminal SURVIVES.
# Set ALPHACODE_NO_AUTORUN=1 to dot-source the file (e.g. from tests) and use
# its functions without running an install.
if (-not $env:ALPHACODE_NO_AUTORUN) {
  try {
    Invoke-AlphacodeInstall
    $global:LASTEXITCODE = 0
  }
  catch {
    Write-Host "[fail] $($_.Exception.Message)" -ForegroundColor Red
    $global:LASTEXITCODE = 1
    if (-not (Test-AlphacodeHost)) { exit 1 }
    return
  }
}
