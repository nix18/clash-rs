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

本仓库（[nix18/clash-rs](https://github.com/nix18/clash-rs)）默认分支 `clash-macaron` 基于上游 [oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs) 维护（当前已同步至 **`v0.14.1`**），为 [Clash Macaron](https://github.com/nix18/clash-macaron) 提供预编译桌面端内核产物。

### Fork 专属定制与已合入上游的贡献

- **已提交上游待审的 PR**：
  - **策略组默认 `lazy: true` 且首次使用前不主动全量测速**（[上游 PR #1999](https://github.com/oxi-proxy/clash-rs/pull/1999)）：将 `url-test` / `fallback` / `load-balance` / `smart` 策略组默认行为对齐 `proxy-providers` 与 Mihomo/Clash，消除冷启与热重载时对未使用策略组的全量测速风暴，并在首次 `touch()` 或闲置恢复时毫秒级即时唤醒测速。后续修复（`v0.14.1.3`）：下一轮测速间隔改为自本轮完成时刻起算，活跃的 lazy 定时器在「下一轮检查时刻」与「`touch` 过期时刻」中较早者唤醒，因此过期后再次 `touch` 会立即测速而无需等到原间隔结束。
  - **一次性 `url-test` 测速连接不入 `AnyTLS` 空闲会话池**（[上游 PR #2000](https://github.com/oxi-proxy/clash-rs/pull/2000)）：为 `ProxyHealth::run_url_test` 标记 `ephemeral`（并经 `ProxyConnector` 透传），使一次性测速连接结束后立即关闭，不再残留上百条 30 秒空闲 TLS 会话，也不抢占正常流量的温连接池。
- **Fork 专属桌面端增强**：
  - **全栈转发性能与内存优化（`v0.14.1.5`）**：
    - `geosite.dat` 按需流式线缆索引、`SuccinctMatcherGroup` 改用零分配 `DomainSet` 及无 `Classical` 规则集时释放原始 GeoSite 字节（真实 GeoIP/GeoSite 配置下 Private 内存下降 **70%–84%**，峰值工作集下降 **46%–50%**）。
    - `StringTrie::search`、`RuleProvider::search` 与 DNS `RuleSets` 零分配快速路径、`Session::country_codes` 复用避免重复 MMDB 查询，以及 `Router` 顶层连续 `DOMAIN` / `DOMAIN-SUFFIX` / `no-resolve` `IP-CIDR` 规则 O(1)/O(L) 批量索引（严格保持首条命中语义）。
    - 非 splice 的 TLS/Reality 传输层增加 24 KiB 懒加载读前缓冲（`LazyReadAhead`，空载/小包零额外内存），合并 `rustls` 4 KiB 读系统调用；通过 `Weak` 缓存共享代理 `ClientConfig`，并在 Reality/ShadowTLS/URL 测速/`HttpClient`/DoT/DoH 间复用 `GLOBAL_PKI_VERIFIER` 与 Chrome 指纹配置。
    - `StatisticsManager` 全局流量原子计数 64 字节缓存行对齐、`ProxyQualityStats` O(1) 序列号索引、HTTP `CONNECT` 空预读零拷贝直通（恢复 Linux `splice()` 并免除 `BiLock`）、扩容 H2/XHTTP（桌面 8 MiB/16 MiB，iOS/tvOS 1 MiB/2 MiB）与 WireGuard（256 KiB + CUBIC）流控窗口、gRPC 栈编码头与零拷贝接收、缓存 Shadowsocks `ServerConfig`/Trojan SHA-224/AnyTLS 默认 Padding、优化 Hysteria2 Salamander（预哈希 + 32 字节块 XOR + 线程本地复用缓冲）、UDP 温路径延迟分配、TUN/TProxy UDP 队列扩至 256、`clash-netstack` `LockFreeRingBuffer` 零清零直读 `ReadBuf`（消除混叠 UB），以及核心数据面 crate 定向 `opt-level = 3`。
  - **TUN TCP 缓冲区按需调优**：支持通过环境变量 `CLASH_RS_NETSTACK_TCP_BUFFER_BYTES`（`16 KiB`–`256 KiB`）限制桌面端每连接 `smoltcp` TCP 缓冲区内存占用。
  - **Windows 纯 IPv4 网卡 IPv6 绑定修复（`v0.14.1.4` / `v0.14.1.7`）**：对无 IPv6 地址的纯 IPv4 网卡跳过 `IPV6_UNICAST_IF`——纯 IPv6 套接字直接返回 `AddrNotAvailable` 避免 Winsock `WSAEINVAL (10022)` 误报并让 Happy Eyeballs 回退 IPv4；双栈套接字（如 ShadowQUIC）直接绑定 `IP_UNICAST_IF` 保持 IPv4 出站可用。
  - **纯 IPv4 出口下自动关闭 TUN IPv6 接管（`v0.14.1.6` / `v0.14.1.7`）**：TUN 已配置 IPv6 网关但解析出的纯 IPv4 出口网卡无可用 IPv6 地址时，自动移除 TUN 的 IPv6 接管配置（`gateway-v6`、IPv6 路由、IPv6 DNS 目标、TUN IPv6 DNS/保留 IP 与 FakeIPv6 网段），同时保留 Windows WFP 显式 IPv6 排除规则、将 `[::]:port` 通配劫持重写为 `0.0.0.0:port`，确保 IPv4 TUN/DNS 与路由正常。
  - **上游评审加固（`v0.14.1.7`）**：为 `GeoData::from_bytes` 增加零分配 `Domain`/`Attribute` 线缆与 UTF-8 校验，将 ShadowTLS 隔离至独立缓存且禁用 TLS 1.3 resumption 的 `ClientConfig`（避免与共享 HTTPS 票据冲突触发 `IncorrectBinder`），并在 `RuleProvider::search_domain` 中保留对 IP 字面量的 CIDR 匹配。
  - **SOCKS5 与 AnyTLS 挂起握手重载收口**：旧监听关闭时静默取消挂起的 `SOCKS5` 握手（不污染 `recent_failures`），并在 `AnyTLS` 入站读取请求头期间保持 `Weak<Dispatcher>`。
  - **4 段版本号与 7 平台桌面发布**：提供完整桌面端预编译产物及 `version.txt`、`SHA256SUMS`、`LICENSE`。
- **已全部合入上游的 PR（11/11，均已包含在 `v0.14.0`–`v0.14.1`）**：
  - [#1908](https://github.com/oxi-proxy/clash-rs/pull/1908)（忽略值为 `0` 的顶层入站端口）、[#1909](https://github.com/oxi-proxy/clash-rs/pull/1909)（保留自定义 DoH 路径与查询串）、[#1910](https://github.com/oxi-proxy/clash-rs/pull/1910)（`hosts:` 域名 CNAME 映射）、[#1911](https://github.com/oxi-proxy/clash-rs/pull/1911)（macOS `ri_phys_footprint` 口径、`malloc_zone_pressure_relief` 与共享 `GLOBAL_PKI_VERIFIER`）、[#1927](https://github.com/oxi-proxy/clash-rs/pull/1927)（纯 IPv4 网卡 UDP 绑定修复）、[#1965](https://github.com/oxi-proxy/clash-rs/pull/1965)（`GET /providers/proxies` 共享快照去重）、[#1966](https://github.com/oxi-proxy/clash-rs/pull/1966)（Windows 私有提交内存口径对齐）、[#1969](https://github.com/oxi-proxy/clash-rs/pull/1969)（TUN 启动期首次出站网卡校验）、[#1989](https://github.com/oxi-proxy/clash-rs/pull/1989)（热重载 DNS 强引用环与后台任务泄漏修复）、[#1994](https://github.com/oxi-proxy/clash-rs/pull/1994)（活跃流转发前释放旧代配置与 SOCKS5 UDP / AnyTLS / TUIC / Naive / Tailscale 热重载收口）以及 [#1997](https://github.com/oxi-proxy/clash-rs/pull/1997)（热重载释放 HTTP/1.1 Keep-Alive、慢速半包与静默预连接占用的旧代配置）。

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
