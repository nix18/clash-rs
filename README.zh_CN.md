<p align="center">
  <a href="https://github.com/oxi-proxy/clash-rs">
    <img width="200" src="clash-dashboard/public/favicon.svg" alt="ClashRS">
  </a>
</p>

<h1 align="center">ClashRS</h1>

<div align="center">

使用 Rust 编写的高性能、基于规则的网络代理核心。

[![CI](https://github.com/nix18/clash-rs/actions/workflows/ci.yml/badge.svg?branch=clash-macaron)](https://github.com/nix18/clash-rs/actions/workflows/ci.yml)

[English](README.md) | 简体中文

</div>

## Clash Macaron 衍生分支说明

本仓库（[nix18/clash-rs](https://github.com/nix18/clash-rs)）默认分支 `clash-macaron` 基于上游 [oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs) 维护（当前已同步至 **`master` `5ff9d038`**，`v0.14.1` 之后），为 [Clash Macaron](https://github.com/nix18/clash-macaron) 提供预编译桌面端内核产物。

### Fork 专属定制与已合入上游的贡献

- **已提交上游待审的 PR**：
  - [#2020](https://github.com/oxi-proxy/clash-rs/pull/2020)（`perf(geodata)`）、[#2022](https://github.com/oxi-proxy/clash-rs/pull/2022)（`perf(router)`）、[#2023](https://github.com/oxi-proxy/clash-rs/pull/2023)（`perf(tls)`）、[#2025](https://github.com/oxi-proxy/clash-rs/pull/2025)（`perf(transports)`）、[#2026](https://github.com/oxi-proxy/clash-rs/pull/2026)（`perf(dispatcher,http)`）、[#2027](https://github.com/oxi-proxy/clash-rs/pull/2027)（`perf(udp)`）、[#2028](https://github.com/oxi-proxy/clash-rs/pull/2028)（`perf(netstack)`）与 [#2029](https://github.com/oxi-proxy/clash-rs/pull/2029)（`fix(win)` IPv6 绑定与 ShadowQUIC 双栈保护）。
- **Fork 专属桌面端增强**：
  - **AnyTLS 与出站 TCP 弱网 / 高延迟 / 切网韧性优化（`v0.14.1.11`）**：
    - **僵尸池化连接无感自愈与慢源站保护**：从连接池取出空闲超过 `8s` 的 AnyTLS 会话前先执行 `2s` `CMD_HEART_REQUEST`/`CMD_HEART_RESPONSE` 活性探测（失败时按空闲时间淘汰更老僵尸连接并自动无感新建，彻底消除 5 秒卡顿后报 EOF）；复用流等待 `CMD_SYNACK` 超过 `5s` 时先用心跳确认代理隧道本身是否存活，不再因目标源站建连慢而误杀健康隧道。
    - **切网自动失效连接池、池容量封顶与上传黑洞防泄漏**：在 `ClashResolver` 增加跨子解析器（主/代理域名/Provider/Bootstrap/Nameserver）共享的 `network_generation`，于 `reset_connections()` 切网时同步递增，`SessionPool` 在 `take()`/`put()`/`clean()` 立即淘汰切网前旧会话并设 `MAX_IDLE_SESSIONS = 32` 上限；为 `Session::connect` 鉴权写入加超时、为 `Shared::send` 增加写中取消 `DropGuard` 防线缆帧撕裂，并通过 `AppStream` 析构信号让客户端中途断开的上传黑洞按 `STALL_TIMEOUT` 及时回收。
    - **出站 TCP 死链快速收口、RFC 8305 流式双栈 DNS 与按节点隔离 TLS PSK 缓存**：桌面端出站 TCP Keepalive 收紧至 `20s / 5s / 4`（`40s` 探测，Windows 10 1703+ 启用 `TCP_KEEPCNT` 并保留低版本平滑回退），Linux/Android 启用 `35s` `TCP_USER_TIMEOUT`、macOS/iOS 启用 `35s` `TCP_RXT_CONNDROPTIME`（将传输中黑洞卡死从 13–30 分钟缩短至 `35s`）；`DirectConnector` 复用 RFC 8305 §3 流式双栈 DNS（IPv6 仅等 `50ms` 即可起跑 IPv4）；代理 `TlsClient` 复用 `Weak` 驻留的 `DefaultTlsVerifier` / `CryptoProvider` / 指纹配置并为每个节点独立分配单域名 `Resumption::in_memory_sessions(8)`，避免多节点共用伪装 SNI 时 TLS 1.3 PSK 票据互相覆盖。
  - **Windows 15.6ms 定时器下 TUIC BBRv3 Pacer 限速修复（`v0.14.1.10`）**：在 `wind-quinn-proto` `Pacer::delay_at_rate` 中新增基于 `Timer::Pacing` 实际到期的动态定时器过冲自适应机制（8 样本滑窗、连续 ≥3 次超 2ms 触发，Linux/macOS <1ms 定时器零变化），在 Windows 默认 15.625ms 定时器下自动按整 MTU 向上取整至单 tick 突发配额并保留 `2×` 令牌桶余量（严格遵守 `max_bytes_per_second` 上限），彻底解决 TUIC BBRv3 在 Windows 高延迟/丢包链路上因 `1ms send_quantum` 被卡死在 4–9 Mbps 的问题（Windows 实机 TUIC 跨国/深缓冲/5% 丢包/乱序吞吐恢复 **3.5×–13.3×**，且无需常驻 `timeBeginPeriod(1)` 耗电）。
  - **QUIC BBRv3 升级、自适应弱网预设与抗乱序优化（`v0.14.1.9`）**：同步上游 `master`（`5ff9d038`，含 `#2032`、`#2034`）；将 TUIC v5 与 Hysteria2（未协商 Brutal 带宽时的回退）统一从旧版 BBRv1 升级至标准 IETF `draft-ietf-ccwg-bbr-06` BBRv3（`bbr`/`bbr3` 为默认，保留 `bbr1`/`bbrv1` 兼容）；新增 **`bbr3-adaptive`**（RTT 门控自适应丢包容忍 AutoRTT12 + 基于真实乱序确认的自适应 RFC 9002 `packet_threshold` 阶梯提升）、**`bbr3-low-latency`**（低抖动交互）与 **`bbr3-high-hop`**（高跃点多路径 `packet_threshold=256, time_threshold=1.25`）预设；支持 `experimental.quic-congestion-controller` 全局默认覆盖 `proxies` 与 `proxy-providers`；并为 `wind-quinn` / `wind-quinn-proto` 启用 `opt-level = 3`。
  - **上游主干同步与 TLS 向量写入修复（`v0.14.1.8`）**：将 `clash-macaron` 同步至上游最新 `master`（`ada20659`，含 Rust `1.101.0` 工具链、预构建 Darling 镜像，以及已合入的 `#1999`–`#2004`、`#2021`、`#2024`、`#2006`–`#2018`、`#2033`）；在 `LazyReadAhead<S>` 补齐 `poll_write_vectored` 与 `is_write_vectored` 透传（彻底消除 TLS/gRPC `writev` 上行退化）；补充 Windows 纯 IPv4 网卡上 ShadowQUIC 原生 IPv6 对端拦截。
  - **全栈转发性能与内存优化（`v0.14.1.5`）**：
    - `geosite.dat` 按需流式线缆索引、`SuccinctMatcherGroup` 改用零分配 `DomainSet` 及无 `Classical` 规则集时释放原始 GeoSite 字节（真实 GeoIP/GeoSite 配置下 Private 内存下降 **70%–84%**，峰值工作集下降 **46%–50%**）。
    - `StringTrie::search`、`RuleProvider::search` 与 DNS `RuleSets` 零分配快速路径、`Session::country_codes` 复用避免重复 MMDB 查询，以及 `Router` 顶层连续 `DOMAIN` / `DOMAIN-SUFFIX` / `no-resolve` `IP-CIDR` 规则 O(1)/O(L) 批量索引（严格保持首条命中语义）。
    - 非 splice 的 TLS/Reality 传输层增加 24 KiB 懒加载读前缓冲（`LazyReadAhead`，空载/小包零额外内存并透传 `poll_write_vectored`），合并 `rustls` 4 KiB 读系统调用；通过 `Weak` 缓存共享代理 `ClientConfig`，并在 Reality/URL 测速/`HttpClient`/DoT/DoH 间复用 `GLOBAL_PKI_VERIFIER` 与 Chrome 指纹配置（ShadowTLS 使用独立禁用 resumption 配置）。
    - `StatisticsManager` 全局流量原子计数 64 字节缓存行对齐、`ProxyQualityStats` O(1) 序列号索引、HTTP `CONNECT` 空预读零拷贝直通（恢复 Linux `splice()` 并免除 `BiLock`）、扩容 H2/XHTTP（桌面 8 MiB/16 MiB，iOS/tvOS 1 MiB/2 MiB）与 WireGuard（256 KiB + CUBIC）流控窗口、gRPC 栈编码头与零拷贝接收、缓存 Shadowsocks `ServerConfig`/Trojan SHA-224/AnyTLS 默认 Padding、优化 Hysteria2 Salamander（预哈希 + 32 字节块 XOR + 线程本地复用缓冲）、UDP 温路径延迟分配、TUN/TProxy UDP 队列扩至 256、`clash-netstack` `LockFreeRingBuffer` 零清零直读 `ReadBuf`（消除混叠 UB），以及核心数据面 crate 定向 `opt-level = 3`。
  - **Windows 纯 IPv4 网卡 IPv6 绑定修复（`v0.14.1.4` / `v0.14.1.7` / `v0.14.1.8`）**：对无 IPv6 地址的纯 IPv4 网卡跳过 `IPV6_UNICAST_IF`——纯 IPv6 套接字直接返回 `AddrNotAvailable` 避免 Winsock `WSAEINVAL (10022)` 误报并让 Happy Eyeballs 回退 IPv4；双栈套接字直接绑定 `IP_UNICAST_IF`，同时拦截纯 IPv4 网卡上的原生 IPv6 ShadowQUIC 对端。
  - **纯 IPv4 出口下自动关闭 TUN IPv6 接管（`v0.14.1.6` / `v0.14.1.7`）**：TUN 已配置 IPv6 网关但解析出的纯 IPv4 出口网卡无可用 IPv6 地址时，自动移除 TUN 的 IPv6 接管配置（`gateway-v6`、IPv6 路由、IPv6 DNS 目标、TUN IPv6 DNS/保留 IP 与 FakeIPv6 网段），同时保留 Windows WFP 显式 IPv6 排除规则、将 `[::]:port` 通配劫持重写为 `0.0.0.0:port`，确保 IPv4 TUN/DNS 与路由正常。
  - **上游评审加固（`v0.14.1.7`）**：为 `GeoData::from_bytes` 增加零分配 `Domain`/`Attribute` 线缆与 UTF-8 校验，将 ShadowTLS 隔离至独立缓存且禁用 TLS 1.3 resumption 的 `ClientConfig`（避免与共享 HTTPS 票据冲突触发 `IncorrectBinder`），并在 `RuleProvider::search_domain` 中保留对 IP 字面量的 CIDR 匹配。
  - **4 段版本号与 7 平台桌面发布**：提供完整桌面端预编译产物及 `version.txt`、`SHA256SUMS`、`LICENSE`。
- **已合入上游的 PR（18/18，均已进入 `v0.14.0`–`master`）**：
  - [#1908](https://github.com/oxi-proxy/clash-rs/pull/1908)（忽略值为 `0` 的顶层入站端口）、[#1909](https://github.com/oxi-proxy/clash-rs/pull/1909)（保留自定义 DoH 路径与查询串）、[#1910](https://github.com/oxi-proxy/clash-rs/pull/1910)（`hosts:` 域名 CNAME 映射）、[#1911](https://github.com/oxi-proxy/clash-rs/pull/1911)（macOS `ri_phys_footprint` 口径、`malloc_zone_pressure_relief` 与共享 `GLOBAL_PKI_VERIFIER`）、[#1927](https://github.com/oxi-proxy/clash-rs/pull/1927)（纯 IPv4 网卡 UDP 绑定修复）、[#1965](https://github.com/oxi-proxy/clash-rs/pull/1965)（`GET /providers/proxies` 共享快照去重）、[#1966](https://github.com/oxi-proxy/clash-rs/pull/1966)（Windows 私有提交内存口径对齐）、[#1969](https://github.com/oxi-proxy/clash-rs/pull/1969)（TUN 启动期首次出站网卡校验）、[#1989](https://github.com/oxi-proxy/clash-rs/pull/1989)（热重载 DNS 强引用环与后台任务泄漏修复）、[#1994](https://github.com/oxi-proxy/clash-rs/pull/1994)（活跃流转发前释放旧代配置与热重载收口）、[#1997](https://github.com/oxi-proxy/clash-rs/pull/1997)（热重载释放 HTTP/1.1 Keep-Alive 与静默预连接占用的旧代配置）、[#1999](https://github.com/oxi-proxy/clash-rs/pull/1999)（策略组默认 `lazy: true` 及首次 `touch()` 唤醒）、[#2000](https://github.com/oxi-proxy/clash-rs/pull/2000)（一次性 `url-test` 测速不入 `AnyTLS` 连接池）、[#2002](https://github.com/oxi-proxy/clash-rs/pull/2002)（`AnyTLS` 入站 `read_request` 保持 `Weak<Dispatcher>`）、[#2003](https://github.com/oxi-proxy/clash-rs/pull/2003)（监听关闭时静默取消挂起 `SOCKS5` 握手）、[#2004](https://github.com/oxi-proxy/clash-rs/pull/2004)（TUN TCP 缓冲区大小可配置）、[#2021](https://github.com/oxi-proxy/clash-rs/pull/2021)（DNS Trie 与规则集查找零分配）以及 [#2024](https://github.com/oxi-proxy/clash-rs/pull/2024)（Shadowsocks/Trojan/AnyTLS/Salamander 协议热路径缓存与优化）。

### 版本号与产物下载

- **版本规则**：在上游版本后追加第 4 段修订号（如 `v0.13.0.1`、`v0.13.0.2`），`clash-rs -v`、`GET /version` 与 `version.txt` 保持一致。
- **桌面端预编译产物**：[nix18/clash-rs Releases](https://github.com/nix18/clash-rs/releases)（覆盖 macOS `x86_64`/`aarch64`、Windows `x86_64`/`i686`/`aarch64`、Linux GNU `x86_64`/`aarch64`，附带 `version.txt` 与 `SHA256SUMS`）。
- **官方上游发布**：[oxi-proxy/clash-rs Releases](https://github.com/oxi-proxy/clash-rs/releases)。Clash Macaron 默认拉取本仓库构建产物，也可在设置中随时切换回官方上游发布源。

## 📚 文档

完整的用户文档——包括核心特性、平台支持、安装方式、命令行参数、协议支持及配置参考——均托管在 **[docs.oxi-proxy.dev/clash](https://docs.oxi-proxy.dev/clash/zh/)**：

- [用户文档首页](https://docs.oxi-proxy.dev/clash/zh/) — 项目概览、核心特性与平台支持
- [快速开始](https://docs.oxi-proxy.dev/clash/zh/quick-start/) — 预编译二进制、Docker、从源码编译、Cargo 特性组合与最小配置
- [命令行与环境变量](https://docs.oxi-proxy.dev/clash/zh/quick-start/cli/) — 命令行参数、运行时环境变量与 systemd 服务配置
- [图形客户端与 Web 面板](https://docs.oxi-proxy.dev/clash/zh/quick-start/gui/) — 桌面/移动端客户端及内置或外置面板
- [配置参考](https://docs.oxi-proxy.dev/clash/zh/config/) — [入站代理](https://docs.oxi-proxy.dev/clash/zh/config/inbounds/)、[出站代理](https://docs.oxi-proxy.dev/clash/zh/config/outbounds/)、[DNS](https://docs.oxi-proxy.dev/clash/zh/config/dns/)、[TUN](https://docs.oxi-proxy.dev/clash/zh/config/tun/)、[代理组](https://docs.oxi-proxy.dev/clash/zh/config/proxy-groups/)、[路由规则](https://docs.oxi-proxy.dev/clash/zh/config/rules/)与[提供者](https://docs.oxi-proxy.dev/clash/zh/config/providers/)
- [Mihomo 兼容与安全路径](https://docs.oxi-proxy.dev/clash/zh/guides/compatibility/) — 迁移对照与路径隔离规则
- [WebAssembly 插件](https://docs.oxi-proxy.dev/clash/zh/config/outbounds/plugin/) — 添加自定义出站协议（需要启用 `plugin` 特性的构建，如 `plus`），也可[自行编写插件](https://docs.oxi-proxy.dev/clash/zh/development/wasm-plugins/)
- [REST API 与外部控制](https://docs.oxi-proxy.dev/clash/zh/guides/api/) — HTTP/WebSocket 控制接口
- [开发指南](https://docs.oxi-proxy.dev/clash/zh/development/) — Workspace 结构、并发规范、优雅关闭与错误处理

## 🤖 MCP 与 AI 助手

ClashRS 在外部控制器的 `/mcp` 提供 [Model Context Protocol](https://modelcontextprotocol.io/) 端点，让 AI 智能体解释路由、查看失败连接、推荐规则和切换节点。只要设置了 `external-controller` 就会开启，如需关闭：

```yaml
mcp:
  enable: false
```

- **AI 智能体**：`claude mcp add --transport http clash-rs http://127.0.0.1:9090/mcp`。智能体只能从本机通过 OAuth 登录，每个都需要你在浏览器中批准，并选择读取、写入或管理权限。
- **面板**：**AI 助手**页面可接入 Claude 或任意 OpenAI 兼容模型（OpenAI、DeepSeek、OpenRouter、Ollama 等），执行修改前会征求确认。已授权的智能体在「设置 → MCP」中管理。

## 📦 下载与客户端

- **本仓库预编译二进制**：[nix18/clash-rs Releases](https://github.com/nix18/clash-rs/releases)
- **官方上游预编译二进制**：[oxi-proxy/clash-rs Releases](https://github.com/oxi-proxy/clash-rs/releases)
- **桌面端客户端（默认集成）**：[Clash Macaron](https://github.com/nix18/clash-macaron)
- **容器镜像**：[ghcr.io/oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs/pkgs/container/clash-rs)
  - 发布的 `amd64` 与 `arm64` 镜像基于 distroless Debian 13 运行 glibc 构建版本。请将配置文件挂载到 `/root/.config/clash/`。如需在容器内检查 YAML，可通过 `--entrypoint /usr/bin/yq` 直接调用内置的 `yq`。
- **Android**：[clash-android](https://github.com/rust-proxy/clash-android)
- **iOS / iPadOS**：[ChocLite](https://apps.apple.com/app/id6467517938)（基于 ClashRS 构建的官方 iOS 客户端；测试版见 [TestFlight](https://testflight.apple.com/join/cLy4Ub5C)）

  [![在 App Store 下载 ChocLite](https://developer.apple.com/app-store/marketing/guidelines/images/badge-example-preferred_2x.png)](https://apps.apple.com/app/id6467517938)

  桌面端客户端与 Web 面板请参阅[图形客户端与 Web 面板](https://docs.oxi-proxy.dev/clash/zh/quick-start/gui/)。

## 💰 赞助商

- [Fast Access Cloud](https://fast-access.cloud/)

## 🤝 参与贡献与社区

- [CONTRIBUTING.md](CONTRIBUTING.md)
- [Roadmap（路线图）](https://github.com/oxi-proxy/clash-rs/issues/59)
- [Telegram 用户群](https://t.me/thisisnotclash)

提交改动前，请使用 [pre-commit](https://pre-commit.com/) 安装 Git 钩子：

```shell
pipx install pre-commit
pre-commit install
```

## ❤️ 灵感来源

- [Dreamacro/clash](https://github.com/Dreamacro/clash)
- [eycorsican/leaf](https://github.com/eycorsican/leaf)

[使用 QEMU 测试 TUN 生命周期和 TCP/UDP 回显](.github/docs/qemu/README.md)
