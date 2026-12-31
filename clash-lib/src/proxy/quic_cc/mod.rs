//! Shared QUIC congestion control profiles and BBRv3 preset factories for
//! TUIC (`wind-quinn-proto`) and Hysteria2 (`quinn-proto 0.11`).
//!
//! Preset parameters are derived from 13-controller × 10-scenario real-QUIC
//! discrete-event evaluation across clean links, 200ms LFNs, deep bufferbloat,
//! shallow-queue CUBIC competition, 2%/5%/8% random loss, Gilbert-Elliott burst
//! loss, high-hop ECMP reordering, and dynamic mid-flight shifts.

pub mod bbr3_quinn011;

use std::{sync::Arc, time::Duration};

use crate::config::proxy::OutboundProxyProtocol;

/// High-level QUIC congestion control profile accepted by both TUIC and
/// Hysteria2 configurations (plus `experimental.quic-congestion-controller`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum QuicCongestionProfile {
    /// Standard IETF `draft-ietf-ccwg-bbr-06` BBRv3 (`loss_thresh=2%`,
    /// `beta=0.70`, `headroom=0.15`). Default for both `"bbr"` and `"bbr3"`.
    #[default]
    Bbr3,
    /// RTT-gated adaptive BBRv3 (AutoRTT12) + adaptive RFC 9002 reordering
    /// threshold: relaxes `loss_thresh=12%` / `beta=0.88` only when
    /// `latest_rtt <= min_rtt + min(0.15 * min_rtt, 15ms)` (no standing queue),
    /// snapping back to strict `2% / 0.70` under congestion.
    Bbr3Adaptive,
    /// Low-jitter interactive BBRv3 (`cwnd_gain=1.5/1.75`,
    /// `up_pacing_gain=1.15`, `headroom=0.25`, `loss_thresh=1.5%`, `beta=0.65`)
    /// for gaming / VoIP / SSH.
    Bbr3LowLatency,
    /// High-hop / ECMP multi-path reordering BBRv3: AutoRTT12 paired with
    /// transport `packet_threshold=256`, `time_threshold=1.25`.
    Bbr3HighHop,
    /// Explicit legacy BBRv1 opt-in (`"bbr1"` / `"bbrv1"`).
    Bbr1,
    /// Standard CUBIC.
    Cubic,
    /// Standard NewReno.
    NewReno,
    /// PCC Vivace (loss utility; TUIC only, falls back to BBRv3 on Hysteria2).
    VivaceLoss,
    /// PCC Vivace (latency utility; TUIC only, falls back to BBRv3 on
    /// Hysteria2).
    VivaceLatency,
}

/// Transport-layer RFC 9002 reordering/loss detection tuning associated with a
/// [`QuicCongestionProfile`].
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct TransportLossTuning {
    pub packet_threshold: Option<u32>,
    pub time_threshold: Option<f32>,
    #[cfg_attr(not(feature = "tuic"), allow(dead_code))]
    pub adaptive_packet_threshold: bool,
}

/// AutoRTT12 constants shared across TUIC (`wind-quinn-proto`) and Hysteria2
/// (`quinn-proto 0.11`).
pub const AUTO_RTT_RATIO_LIMIT: f64 = 1.15;
pub const AUTO_RTT_MAX_QUEUE_INFLATION: Duration = Duration::from_millis(15);
pub const AUTO_RTT_RELAXED_LOSS_THRESH: f64 = 0.12;
pub const AUTO_RTT_RELAXED_BETA: f64 = 0.88;
pub const AUTO_RTT_RELAXED_STARTUP_LOSS_CNT: u64 = 12;
pub const ADAPTIVE_INITIAL_WINDOW: u64 = 32 * 1024;

/// Applies `default_profile` to a TUIC or Hysteria2 proxy protocol whenever its
/// per-proxy `congestion-controller` is absent or generic `"bbr"`.
pub fn apply_default_profile_to_protocol(
    protocol: &mut OutboundProxyProtocol,
    default_profile: Option<QuicCongestionProfile>,
) {
    let Some(profile) = default_profile else {
        return;
    };
    let profile_name = profile.as_str();
    match protocol {
        #[cfg(feature = "tuic")]
        OutboundProxyProtocol::Tuic(t)
            if QuicCongestionProfile::is_generic_default_spec(
                t.congestion_controller.as_deref(),
            ) =>
        {
            t.congestion_controller = Some(profile_name.to_owned());
        }
        OutboundProxyProtocol::Hysteria2(h)
            if QuicCongestionProfile::is_generic_default_spec(
                h.congestion_controller.as_deref(),
            ) =>
        {
            h.congestion_controller = Some(profile_name.to_owned());
        }
        _ => {}
    }
}

impl QuicCongestionProfile {
    /// Parses a profile name, returning `None` for unrecognized names.
    pub fn parse_strict(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("bbr")
            || trimmed.eq_ignore_ascii_case("bbr3")
            || trimmed.eq_ignore_ascii_case("bbrv3")
        {
            Some(Self::Bbr3)
        } else if trimmed.eq_ignore_ascii_case("bbr3-adaptive")
            || trimmed.eq_ignore_ascii_case("bbr-adaptive")
            || trimmed.eq_ignore_ascii_case("adaptive")
            || trimmed.eq_ignore_ascii_case("bbr3_adaptive")
        {
            Some(Self::Bbr3Adaptive)
        } else if trimmed.eq_ignore_ascii_case("bbr3-low-latency")
            || trimmed.eq_ignore_ascii_case("bbr-low-latency")
            || trimmed.eq_ignore_ascii_case("low-latency")
            || trimmed.eq_ignore_ascii_case("lowlat")
            || trimmed.eq_ignore_ascii_case("bbr3_low_latency")
        {
            Some(Self::Bbr3LowLatency)
        } else if trimmed.eq_ignore_ascii_case("bbr3-high-hop")
            || trimmed.eq_ignore_ascii_case("bbr-high-hop")
            || trimmed.eq_ignore_ascii_case("high-hop")
            || trimmed.eq_ignore_ascii_case("highhop")
            || trimmed.eq_ignore_ascii_case("bbr3_high_hop")
        {
            Some(Self::Bbr3HighHop)
        } else if trimmed.eq_ignore_ascii_case("bbr1")
            || trimmed.eq_ignore_ascii_case("bbrv1")
        {
            Some(Self::Bbr1)
        } else if trimmed.eq_ignore_ascii_case("cubic") {
            Some(Self::Cubic)
        } else if trimmed.eq_ignore_ascii_case("new_reno")
            || trimmed.eq_ignore_ascii_case("newreno")
            || trimmed.eq_ignore_ascii_case("reno")
        {
            Some(Self::NewReno)
        } else if trimmed.eq_ignore_ascii_case("vivace-loss")
            || trimmed.eq_ignore_ascii_case("vivace_loss")
        {
            Some(Self::VivaceLoss)
        } else if trimmed.eq_ignore_ascii_case("vivace-latency")
            || trimmed.eq_ignore_ascii_case("vivace_latency")
        {
            Some(Self::VivaceLatency)
        } else {
            None
        }
    }

    /// Parses a profile name, logging a warning and falling back to
    /// [`Self::Bbr3`] if unknown.
    pub fn from_str_lossy(s: &str) -> Self {
        Self::parse_strict(s).unwrap_or_else(|| {
            tracing::warn!(
                "Unknown QUIC congestion controller '{s}', falling back to bbr3"
            );
            Self::default()
        })
    }

    /// Returns `true` when a per-proxy config string is absent or generic
    /// `"bbr"` so `experimental.quic-congestion-controller` can supply a
    /// global default without overriding explicit per-proxy choices.
    pub fn is_generic_default_spec(raw: Option<&str>) -> bool {
        match raw.map(str::trim) {
            None | Some("") => true,
            Some(s) => s.eq_ignore_ascii_case("bbr"),
        }
    }

    /// Canonical kebab-case profile name.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bbr3 => "bbr3",
            Self::Bbr3Adaptive => "bbr3-adaptive",
            Self::Bbr3LowLatency => "bbr3-low-latency",
            Self::Bbr3HighHop => "bbr3-high-hop",
            Self::Bbr1 => "bbr1",
            Self::Cubic => "cubic",
            Self::NewReno => "new_reno",
            Self::VivaceLoss => "vivace-loss",
            Self::VivaceLatency => "vivace-latency",
        }
    }

    /// Transport-layer RFC 9002 reordering/loss detection overrides for this
    /// profile.
    pub fn transport_loss_tuning(self) -> TransportLossTuning {
        match self {
            Self::Bbr3Adaptive => TransportLossTuning {
                packet_threshold: None,
                time_threshold: None,
                adaptive_packet_threshold: true,
            },
            Self::Bbr3HighHop => TransportLossTuning {
                packet_threshold: Some(256),
                time_threshold: Some(1.25),
                adaptive_packet_threshold: true,
            },
            _ => TransportLossTuning::default(),
        }
    }

    /// Builds a custom `wind-quinn-proto` congestion controller factory when
    /// this profile requires tuned BBRv3 parameters; returns `None` when
    /// `wind-tuic`'s built-in factory already matches exactly.
    #[cfg(feature = "tuic")]
    pub fn build_wind_controller_factory(
        self,
    ) -> Option<Arc<dyn wind_quinn_proto::congestion::ControllerFactory + Send + Sync>>
    {
        use wind_quinn_proto::congestion::{Bbr3Config, RttGatedLossConfig};

        match self {
            Self::Bbr3Adaptive | Self::Bbr3HighHop => {
                let mut cfg = Bbr3Config::default();
                cfg.initial_window(ADAPTIVE_INITIAL_WINDOW)
                    .rtt_gated_loss_relaxation(RttGatedLossConfig {
                        rtt_ratio_limit: AUTO_RTT_RATIO_LIMIT,
                        max_queue_inflation: AUTO_RTT_MAX_QUEUE_INFLATION,
                        relaxed_loss_thresh: AUTO_RTT_RELAXED_LOSS_THRESH,
                        relaxed_beta: AUTO_RTT_RELAXED_BETA,
                        relaxed_startup_full_loss_cnt:
                            AUTO_RTT_RELAXED_STARTUP_LOSS_CNT,
                    });
                Some(Arc::new(cfg))
            }
            Self::Bbr3LowLatency => {
                let mut cfg = Bbr3Config::default();
                cfg.default_cwnd_gain(1.5)
                    .probe_bw_up_cwnd_gain(1.75)
                    .probe_bw_up_pacing_gain(1.15)
                    .headroom(0.25)
                    .loss_thresh(0.015)
                    .beta(0.65);
                Some(Arc::new(cfg))
            }
            _ => None,
        }
    }

    /// Builds a `quinn-proto 0.11` congestion controller instance (used by
    /// Hysteria2 as its initial / non-Brutal fallback controller).
    pub fn build_quinn011_controller(
        self,
        now: std::time::Instant,
        current_mtu: u16,
    ) -> Box<dyn quinn_proto::congestion::Controller> {
        use quinn_proto::congestion::{
            Bbr, BbrConfig, ControllerFactory, CubicConfig, NewRenoConfig,
        };

        match self {
            Self::Bbr3 => Box::new(bbr3_quinn011::Bbr3Quinn011::new(
                Arc::new(bbr3_quinn011::Bbr3Quinn011Config::standard()),
                current_mtu,
            )),
            Self::Bbr3Adaptive | Self::Bbr3HighHop => {
                Box::new(bbr3_quinn011::Bbr3Quinn011::new(
                    Arc::new(bbr3_quinn011::Bbr3Quinn011Config::adaptive()),
                    current_mtu,
                ))
            }
            Self::Bbr3LowLatency => Box::new(bbr3_quinn011::Bbr3Quinn011::new(
                Arc::new(bbr3_quinn011::Bbr3Quinn011Config::low_latency()),
                current_mtu,
            )),
            Self::Bbr1 => {
                Box::new(Bbr::new(Arc::new(BbrConfig::default()), current_mtu))
            }
            Self::Cubic => Arc::new(CubicConfig::default()).build(now, current_mtu),
            Self::NewReno => {
                Arc::new(NewRenoConfig::default()).build(now, current_mtu)
            }
            Self::VivaceLoss | Self::VivaceLatency => {
                tracing::warn!(
                    "Hysteria2 does not support {}, falling back to bbr3",
                    self.as_str()
                );
                Box::new(bbr3_quinn011::Bbr3Quinn011::new(
                    Arc::new(bbr3_quinn011::Bbr3Quinn011Config::standard()),
                    current_mtu,
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_parsing_and_transport_tuning() {
        assert_eq!(
            QuicCongestionProfile::default(),
            QuicCongestionProfile::Bbr3
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("bbr"),
            Some(QuicCongestionProfile::Bbr3)
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("BBR3"),
            Some(QuicCongestionProfile::Bbr3)
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("bbr3-adaptive"),
            Some(QuicCongestionProfile::Bbr3Adaptive)
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("adaptive"),
            Some(QuicCongestionProfile::Bbr3Adaptive)
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("bbr3-low-latency"),
            Some(QuicCongestionProfile::Bbr3LowLatency)
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("low-latency"),
            Some(QuicCongestionProfile::Bbr3LowLatency)
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("bbr3-high-hop"),
            Some(QuicCongestionProfile::Bbr3HighHop)
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("bbr1"),
            Some(QuicCongestionProfile::Bbr1)
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("bbrv1"),
            Some(QuicCongestionProfile::Bbr1)
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("cubic"),
            Some(QuicCongestionProfile::Cubic)
        );
        assert_eq!(
            QuicCongestionProfile::parse_strict("new_reno"),
            Some(QuicCongestionProfile::NewReno)
        );
        assert_eq!(QuicCongestionProfile::parse_strict("unknown"), None);
        assert_eq!(
            QuicCongestionProfile::from_str_lossy("unknown"),
            QuicCongestionProfile::Bbr3
        );

        let std_t = QuicCongestionProfile::Bbr3.transport_loss_tuning();
        assert!(!std_t.adaptive_packet_threshold);
        assert_eq!(std_t.packet_threshold, None);

        let adapt_t = QuicCongestionProfile::Bbr3Adaptive.transport_loss_tuning();
        assert!(adapt_t.adaptive_packet_threshold);
        assert_eq!(adapt_t.packet_threshold, None);

        let hop_t = QuicCongestionProfile::Bbr3HighHop.transport_loss_tuning();
        assert!(hop_t.adaptive_packet_threshold);
        assert_eq!(hop_t.packet_threshold, Some(256));
        assert_eq!(hop_t.time_threshold, Some(1.25));

        assert!(QuicCongestionProfile::is_generic_default_spec(None));
        assert!(QuicCongestionProfile::is_generic_default_spec(Some("bbr")));
        assert!(QuicCongestionProfile::is_generic_default_spec(Some(
            " BBR "
        )));
        assert!(!QuicCongestionProfile::is_generic_default_spec(Some(
            "bbr3"
        )));
        assert!(!QuicCongestionProfile::is_generic_default_spec(Some(
            "cubic"
        )));
        assert!(!QuicCongestionProfile::is_generic_default_spec(Some(
            "bbr1"
        )));
    }

    #[cfg(feature = "tuic")]
    #[test]
    fn wind_adaptive_packet_threshold_escalates_on_reordering_only() {
        use bytes::BytesMut;
        use std::{
            collections::VecDeque,
            net::{IpAddr, Ipv4Addr, SocketAddr},
            time::Instant,
        };
        use wind_quinn_proto::{
            ClientConfig, Connection, ConnectionHandle, DatagramEvent, Dir,
            Endpoint, EndpointConfig, ServerConfig, TransportConfig,
            crypto::rustls::{QuicClientConfig, QuicServerConfig},
        };

        crate::setup_default_crypto_provider();
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
            .unwrap();
        let cert_der = cert.cert.der().clone();
        let key_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
            cert.signing_key.serialize_der().into(),
        );

        let server_tls = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der.clone()], key_der)
            .unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert_der).unwrap();
        let client_tls = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();

        let make_pair = |adaptive: bool| {
            let mut client_transport = TransportConfig::default();
            if let Some(cc) =
                QuicCongestionProfile::Bbr3Adaptive.build_wind_controller_factory()
            {
                client_transport.congestion_controller_factory(cc);
            }
            client_transport.adaptive_packet_threshold(adaptive);
            let mut cli_cfg = ClientConfig::new(Arc::new(
                QuicClientConfig::try_from(client_tls.clone()).unwrap(),
            ));
            cli_cfg.transport_config(Arc::new(client_transport));

            let srv_cfg = ServerConfig::with_crypto(Arc::new(
                QuicServerConfig::try_from(server_tls.clone()).unwrap(),
            ));
            let cli_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 10001);
            let srv_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 10002);
            let mut cli_ep =
                Endpoint::new(Arc::new(EndpointConfig::default()), None, true);
            let srv_ep = Endpoint::new(
                Arc::new(EndpointConfig::default()),
                Some(Arc::new(srv_cfg)),
                true,
            );
            let now = Instant::now();
            let (ch, cli_conn) =
                cli_ep.connect(now, cli_cfg, srv_addr, "localhost").unwrap();
            (cli_ep, ch, cli_conn, cli_addr, srv_ep, srv_addr, now)
        };

        let drive_pair = |cli_ep: &mut Endpoint,
                          ch: ConnectionHandle,
                          cli_conn: &mut Connection,
                          cli_addr: SocketAddr,
                          srv_ep: &mut Endpoint,
                          srv_conn: &mut Option<(ConnectionHandle, Connection)>,
                          srv_addr: SocketAddr,
                          now: &mut Instant,
                          hold_first_c2s: bool,
                          held_out: &mut Vec<Vec<u8>>| {
            let mut c2s = VecDeque::<Vec<u8>>::new();
            let mut s2c = VecDeque::<Vec<u8>>::new();
            let mut buf = Vec::with_capacity(65536);

            for _ in 0..40 {
                let mut progress = false;
                while let Some(ev) = cli_conn.poll_endpoint_events() {
                    if let Some(cev) = cli_ep.handle_event(ch, ev) {
                        cli_conn.handle_event(cev);
                    }
                }
                while let Some(tx) = cli_conn.poll_transmit(*now, 1, &mut buf) {
                    c2s.push_back(buf[..tx.size].to_vec());
                    buf.clear();
                    progress = true;
                }
                while let Some(pkt) = c2s.pop_front() {
                    if hold_first_c2s && held_out.is_empty() {
                        held_out.push(pkt);
                        continue;
                    }
                    let mut resp = Vec::new();
                    if let Some(ev) = srv_ep.handle(
                        *now,
                        cli_addr,
                        None,
                        None,
                        BytesMut::from(pkt.as_slice()),
                        &mut resp,
                    ) {
                        match ev {
                            DatagramEvent::NewConnection(inc) => {
                                let mut abuf = Vec::new();
                                if let Ok((sh, sc)) =
                                    srv_ep.accept(inc, *now, &mut abuf, None)
                                {
                                    *srv_conn = Some((sh, sc));
                                }
                            }
                            DatagramEvent::ConnectionEvent(_, cev) => {
                                if let Some((_, sc)) = srv_conn.as_mut() {
                                    sc.handle_event(cev);
                                }
                            }
                            DatagramEvent::Response(tx) => {
                                s2c.push_back(resp[..tx.size].to_vec());
                            }
                        }
                    }
                    progress = true;
                }
                if let Some((sh, sc)) = srv_conn.as_mut() {
                    while let Some(ev) = sc.poll_endpoint_events() {
                        if let Some(cev) = srv_ep.handle_event(*sh, ev) {
                            sc.handle_event(cev);
                        }
                    }
                    while let Some(tx) = sc.poll_transmit(*now, 1, &mut buf) {
                        s2c.push_back(buf[..tx.size].to_vec());
                        buf.clear();
                        progress = true;
                    }
                }
                while let Some(pkt) = s2c.pop_front() {
                    let mut resp = Vec::new();
                    if let Some(DatagramEvent::ConnectionEvent(_, cev)) = cli_ep
                        .handle(
                            *now,
                            srv_addr,
                            None,
                            None,
                            BytesMut::from(pkt.as_slice()),
                            &mut resp,
                        )
                    {
                        cli_conn.handle_event(cev);
                    }
                    progress = true;
                }
                while cli_conn.poll().is_some() {}
                if let Some((_, sc)) = srv_conn.as_mut() {
                    while sc.poll().is_some() {}
                }
                if !progress {
                    break;
                }
                *now += Duration::from_millis(5);
            }
        };

        // Case 1: Genuine drop (no late arrival) -> stays at fast 3-packet
        // threshold.
        {
            let (
                mut cli_ep,
                ch,
                mut cli_conn,
                cli_addr,
                mut srv_ep,
                srv_addr,
                mut now,
            ) = make_pair(true);
            let mut srv_conn = None;
            let mut held = Vec::new();
            drive_pair(
                &mut cli_ep,
                ch,
                &mut cli_conn,
                cli_addr,
                &mut srv_ep,
                &mut srv_conn,
                srv_addr,
                &mut now,
                false,
                &mut held,
            );
            let sid = cli_conn.streams().open(Dir::Uni).unwrap();
            cli_conn.send_stream(sid).write(&[1u8; 8000]).unwrap();
            drive_pair(
                &mut cli_ep,
                ch,
                &mut cli_conn,
                cli_addr,
                &mut srv_ep,
                &mut srv_conn,
                srv_addr,
                &mut now,
                true,
                &mut held,
            );
            assert!(!held.is_empty());
            assert_eq!(cli_conn.effective_packet_threshold(), 3);
        }

        // Case 2: Out-of-order late arrival -> escalates adaptive
        // packet_threshold into 16..=256.
        {
            let (
                mut cli_ep,
                ch,
                mut cli_conn,
                cli_addr,
                mut srv_ep,
                srv_addr,
                mut now,
            ) = make_pair(true);
            let mut srv_conn = None;
            let mut held = Vec::new();
            drive_pair(
                &mut cli_ep,
                ch,
                &mut cli_conn,
                cli_addr,
                &mut srv_ep,
                &mut srv_conn,
                srv_addr,
                &mut now,
                false,
                &mut held,
            );
            let sid = cli_conn.streams().open(Dir::Uni).unwrap();
            cli_conn.send_stream(sid).write(&[2u8; 8000]).unwrap();
            drive_pair(
                &mut cli_ep,
                ch,
                &mut cli_conn,
                cli_addr,
                &mut srv_ep,
                &mut srv_conn,
                srv_addr,
                &mut now,
                true,
                &mut held,
            );
            assert!(!held.is_empty());
            // Deliver the delayed packet out of order so the server ACKs it
            for pkt in held.drain(..) {
                let mut resp = Vec::new();
                if let Some(DatagramEvent::ConnectionEvent(_, cev)) = srv_ep.handle(
                    now,
                    cli_addr,
                    None,
                    None,
                    BytesMut::from(pkt.as_slice()),
                    &mut resp,
                ) && let Some((_, sc)) = srv_conn.as_mut()
                {
                    sc.handle_event(cev);
                }
            }
            cli_conn.send_stream(sid).write(&[3u8; 2000]).unwrap();
            drive_pair(
                &mut cli_ep,
                ch,
                &mut cli_conn,
                cli_addr,
                &mut srv_ep,
                &mut srv_conn,
                srv_addr,
                &mut now,
                false,
                &mut held,
            );
            let updated = cli_conn.effective_packet_threshold();
            assert!(
                (16..=256).contains(&updated),
                "expected adaptive packet_threshold in 16..=256 after reordering, \
                 got {updated}"
            );
        }
    }

    /// Drives a real `wind_quinn_proto::Connection` with `Bbr3Config` across a
    /// quantized 15.625ms OS timer (default Windows Tokio tick) vs a 1ms timer,
    /// verifying that BBRv3 reaches near-line-rate throughput on both instead
    /// of stalling at `send_quantum / 15.6ms`.
    #[cfg(feature = "tuic")]
    #[test]
    fn wind_bbr3_keeps_throughput_on_windows_15ms_timer() {
        use bytes::BytesMut;
        use std::{
            cmp::Reverse,
            collections::BinaryHeap,
            net::{IpAddr, Ipv4Addr, SocketAddr},
            time::Instant,
        };
        use wind_quinn_proto::{
            ClientConfig, Connection, ConnectionHandle, DatagramEvent, Dir,
            Endpoint, EndpointConfig, ServerConfig, TransportConfig,
            congestion::Bbr3Config,
            crypto::rustls::{QuicClientConfig, QuicServerConfig},
        };

        #[derive(Eq, PartialEq)]
        struct WirePkt {
            arrival: Instant,
            seq: u64,
            to_server: bool,
            data: Vec<u8>,
        }
        impl Ord for WirePkt {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                self.arrival
                    .cmp(&other.arrival)
                    .then_with(|| self.seq.cmp(&other.seq))
            }
        }
        impl PartialOrd for WirePkt {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }

        crate::setup_default_crypto_provider();
        let cert =
            rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
                .unwrap();
        let cert_der = cert.cert.der().clone();
        let key_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
            cert.signing_key.serialize_der().into(),
        );
        let server_tls = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der.clone()], key_der)
            .unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert_der).unwrap();
        let client_tls = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();

        let sim_goodput_mbps = |timer_tick: Duration| -> f64 {
            let mut transport = TransportConfig::default();
            transport
                .congestion_controller_factory(Arc::new(Bbr3Config::default()))
                .stream_receive_window(8u32.saturating_mul(1024 * 1024).into())
                .receive_window(16u32.saturating_mul(1024 * 1024).into())
                .send_window(16 * 1024 * 1024);
            let t = Arc::new(transport);
            let mut cli_cfg = ClientConfig::new(Arc::new(
                QuicClientConfig::try_from(client_tls.clone()).unwrap(),
            ));
            cli_cfg.transport_config(t.clone());
            let mut srv_cfg = ServerConfig::with_crypto(Arc::new(
                QuicServerConfig::try_from(server_tls.clone()).unwrap(),
            ));
            srv_cfg.transport_config(t);

            let cli_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 20001);
            let srv_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 20002);
            let mut cli_ep =
                Endpoint::new(Arc::new(EndpointConfig::default()), None, true);
            let mut srv_ep = Endpoint::new(
                Arc::new(EndpointConfig::default()),
                Some(Arc::new(srv_cfg)),
                true,
            );
            let t0 = Instant::now();
            let mut now = t0;
            let (ch, mut cli_conn) = cli_ep
                .connect(now, cli_cfg, srv_addr, "localhost")
                .unwrap();
            let mut srv_conn: Option<(ConnectionHandle, Connection)> = None;
            let mut wire = BinaryHeap::<Reverse<WirePkt>>::new();
            let mut seq = 0u64;
            let mut fwd_free_at = t0;
            let one_way = Duration::from_millis(80); // 160ms RTT LFN
            let rate_bps = 80_000_000.0; // 80 Mbps
            let chunk = vec![0xABu8; 64 * 1024];
            let mut cli_sid = None;
            let mut srv_sid = None;
            let mut start_tx: Option<Instant> = None;
            let mut delivered = 0u64;
            let mut buf = Vec::with_capacity(65536);

            let quantize = |requested: Instant| -> Instant {
                let tick_ns = timer_tick.as_nanos();
                if tick_ns == 0 {
                    return requested;
                }
                let rel = requested.saturating_duration_since(t0).as_nanos();
                let k = rel.div_ceil(tick_ns).max(1);
                t0 + Duration::from_nanos((k * tick_ns) as u64)
            };

            let mut cli_timer: Option<Instant> = None;
            let mut srv_timer: Option<Instant> = None;

            for _ in 0..250_000 {
                while let Some(Reverse(top)) = wire.peek() {
                    if top.arrival > now {
                        break;
                    }
                    let pkt = wire.pop().unwrap().0;
                    let mut resp = Vec::new();
                    if pkt.to_server {
                        if let Some(ev) = srv_ep.handle(
                            now,
                            cli_addr,
                            None,
                            None,
                            BytesMut::from(pkt.data.as_slice()),
                            &mut resp,
                        ) {
                            match ev {
                                DatagramEvent::NewConnection(inc) => {
                                    let mut ab = Vec::new();
                                    if let Ok((sh, sc)) =
                                        srv_ep.accept(inc, now, &mut ab, None)
                                    {
                                        srv_conn = Some((sh, sc));
                                    }
                                }
                                DatagramEvent::ConnectionEvent(_, cev) => {
                                    if let Some((_, sc)) = srv_conn.as_mut() {
                                        sc.handle_event(cev);
                                    }
                                }
                                DatagramEvent::Response(tx) => {
                                    seq += 1;
                                    wire.push(Reverse(WirePkt {
                                        arrival: now + one_way,
                                        seq,
                                        to_server: false,
                                        data: resp[..tx.size].to_vec(),
                                    }));
                                }
                            }
                        }
                    } else if let Some(DatagramEvent::ConnectionEvent(_, cev)) =
                        cli_ep.handle(
                            now,
                            srv_addr,
                            None,
                            None,
                            BytesMut::from(pkt.data.as_slice()),
                            &mut resp,
                        )
                    {
                        cli_conn.handle_event(cev);
                    }
                }

                if cli_timer.is_some_and(|t| t <= now) {
                    cli_conn.handle_timeout(now);
                }
                if srv_timer.is_some_and(|t| t <= now)
                    && let Some((_, sc)) = srv_conn.as_mut()
                {
                    sc.handle_timeout(now);
                }

                while cli_conn.poll().is_some() {}
                if cli_sid.is_none() {
                    cli_sid = cli_conn.streams().open(Dir::Uni);
                }
                if let Some(sid) = cli_sid {
                    let mut s = cli_conn.send_stream(sid);
                    while matches!(s.write(&chunk), Ok(n) if n > 0) {}
                }
                if let Some((_, sc)) = srv_conn.as_mut() {
                    while sc.poll().is_some() {}
                    if srv_sid.is_none() {
                        srv_sid = sc.streams().accept(Dir::Uni);
                    }
                    if let Some(sid) = srv_sid {
                        if start_tx.is_none() {
                            start_tx = Some(now);
                        }
                        let mut r = sc.recv_stream(sid);
                        if let Ok(mut chs) = r.read(true) {
                            while let Ok(Some(c)) = chs.next(65536) {
                                delivered += c.bytes.len() as u64;
                            }
                        }
                    }
                }

                if let Some(t_begin) = start_tx
                    && now.saturating_duration_since(t_begin)
                        >= Duration::from_secs(6)
                {
                    break;
                }

                while let Some(ev) = cli_conn.poll_endpoint_events() {
                    if let Some(cev) = cli_ep.handle_event(ch, ev) {
                        cli_conn.handle_event(cev);
                    }
                }
                while let Some(tx) = cli_conn.poll_transmit(now, 1, &mut buf) {
                    let pkt_data = buf[..tx.size].to_vec();
                    buf.clear();
                    let ser = Duration::from_secs_f64(
                        (pkt_data.len() as f64 * 8.0) / rate_bps,
                    );
                    let dep = fwd_free_at.max(now) + ser;
                    fwd_free_at = dep;
                    seq += 1;
                    wire.push(Reverse(WirePkt {
                        arrival: dep + one_way,
                        seq,
                        to_server: true,
                        data: pkt_data,
                    }));
                }
                cli_timer = cli_conn.poll_timeout().map(quantize);

                if let Some((sh, sc)) = srv_conn.as_mut() {
                    while let Some(ev) = sc.poll_endpoint_events() {
                        if let Some(cev) = srv_ep.handle_event(*sh, ev) {
                            sc.handle_event(cev);
                        }
                    }
                    while let Some(tx) = sc.poll_transmit(now, 1, &mut buf) {
                        let pkt_data = buf[..tx.size].to_vec();
                        buf.clear();
                        seq += 1;
                        wire.push(Reverse(WirePkt {
                            arrival: now + one_way,
                            seq,
                            to_server: false,
                            data: pkt_data,
                        }));
                    }
                    srv_timer = sc.poll_timeout();
                }

                let next = [wire.peek().map(|p| p.0.arrival), cli_timer, srv_timer]
                    .into_iter()
                    .flatten()
                    .min();
                match next {
                    Some(t) => now = t.max(now),
                    None => break,
                }
            }

            let secs = start_tx
                .map(|t| now.saturating_duration_since(t).as_secs_f64())
                .unwrap_or(1.0)
                .max(0.001);
            (delivered as f64 * 8.0) / (secs * 1_000_000.0)
        };

        let sub_ms = sim_goodput_mbps(Duration::from_millis(1));
        let win_15ms = sim_goodput_mbps(Duration::from_micros(15_625));
        assert!(
            sub_ms >= 50.0,
            "1ms timer BBRv3 80M/160ms goodput too low: {sub_ms:.1} Mbps"
        );
        assert!(
            win_15ms >= 50.0,
            "15.625ms Windows timer BBRv3 80M/160ms goodput regressed: \
             {win_15ms:.1} Mbps (1ms was {sub_ms:.1} Mbps)"
        );
    }
}
