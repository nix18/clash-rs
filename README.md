<p align="center">
  <a href="https://github.com/oxi-proxy/clash-rs">
    <img width="200" src="clash-dashboard/public/favicon.svg" alt="ClashRS">
  </a>
</p>

<h1 align="center">ClashRS</h1>

<div align="center">

A high-performance, rule-based network proxy core written in Rust.

[![CI](https://github.com/nix18/clash-rs/actions/workflows/ci.yml/badge.svg?branch=clash-macaron)](https://github.com/nix18/clash-rs/actions/workflows/ci.yml)

English | [简体中文](README.zh_CN.md)

</div>

## Clash Macaron Fork Notes

This fork ([nix18/clash-rs](https://github.com/nix18/clash-rs)) tracks upstream [oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs) on its default branch `clash-macaron` and publishes desktop release builds for [Clash Macaron](https://github.com/nix18/clash-macaron).

### Included Patches (Submitted Upstream)

- **Skip top-level ports set to `0`** ([upstream PR #1908](https://github.com/oxi-proxy/clash-rs/pull/1908)): treats `port: 0`, `socks-port: 0`, `redir-port: 0`, `tproxy-port: 0`, and `mixed-port: 0` as disabled instead of binding random ephemeral ports, matching Mihomo / Clash configuration semantics.
- **Custom DoH URL paths & query parameters** ([upstream PR #1909](https://github.com/oxi-proxy/clash-rs/pull/1909)): preserves non-standard DoH paths (such as `https://dns.example.com/custom-token` or `/dns-query?k=v`) on the HTTP/2 `:path` pseudo-header while keeping `/dns-query` as the default and omitting the path from log display output.
- **Domain-to-domain (`CNAME`) mappings in `hosts:`** ([upstream PR #1910](https://github.com/oxi-proxy/clash-rs/pull/1910)): supports Mihomo-compatible `alias: target.domain` entries in `hosts:` with cycle detection and max-depth protection, so relay/CDN host rewrites resolve properly instead of falling back to public IPs.
- **macOS memory accounting & footprint reduction** ([upstream PR #1911](https://github.com/oxi-proxy/clash-rs/pull/1911)): reports macOS `ri_phys_footprint` in `/memory` (matching Activity Monitor), trims idle macOS `libmalloc` zones via `malloc_zone_pressure_relief`, shares a single `GLOBAL_PKI_VERIFIER` across outbounds, and supports tuning netstack TUN TCP buffer sizes via `CLASH_RS_NETSTACK_TCP_BUFFER_BYTES`.
- **IPv4 UDP socket binding on IPv4-only interfaces** ([upstream PR #1927](https://github.com/oxi-proxy/clash-rs/pull/1927)): selects an IPv4 UDP socket when binding to IPv4-only interfaces on Windows/Apple targets so outbound UDP/DNS does not fail with `WSAEINVAL` (os error 10022).
- **Deduplicated proxy snapshots in `GET /providers/proxies`** ([upstream PR #1965](https://github.com/oxi-proxy/clash-rs/pull/1965)): interns shared outbound handlers by pointer identity before fetching snapshots, eliminating redundant per-group map allocations and heap spikes on profiles with many proxy groups.
- **Windows private commit memory accounting** ([upstream PR #1966](https://github.com/oxi-proxy/clash-rs/pull/1966)): reports `PROCESS_MEMORY_COUNTERS_EX::PrivateUsage` in `StatisticsManager::memory_usage()` on Windows so `/memory` and `CLASH_RS_MEM_LIMIT_MB` exclude shared DLL and executable mappings.
- **Initial outbound interface verification on TUN startup** ([upstream PR #1969](https://github.com/oxi-proxy/clash-rs/pull/1969)): runs a non-disruptive initial network-watch verification after opening the OS route/link event source so cold-boot interfaces that appear before monitoring starts (or start missing) rebind automatically without getting stuck in a TUN routing loop.
- **Hot-reload DNS outbound registry cycle & task leak fix** ([upstream PR #1989](https://github.com/oxi-proxy/clash-rs/pull/1989)): stores `WeakOutboundHandlerRegistry` in `DnsClient` / `DnsRuntimeProvider` / `HttpClient` bootstrap routing and wraps `DnsClient` background tasks in `AbortOnDropHandle` so replaced configurations drop cleanly without leaking memory or handles.
- **Release replaced configuration from active sessions across hot reloads** ([upstream PR #1994](https://github.com/oxi-proxy/clash-rs/pull/1994)): drops `Arc<Dispatcher>` and `AnyOutboundHandler` in `dispatch_stream_to` before entering `copy_bidirectional`, ends SOCKS5 UDP associations with their listener, switches AnyTLS inbound connections to `Weak<Dispatcher>`, and guards TUIC/Naive/Tailscale active streams so established connections outlive reloads without pinning replaced `RuntimeComponents`.
- **Release `Dispatcher` and close idle HTTP/1.1 keep-alive & silent preconnect sockets on reload** ([upstream PR #1997](https://github.com/oxi-proxy/clash-rs/pull/1997)): switches HTTP inbound `ProxyService` and `Connector` to `Weak<Dispatcher>`, triggers `graceful_shutdown()` on idle HTTP/1.1 keep-alive connections (and drops stalled partial first-request headers) when listeners stop while letting in-flight streaming responses finish cleanly, and cancels silent preconnect handshakes across HTTP, Mixed, Shadowsocks, SOCKS5, and AnyTLS inbounds.

### Release Versioning & Downloads

- **Versioning**: fork releases append a 4th revision segment to the upstream version (for example `v0.13.0.1`, `v0.13.0.2`), matching both `clash-rs -v` / `GET /version` and `version.txt`.
- **Prebuilt Desktop Binaries**: [nix18/clash-rs Releases](https://github.com/nix18/clash-rs/releases) (macOS `x86_64`/`aarch64`, Windows `x86_64`/`i686`/`aarch64`, Linux GNU `x86_64`/`aarch64`, with `version.txt` and `SHA256SUMS`).
- **Upstream Releases**: [oxi-proxy/clash-rs Releases](https://github.com/oxi-proxy/clash-rs/releases). Clash Macaron uses this fork by default and lets you switch back to official upstream releases in Settings.

## 📚 Documentation

Full user documentation — including features, supported platforms, installation, CLI flags, protocol support, and configuration reference — is hosted at **[docs.oxi-proxy.dev/clash](https://docs.oxi-proxy.dev/clash/)**:

- [User Manual](https://docs.oxi-proxy.dev/clash/en/) — Overview, key features, and supported platforms
- [Quick Start](https://docs.oxi-proxy.dev/clash/en/quick-start/) — Prebuilt binaries, Docker, building from source, Cargo features, and minimal config
- [CLI & Environment](https://docs.oxi-proxy.dev/clash/en/quick-start/cli/) — Command-line flags, runtime environment variables, and systemd service setup
- [GUI Clients & Web Dashboard](https://docs.oxi-proxy.dev/clash/en/quick-start/gui/) — Desktop/mobile clients and built-in or external dashboards
- [Configuration Reference](https://docs.oxi-proxy.dev/clash/en/config/) — [Inbounds](https://docs.oxi-proxy.dev/clash/en/config/inbounds/), [Outbounds](https://docs.oxi-proxy.dev/clash/en/config/outbounds/), [DNS](https://docs.oxi-proxy.dev/clash/en/config/dns/), [TUN](https://docs.oxi-proxy.dev/clash/en/config/tun/), [Proxy Groups](https://docs.oxi-proxy.dev/clash/en/config/proxy-groups/), [Rules](https://docs.oxi-proxy.dev/clash/en/config/rules/), and [Providers](https://docs.oxi-proxy.dev/clash/en/config/providers/)
- [Mihomo Compatibility & Safe Paths](https://docs.oxi-proxy.dev/clash/en/guides/compatibility/) — Migration guide and path confinement rules
- [WebAssembly Plugins](https://docs.oxi-proxy.dev/clash/en/config/outbounds/plugin/) — Add custom outbound protocols (needs a build with the `plugin` feature, such as `plus`), and [write your own](https://docs.oxi-proxy.dev/clash/en/development/wasm-plugins/)
- [REST API & Controller](https://docs.oxi-proxy.dev/clash/en/guides/api/) — HTTP/WebSocket controller API
- [Developer Guide](https://docs.oxi-proxy.dev/clash/en/development/) — Workspace layout, concurrency, graceful shutdown, and error handling

## 🤖 MCP & AI Assistant

ClashRS serves a [Model Context Protocol](https://modelcontextprotocol.io/) endpoint at `/mcp` on the external controller, so AI agents can explain routes, inspect failed connections, suggest rules and switch nodes. It is on whenever `external-controller` is set; turn it off with:

```yaml
mcp:
  enable: false
```

- **AI agents**: `claude mcp add --transport http clash-rs http://127.0.0.1:9090/mcp`. Agents sign in with OAuth from this machine; you approve each one and choose read, write or admin access in the browser.
- **Dashboard**: the **AI Assistant** page chats with Claude or any OpenAI-compatible model (OpenAI, DeepSeek, OpenRouter, Ollama, ...) and asks before any change. Authorized agents are listed under Settings → MCP.

## 📦 Downloads & Clients

- **Fork Prebuilt Binaries**: [nix18/clash-rs Releases](https://github.com/nix18/clash-rs/releases)
- **Upstream Prebuilt Binaries**: [oxi-proxy/clash-rs Releases](https://github.com/oxi-proxy/clash-rs/releases)
- **Desktop Client (Default Core Source)**: [Clash Macaron](https://github.com/nix18/clash-macaron)
- **Container Images**: [ghcr.io/oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs/pkgs/container/clash-rs)
  - Published `amd64` and `arm64` images run the glibc build on distroless Debian 13. Mount your configuration at `/root/.config/clash/`. To inspect YAML, run the bundled `yq` directly with `--entrypoint /usr/bin/yq`.
- **Android**: [clash-android](https://github.com/rust-proxy/clash-android)
- **iOS / iPadOS**: [ChocLite](https://apps.apple.com/app/id6467517938) (official iOS client built on ClashRS; beta builds on [TestFlight](https://testflight.apple.com/join/cLy4Ub5C))

  [![Download ChocLite on the App Store](https://developer.apple.com/app-store/marketing/guidelines/images/badge-example-preferred_2x.png)](https://apps.apple.com/app/id6467517938)

  For desktop clients and Web dashboards, see [GUI Clients & Web Dashboard](https://docs.oxi-proxy.dev/clash/en/quick-start/gui/).


## 🤝 Contributing & Community

- [CONTRIBUTING.md](CONTRIBUTING.md)
- [Roadmap](https://github.com/oxi-proxy/clash-rs/issues/59)
- [Telegram User Group](https://t.me/thisisnotclash)
- [QEMU guest tests for the TUN lifecycle and TCP/UDP echo](.github/docs/qemu/README.md)

Install Git hooks with [pre-commit](https://pre-commit.com/) before submitting changes:

```shell
pipx install pre-commit
pre-commit install
```

## ❤️ Inspired By

- [Dreamacro/clash](https://github.com/Dreamacro/clash)
- [eycorsican/leaf](https://github.com/eycorsican/leaf)
