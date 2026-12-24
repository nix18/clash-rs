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

本仓库（[nix18/clash-rs](https://github.com/nix18/clash-rs)）默认分支 `clash-macaron` 基于上游 [oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs) 维护，为 [Clash Macaron](https://github.com/nix18/clash-macaron) 提供预编译桌面端内核产物。

### 包含的补丁（均已向上游提交 PR）

- **忽略值为 `0` 的顶层入站端口**（[上游 PR #1908](https://github.com/oxi-proxy/clash-rs/pull/1908)）：将 `port: 0`、`socks-port: 0`、`redir-port: 0`、`tproxy-port: 0` 与 `mixed-port: 0` 视为禁用端口，而不是绑定随机临时端口，与 Mihomo / Clash 配置语义保持一致。
- **支持非标准路径与查询参数的 DoH 地址**（[上游 PR #1909](https://github.com/oxi-proxy/clash-rs/pull/1909)）：完整保留配置中的自定义 DoH 路径与查询串（如 `https://dns.example.com/custom-token` 或 `/dns-query?k=v`）并在 HTTP/2 `:path` 中发送；未指定路径时默认使用 `/dns-query`，日志输出隐藏路径以避免令牌泄漏。
- **支持 `hosts:` 域名到域名（CNAME）映射**（[上游 PR #1910](https://github.com/oxi-proxy/clash-rs/pull/1910)）：兼容 Mihomo 的 `hosts` 域名改写（含循环检测与最大跳转深度限制），避免中转/专线节点域名被忽略而回落公网兜底 IP。
- **macOS 内存口径对齐与内存占用优化**（[上游 PR #1911](https://github.com/oxi-proxy/clash-rs/pull/1911)）：macOS 上 `/memory` 改为读取 `ri_phys_footprint`（与活动监视器一致），通过 `malloc_zone_pressure_relief` 归还空闲堆页，跨出站复用单一 `GLOBAL_PKI_VERIFIER`，并支持通过 `CLASH_RS_NETSTACK_TCP_BUFFER_BYTES` 调节 TUN 每连接 TCP 缓冲区大小。
- **纯 IPv4 网卡 UDP 绑定修复**（[上游 PR #1927](https://github.com/oxi-proxy/clash-rs/pull/1927)）：在 Windows/Apple 纯 IPv4 网卡上直接创建 IPv4 UDP 套接字，避免直连 DNS/UDP 触发 `WSAEINVAL (10022)` 失败。
- **`GET /providers/proxies` 共享节点快照去重**（[上游 PR #1965](https://github.com/oxi-proxy/clash-rs/pull/1965)）：按出站句柄指针去重并复用单次查询结果，消除多策略组订阅下的重复堆分配尖峰与 Windows 堆碎片滞留。
- **Windows 私有提交内存口径对齐**（[上游 PR #1966](https://github.com/oxi-proxy/clash-rs/pull/1966)）：Windows 上 `/memory` 与 `CLASH_RS_MEM_LIMIT_MB` 改为读取 `PROCESS_MEMORY_COUNTERS_EX::PrivateUsage`，排除共享 DLL 与可执行映像映射。
- **TUN 启动期网络监听首次出站校验**（[上游 PR #1969](https://github.com/oxi-proxy/clash-rs/pull/1969)）：打开系统路由事件源后执行一次非侵入式初始检查，消除开机阶段出口网卡晚于配置解析就绪时的竞态丢事件问题，并在初始无可用出口网卡时自动进入退避重试，避免 TUN 路由黑洞。
- **热重载 DNS 强引用死环与后台任务泄漏修复**（[上游 PR #1989](https://github.com/oxi-proxy/clash-rs/pull/1989)）：将 `DnsClient` / `DnsRuntimeProvider` / `HttpClient` 引导路由中的出站注册表改为弱引用，并为 `DnsClient` 后台任务启用 `AbortOnDropHandle`，彻底消除无存活连接时热重载导致的整代对象与句柄泄漏。
- **热重载期间从活跃会话中彻底释放旧代配置引用**（[上游 PR #1994](https://github.com/oxi-proxy/clash-rs/pull/1994)）：在 `dispatch_stream_to` 进入 `copy_bidirectional` 前原地释放 `Arc<Dispatcher>` 与 `AnyOutboundHandler`，让 SOCKS5 UDP 关联随旧监听同步结束，将 AnyTLS 入站连接改为 `Weak<Dispatcher>`，并为 TUIC/Naive/Tailscale 活跃流补齐生命周期守护，确保长连接平滑跨重载的同时不钉死旧代 `RuntimeComponents`。
- **热重载期间释放 HTTP/1.1 Keep-Alive 与各入站静默预连接占用的旧代配置**（[上游 PR #1997](https://github.com/oxi-proxy/clash-rs/pull/1997)）：将 HTTP 入站 `ProxyService` 与 `Connector` 改为持有 `Weak<Dispatcher>`，旧监听停止时优雅关闭空闲 HTTP/1.1 keep-alive 连接（释放 `hyper_util::Client` 池化上游连接与 1 MiB `duplex` 缓冲）并清理卡滞半包请求头，同时保证传输中的流式响应平滑完成；同步收敛 HTTP、Mixed、Shadowsocks、SOCKS5 与 AnyTLS 入站静默握手阶段的配置滞留。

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
