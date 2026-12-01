# Islo dev loop: like `vite dev`, but for a Rust app.
# Rebuilds when you save a file in src\ or ui\ (or Cargo.toml / build.rs) and
# restarts Islo. If a build fails, the running Islo stays up; fix and save again.
# Ctrl+C stops the loop and quits the dev Islo.
#
#   .\dev.ps1
#
# The dev Islo runs from target\dev\ (a copy, so the next build can replace
# target\debug\islo.exe), with its own islo.ini there. A dev build closes any
# running Islo by itself (see main.rs), including the one from dist\.
#
# When the loop stops (Ctrl+C, or its terminal is closed), the whole build
# cache (target\, several GB) is deleted, dev Islo and its islo.ini included.
# So the next .\dev.ps1 starts with a full build (a few minutes).
# dist\ is never touched.

param(
    # internal: the hidden helper that cleans up once the dev loop (this PID) is gone
    [int]$CleanupAfter = 0
)

$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$built = Join-Path $PSScriptRoot 'target\debug\islo.exe'
$runDir = Join-Path $PSScriptRoot 'target\dev'
$runExe = Join-Path $runDir 'islo.exe'
$target = Join-Path $PSScriptRoot 'target'
$watched = @('src', 'ui', 'Cargo.toml', 'build.rs')

# Quit the dev Islo, wait for everything running out of target\ to let go of
# its files, then delete the build cache.
function Clear-Dev {
    $ErrorActionPreference = 'Continue'
    if (Test-Path $runExe) {
        & $runExe --quit
    }
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Date) -lt $deadline) {
        $left = Get-Process islo -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($target, 'OrdinalIgnoreCase') }
        if (-not $left) { break }
        Start-Sleep -Milliseconds 300
    }
    # (a build cut off mid-way still holds the cache: cargo clean waits for it)
    for ($i = 0; $i -lt 5 -and (Test-Path $target); $i++) {
        cargo clean 2>$null
        if (Test-Path $target) {
            Remove-Item $target -Recurse -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path $target) { Start-Sleep -Seconds 2 }
    }
}

if ($CleanupAfter -ne 0) {
    # The helper: closing the terminal kills the dev loop without running its
    # `finally`, so this waits for it to end and cleans up then.
    Wait-Process -Id $CleanupAfter -ErrorAction SilentlyContinue
    Clear-Dev
    exit
}

# Newest change time among the watched files. An editor saving a file can
# lock it for a moment ("Access is denied"): that look just doesn't count
# ($null), and the loop looks again shortly, instead of stopping.
function Get-Stamp {
    try {
        Get-ChildItem -Path $watched -Recurse -File -ErrorAction SilentlyContinue |
            Measure-Object -Property LastWriteTimeUtc -Maximum |
            ForEach-Object { $_.Maximum }
    } catch {
        $null
    }
}

function Build-And-Restart {
    Write-Host ''
    Write-Host "[dev] building..." -ForegroundColor Cyan
    cargo build
    if ($LASTEXITCODE -ne 0) {
        Write-Host '[dev] build failed: the running Islo keeps going. Fix it and save again.' -ForegroundColor Red
        return
    }
    New-Item -ItemType Directory -Force $runDir | Out-Null
    # A running exe can't be overwritten, but it can be renamed out of the way.
    # (The new Islo deletes islo.exe.old once the old one has quit.)
    if (Test-Path $runExe) {
        Remove-Item "$runExe.old" -Force -ErrorAction SilentlyContinue
        Move-Item $runExe "$runExe.old" -Force
    }
    Copy-Item $built $runExe
    # The new Islo asks the old one to quit cleanly, then takes over.
    Start-Process $runExe -WorkingDirectory $runDir | Out-Null
    Write-Host "[dev] Islo restarted at $(Get-Date -Format T). Watching src\ and ui\ (Ctrl+C to stop)." -ForegroundColor Green
}

# A hiccup while copying or starting Islo (a file still locked) is reported,
# and the loop keeps watching: only Ctrl+C or closing the window stops it
# (which deletes the build cache).
function Try-Build {
    try {
        Build-And-Restart
    } catch {
        Write-Host "[dev] couldn't restart Islo: $($_.Exception.Message) Save again to retry." -ForegroundColor Red
    }
}

# the helper, in case this window is closed instead of Ctrl+C
$helper = Start-Process powershell -WindowStyle Hidden -PassThru -ArgumentList @(
    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"", '-CleanupAfter', $PID
)

try {
    Try-Build
    $last = Get-Stamp
    while ($true) {
        Start-Sleep -Milliseconds 500
        $now = Get-Stamp
        if ($null -eq $now) { continue } # a file was locked mid-save: look again
        if ($now -ne $last) {
            # editors often save in a few steps: wait until it settles
            Start-Sleep -Milliseconds 300
            $settled = Get-Stamp
            $last = if ($null -eq $settled) { $now } else { $settled }
            Try-Build
        }
    }
}
finally {
    # Ctrl+C: quit the dev Islo cleanly (tray icon removed, volume flyout
    # restored) and delete the build cache; the helper isn't needed then.
    Stop-Process -Id $helper.Id -Force -ErrorAction SilentlyContinue
    Write-Host '[dev] stopping: deleting the build cache (target\)...' -ForegroundColor Yellow
    Clear-Dev
    if (Test-Path $target) {
        Write-Host '[dev] stopped, but some of target\ is still in use; delete it later.' -ForegroundColor Red
    } else {
        Write-Host '[dev] stopped. target\ deleted.' -ForegroundColor Yellow
    }
}
