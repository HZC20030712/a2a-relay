<#
.SYNOPSIS
    Starts the a2a-relay-daemon on the always-on laptop worker node.
.EXAMPLE
    .\scripts\start-daemon.ps1 -Token "my-secret-token" -PublicUrl "http://100.64.0.10:8787"
#>
param(
    [string]$Bind = "0.0.0.0:8787",
    [string]$PublicUrl = "",
    [string]$Config = "runners.toml",
    [string]$DataDir = "data",
    [string]$Token = $env:A2A_RELAY_TOKEN
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

if (-not (Test-Path $Config)) {
    Write-Host "Config '$Config' not found; copying config\runners.example.toml -> $Config" -ForegroundColor Yellow
    Copy-Item "config\runners.example.toml" $Config
}

$Bin = Join-Path $RepoRoot "target\release\a2a-relay-daemon.exe"
if (-not (Test-Path $Bin)) {
    $Bin = Join-Path $RepoRoot "target\debug\a2a-relay-daemon.exe"
}
if (-not (Test-Path $Bin)) {
    throw "a2a-relay-daemon.exe not found. Run 'cargo build --release' first."
}

$ArgsList = @("--bind", $Bind, "--config", $Config, "--data-dir", $DataDir)
if (-not [string]::IsNullOrWhiteSpace($PublicUrl)) {
    $ArgsList += @("--public-url", $PublicUrl)
}
if (-not [string]::IsNullOrWhiteSpace($Token)) {
    $ArgsList += @("--token", $Token)
}

Write-Host "Launching $Bin $($ArgsList -join ' ')" -ForegroundColor Cyan
& $Bin @ArgsList
