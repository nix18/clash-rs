use crate::config::config::TunConfig;
use ipnet::{IpNet, Ipv4Net, Ipv6Net};
#[cfg(any(windows, target_os = "linux", test))]
use std::net::IpAddr;

/// The system policies only redirect port 53. Other ports can still be
/// intercepted when ordinary routes deliver them to the stack.
#[cfg(any(windows, target_os = "linux", test))]
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum DnsRoutes {
    #[default]
    Disabled,
    Udp53,
    Destinations(Vec<IpAddr>),
}

#[cfg(windows)]
#[derive(Clone)]
pub(super) enum AdapterDns {
    Disabled,
    Servers(Vec<IpAddr>),
}

#[derive(Clone, Default)]
#[cfg_attr(
    any(
        target_os = "ios",
        target_os = "tvos",
        target_os = "android",
        target_env = "ohos"
    ),
    allow(
        dead_code,
        reason = "external fd platforms do not configure device addresses or MTU"
    )
)]
pub(crate) struct TunOptions {
    pub enable: bool,
    pub stack: Option<String>,
    pub device_id: String,
    pub route_all: bool,
    pub routes: Vec<IpNet>,
    pub gateway: Ipv4Net,
    pub gateway_v6: Option<Ipv6Net>,
    pub mtu: Option<u16>,
    #[cfg(target_os = "linux")]
    pub so_mark: Option<u32>,
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    pub route_table: u32,
    #[cfg(any(windows, target_os = "linux", test))]
    pub(super) dns_routes: DnsRoutes,
    #[cfg(windows)]
    pub(super) dns_mode: Option<AdapterDns>,
    #[cfg(windows)]
    pub intercept_dns: bool,
    #[cfg(windows)]
    pub strict_route: bool,
    #[cfg(windows)]
    pub strict_route_ipv6_exclusions: Vec<Ipv6Net>,
    #[cfg(windows)]
    pub auto_route: bool,
}

impl From<TunConfig> for TunOptions {
    fn from(cfg: TunConfig) -> Self {
        #[cfg(any(windows, target_os = "linux", test))]
        use crate::config::config::TunDnsHijack;
        Self {
            enable: cfg.enable,
            stack: cfg.stack.map(|s| format!("{s:?}")),
            device_id: cfg.device_id,
            route_all: cfg.route_all,
            routes: cfg.routes,
            gateway: cfg.gateway,
            gateway_v6: cfg.gateway_v6,
            mtu: cfg.mtu,
            #[cfg(target_os = "linux")]
            so_mark: cfg.so_mark.map(u32::from),
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            route_table: cfg.route_table,
            #[cfg(any(windows, target_os = "linux", test))]
            dns_routes: match &cfg.dns_interception {
                TunDnsHijack::Disabled => DnsRoutes::Disabled,
                TunDnsHijack::Udp53 => DnsRoutes::Udp53,
                TunDnsHijack::Destinations(targets) => DnsRoutes::Destinations(
                    targets
                        .iter()
                        .filter(|t| {
                            t.port() == 53
                                && (t.ip().is_unspecified()
                                    || **t == std::net::SocketAddr::new(t.ip(), 53))
                        })
                        .map(|t| t.ip())
                        .collect(),
                ),
            },
            #[cfg(windows)]
            dns_mode: cfg.dns_mode.map(|mode| {
                use crate::config::{config::tun_dns_servers, def::TunDnsMode};
                match mode {
                    TunDnsMode::Disabled => AdapterDns::Disabled,
                    TunDnsMode::Auto | TunDnsMode::Hijack | TunDnsMode::Native => {
                        AdapterDns::Servers(
                            tun_dns_servers(cfg.gateway, cfg.gateway_v6).collect(),
                        )
                    }
                }
            }),
            #[cfg(windows)]
            intercept_dns: cfg.dns_interception.is_enabled(),
            #[cfg(windows)]
            strict_route: cfg.strict_route,
            #[cfg(windows)]
            strict_route_ipv6_exclusions: cfg.strict_route_ipv6_exclusions,
            #[cfg(windows)]
            auto_route: cfg.auto_route,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Network;

    #[test]
    fn routing_only_captures_intercepted_port_53_destinations() -> anyhow::Result<()>
    {
        let cfg = crate::Config::Str(
            "dns: {enable: true, nameserver: [192.0.2.53]}\ntun: {gateway: \
             198.18.0.1/24, dns-hijack: ['192.0.2.53:5353','192.0.2.54:53']}"
                .into(),
        )
        .try_parse_strict()?
        .tun;
        for network in [Network::Tcp, Network::Udp] {
            assert!(
                cfg.dns_interception
                    .matches("192.0.2.53:5353".parse()?, network)
            );
            assert!(
                !cfg.dns_interception
                    .matches("192.0.2.53:53".parse()?, network)
            );
        }
        let opts = TunOptions::from(cfg);
        assert_eq!(
            opts.dns_routes,
            DnsRoutes::Destinations(vec![
                "192.0.2.54".parse()?,
                "198.18.0.2".parse()?
            ])
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn strict_route_keeps_exclusions_without_an_ipv6_gateway() -> anyhow::Result<()>
    {
        let cfg = crate::Config::Str(
            "tun: {enable: true, strict-route: true, route-exclude-address: \
             ['192.0.2.0/24', '2001:db8::/32']}"
                .into(),
        )
        .try_parse_strict()?;
        let options = TunOptions::from(cfg.tun);
        assert!(options.strict_route);
        assert!(options.gateway_v6.is_none());
        assert_eq!(
            options.strict_route_ipv6_exclusions,
            ["2001:db8::/32".parse::<Ipv6Net>()?]
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_explicit_zero_mark_survives_conversion() {
        for mark in [None, Some(0u32), Some(1234)] {
            let cfg = TunConfig {
                so_mark: mark.map(Into::into),
                ..Default::default()
            };
            assert_eq!(TunOptions::from(cfg).so_mark, mark);
        }
    }
}
