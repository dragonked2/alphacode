[CmdletBinding()]
param(
    # Also delete user data. Without -Purge, data directories are KEPT.
    [switch]$Purge,
    # Keep user data (the default; accepted for clarity). Overrides -Purge
    # only when it appears after it is not possible in PowerShell binding,
    # so specifying both is an error rather than a guess.
    [switch]$KeepData,
    # Leave the PATH entries alone.
    [switch]$KeepPath,
    # List what would be removed; delete nothing.
    [switch]$DryRun,
    # Do not prompt. Required for non-interactive runs without -Purge.
    [switch]$Yes,
    # Print help and exit without deleting anything.
    [switch]$Help
)

# uninstall.ps1 - remove Alphacode from a Windows machine.
#
# Invocation patterns:
#   iwr -useb https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/uninstall.ps1 | iex
#   .\uninstall.ps1            # remove binary/PATH/shortcuts, KEEP user data
#   .\uninstall.ps1 -Purge     # also delete user data (permanent)
#   .\uninstall.ps1 -DryRun    # list what would be removed, delete nothing
#   .\uninstall.ps1 -Help      # print help, delete nothing
#
# Fail-safe rules:
#   * -Help / -DryRun never delete anything.
#   * User data is kept unless -Purge is given explicitly.
#   * Interactive runs confirm before deleting; non-interactive runs refuse
#     unless -Yes (or -Purge, itself an explicit deletion request) is given.
#   * ALPHACODE_HOME sandboxes everything to paths inside it: the real
#     %LOCALAPPDATA%/%APPDATA% data, PATH, shortcuts and registry are
#     never touched from a sandboxed invocation.
#
# IMPORTANT history (do not regress):
#   v1.0.22 shipped `$Home = $env:USERPROFILE` near the top. $HOME is a
#   read-only automatic variable in PowerShell; assigning to it throws
#   `VariableNotWritable (SessionStateUnauthorizedAccessException)` and
#   aborts the script. This script uses $UserProfile, never assigns to
#   $HOME / $Home, wraps removals so one locked file does not abort the
#   rest, and returns exit codes via `return`, never `exit`, so
#   `iwr ... | iex` does not terminate the user's PowerShell session.

$script:SkippedPaths = New-Object System.Collections.Generic.List[string]

function Test-UninstallWindows {
    [CmdletBinding()]
    param()
    return ([System.Environment]::OSVersion.Platform -eq [System.PlatformID]::Win32NT)
}

function Test-UninstallAdmin {
    [CmdletBinding()]
    param()
    try {
        $identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
        $principal = New-Object System.Security.Principal.WindowsPrincipal($identity)
        return $principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
    } catch { return $false }
}

function Show-UninstallHelp {
    Write-Host @'
uninstall.ps1 - remove Alphacode from a Windows machine.

By default this removes alphacode.exe, the AlphaCode.Desktop.exe GUI
payload beside it, the PATH entries the installer added, shortcuts and
the per-user application registration - and KEEPS your data
(%LOCALAPPDATA%\alphacode, %APPDATA%\alphacode, ~/.alphacode,
~/.config\alphacode) so a reinstall picks up where you left off.

Flags:
  -Purge     Also delete user data. Permanent; cannot be undone.
  -KeepData  Keep user data (the default).
  -KeepPath  Leave PATH entries alone.
  -DryRun    List what would be removed; delete nothing.
  -Yes       Do not prompt (required non-interactively without -Purge).
  -Help      Show this help and exit without deleting anything.

Environment:
  ALPHACODE_HOME=<dir>         Sandbox: only remove paths inside <dir>.
  ALPHACODE_INSTALL_DIR=<dir>  Binary directory of a custom install.
  ALPHACODE_BIN_DIR=<dir>      Binary directory of a custom install.
'@
}

# --- PATH removal ------------------------------------------------------------
# Mirrors install.ps1: raw value read with DoNotExpandEnvironmentNames and
# written back with its original kind, only the exact bin dir is removed,
# $env:PATH (this session) is never rewritten. User scope writes
# HKCU\Environment; Machine scope writes HKLM and is only attempted when
# elevated (where safe) - otherwise it is reported, not forced.
function Remove-AlphacodeFromPath {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$BinDir,
        [ValidateSet('User', 'Machine')][string]$PathScope = 'User',
        [switch]$DryRun,
        [switch]$Probe
    )

    if (-not (Test-UninstallWindows)) {
        Write-Host "[warn] PATH removal only applies on Windows." -ForegroundColor Yellow
        return $false
    }
    $target = $BinDir.Trim().Trim('"').TrimEnd('\', '/')
    if ([string]::IsNullOrWhiteSpace($target)) { return $false }
    $expandedTarget = [System.Environment]::ExpandEnvironmentVariables($target)

    $root = if ($PathScope -eq 'Machine') {
        [Microsoft.Win32.Registry]::LocalMachine
    } else {
        [Microsoft.Win32.Registry]::CurrentUser
    }
    $subKey = if ($PathScope -eq 'Machine') {
        'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
    } else { 'Environment' }
    $label = if ($PathScope -eq 'Machine') { 'machine' } else { 'user' }

    $key = $root.OpenSubKey($subKey, $false)
    if ($null -eq $key) { return $false }
    try {
        if (-not ($key.GetValueNames() -contains 'Path')) { return $false }
        $kind = $key.GetValueKind('Path')
        $raw = $key.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    } finally { $key.Close() }
    if ([string]::IsNullOrEmpty($raw)) { return $false }

    $entries = @($raw -split ';')
    $kept = @($entries | Where-Object {
        $entry = $_.Trim().Trim('"').TrimEnd('\', '/')
        $expanded = [System.Environment]::ExpandEnvironmentVariables($entry)
        $_ -eq '' -or (($entry -ine $target) -and ($expanded -ine $expandedTarget))
    })
    if ($kept.Count -eq $entries.Count) { return $false }   # not present

    if ($Probe) { return $true }
    if ($DryRun) {
        Write-Host "[dry-run] would remove from your $label PATH: $target"
        return $true
    }
    if ($PathScope -eq 'Machine' -and -not (Test-UninstallAdmin)) {
        Write-Host "[warn] $target is on the machine PATH; re-run elevated to remove it. Left unchanged." -ForegroundColor Yellow
        return $false
    }

    $newValue = ($kept -join ';').TrimEnd(';')
    $writable = $root.OpenSubKey($subKey, $true)
    if ($null -eq $writable) {
        Write-Host "[warn] Could not open the $label Environment key for writing; PATH left unchanged." -ForegroundColor Yellow
        return $false
    }
    try { $writable.SetValue('Path', $newValue, $kind) } finally { $writable.Close() }

    try {
        if (-not ('AlphacodeUninstaller.Native' -as [type])) {
            Add-Type -Namespace 'AlphacodeUninstaller' -Name 'Native' -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)]
public static extern IntPtr SendMessageTimeout(
    IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam,
    uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@
        }
        $result = [UIntPtr]::Zero
        [void][AlphacodeUninstaller.Native]::SendMessageTimeout(
            [IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, 'Environment', 0x0002, 5000, [ref]$result)
    } catch {
        Write-Host "[warn] Could not broadcast the environment change: $($_.Exception.Message)" -ForegroundColor Yellow
    }

    Write-Host "Removed from your $label PATH: $target" -ForegroundColor Cyan
    Write-Host "    Open a new terminal for this to take effect (this one is unchanged on purpose)."
    return $true
}

function Invoke-Uninstall {
    [CmdletBinding()]
    param(
        [switch]$Purge, [switch]$KeepData, [switch]$KeepPath,
        [switch]$DryRun, [switch]$Yes, [switch]$Help
    )

    $ErrorActionPreference = 'Continue'

    if ($Help) { Show-UninstallHelp; return 0 }
    if ($Purge -and $KeepData) {
        Write-Host "uninstall.ps1: -Purge and -KeepData conflict; nothing deleted." -ForegroundColor Red
        return 2
    }

    $UserProfile = $env:USERPROFILE
    $LocalAppData = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { $null }
    $AppData      = if ($env:APPDATA)      { $env:APPDATA }      else { $null }

    $sandboxed = [bool]$env:ALPHACODE_HOME

    # Binary directories. The installer default is
    # %LOCALAPPDATA%\Programs\alphacode\bin (install.ps1
    # Get-AlphacodeDefaultPrefix); older/manual layouts are included so
    # PATH removal targets the dirs the installer actually wrote.
    $binDirs = [ordered]@{}
    if ($sandboxed) {
        $binDirs[(Join-Path $env:ALPHACODE_HOME 'bin')] = $true
    } elseif ($env:ALPHACODE_INSTALL_DIR) {
        $binDirs[$env:ALPHACODE_INSTALL_DIR] = $true
    } elseif ($env:ALPHACODE_BIN_DIR) {
        $binDirs[$env:ALPHACODE_BIN_DIR] = $true
    } else {
        if ($LocalAppData) {
            $binDirs[(Join-Path $LocalAppData 'Programs\alphacode\bin')] = $true
            $binDirs[(Join-Path $LocalAppData 'alphacode\bin')] = $true
        }
        if ($env:ProgramFiles) {
            $binDirs[(Join-Path $env:ProgramFiles 'alphacode\bin')] = $true
        }
        if ($UserProfile) {
            $binDirs[(Join-Path $UserProfile '.local\bin')] = $true
        }
    }

    # User data directories: deleted ONLY with -Purge.
    $dataDirs = [ordered]@{}
    if ($sandboxed) {
        $dataDirs[$env:ALPHACODE_HOME] = $true
    } else {
        if ($LocalAppData) { $dataDirs[(Join-Path $LocalAppData 'alphacode')] = $true }
        if ($AppData)      { $dataDirs[(Join-Path $AppData 'alphacode')] = $true }
        if ($UserProfile) {
            $dataDirs[(Join-Path $UserProfile '.alphacode')] = $true
            $dataDirs[(Join-Path $UserProfile '.config\alphacode')] = $true
        }
    }
    foreach ($d in @($dataDirs.Keys)) {
        if ([string]::IsNullOrWhiteSpace($d) -or $d -eq '\' -or
            ($UserProfile -and $d.TrimEnd('\') -ieq $UserProfile.TrimEnd('\'))) {
            Write-Host "uninstall.ps1: refusing to treat '$d' as an alphacode data directory; nothing deleted." -ForegroundColor Red
            return 2
        }
    }

    # Install payload files (binary + GUI host + update leftovers).
    $payloadFiles = [ordered]@{}
    foreach ($dir in $binDirs.Keys) {
        foreach ($name in @('alphacode.exe', 'AlphaCode.Desktop.exe',
                            'alphacode.exe.old', 'AlphaCode.Desktop.exe.old')) {
            $payloadFiles[(Join-Path $dir $name)] = $true
        }
    }

    $shortcutFiles = [ordered]@{}
    if (-not $sandboxed -and $AppData) {
        $shortcutFiles[(Join-Path $AppData 'Microsoft\Windows\Start Menu\Programs\Startup\alphacode-hotkey.lnk')] = $true
        $shortcutFiles[(Join-Path $AppData 'Microsoft\Windows\Start Menu\Programs\AlphaCode\AlphaCode.lnk')] = $true
        $desktop = $null
        try {
            $desktop = [System.Environment]::ExpandEnvironmentVariables(
                (Get-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders' -Name 'Desktop' -ErrorAction Stop).Desktop)
        } catch { }
        if (-not $desktop -and $UserProfile) { $desktop = Join-Path $UserProfile 'Desktop' }
        if ($desktop) { $shortcutFiles[(Join-Path $desktop 'AlphaCode.lnk')] = $true }
    }

    # --- Plan (also the dry-run output; nothing is deleted while planning) ---
    $plan = New-Object System.Collections.Generic.List[string]
    foreach ($f in $payloadFiles.Keys) {
        if (Test-Path -LiteralPath $f) { $plan.Add("remove file: $f") }
    }
    foreach ($f in $shortcutFiles.Keys) {
        if (Test-Path -LiteralPath $f) { $plan.Add("remove shortcut: $f") }
    }
    if (-not $sandboxed -and -not $KeepPath) {
        foreach ($dir in $binDirs.Keys) {
            # Probe only: reports presence without writing.
            if (Remove-AlphacodeFromPath -BinDir $dir -PathScope User -Probe) {
                $plan.Add("remove from user PATH: $dir")
            }
            if (Remove-AlphacodeFromPath -BinDir $dir -PathScope Machine -Probe) {
                $plan.Add("remove from machine PATH (needs elevation): $dir")
            }
        }
    }
    if ($Purge) {
        foreach ($d in $dataDirs.Keys) {
            if (Test-Path -LiteralPath $d) { $plan.Add("PURGE user data directory: $d") }
        }
    }

    if ($plan.Count -eq 0) {
        Write-Host "No alphacode install found in the expected locations - nothing to do."
        if (-not $Purge) {
            foreach ($d in $dataDirs.Keys) {
                if (Test-Path -LiteralPath $d) {
                    Write-Host "Kept user data: $d (re-run with -Purge to delete it)"
                }
            }
        }
        return 0
    }

    Write-Host "Alphacode uninstall plan:"
    foreach ($line in $plan) { Write-Host "  $line" }
    if (-not $Purge) {
        foreach ($d in $dataDirs.Keys) {
            if (Test-Path -LiteralPath $d) {
                Write-Host "  keep user data: $d (use -Purge to delete it)"
            }
        }
    }

    if ($DryRun) {
        Write-Host "Dry run: nothing was deleted."
        return 0
    }

    # --- Confirmation ---
    $interactive = $true
    try { $interactive = -not [Console]::IsInputRedirected } catch { $interactive = $false }
    if (-not $Yes -and $interactive) {
        $prompt = if ($Purge) {
            'This permanently deletes the user data listed above. Proceed? [y/N]'
        } else { 'Proceed with the uninstall above? [y/N]' }
        $reply = Read-Host $prompt
        if ($reply -notmatch '^(y|yes)$') {
            Write-Host "Aborted; nothing deleted."
            return 0
        }
    } elseif (-not $Yes -and -not $Purge) {
        Write-Host "uninstall.ps1: non-interactive run; refusing to delete without -Yes (or -Purge). Nothing deleted." -ForegroundColor Red
        return 2
    }

    function Remove-IfExists([string]$Path) {
        if (-not $Path) { return $false }
        if (-not (Test-Path -LiteralPath $Path)) { return $false }
        try {
            $isDir = $false
            try {
                $item = Get-Item -LiteralPath $Path -ErrorAction SilentlyContinue
                if ($item) { $isDir = ($item -is [System.IO.DirectoryInfo]) }
            } catch { $isDir = $false }
            if ($isDir) {
                Remove-Item -LiteralPath $Path -Recurse -Force -ErrorAction SilentlyContinue
            } else {
                Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
            }
            if (Test-Path -LiteralPath $Path) {
                Write-Host "Skipped $Path (still present after removal attempt)" -ForegroundColor Yellow
                $script:SkippedPaths.Add($Path)
                return $false
            }
            Write-Host "Removed $Path"
            return $true
        } catch {
            Write-Host "Skipped $Path ($($_.Exception.Message))" -ForegroundColor Yellow
            $script:SkippedPaths.Add($Path)
            return $false
        }
    }

    # --- Execute ---
    foreach ($f in $payloadFiles.Keys) { [void](Remove-IfExists -Path $f) }
    foreach ($f in $shortcutFiles.Keys) { [void](Remove-IfExists -Path $f) }

    if (-not $sandboxed -and $AppData) {
        $guiFolder = Join-Path $AppData 'Microsoft\Windows\Start Menu\Programs\AlphaCode'
        if ((Test-Path -LiteralPath $guiFolder) -and
            -not (Get-ChildItem -LiteralPath $guiFolder -Force -ErrorAction SilentlyContinue)) {
            [void](Remove-IfExists -Path $guiFolder)
        }
        foreach ($appName in @('AlphaCode.Desktop.exe', 'alphacode.exe')) {
            $regKey = "HKCU:\Software\Classes\Applications\$appName"
            try {
                if (Test-Path -LiteralPath $regKey) {
                    Remove-Item -LiteralPath $regKey -Recurse -Force -ErrorAction Stop
                }
            } catch { Write-Host "Skipped registry cleanup for $appName" -ForegroundColor Yellow }
        }
    }

    # Remove now-empty install directories (bin, then its alphacode parent),
    # but never a directory that still holds other files, and never a data
    # directory in keep-data mode.
    foreach ($dir in $binDirs.Keys) {
        $candidate = $dir
        for ($i = 0; $i -lt 2; $i++) {
            if ((Test-Path -LiteralPath $candidate) -and
                -not (Get-ChildItem -LiteralPath $candidate -Force -ErrorAction SilentlyContinue) -and
                -not ($dataDirs.Contains($candidate) -and -not $Purge)) {
                [void](Remove-IfExists -Path $candidate)
            }
            $parent = Split-Path -Parent $candidate
            if (-not $parent -or (Split-Path -Leaf $parent) -ine 'alphacode') { break }
            $candidate = $parent
        }
    }

    if (-not $sandboxed -and -not $KeepPath) {
        foreach ($dir in $binDirs.Keys) {
            [void](Remove-AlphacodeFromPath -BinDir $dir -PathScope User)
            [void](Remove-AlphacodeFromPath -BinDir $dir -PathScope Machine)
        }
    }

    if ($Purge) {
        foreach ($d in $dataDirs.Keys) { [void](Remove-IfExists -Path $d) }
    } else {
        foreach ($d in $dataDirs.Keys) {
            if (Test-Path -LiteralPath $d) { Write-Host "Kept user data: $d" }
        }
    }

    Write-Host ""
    Write-Host "Alphacode has been uninstalled."

    if ($script:SkippedPaths.Count -gt 0) {
        Write-Host ""
        Write-Host "[warn] $($script:SkippedPaths.Count) path(s) could not be removed (likely in use):" -ForegroundColor Yellow
        foreach ($s in $script:SkippedPaths) { Write-Host "  - $s" -ForegroundColor Yellow }
        Write-Host "Close any running alphacode / TUI sessions and rerun the uninstaller." -ForegroundColor Yellow
        return 1
    }
    return 0
}

# Top-level: capture the return code without calling `exit` (which would
# terminate the user's PowerShell session under `iwr ... | iex`).
$rc = Invoke-Uninstall -Purge:$Purge -KeepData:$KeepData -KeepPath:$KeepPath `
        -DryRun:$DryRun -Yes:$Yes -Help:$Help
$global:LASTEXITCODE = $rc
return $rc
