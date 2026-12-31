//! Clash address/configuration adapters for Wind's TUIC protocol.
use std::{
    io,
    net::{IpAddr, SocketAddr},
};
use wind_tuic::quinn::{
    CongestionControl as WindCongestionControl, UdpRelayMode as WindUdpRelayMode,
};

use crate::{
    app::dns::{ThreadSafeDNSResolver, proxy_server_resolver},
    common::errors::ProxyError,
};

/// The configured TUIC server address, resolved to a socket address just
/// before the Wind outbound is built.
#[derive(Clone)]
pub struct ServerAddr {
    domain: String,
    port: u16,
    ip: Option<IpAddr>,
    sni: Option<String>,
}

impl ServerAddr {
    pub fn new(
        domain: String,
        port: u16,
        ip: Option<IpAddr>,
        sni: Option<String>,
    ) -> Self {
        Self {
            domain,
            port,
            ip,
            sni,
        }
    }

    pub fn server_name(&self) -> &str {
        self.sni.as_deref().unwrap_or(&self.domain)
    }

    pub async fn resolve(
        &self,
        resolver: &ThreadSafeDNSResolver,
    ) -> io::Result<SocketAddr> {
        let ip = if let Some(ip) = self.ip {
            ip
        } else if let Ok(ip) = self
            .domain
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse()
        {
            ip
        } else {
            proxy_server_resolver(resolver)
                .resolve(&self.domain, false)
                .await?
                .ok_or_else(|| ProxyError::Resolve(self.domain.clone()))?
        };
        Ok(SocketAddr::new(ip, self.port))
    }
}

#[derive(Debug, Clone, Copy)]
pub enum UdpRelayMode {
    Native,
    Quic,
}
impl From<&str> for UdpRelayMode {
    #[inline]
    fn from(s: &str) -> Self {
        if s.eq_ignore_ascii_case("native") {
            Self::Native
        } else if s.eq_ignore_ascii_case("quic") {
            Self::Quic
        } else {
            // TODO logging
            Self::Quic
        }
    }
}
impl From<UdpRelayMode> for WindUdpRelayMode {
    fn from(mode: UdpRelayMode) -> Self {
        match mode {
            UdpRelayMode::Native => Self::Native,
            UdpRelayMode::Quic => Self::Quic,
        }
    }
}

pub use crate::proxy::quic_cc::QuicCongestionProfile as CongestionControl;

impl From<&str> for CongestionControl {
    #[inline]
    fn from(s: &str) -> Self {
        Self::from_str_lossy(s)
    }
}

impl From<CongestionControl> for WindCongestionControl {
    fn from(cc: CongestionControl) -> Self {
        match cc {
            CongestionControl::Cubic => Self::Cubic,
            CongestionControl::NewReno => Self::NewReno,
            CongestionControl::Bbr1 => Self::Bbr,
            CongestionControl::Bbr3
            | CongestionControl::Bbr3Adaptive
            | CongestionControl::Bbr3LowLatency
            | CongestionControl::Bbr3HighHop => Self::Bbr3,
            CongestionControl::VivaceLoss => Self::VivaceLoss,
            CongestionControl::VivaceLatency => Self::VivaceLatency,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuic_congestion_control_maps_defaults_and_presets() {
        assert_eq!(CongestionControl::default(), CongestionControl::Bbr3);
        assert_eq!(CongestionControl::from("bbr"), CongestionControl::Bbr3);
        assert_eq!(CongestionControl::from("BBR3"), CongestionControl::Bbr3);
        assert_eq!(
            CongestionControl::from("bbr3-adaptive"),
            CongestionControl::Bbr3Adaptive
        );
        assert_eq!(
            CongestionControl::from("bbr3-low-latency"),
            CongestionControl::Bbr3LowLatency
        );
        assert_eq!(
            CongestionControl::from("bbr3-high-hop"),
            CongestionControl::Bbr3HighHop
        );
        assert_eq!(CongestionControl::from("bbr1"), CongestionControl::Bbr1);
        assert_eq!(CongestionControl::from("bbrv1"), CongestionControl::Bbr1);
        assert_eq!(
            WindCongestionControl::from(CongestionControl::from("bbr")),
            WindCongestionControl::Bbr3
        );
        assert_eq!(
            WindCongestionControl::from(CongestionControl::from("bbr1")),
            WindCongestionControl::Bbr
        );
    }
}
