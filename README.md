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

This fork ([nix18/clash-rs](https://github.com/nix18/clash-rs)) tracks upstream [oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs) (currently synced to **`master` `5ff9d038`** past `v0.14.1`) on its default branch `clash-macaron` and publishes desktop release builds for [Clash Macaron](https://github.com/nix18/clash-macaron).

### Fork Customizations & Merged Upstream Contributions

- **Submitted upstream PRs (pending review)**:
  - [#2020](https://github.com/oxi-proxy/clash-rs/pull/2020) (`perf(geodata)`), [#2022](https://github.com/oxi-proxy/clash-rs/pull/2022) (`perf(router)`), [#2023](https://github.com/oxi-proxy/clash-rs/pull/2023) (`perf(tls)`), [#2025](https://github.com/oxi-proxy/clash-rs/pull/2025) (`perf(transports)`), [#2026](https://github.com/oxi-proxy/clash-rs/pull/2026) (`perf(dispatcher,http)`), [#2027](https://github.com/oxi-proxy/clash-rs/pull/2027) (`perf(udp)`), [#2028](https://github.com/oxi-proxy/clash-rs/pull/2028) (`perf(netstack)`), and [#2029](https://github.com/oxi-proxy/clash-rs/pull/2029) (`fix(win)` IPv6 bind & ShadowQUIC dual-stack guard).
- **Fork-specific desktop additions**:
  - **AnyTLS & outbound TCP weak-network / network-switch hardening (`v0.14.1.11`)**:
    - **Zero-error zombie pool recovery & slow-origin survival**: probes aged idle AnyTLS sessions (`>= 8s`) with a `2s` `CMD_HEART_REQUEST`/`CMD_HEART_RESPONSE` heartbeat before reuse (transparently evicting older zombies by idle timestamp and dialing fresh instead of stalling `5s` and failing with EOF); when a reused stream's `CMD_SYNACK` exceeds `5s`, probes tunnel liveness with heartbeats so slow origin dials no longer kill healthy AnyTLS tunnels.
    - **Network-switch pool invalidation, bounded idle cache & upload-stall cleanup**: tracks per-resolver `network_generation` (shared across root, `proxy-server-nameserver`, `provider`, `default`, and `nameserver` resolvers and bumped on `reset_connections()`) so `SessionPool` immediately evicts pre-switch sockets on `take()`/`put()`/`clean()`, caps idle sessions at `32` (`MAX_IDLE_SESSIONS`), bounds auth writes with `SYNACK_TIMEOUT`, makes `Shared::send` cancellation-safe via `DropGuard`, and triggers `STALL_TIMEOUT` when a client drops `AppStream` mid-upload.
    - **Faster outbound TCP dead-link detection, streaming dual-stack DNS & isolated TLS PSK caches**: tightens outbound TCP keepalive to `20s / 5s / 4` (`40s` detection, enabling `TCP_KEEPCNT` on Windows 10 1703+ with graceful fallback), adds best-effort `35s` `TCP_USER_TIMEOUT` (Linux/Android) and `TCP_RXT_CONNDROPTIME` (macOS/iOS) to cut active upload blackholes from `13–30 min` to `35s`, switches `DirectConnector` to RFC 8305 §3 streaming dual-stack DNS (`50ms` IPv6 grace window), and gives each `TlsClient` an isolated 1-server TLS 1.3 resumption cache (`Resumption::in_memory_sessions(8)`) while sharing interned `DefaultTlsVerifier` / `CryptoProvider` / fingerprint `Arc`s so multi-node subscriptions sharing a masquerade SNI never overwrite each other's PSK tickets.
  - **Windows coarse-timer QUIC BBRv3 pacer fix (`v0.14.1.10`)**: dynamically detects quantized OS pacing-timer overshoot (`Timer::Pacing` expirations via an 8-sample sliding window requiring ≥3 coarse hits, zero change on sub-ms Linux/macOS timers) in `wind-quinn-proto`'s `Pacer::delay_at_rate`, scaling per-wakeup `quantum` to whole-MTU 1-tick bursts with `2×` token-bucket headroom (`capacity = 2 * quantum`) while strictly honoring `max_bytes_per_second`. Fixes Windows default 15.625ms Tokio timer starvation where TUIC BBRv3 Startup stalled at 4–9 Mbps on high-RTT/lossy links (real-Windows TUIC throughput restored **+3.5× to +13.3×** across high-RTT, deep-buffer, 5% random loss, and ECMP reordering scenarios without `timeBeginPeriod(1)` power overhead).
  - **QUIC BBRv3 upgrade, adaptive presets & reordering tolerance (`v0.14.1.9`)**: synced `clash-macaron` to upstream `master` (`5ff9d038`, `#2032` & `#2034`), upgraded both TUIC v5 and Hysteria2 non-Brutal fallback from legacy BBRv1 to IETF `draft-ietf-ccwg-bbr-06` BBRv3 (`bbr` / `bbr3` default, preserving `bbr1` / `bbrv1` opt-in), added empirically validated presets **`bbr3-adaptive`** (RTT-gated AutoRTT12 + adaptive RFC 9002 `packet_threshold` escalation on confirmed reordering), **`bbr3-low-latency`** (low-jitter interactive), and **`bbr3-high-hop`** (AutoRTT12 + `packet_threshold=256, time_threshold=1.25`), plus global `experimental.quic-congestion-controller` support across both `proxies` and `proxy-providers`, and enabled `opt-level = 3` for `wind-quinn` / `wind-quinn-proto`.
  - **Upstream sync & TLS vectored-write fix (`v0.14.1.8`)**: synced `clash-macaron` to upstream `master` (`ada20659`, including Rust `1.101.0` CI toolchain, prebuilt Darling image, upstream-merged `#1999`–`#2004`, `#2021`, `#2024`, `#2006`–`#2018`, and `#2033`), forwarded `poll_write_vectored` and `is_write_vectored` in `LazyReadAhead<S>` (eliminating TLS/gRPC `writev` upload regression), and added the Windows IPv4-only ShadowQUIC native-IPv6 peer guard in `BoundSocketFactory`.
  - **Performance & memory optimization pack (`v0.14.1.5`)**:
    - Streaming protobuf wire-index for `geosite.dat` + succinct `DomainSet` in `SuccinctMatcherGroup` + release raw GeoSite bytes when no `Classical` rule-provider exists (**−70% to −84%** Private RAM and **−46% to −50%** Peak WS on real GeoIP/GeoSite configs).
    - Zero-allocation `StringTrie::search`, `RuleProvider::search`, and DNS `RuleSets` lookups, cached `Session::country_codes` across `GEOIP` rules, and O(1)/O(L) contiguous `DOMAIN` / `DOMAIN-SUFFIX` / `no-resolve` `IP-CIDR` batch compilation in `Router`.
    - Lazy 24 KiB read-ahead buffering for non-spliced TLS/Reality streams (`LazyReadAhead`, 0 bytes when idle/small, forwarding `poll_write_vectored`) plus `Weak`-interned proxy `ClientConfig`s and shared `GLOBAL_PKI_VERIFIER` / Chrome fingerprint profiles across proxies, URL tests, `HttpClient`, and DoT/DoH (with isolated resumption-disabled config for ShadowTLS).
    - Cache-line padded global traffic atomics (`StatisticsManager`), O(1) sequence-indexed `ProxyQualityStats`, zero-copy HTTP `CONNECT` passthrough when `read_buf` is empty, enlarged H2/XHTTP (8 MiB/16 MiB desktop, 1 MiB/2 MiB iOS/tvOS) and WireGuard (256 KiB + CUBIC) windows, zero-copy gRPC receive fast path, cached Shadowsocks `ServerConfig` / Trojan SHA-224 / AnyTLS default padding, optimized Hysteria2 Salamander (pre-keyed Blake2b256 + 32B XOR + per-thread scratch reuse), deferred UDP warm-path allocations, 256-slot TUN/TProxy UDP queues, zero-zeroing `LockFreeRingBuffer::dequeue_to_read_buf`, and targeted `opt-level = 3` for hot data-plane crates.
  - **Windows IPv4-only interface IPv6 bind guard (`v0.14.1.4` / `v0.14.1.7` / `v0.14.1.8`)**: skips `IPV6_UNICAST_IF` on interfaces without an IPv6 address (returning `AddrNotAvailable` for IPv6-only sockets so Happy Eyeballs falls back to IPv4 without noisy `WSAEINVAL` logs, binding `IP_UNICAST_IF` directly for dual-stack sockets, and rejecting native IPv6 ShadowQUIC peers on IPv4-only adapters).
  - **TUN IPv6 auto-disable on IPv4-only uplinks (`v0.14.1.6` / `v0.14.1.7`)**: when TUN is enabled with an IPv6 gateway but the resolved IPv4 outbound interface has no usable IPv6 address, drops IPv6 capture from TUN (gateway-v6, IPv6 routes, IPv6 DNS targets, TUN IPv6 DNS/reserved IPs, and FakeIPv6 range) while preserving Windows WFP explicit IPv6 exclusions, rewriting `[::]:port` wildcards to `0.0.0.0:port`, and keeping IPv4 TUN/DNS/routing intact.
  - **Upstream review hardening (`v0.14.1.7`)**: adds zero-allocation protobuf wire & UTF-8 validation for `Domain`/`Attribute` bodies in `GeoData::from_bytes`, isolates ShadowTLS into a dedicated cached `ClientConfig` with TLS 1.3 resumption disabled (preventing `IncorrectBinder` collisions with shared HTTPS tickets), and preserves IP-literal CIDR matching in `RuleProvider::search_domain`.
  - **4-segment desktop versioning & release matrix**: builds 7 desktop targets with `version.txt`, `SHA256SUMS`, and `LICENSE`.
- **Merged upstream PRs (18/18 merged into `v0.14.0`–`master`)**:
  - [#1908](https://github.com/oxi-proxy/clash-rs/pull/1908) (skip top-level inbound ports set to `0`), [#1909](https://github.com/oxi-proxy/clash-rs/pull/1909) (preserve custom DoH URL paths/queries), [#1910](https://github.com/oxi-proxy/clash-rs/pull/1910) (`hosts:` domain-to-domain CNAME mappings), [#1911](https://github.com/oxi-proxy/clash-rs/pull/1911) (macOS `ri_phys_footprint`, `malloc_zone_pressure_relief`, shared `GLOBAL_PKI_VERIFIER`), [#1927](https://github.com/oxi-proxy/clash-rs/pull/1927) (IPv4 UDP socket binding on IPv4-only interfaces), [#1965](https://github.com/oxi-proxy/clash-rs/pull/1965) (`GET /providers/proxies` snapshot deduplication), [#1966](https://github.com/oxi-proxy/clash-rs/pull/1966) (Windows `PrivateUsage` memory accounting), [#1969](https://github.com/oxi-proxy/clash-rs/pull/1969) (initial TUN outbound interface verification), [#1989](https://github.com/oxi-proxy/clash-rs/pull/1989) (DNS outbound registry `Arc` cycle & dropped task leak fix), [#1994](https://github.com/oxi-proxy/clash-rs/pull/1994) (release `Dispatcher` & handler before active stream relay + reload fixes), [#1997](https://github.com/oxi-proxy/clash-rs/pull/1997) (release `Dispatcher` and close idle HTTP/1.1 keep-alive & preconnect sockets on reload), [#1999](https://github.com/oxi-proxy/clash-rs/pull/1999) (lazy group health checks by default & wake on first `touch()`), [#2000](https://github.com/oxi-proxy/clash-rs/pull/2000) (bypass `AnyTLS` session pooling on ephemeral URL-test probes), [#2002](https://github.com/oxi-proxy/clash-rs/pull/2002) (`AnyTLS` inbound `Weak<Dispatcher>` during `read_request`), [#2003](https://github.com/oxi-proxy/clash-rs/pull/2003) (cancel pending `SOCKS5` handshakes cleanly on listener stop), [#2004](https://github.com/oxi-proxy/clash-rs/pull/2004) (configurable TUN TCP buffer size), [#2021](https://github.com/oxi-proxy/clash-rs/pull/2021) (zero-allocation DNS trie & rule-set lookups), and [#2024](https://github.com/oxi-proxy/clash-rs/pull/2024) (Shadowsocks/Trojan/AnyTLS/Salamander protocol hot-path caching & optimization).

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
