<#
.SYNOPSIS
    Installs and starts `a2a-relay-daemon` as a persistent Windows Scheduled Task on the always-on laptop.
    Configures Windows Firewall for BOTH same-LAN (`LocalSubnet`) and Tailscale (`100.64.0.0/10`) access.
.EXAMPLE
    .\install-laptop-service.ps1 `
      -Token "<SHARED_TOKEN>" `
      -InstallDir "E:\a2a-relay-worker" `
      -BinaryPath ".\a2a-relay-daemon.exe" `
      -Port 8787
#>
param(
    [Parameter(Mandatory = $true)]
    [string]$Token,

    [string]$InstallDir = "E:\a2a-relay-worker",
    [string]$BinaryPath = ".\a2a-relay-daemon.exe",
    [string]$RunnersConfigPath = ".\runners.toml",
    [int]$Port = 8787,
    [string]$PublicUrl = "",
    [string]$TaskName = "A2A-Relay-Daemon"
)

$ErrorActionPreference = "Stop"

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $InstallDir "data") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $InstallDir "logs") | Out-Null

$DestBin = Join-Path $InstallDir "a2a-relay-daemon.exe"
$DestCfg = Join-Path $InstallDir "runners.toml"
$WrapperScript = Join-Path $InstallDir "run-daemon.ps1"

# Stop existing task before overwriting binary
$existingTask = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
if ($existingTask) {
    Write-Host "Stopping existing Scheduled Task '$TaskName'..." -ForegroundColor Yellow
    Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 1
}

if ((Resolve-Path $BinaryPath).Path -ne $DestBin) {
    Copy-Item -Force $BinaryPath $DestBin
}
if ((Test-Path $RunnersConfigPath) -and ((Resolve-Path $RunnersConfigPath).Path -ne $DestCfg)) {
    Copy-Item -Force $RunnersConfigPath $DestCfg
}

if ([string]::IsNullOrWhiteSpace($PublicUrl)) {
    $lanIp = (Get-NetIPAddress -AddressFamily IPv4 |
        Where-Object { $_.IPAddress -like '192.168.*' -or $_.IPAddress -like '10.*' } |
        Select-Object -First 1 -ExpandProperty IPAddress)
    if ($lanIp) {
        $PublicUrl = "http://${lanIp}:${Port}"
    } else {
        $PublicUrl = "http://127.0.0.1:${Port}"
    }
}

# Write wrapper script that keeps token in a protected file and launches the daemon cleanly
$TokenFile = Join-Path $InstallDir ".relay-token"
Set-Content -Path $TokenFile -Value $Token -NoNewline -Encoding UTF8

@"
`$ErrorActionPreference = "Stop"
Set-Location "$InstallDir"
`$env:A2A_RELAY_TOKEN = (Get-Content -Raw "$TokenFile").Trim()
`$env:RUST_LOG = "relay_daemon=info"
& "$DestBin" --bind "0.0.0.0:$Port" --public-url "$PublicUrl" --config "$DestCfg" --data-dir "$InstallDir\data" *>> "$InstallDir\logs\daemon.log"
"@ | Set-Content -Path $WrapperScript -Encoding UTF8

# Firewall rule: allow LAN (LocalSubnet) + Tailscale CGNAT (100.64.0.0/10)
$RuleName = "A2A Relay Daemon (TCP $Port, LAN + Tailscale)"
Remove-NetFirewallRule -DisplayName $RuleName -ErrorAction SilentlyContinue
New-NetFirewallRule `
    -DisplayName $RuleName `
    -Direction Inbound `
    -Action Allow `
    -Protocol TCP `
    -LocalPort $Port `
    -RemoteAddress @("LocalSubnet", "100.64.0.0/10") `
    -Profile Any | Out-Null

# Scheduled Task: run at startup as current user (or SYSTEM) with automatic restart on failure
$Action = New-ScheduledTaskAction -Execute "powershell.exe" -Argument "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$WrapperScript`""
$Trigger = New-ScheduledTaskTrigger -AtStartup
$Settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -StartWhenAvailable `
    -RestartCount 999 `
    -RestartInterval (New-TimeSpan -Minutes 1) `
    -ExecutionTimeLimit ([TimeSpan]::Zero)

# Run as current user (Administrator) so DSH Desktop profile & user paths are accessible
$Principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType S4U -RunLevel Highest
Register-ScheduledTask -TaskName $TaskName -Action $Action -Trigger $Trigger -Settings $Settings -Principal $Principal -Force | Out-Null

Start-ScheduledTask -TaskName $TaskName
Start-Sleep -Seconds 2

Write-Host "Verifying local daemon health on http://127.0.0.1:$Port/health ..." -ForegroundColor Cyan
$health = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/health" -TimeoutSec 5
$health | ConvertTo-Json -Depth 6
Write-Host "A2A-Relay-Daemon installed and running on port $Port!" -ForegroundColor Green
