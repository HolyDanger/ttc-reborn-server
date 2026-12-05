$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$taskRoot = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $taskRoot
$env:TTC_DATA_DIR = Join-Path $taskRoot 'runtime'
$env:TTC_BIND = '127.0.0.1:8080'
$taskAdb = (Join-Path $env:LOCALAPPDATA 'Android/Sdk') + '/platform-tools/adb.exe'
if (Test-Path -LiteralPath $taskAdb) {
    & $taskAdb connect 127.0.0.1:5555 | Out-Null
    $taskDevices = & $taskAdb devices
    if ($taskDevices -match '127.0.0.1:5555\s+device') {
        & $taskAdb -s 127.0.0.1:5555 reverse tcp:8080 tcp:8080
    }
}
try {
    $taskHealth = Invoke-RestMethod -Uri 'http://127.0.0.1:8080/healthz' -TimeoutSec 2
    if ($taskHealth.service -eq 'ttc-revival-server') {
        Write-Output 'TTC server is already running at http://127.0.0.1:8080/healthz'
        return
    }
} catch {
    # Both Windows PowerShell and PowerShell 7 reach here when the health
    # endpoint is unavailable. The server reports any port conflict below.
}
if (!(Test-Path -LiteralPath 'runtime/client-constants.json')) {
    py -3.13 tools/extract_protocol_constants.py
}
# The emulator may start, restart or reconnect after the server; without the
# reverse port the game shows "Connection lost". Re-apply it every 5 seconds.
if (Test-Path -LiteralPath $taskAdb) {
    $taskReverse = Start-Job -ArgumentList $taskAdb -ScriptBlock {
        param($adb)
        while ($true) {
            & $adb connect 127.0.0.1:5555 2>$null | Out-Null
            if ((& $adb devices 2>$null) -match '127.0.0.1:5555\s+device') {
                if (-not ((& $adb -s 127.0.0.1:5555 reverse --list 2>$null) -match 'tcp:8080 tcp:8080')) {
                    & $adb -s 127.0.0.1:5555 reverse tcp:8080 tcp:8080 2>$null | Out-Null
                }
            }
            Start-Sleep -Seconds 5
        }
    }
}
Write-Output 'Starting TTC Rust server. Keep this terminal open; press Ctrl+C to stop.'
try {
    cargo run --locked --manifest-path server/Cargo.toml
} finally {
    if ($taskReverse) { Remove-Job -Job $taskReverse -Force }
}
