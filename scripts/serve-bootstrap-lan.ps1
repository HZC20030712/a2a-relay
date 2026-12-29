<#
.SYNOPSIS
    Starts a temporary, read-only LAN HTTP file server on the Main PC so the Laptop Agent
    can download `a2a-relay-daemon.exe`, `install-laptop-service.ps1`, and `runners.laptop.example.toml`
    directly over WiFi/LAN without needing Rust or Git on the laptop.
.EXAMPLE
    .\scripts\serve-bootstrap-lan.ps1 -Port 18790
#>
param(
    [int]$Port = 18790
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$Files = @{
    "/a2a-relay-daemon.exe"       = Join-Path $RepoRoot "target\release\a2a-relay-daemon.exe"
    "/install-laptop-service.ps1" = Join-Path $RepoRoot "scripts\install-laptop-service.ps1"
    "/runners.toml"               = Join-Path $RepoRoot "config\runners.laptop.example.toml"
}

foreach ($kv in $Files.GetEnumerator()) {
    if (-not (Test-Path $kv.Value)) {
        throw "Missing file $($kv.Value). Run 'cargo build --release' first."
    }
}

$lanIp = (Get-NetIPAddress -AddressFamily IPv4 |
    Where-Object { $_.IPAddress -like '192.168.*' } |
    Select-Object -First 1 -ExpandProperty IPAddress)

$listener = New-Object System.Net.HttpListener
$listener.Prefixes.Add("http://+:$Port/")
try {
    $listener.Start()
} catch {
    # Fallback to LAN IP binding if URLACL denies wildcard '+'
    $listener = New-Object System.Net.HttpListener
    $listener.Prefixes.Add("http://${lanIp}:${Port}/")
    $listener.Start()
}

Write-Host "Temporary read-only LAN bootstrap server running on http://${lanIp}:${Port}/" -ForegroundColor Cyan
Write-Host "Serving:" -ForegroundColor Green
foreach ($k in $Files.Keys | Sort-Object) {
    Write-Host "  http://${lanIp}:${Port}$k"
}
Write-Host "Press Ctrl+C to stop once the laptop has downloaded the files." -ForegroundColor Yellow

try {
    while ($listener.IsListening) {
        $ctx = $listener.GetContext()
        $reqPath = $ctx.Request.Url.AbsolutePath
        $resp = $ctx.Response
        if ($Files.ContainsKey($reqPath)) {
            $bytes = [System.IO.File]::ReadAllBytes($Files[$reqPath])
            $resp.StatusCode = 200
            $resp.ContentType = "application/octet-stream"
            $resp.ContentLength64 = $bytes.Length
            $resp.OutputStream.Write($bytes, 0, $bytes.Length)
            Write-Host "[200] $($ctx.Request.RemoteEndPoint) GET $reqPath ($($bytes.Length) bytes)" -ForegroundColor Gray
        } else {
            $resp.StatusCode = 404
            $msg = [System.Text.Encoding]::UTF8.GetBytes("Not found. Available: /a2a-relay-daemon.exe, /install-laptop-service.ps1, /runners.toml")
            $resp.OutputStream.Write($msg, 0, $msg.Length)
        }
        $resp.OutputStream.Close()
    }
} finally {
    $listener.Stop()
    $listener.Close()
}
