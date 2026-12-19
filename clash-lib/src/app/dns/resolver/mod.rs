mod enhanced;

#[cfg(all(target_feature = "crt-static", target_env = "gnu"))]
#[path = "system_static_crt.rs"]
mod system;

#[cfg(not(all(target_feature = "crt-static", target_env = "gnu")))]
#[path = "system.rs"]
mod system;

use hickory_proto::op::Message;
use std::{net::IpAddr, sync::Arc};

pub use enhanced::EnhancedResolver;
pub use system::SystemResolver;

use super::{Config, ThreadSafeDNSResolver};
use crate::{
    Error,
    app::{net::SharedOutboundInterface, profile::ThreadSafeCacheFile},
    dns::{RuleDispatch, filters::PendingMmdb},
    proxy::utils::OutboundHandlerRegistry,
};

pub(crate) async fn new(
    cfg: Config,
    store: ThreadSafeCacheFile,
    mmdb: Option<PendingMmdb>,
    outbounds: OutboundHandlerRegistry,
    rule_dispatch: Option<Arc<RuleDispatch>>,
    interface: Option<SharedOutboundInterface>,
) -> Result<Resolver, Error> {
    Ok(if cfg.enable {
        Resolver::Enhanced(Arc::new(
            EnhancedResolver::new(
                cfg,
                store,
                mmdb,
                outbounds,
                rule_dispatch,
                interface,
            )
            .await,
        ))
    } else {
        Resolver::System(Arc::new(
            SystemResolver::new(cfg.ipv6)
                .map_err(|e| Error::DNSError(e.to_string()))?,
        ))
    })
}

#[derive(Clone)]
pub(crate) enum Resolver {
    System(Arc<SystemResolver>),
    Enhanced(Arc<EnhancedResolver>),
}

impl Resolver {
    pub(crate) fn shared(&self) -> ThreadSafeDNSResolver {
        match self {
            Self::System(r) => r.clone(),
            Self::Enhanced(r) => r.clone(),
        }
    }

    #[cfg(feature = "tun")]
    pub(crate) async fn reset_connections(&self) {
        match self {
            Self::System(_) => {}
            Self::Enhanced(r) => r.as_ref().reset_upstreams().await,
        }
    }
}

/// The operations needed before a connection is handed to an outbound.
pub(crate) trait InboundResolver: Clone + Send + Sync {
    fn fake_ip_enabled(&self) -> bool;
    fn is_fake_ip_range(&self, ip: IpAddr) -> impl Future<Output = bool> + Send;
    fn reverse_lookup(
        &self,
        ip: IpAddr,
    ) -> impl Future<Output = Option<String>> + Send;
    fn cached_for(&self, ip: IpAddr) -> impl Future<Output = Option<String>> + Send;
    fn answers_with_fake_ip(&self, host: &str) -> impl Future<Output = bool> + Send;
    fn local_response(
        &self,
        request: &Message,
    ) -> impl Future<Output = Option<Message>> + Send;
    fn exchange(
        &self,
        request: &Message,
    ) -> impl Future<Output = anyhow::Result<Message>> + Send;
}

#[cfg(feature = "tun")]
impl InboundResolver for Resolver {
    fn fake_ip_enabled(&self) -> bool {
        match self {
            Self::System(_) => false,
            Self::Enhanced(r) => r.as_ref().fake_ip_enabled(),
        }
    }

    async fn is_fake_ip_range(&self, ip: IpAddr) -> bool {
        match self {
            Self::System(_) => false,
            Self::Enhanced(r) => r.as_ref().is_fake_ip_range(ip).await,
        }
    }

    async fn reverse_lookup(&self, ip: IpAddr) -> Option<String> {
        match self {
            Self::System(_) => None,
            Self::Enhanced(r) => r.as_ref().reverse_lookup(ip).await,
        }
    }

    async fn cached_for(&self, ip: IpAddr) -> Option<String> {
        match self {
            Self::System(_) => None,
            Self::Enhanced(r) => r.as_ref().cached_for(ip).await,
        }
    }

    async fn answers_with_fake_ip(&self, host: &str) -> bool {
        match self {
            Self::System(_) => false,
            Self::Enhanced(r) => r.as_ref().answers_with_fake_ip(host).await,
        }
    }

    async fn local_response(&self, request: &Message) -> Option<Message> {
        match self {
            Self::System(_) => None,
            Self::Enhanced(r) => r.as_ref().local_response(request).await,
        }
    }

    async fn exchange(&self, request: &Message) -> anyhow::Result<Message> {
        match self {
            Self::System(r) => r.exchange_message(request).await,
            Self::Enhanced(r) => r.as_ref().exchange_message(request).await,
        }
    }
}

// Existing listeners and inbounds still accept custom ClashResolver
// implementations.
impl InboundResolver for Arc<dyn super::ClashResolver + '_> {
    fn fake_ip_enabled(&self) -> bool {
        self.as_ref().fake_ip_enabled()
    }

    async fn is_fake_ip_range(&self, ip: IpAddr) -> bool {
        self.as_ref().is_fake_ip_range(ip).await
    }

    async fn reverse_lookup(&self, ip: IpAddr) -> Option<String> {
        self.as_ref().reverse_lookup(ip).await
    }

    async fn cached_for(&self, ip: IpAddr) -> Option<String> {
        self.as_ref().cached_for(ip).await
    }

    async fn answers_with_fake_ip(&self, host: &str) -> bool {
        self.as_ref().answers_with_fake_ip(host).await
    }

    async fn local_response(&self, request: &Message) -> Option<Message> {
        self.as_ref().local_response(request).await
    }

    async fn exchange(&self, request: &Message) -> anyhow::Result<Message> {
        self.as_ref().exchange(request).await
    }
}
