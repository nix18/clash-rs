# TUN 重构计划 · 在 ClashRS workspace 中拆出 oxi-tun

先让 `oxi-tun` 能脱离 ClashRS 打开设备、管理系统路由、驱动协议栈并交付流量。ClashRS 通过适配器接收 TCP 连接和 UDP 数据报，继续负责 DNS 应答、代理分流和配置重载。**从第一个迁移 PR 起，TUN 控制面、数据面及宿主适配器全部使用静态分发。** 后续内置插件也遵守这一约束。

首版作为 [workspace](../../../Cargo.toml) 成员，继承 workspace 版本并设置 `publish = false`。保留现有 YAML、平台默认行为和 `TunReload` 语义。内部 `TunRunner::new` 改为接收具体处理器。暂不拆仓、发布、增加协议栈后端或开放第三方插件 ABI。

## 依赖与职责

借鉴 [sing-tun 的 Handler](https://github.com/SagerNet/sing-tun/blob/1f4fbb5fdec8/tun.go#L22-L35) 和 [StackOptions](https://github.com/SagerNet/sing-tun/blob/1f4fbb5fdec8/stack.go#L37-L65)。宿主提供流量处理器，库管理系统资源和协议栈。下图箭头表示编译依赖。

```text
clash-lib  (feature = "tun")
    └── oxi-tun
        ├── tun-rs                 设备与异步 I/O
        ├── watfaq-netstack        现有 clash-netstack
        └── 各平台路由、DNS、WFP 和网络事件 API
```

| 边界 | `oxi-tun` | `clash-lib` |
| --- | --- | --- |
| 配置 | 接收已解析的 `TunOptions`，校验平台参数，返回含操作上下文的错误 | [配置转换](../../../clash-lib/src/config/internal/convert/tun.rs)、兼容默认值、错误映射 |
| 设备 | 创建、复用、关闭设备，保留外部 fd，等待 Wintun 移除 | 决定何时启停、何时把旧设备交给新配置 |
| 系统策略 | AutoRoute、StrictRoute、适配器 DNS、平台回滚 | 提供路由目标、排除项、DNS 模式及出站 mark |
| 网络变化 | 监听、合并事件、驱动协议栈重建 | 选择出站接口、发布运行时绑定、重置上游 DNS 连接 |
| 流量 | L3 转发、TCP 接入、UDP socket、代际取消 | DNS Hijack、Session、[Dispatcher](../../../clash-lib/src/app/dispatcher/dispatcher_impl.rs)、Fake IP 还原、规则和统计 |

**依赖约束**。`oxi-tun` 的生产、测试和示例均不得依赖 `clash-lib`。首版沿用 [watfaq-netstack](../../../clash-netstack/Cargo.toml) 的流和 socket 类型，由 `oxi-tun` 重导出实际需要的类型。[ProxyStream 实现](../../../clash-lib/src/proxy/mod.rs) 留在宿主。关闭 `clash-lib/tun` 时不引入 `oxi-tun`。

## 静态分发契约

参考 Wind `747592c` 中的 [SessionDispatch](https://github.com/rust-proxy/wind/blob/747592c163e59e65abe553f2c84bc44a97bd506a/crates/wind-core/src/dispatcher.rs#L302-L315)、[UdpStream<R>](https://github.com/rust-proxy/wind/blob/747592c163e59e65abe553f2c84bc44a97bd506a/crates/wind-core/src/udp.rs#L16-L51) 和 [Resolver](https://github.com/rust-proxy/wind/blob/747592c163e59e65abe553f2c84bc44a97bd506a/crates/wind-core/src/resolve.rs#L9-L23)。只借鉴具体类型沿调用链传递的做法。Wind 的启动工厂和部分 Hook 仍使用 trait object，TUN 不沿用这些接口，也不增加 Wind 依赖。

- **编译期组合**。由 `Tun<H: TunHandler>` 持有具体宿主类型。用关联类型表达事件源、登记守卫等随宿主变化的资源。共享状态用 `Arc<H>` 或其他具体类型。测试替身和回显示例也通过泛型接入。
- **运行期选择**。平台实现用 `cfg`，可选功能用 `Option<T>`，配置决定的有限实现用枚举和穷尽 `match`。每个分支直接调用具体实现。禁止用函数指针表、擦除类型的回调或异构注册表选择实现。
- **异步调用**。使用原生 `async fn` 或 `fn … -> impl Future<Output = T> + Send`，独立任务的 Future 自持数据并满足 `'static`。禁止 `dyn Trait`、`BoxFuture`、`.boxed()` 和会擦除 Future 类型的 `#[async_trait]`。具体类型的堆分配与动态分发分别审查。

### 流量交付

每代绑定一个具体的处理器。TCP 先同步判定归属，再由核心按返回值调度。两种 Future 分别保留具体类型，声明示意如下。

```rust
use std::future::Future;

enum TcpAction<F, L> {
    Forward(F),
    Local(L),
    Drop,
}

trait TunHandler: Clone + Send + Sync + 'static {
    fn on_tcp(self, stream: TcpStream) -> TcpAction<
        impl Future<Output = ()> + Send + 'static,
        impl Future<Output = ()> + Send + 'static,
    >;

    fn run_udp(self, socket: UdpSocket) -> impl Future<Output = ()> + Send + 'static;
}
```

核心为每条 TCP 连接克隆轻量处理器。`Forward` 进入受代际取消保护的任务，`Local` 加入当代 `FuturesUnordered<L>`，`Drop` 直接结束。宿主在返回 `Local` 前取得服务容量许可，完成或取消时随 Future 释放。UDP 每代只调用一次 `run_udp`，整个收发循环持有具体 socket。单次调用返回的 Future 类型固定，多个本地服务在同一异步块内匹配。

### 现有动态分发的迁移清单

| 位置 | 迁移要求 |
| --- | --- |
| [TCP 入口](../../../clash-lib/src/proxy/tun/stream.rs) → [Dispatcher](../../../clash-lib/src/app/dispatcher/dispatcher_impl.rs) → [relay](../../../clash-lib/src/app/dispatcher/relay/mod.rs) | 将入站参数沿调用链改为 `S: ProxyStream`。TUN 直接传入具体流，直到双向复制仍保留 `S`。保留 Linux 零拷贝能力判断。 |
| [UDP 入口](../../../clash-lib/src/proxy/tun/datagram.rs) → `datagram_session` | 接收 `D: ProxyDatagram`，直接拆分具体的 `D`。TUN 调用点移除 `Box::new(udp_stream)`，禁止转回 `AnyDatagram`。 |
| [ChannelDatagram](../../../clash-lib/src/proxy/datagram/channel.rs) | 当前默认编解码也经过 `Box<dyn Fn>`。为直通路径使用具体的恒等编解码类型，守卫使用具体类型或 `()`。共用现有背压、关闭和 permit 逻辑。 |
| [DNS 构造](../../../clash-lib/src/app/dns/resolver/mod.rs) → [DNS 应答](../../../clash-lib/src/app/dns/server/handler.rs) 和连接重置 | 构造时保留 `Arc<SystemResolver>` 或 `Arc<EnhancedResolver>`，宿主用枚举匹配。TUN 的查询、应答和重置调用原生异步方法，避免穿过 `ThreadSafeDNSResolver` 或装箱的异步 trait 方法。旧接口转调同一份实现，共享缓存和连接池。 |
| [Linux 策略路由](../../../clash-lib/src/proxy/tun/routes/linux.rs) | 将现有 `&dyn Fn(bool) -> PolicyEntry` 改成泛型辅助函数，保留两个地址族的规则顺序。 |

验收覆盖 `oxi-tun`、ClashRS 的 TUN 适配器和共享函数中接收 TUN 流、数据报或 DNS 操作的部分。已有的通用出站协议选择、DNS 上游客户端内部和第三方运行时独立于本次拆分。宿主不能用具体外壳包住 trait object 再转调来满足验收。

## 迁移顺序

每个 PR 都要保留可运行的 ClashRS 入口。先在原位置消除待迁移路径上的动态分发，再移动实现。同一 PR 切换调用方、迁移对应测试并删除旧路径。禁止临时引入 trait object 过渡。阶段 1–4 完成即可交付独立 crate。阶段 5–6 不阻塞拆分。

| 阶段 | 交付物 | 合入条件 |
| --- | --- | --- |
| 1 | 在现有模块内隔离宿主依赖 | TCP、UDP、DNS 和登记守卫均接入具体实现 |
| 2 | 创建 `oxi-tun`，迁移设备与平台策略 | 现有 runner 通过新 crate 打开和清理设备 |
| 3 | 迁移转发、生命周期与网络监听 | 新 crate 能独立运行，ClashRS 使用同一套代码 |
| 4 | 收敛 ClashRS 适配层 | 独立回显示例和真实重载路径均通过验证 |
| 5 | 组合控制面策略与网络订阅 | 启停顺序明确，慢订阅者不阻塞切换 |
| 6 | 按需扩展 L4 和 L3 | 有实际使用场景、行为测试和性能对照 |

## 阶段 1 · 在原模块内划清边界

从 [组件装配](../../../clash-lib/src/components.rs)、[runner](../../../clash-lib/src/proxy/tun/runner.rs) 和 [配置重载](../../../clash-lib/src/lib.rs) 三处入手。先用下列边界接通现有实现，阶段 2–3 再移动定义。此阶段不改调度、取消或清理时机。

- **配置**。从 `TunConfig` 提取设备、路由和系统 DNS 所需的值。保留 Linux mark 的未指定与显式零值之分，以及 Windows 严格路由的 IPv6 排除项。平台层不读取 Clash 的配置枚举或 resolver。
- **接收接口登记**。保留 [app::net::sys](../../../clash-lib/src/app/net/sys/mod.rs) 中唯一的 `ReceivingTun` 登记表。宿主按接口索引登记，库持有具体的 RAII 守卫。路由安装前登记，清理完成后释放。缺少索引的外部 fd 沿用现有处理。验证同一索引多次登记、释放其中一个后，[出站 Socket](../../../clash-lib/src/proxy/utils/socket_helpers.rs) 和 [Windows 接口选择](../../../clash-lib/src/app/net/sys/windows/route_table.rs) 仍能排除该 TUN。
- **流量交付**。按迁移清单分别改造 TCP、UDP 和 DNS。组件装配时先用具体 resolver 构造 ClashRS 处理器，再为仍需旧接口的消费者转换共享引用。每代处理器绑定当代出站接口快照。保留其他 inbound 的现有调用方式，验证共享代码在两种调用方式下都能工作。
- **网络绑定**。宿主保留 [InterfaceSelection](../../../clash-lib/src/app/net/mod.rs) 和运行时共享接口。通过窄接口提供绑定刷新结果，保留显式选择与自动检测的区别。核心只需知道是否重建以及下一代使用哪个处理器。

用同一组配置验证控制面和数据面。布尔值 `dns-hijack: true` 只接管 UDP 53，列表按地址与端口匹配 TCP/UDP。非 53 端口流量进入 TUN 后仍能被接管，不能据此扩大 Linux 的 53 端口策略路由。关闭 DNS 劫持不应关闭网络变化后的上游连接重置。

## 阶段 2 · 创建 oxi-tun，迁移设备与系统策略

新增 `oxi-tun/Cargo.toml`，在 [clash-lib/Cargo.toml](../../../clash-lib/Cargo.toml) 中通过 `tun` feature 启用可选路径依赖。先让旧 runner 调用新 crate 的设备与策略操作，保留现有 `TunState`。此时转发仍在宿主，等阶段 3 接管后收回临时暴露的底层接口。

| 迁移对象 | 实现约束 |
| --- | --- |
| [设备](../../../clash-lib/src/proxy/tun/device.rs) | 区分新建设备、复用命名设备和外部 fd。保留 Android、iOS、tvOS、OpenHarmony 仅接收 fd 的限制，以及 Linux offload 回退、FreeBSD 创建失败保护和 Windows MSVC 的 Wintun 嵌入条件。 |
| [路由](../../../clash-lib/src/proxy/tun/routes/) | 迁移 Linux rtnetlink、macOS route_manager、FreeBSD 路由 socket 与 FIB、Windows 路由。复用设备和外部 fd 跳过新增路由。保留部分失败回滚和残留规则恢复。 |
| [Windows DNS](../../../clash-lib/src/proxy/tun/routes/windows.rs) | 新建设备先配置路由再设置 DNS，复用设备保留可达性判断。保留旧配置失败告警、显式模式错误传播以及 IPv6 写入失败后恢复 IPv4 的行为。 |
| [Windows StrictRoute](../../../clash-lib/src/proxy/tun/strict_route.rs) | 复用 WFP 动态会话。保留 `InstallingPolicy` 对设备和阻塞安装任务的保护，安装成功后才能报告就绪。 |

同步迁移 TUN 专用依赖和 Linux [netlink 写入与转储操作](../../../clash-lib/src/app/net/sys/linux/mod.rs)。共享的系统路由查询仍供未启用 TUN 的宿主使用。逐项核对调用方，避免复制整套 `app::net` 或移除 WireGuard 仍使用的 `smoltcp`。

**验收**。对照三种设备来源的系统操作顺序。在每个安装步骤注入失败，验证失败步骤撤销部分修改，之前取得的资源只清理一次。平台测试随实现迁移，依赖 Clash YAML、运行时或出站 Socket 的集成断言留在宿主。

## 阶段 3 · 迁移转发、生命周期与网络监听

### 3A · 保持数据路径

将 `run`、两个 L3 循环、背压重试和代际管理移入 `oxi-tun`。每代共用已打开的设备，重新创建 NetStack 和处理器。任一循环退出时结束当代其他循环。保留 #1842 的取消守卫，覆盖接口切换、停止、重载和 I/O 异常。

- **TCP**。接入循环同时轮询新流和当代本地会话集合。即使没有新连接也要推进 [TCP DNS](../../../clash-lib/src/proxy/tun/dns.rs)。保留多帧交换与逐帧超时。禁止在 accept 循环等待单条连接的 I/O。
- **UDP**。[双向循环](../../../clash-lib/src/proxy/tun/datagram.rs) 保留组播过滤、[DnsHijacker](../../../clash-lib/src/proxy/dns_hijack.rs) 和 `ChannelDatagram::channel(32)`。TCP 与 UDP DNS 各限 256，满载时丢弃新命中项，不回落到普通转发。
- **L3**。保留批量上限 128、批末 flush、Linux offload、Windows 背压重试和连续 64 次读失败的退出条件。普通 UDP 不增加逐包复制、分配或动态分发。

### 3B · 接管一次启停

`oxi-tun` 管理单个实例的启动、转发和清理。`clash-lib` 只编排旧实例与替换实例的交接。先等价迁移现有状态机，再单独提交异常退出后的自主清理，便于区分代码移动与行为变化。

1. **启动**。实例保存生命周期任务的取消令牌与 `JoinHandle` 后再等待就绪。任务拥有设备和策略，启动失败等回滚完成后返回原始错误。取消启动时通知任务收尾，已开始的阻塞操作必须等到结果可回收。
2. **停止或转发异常**。任务自主退出，无需等待宿主再次调用 `stop()`。释放转发期 WFP 策略，Windows 唤醒并回收设备 I/O，再释放本次设备引用。`close_device` 仅执行一次。
3. **清理**。清理平台路由，仅对自建 Wintun 等待移除，最后释放接收登记。保留同名适配器的待移除标记和超时重查。清理报错仍尝试后续步骤，阻塞操作放入 `spawn_blocking`。
4. **重入**。串行化启停，任务收尾不依赖调用方持有的锁。等待时借用原句柄，取消等待不移走句柄。重启须等旧任务清理完成。丢弃实例也要发出取消信号。

保留 `interrupted_tun_stop_is_completed_before_reopening` 和 `interrupted_tun_cleanup_is_completed_before_reopening`。用通道分别卡住安装、退出和清理，再取消调用方。新增转发报错后不再调用实例的用例，断言资源仍清理一次，旧清理不能清除新设备的待移除标记。

### 3C · 分离系统事件与出站选择

将 [NetworkWatch](../../../clash-lib/src/proxy/tun/network_watch.rs) 中的事件监听、重连、抖动合并和退避迁到库。平台事件源与宿主路由查询共用的逻辑只保留一份，必要时由宿主提供事件源适配器。先发布绑定再重建协议栈，切换时保留设备与策略。

| 刷新结果 | 核心 | 宿主 |
| --- | --- | --- |
| `Missing` / `Unchanged` | 缺失时退避重试，无关变化忽略 | 保留原绑定 |
| `Reset` | 继续使用原栈 | 异步重置 DNS 连接 |
| `Rebound` | 旧代退出，再以最新绑定启动新代 | 发布新绑定，异步重置 DNS 连接 |

验证事件丢失、接口暂缺、连续切换和慢 DNS 重置。挂起一个真实进入 UDP handler 的 DNS 查询，保持旧 netstack 打开并销毁 handler。在有界等待内检查任务释放且没有迟到回复。TCP DNS Future 随集合销毁，UDP 任务收到 abort 后允许运行时调度回收。

## 阶段 4 · 完成 ClashRS 适配与独立验收

- **宿主入口**。保留 `TunRunner` 外观、`TunReload`、[TCP Session 构造](../../../clash-lib/src/proxy/tun/stream.rs)、UDP 双向循环和 DNS 应答。确认配置校验、控制器先于 TUN 激活、启动失败释放控制器等路径仍由 ClashRS 驱动。删除已迁移的底层实现与不再需要的直接依赖。
- **跨实例交接**。Unix 让库提供可共享的外部设备句柄，核对 fd 相同才复用，禁止重复接管裸 fd。通过 [真实 reload 路径](../../../clash-lib/src/lib.rs) 验证 Windows 禁用 TUN 时在 DNS bootstrap 前释放 Wintun，其余情况旧实例继续转发至切换前。激活失败先清理新实例再恢复旧实例，关机期间不恢复。
- **独立消费者**。新增 `oxi-tun/examples/echo.rs`，只用库的公共 API 完成 TCP、UDP 回显和显式停止。默认单测用内存 I/O 验证处理器与取消。在隔离环境另测真实设备、TCP 半关闭、UDP 回复地址及退出后无残留路由。保留原有 [tun-rs 探针](../../../tests/qemu/probe/Cargo.toml) 作为驱动层对照。
- **独立性**。单独构建示例和 crate，分别检查生产、测试的依赖树。若示例必须创建 Clash 配置、Dispatcher 或 resolver，继续收紧接口。只有出现实际外部消费者且 API 稳定后，再评估独立仓库与发版。

## 阶段 5 · 组合控制面策略和网络订阅

在 `oxi-tun` 内用具体字段组合 AutoRoute、SystemDNS 和 StrictRoute。平台专属字段按 `cfg` 编译，按配置启用的策略用 `Option<P>`。策略若共享 `NetworkPolicy` 接口，用关联类型 `P::Guard` 保存安装结果。核心明确区分转发期和设备期的释放时机，不能从插件注册顺序推断清理顺序。Linux AutoRedirect 等有后端再接入，当前仍拒绝不支持的配置。

用具体的 `NetworkObserver` 实现接收绑定快照。DNS 重置和诊断使用各自的有界通道，发送端按字段直接调用。订阅跨代保留，停止时取消并回收。连续重置可合并，最后一次变化必须处理。挂起订阅者时，接口发布、重建和普通流量仍应推进。

## 阶段 6 · 按需扩展数据面

- **宿主 L4**。出现第二个本地服务需求后，用具体枚举表达 DNS Hijack 和虚拟服务，匹配后直接调用各自的实现。用测试回显服务验证地址、端口和通配符冲突在打开设备前报告。组播先过滤，接管或丢弃即短路，全部放行才交给 Dispatcher 一次。保留源地址、目的地址、接口及 mark。
- **库内 L3**。抓包、包级统计或独立 ICMP 策略有明确需求时，再引入同步的泛型 `PacketHook`。在循环外选择禁用或启用的具体实现，禁用时走原循环，启用时保留批量处理。抓包缓冲满时仅丢采样。[NetStack](../../../clash-netstack/src/stack.rs) 已分发 ICMP 和 ICMPv6，同一请求只能由一方应答。

## 验证与交付

**静态分发是每个迁移 PR 的合入条件。** 对改动的路径逐项验证。

1. 检查 trait object、类型别名、回调字段、宏展开和泛型实参，跟踪到实际调用点。即使 `AnyStream` 实现了 `ProxyStream`，以它实例化泛型仍不合格。
2. 用编译期类型断言核对真实 TUN 的 TCP 入站流、UDP 通道与 resolver。用同一套泛型接口编译 ClashRS、回显示例和测试替身。验证本地会话满载、取消释放、UDP 背压与关闭、TCP 半关闭、两种 resolver 和网络重置。
3. 对照迁移前后的分配次数、吞吐、构建时间和二进制大小。性能结果用于评估代价，静态分发仍须通过类型和调用链检查。

创建 crate 时同步核对 [benchmark 路径过滤](../../workflows/benchmark.yml)、[发版清单](../../workflows/release.yml)、Cargo.lock 和 workspace 成员说明。将 `oxi-tun/**` 纳入 TUN 基准触发范围。下列命令在仓库根目录运行。`-p oxi-tun` 从阶段 2 开始使用，回显示例从阶段 4 开始检查。

```sh
cargo check -p clash-lib --no-default-features
cargo test -p clash-lib --features tun --lib -- proxy::tun:: proxy::dns_hijack:: config::internal::convert::tun::
cargo test -p oxi-tun
cargo check -p oxi-tun --example echo
cargo tree -p oxi-tun --edges normal,build,dev
cargo tree -p clash-lib --no-default-features --edges normal,build
cargo +nightly fmt --all --check
cargo clippy --workspace --all-features --all-targets
```

- 合入前按 CI 设置运行 `cargo test --all --all-features`。普通测试不覆盖被忽略的平台用例，分别记录实际执行、未覆盖和仅交叉编译的目标。
- Linux 在一次性网络命名空间启用回环和 `/dev/net/tun`，显式验证同 fd 交接、最后引用释放、策略路由、mark 绕行和部分失败回滚。FreeBSD 验证全局与部分路由模式的 FIB 恢复。移动端单列外部 fd 与网络切换覆盖。
- 维护者明确要求时按 [QEMU 指南](../qemu/README.md) 验证 Windows x64/ARM64 的重载、适配器移除与 StrictRoute，以及 macOS 的 TCP/UDP 回显、DNS 和路由恢复。
- 数据路径迁移与新增 Hook 分别和迁移前基线对照。统一构建参数、MTU、包长、并发和 offload，记录吞吐、PPS、CPU 和丢包。新增 Hook 分开报告禁用及启用结果。
