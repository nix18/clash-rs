use super::{
    bindings::Bindings, datagram::handle_inbound_datagram, dns,
    stream::handle_inbound_stream,
};
use crate::{
    app::{
        dispatcher::Dispatcher,
        dns::resolver::Resolver,
        net::{
            InterfaceSelection, OutboundInterface, ReceivingTun,
            SharedOutboundInterface,
        },
    },
    common::socket_mark::SocketMark,
    config::config::{TunConfig, TunDnsHijack},
    session::Network,
};
use oxi_tun::{
    HandlerFactory, TcpAction, TcpStream, TunHandler, TunHost, UdpSocket,
};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tracing::debug;

#[derive(Clone)]
pub(crate) struct ClashHandler {
    interface: SharedOutboundInterface,
    selection: InterfaceSelection,
    resolver: Resolver,
    hijack: TunDnsHijack,
    mark: Option<SocketMark>,
}

impl ClashHandler {
    pub(crate) fn new(
        cfg: &TunConfig,
        interface: SharedOutboundInterface,
        selection: InterfaceSelection,
        resolver: Resolver,
    ) -> Self {
        Self {
            interface,
            selection,
            resolver,
            hijack: cfg.dns_interception.clone(),
            mark: cfg.so_mark,
        }
    }

    pub(crate) fn with_dispatcher(self, dispatcher: Arc<Dispatcher>) -> ClashHost {
        ClashHost {
            handler: self,
            dispatcher,
        }
    }
}

#[derive(Clone)]
pub(crate) struct ClashHost {
    handler: ClashHandler,
    dispatcher: Arc<Dispatcher>,
}

impl TunHost for ClashHost {
    type Network = Bindings;
    type Registration = ReceivingTun;

    fn register(&self, index: u32) -> ReceivingTun {
        ReceivingTun::register(index)
    }

    fn network_changes(&self) -> Self::Network {
        Bindings::new(
            self.handler.interface.clone(),
            self.dispatcher.default_interface().clone(),
            self.handler.selection.clone(),
            self.handler.resolver.clone(),
        )
    }
}

impl HandlerFactory for ClashHost {
    type Handler = Generation;

    async fn handler(&self) -> Generation {
        Generation {
            state: Arc::new(GenerationState {
                dispatcher: self.dispatcher.clone(),
                interface: self.handler.interface.read().await.clone(),
                resolver: self.handler.resolver.clone(),
                mark: self.handler.mark,
                hijack: self.handler.hijack.clone(),
                tcp_dns: Arc::new(Semaphore::new(dns::MAX_TCP_SESSIONS)),
            }),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Generation {
    state: Arc<GenerationState>,
}

struct GenerationState {
    dispatcher: Arc<Dispatcher>,
    interface: Option<OutboundInterface>,
    resolver: Resolver,
    mark: Option<SocketMark>,
    hijack: TunDnsHijack,
    tcp_dns: Arc<Semaphore>,
}

impl TunHandler for Generation {
    fn on_tcp(
        self,
        stream: TcpStream,
    ) -> TcpAction<
        impl Future<Output = ()> + Send + 'static,
        impl Future<Output = ()> + Send + 'static,
    > {
        if self
            .state
            .hijack
            .matches(stream.remote_addr(), Network::Tcp)
        {
            let Ok(permit) = self.state.tcp_dns.clone().try_acquire_owned() else {
                return TcpAction::Drop;
            };
            return TcpAction::Local(async move {
                let _permit = permit;
                if let Err(e) = dns::serve_tcp(stream, &self.state.resolver).await {
                    debug!("TUN TCP DNS session ended: {e}");
                }
            });
        }
        TcpAction::Forward(handle_inbound_stream(
            stream,
            self.state.dispatcher.clone(),
            self.state.resolver.clone(),
            self.state.interface.clone(),
            self.state.mark,
        ))
    }

    async fn run_udp(self, socket: UdpSocket) {
        handle_inbound_datagram(
            socket,
            self.state.dispatcher.clone(),
            self.state.resolver.clone(),
            self.state.interface.clone(),
            self.state.mark,
            self.state.hijack.clone(),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use futures::{SinkExt, StreamExt};
    use hickory_proto::{
        op::{Message, Query},
        rr::{Name, RecordType},
    };
    use oxi_tun::{NetStack, Packet};
    use std::time::Duration;

    async fn components(hijack: &str) -> anyhow::Result<crate::RuntimeComponents> {
        crate::setup_default_crypto_provider();
        let cwd = tempfile::tempdir()?;
        let cfg = crate::Config::Str(format!(
            "dns: {{enable: true, enhanced-mode: fake-ip, nameserver: \
             [192.0.2.53]}}\ntun: {{dns-hijack: {hijack}}}"
        ))
        .try_parse()?;
        Ok(
            crate::create_components(cwd.path().into(), "cache.db", cfg, None)
                .await?,
        )
    }

    fn syn(port: u16) -> Packet {
        use smoltcp::wire::{IpProtocol, Ipv4Packet, TcpPacket};
        let mut wire = vec![0; 40];
        let mut ip = Ipv4Packet::new_unchecked(&mut wire[..]);
        ip.set_version(4);
        ip.set_header_len(20);
        ip.set_total_len(40);
        ip.set_hop_limit(64);
        ip.set_next_header(IpProtocol::Tcp);
        ip.set_src_addr([192, 0, 2, 1].into());
        ip.set_dst_addr([192, 0, 2, 53].into());
        ip.fill_checksum();
        let (src, dst) = (ip.src_addr().into(), ip.dst_addr().into());
        let mut tcp = TcpPacket::new_unchecked(ip.payload_mut());
        tcp.set_header_len(20);
        tcp.set_src_port(40000);
        tcp.set_dst_port(port);
        tcp.set_syn(true);
        tcp.set_window_len(1024);
        tcp.fill_checksum(&src, &dst);
        Packet::new(wire)
    }

    async fn stream(port: u16) -> anyhow::Result<TcpStream> {
        let (stack, mut listener, _udp) = NetStack::new();
        let (mut input, _output) = stack.split();
        input.send(syn(port)).await?;
        tokio::time::timeout(Duration::from_secs(3), listener.next())
            .await?
            .context("no TCP stream")
    }

    #[tokio::test]
    async fn system_resolver_and_binding_snapshot_follow_component_assembly()
    -> anyhow::Result<()> {
        crate::setup_default_crypto_provider();
        let cwd = tempfile::tempdir()?;
        let cfg = crate::Config::Str("{}".into()).try_parse()?;
        let runtime =
            crate::create_components(cwd.path().into(), "cache.db", cfg, None)
                .await?;
        let host = &runtime.tun_runner.host;
        let old = host.handler().await;
        assert!(matches!(old.state.resolver, Resolver::System(_)));
        assert!(Arc::ptr_eq(
            &old.state.resolver.shared(),
            &runtime.dns_resolver
        ));
        assert!(old.state.interface.is_none());
        let interface = crate::app::net::InterfaceInfo {
            name: "snapshot".into(),
            index: 42,
            addr_v4: None,
            addr_v6: None,
            netmask_v4: None,
            netmask_v6: None,
            broadcast_v4: None,
            broadcast_v6: None,
            mac_addr: None,
        };
        *host.handler.interface.write().await =
            Some(OutboundInterface::Explicit(interface));
        let next = host.handler().await;
        assert!(
            matches!(&next.state.interface,Some(OutboundInterface::Explicit(i)) if i.index==42)
        );
        assert!(old.state.interface.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn tcp_dns_claims_capacity_before_scheduling_and_releases_on_cancel()
    -> anyhow::Result<()> {
        let runtime = components("['192.0.2.53:5353']").await?;
        let generation: Generation = runtime.tun_runner.host.handler().await;
        assert!(matches!(
            generation.clone().on_tcp(stream(53).await?),
            TcpAction::Forward(_)
        ));
        let _busy = generation
            .state
            .tcp_dns
            .try_acquire_many((dns::MAX_TCP_SESSIONS - 1).try_into()?)?;
        let (stack, mut listener, _udp) = NetStack::new();
        let (mut input, _output) = stack.split();
        input.send(syn(5353)).await?;
        let dns_stream =
            tokio::time::timeout(Duration::from_secs(3), listener.next())
                .await?
                .context("no TCP DNS stream")?;
        let TcpAction::Local(local) = generation.clone().on_tcp(dns_stream) else {
            anyhow::bail!("expected a local DNS session")
        };
        assert_eq!(generation.state.tcp_dns.available_permits(), 0);
        assert!(matches!(
            generation.clone().on_tcp(stream(5353).await?),
            TcpAction::Drop
        ));
        let mut sessions = futures::stream::FuturesUnordered::new();
        sessions.push(local);
        assert!(futures::poll!(sessions.next()).is_pending());
        assert_eq!(generation.state.tcp_dns.available_permits(), 0);
        drop(sessions);
        assert_eq!(generation.state.tcp_dns.available_permits(), 1);
        let legacy = components("true").await?;
        let generation = legacy.tun_runner.host.handler().await;
        assert!(matches!(
            generation.on_tcp(stream(53).await?),
            TcpAction::Forward(_)
        ));
        Ok(())
    }

    #[tokio::test]
    async fn udp_dns_uses_the_runtime_fake_ip_pool_and_preserves_addresses()
    -> anyhow::Result<()> {
        use crate::app::dns::resolver::InboundResolver;
        let runtime = components("['192.0.2.53:5353']").await?;
        let generation = runtime.tun_runner.host.handler().await;
        let resolver: &Resolver = &generation.state.resolver;
        assert!(matches!(resolver, Resolver::Enhanced(_)));
        assert!(Arc::ptr_eq(&resolver.shared(), &runtime.dns_resolver));
        let (stack, _tcp, udp) = NetStack::new();
        let (mut input, mut output) = stack.split();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (out, mut sent) = tokio::sync::mpsc::channel(1);
        let (mut read, mut write) = UdpSocket::new(rx, out).split();
        let mut query = Message::query();
        query.metadata.id = 714;
        query.add_query(Query::query(
            Name::from_ascii("local.example.")?,
            RecordType::A,
        ));
        let src: std::net::SocketAddr = "192.0.2.1:1234".parse()?;
        let dst: std::net::SocketAddr = "192.0.2.53:5353".parse()?;
        write.send((query.to_vec()?, src, dst).into()).await?;
        input
            .send(sent.recv().await.context("missing query")?)
            .await?;
        let reply = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::select! {
                () = generation.clone().run_udp(udp) => anyhow::bail!("UDP handler exited"),
                reply = output.next() => Ok::<_, anyhow::Error>(reply.context("stack closed")??),
            }
        }).await??;
        tx.send(reply)
            .map_err(|_| anyhow::anyhow!("client closed"))?;
        let reply = read.recv().await.context("missing reply")?;
        assert_eq!((reply.local_addr, reply.remote_addr), (dst, src));
        let answer = Message::from_vec(reply.data())?;
        assert_eq!(answer.metadata.id, 714);
        let ip = crate::app::dns::EnhancedResolver::ip_list_of_message(&answer)
            .into_iter()
            .next()
            .context("missing fake IP")?;
        assert!(resolver.is_fake_ip_range(ip).await);
        assert_eq!(
            runtime.dns_resolver.reverse_lookup(ip).await.as_deref(),
            Some("local.example")
        );
        assert_eq!(
            resolver.reverse_lookup(ip).await.as_deref(),
            Some("local.example")
        );
        Ok(())
    }
}
