# Dual-Path Networking Guide (Same-LAN High Speed + Off-LAN Failover)

`a2a-relay` is designed so your Main PC and Always-On Laptop work seamlessly in **both** scenarios:

1. **Same WiFi / LAN (Priority 1 — Maximum Speed)**
   - Direct local TCP (`192.168.1.5` ↔ `192.168.1.6:8787`), sub-millisecond latency, gigabit/Wi-Fi throughput, no cloud hop, bypasses local system proxies (Clash/mihomo).
   - **Recommended**: In your router's DHCP settings, bind the laptop's MAC address to a static LAN IP (`192.168.1.6`) so it never changes after WiFi reconnects.

2. **Different Networks / Off-LAN (Priority 2 — Automatic Failover)**
   - When your Main PC is away from home (or on a different network), the LAN probe times out in `800ms` and `a2a-relay` automatically fails over to the next enabled endpoint in `client.toml`!

---

## Recommended Off-LAN Setup: Tailscale (Zero Port-Forwarding, End-to-End Encrypted)

1. Install **Tailscale** on **both** the Main PC and the Laptop and sign in to the same Tailscale account:
   ```powershell
   winget install --id Tailscale.Tailscale -e
   ```
2. On the Laptop, check its permanent Tailscale IPv4 (`100.x.y.z`):
   ```powershell
   tailscale ip -4
   ```
3. Note that `scripts\install-laptop-service.ps1` **already opens Windows Firewall TCP 8787 for both `LocalSubnet` AND `100.64.0.0/10` (Tailscale CGNAT)**, so no extra firewall changes are needed on the laptop!
4. On the Main PC, edit `E:\a2a-relay\client.toml` and enable the `tailscale` endpoint:
   ```toml
   [[endpoints]]
   name = "tailscale"
   url = "http://100.x.y.z:8787"
   enabled = true
   bypass_proxy = true
   ```
5. Verify failover routing from the Main PC:
   ```powershell
   a2a-relay route
   ```

---

## Alternative Off-LAN Setup: Cloudflare Tunnel (HTTPS)

If you prefer HTTPS over a custom domain instead of Tailscale:
1. Run `cloudflared tunnel` on the laptop forwarding `https://relay.yourdomain.com` → `http://127.0.0.1:8787`.
2. Enable `[[endpoints]] name = "wan-tunnel"` in `client.toml` with `bypass_proxy = false`.
3. Keep `A2A_RELAY_TOKEN` strong (32+ random hex/base64 characters) since `POST /a2a` and `GET /tasks/:id/logs` enforce Bearer auth.
