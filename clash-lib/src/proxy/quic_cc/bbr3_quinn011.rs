//! IETF `draft-ietf-ccwg-bbr-06` BBRv3 congestion controller adapted to
//! `quinn-proto 0.11`'s `Controller` trait (used by Hysteria2 when Brutal
//! bandwidth is not negotiated).
//!
//! Includes dual short-term/long-term inflight & bandwidth bounds, headroom in
//! Cruise/ProbeRTT, Startup high-loss exit, and optional RTT-gated adaptive
//! non-congestive loss relaxation (`AutoRTT12`).

use std::{
    any::Any,
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

use quinn_proto::{
    RttEstimator,
    congestion::{Controller, ControllerFactory, ControllerMetrics},
};

use super::{
    ADAPTIVE_INITIAL_WINDOW, AUTO_RTT_MAX_QUEUE_INFLATION, AUTO_RTT_RATIO_LIMIT,
    AUTO_RTT_RELAXED_BETA, AUTO_RTT_RELAXED_LOSS_THRESH,
    AUTO_RTT_RELAXED_STARTUP_LOSS_CNT,
};

const BASE_DATAGRAM_SIZE: u64 = 1200;
const MIN_MAX_DATAGRAM_SIZE: u16 = 1200;
const MAX_DATAGRAM_SIZE: u64 = 65527;
const MAX_TRACKED_PACKETS: usize = 8192;

const STARTUP_PACING_GAIN: f64 = 2.773;
const DRAIN_PACING_GAIN: f64 = 0.5;
const DEFAULT_PACING_GAIN: f64 = 1.0;
const PROBE_BW_DOWN_PACING_GAIN: f64 = 0.9;
const PROBE_BW_UP_PACING_GAIN: f64 = 1.25;
const DEFAULT_CWND_GAIN: f64 = 2.0;
const PROBE_BW_UP_CWND_GAIN: f64 = 2.25;
const PROBE_RTT_CWND_GAIN: f64 = 0.5;
const PACING_MARGIN_PERCENT: f64 = 1.0;

const LOSS_THRESH: f64 = 0.02;
const BETA: f64 = 0.7;
const HEADROOM: f64 = 0.15;
const FULL_BW_GROWTH: f64 = 1.25;
const MAX_FULL_BW_COUNT: u64 = 3;
const STARTUP_FULL_LOSS_CNT: u64 = 6;
const MIN_RTT_FILTER_LEN: Duration = Duration::from_secs(10);
const PROBE_RTT_INTERVAL: Duration = Duration::from_secs(5);
const PROBE_RTT_DURATION: Duration = Duration::from_millis(200);
const MIN_PROBE_WAIT_MS: u64 = 2000;
const MAX_ADDED_PROBE_WAIT_MS: u64 = 1000;
const MAX_LONG_TERM_PROBE_UP_ROUNDS: u32 = 30;

/// RTT-gated adaptive non-congestive loss relaxation parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RttGatedLossConfig {
    pub rtt_ratio_limit: f64,
    pub max_queue_inflation: Duration,
    pub relaxed_loss_thresh: f64,
    pub relaxed_beta: f64,
    pub relaxed_startup_full_loss_cnt: u64,
}

/// Configuration for [`Bbr3Quinn011`].
#[derive(Debug, Clone)]
pub struct Bbr3Quinn011Config {
    pub initial_window: u64,
    pub default_cwnd_gain: f64,
    pub probe_bw_up_cwnd_gain: f64,
    pub probe_bw_up_pacing_gain: f64,
    pub loss_thresh: f64,
    pub beta: f64,
    pub headroom: f64,
    pub startup_full_loss_cnt: u64,
    pub rtt_gated_loss: Option<RttGatedLossConfig>,
}

impl Bbr3Quinn011Config {
    pub fn standard() -> Self {
        Self {
            initial_window: 14720
                .clamp(2 * BASE_DATAGRAM_SIZE, 10 * BASE_DATAGRAM_SIZE),
            default_cwnd_gain: DEFAULT_CWND_GAIN,
            probe_bw_up_cwnd_gain: PROBE_BW_UP_CWND_GAIN,
            probe_bw_up_pacing_gain: PROBE_BW_UP_PACING_GAIN,
            loss_thresh: LOSS_THRESH,
            beta: BETA,
            headroom: HEADROOM,
            startup_full_loss_cnt: STARTUP_FULL_LOSS_CNT,
            rtt_gated_loss: None,
        }
    }

    pub fn adaptive() -> Self {
        let mut cfg = Self::standard();
        cfg.initial_window = ADAPTIVE_INITIAL_WINDOW;
        cfg.rtt_gated_loss = Some(RttGatedLossConfig {
            rtt_ratio_limit: AUTO_RTT_RATIO_LIMIT,
            max_queue_inflation: AUTO_RTT_MAX_QUEUE_INFLATION,
            relaxed_loss_thresh: AUTO_RTT_RELAXED_LOSS_THRESH,
            relaxed_beta: AUTO_RTT_RELAXED_BETA,
            relaxed_startup_full_loss_cnt: AUTO_RTT_RELAXED_STARTUP_LOSS_CNT,
        });
        cfg
    }

    pub fn low_latency() -> Self {
        let mut cfg = Self::standard();
        cfg.default_cwnd_gain = 1.5;
        cfg.probe_bw_up_cwnd_gain = 1.75;
        cfg.probe_bw_up_pacing_gain = 1.15;
        cfg.headroom = 0.25;
        cfg.loss_thresh = 0.015;
        cfg.beta = 0.65;
        cfg
    }
}

impl Default for Bbr3Quinn011Config {
    fn default() -> Self {
        Self::standard()
    }
}

impl ControllerFactory for Bbr3Quinn011Config {
    fn build(
        self: Arc<Self>,
        _now: Instant,
        current_mtu: u16,
    ) -> Box<dyn Controller> {
        Box::new(Bbr3Quinn011::new(self, current_mtu))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BbrState {
    Startup,
    Drain,
    ProbeBw(ProbeBwSubstate),
    ProbeRtt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeBwSubstate {
    Down,
    Cruise,
    Refill,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AckPhase {
    Init,
    Refilling,
    ProbeStarting,
    ProbeFeedback,
    ProbeStopping,
}

/// 3-point windowed maximum filter (Nichols algorithm) matching BBRv3's
/// 2-cycle `max_bw` and 10-round `extra_acked` filters.
#[derive(Debug, Clone, Copy)]
struct MaxFilter {
    window: u64,
    samples: [(u64, u64); 3],
}

impl MaxFilter {
    fn new(window: u64) -> Self {
        Self {
            window,
            samples: [(0, 0); 3],
        }
    }

    fn get(&self) -> u64 {
        self.samples[0].1
    }

    fn update(&mut self, t: u64, val: u64) {
        if self.samples[0].1 == 0
            || val >= self.samples[0].1
            || t.saturating_sub(self.samples[2].0) > self.window
        {
            self.samples = [(t, val); 3];
            return;
        }
        if val >= self.samples[1].1 {
            self.samples[2] = (t, val);
            self.samples[1] = (t, val);
        } else if val >= self.samples[2].1 {
            self.samples[2] = (t, val);
        }

        let dt = t.saturating_sub(self.samples[0].0);
        if dt > self.window {
            self.samples[0] = self.samples[1];
            self.samples[1] = self.samples[2];
            self.samples[2] = (t, val);
            if t.saturating_sub(self.samples[0].0) > self.window {
                self.samples[0] = self.samples[1];
                self.samples[1] = self.samples[2];
            }
        } else if self.samples[1].0 == self.samples[0].0 && dt > self.window / 4 {
            self.samples[2] = (t, val);
            self.samples[1] = (t, val);
        } else if self.samples[2].0 == self.samples[1].0 && dt > self.window / 2 {
            self.samples[2] = (t, val);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct TrackedPkt {
    send_time: Instant,
    delivered: u64,
    delivered_time: Instant,
    first_send_time: Instant,
    tx_in_flight: u64,
    lost: u64,
    is_app_limited: bool,
}

#[derive(Debug, Clone, Copy)]
struct RateSample {
    delivery_rate: f64,
    is_app_limited: bool,
    interval: Duration,
    delivered: u64,
    prior_delivered: u64,
    send_elapsed: Duration,
    ack_elapsed: Duration,
    rtt: Duration,
    tx_in_flight: u64,
    lost: u64,
    pkt_delivered: u64,
}

/// BBRv3 congestion controller for `quinn-proto 0.11`.
#[derive(Debug, Clone)]
pub struct Bbr3Quinn011 {
    config: Arc<Bbr3Quinn011Config>,
    smss: u64,
    initial_cwnd: u64,
    min_pipe_cwnd: u64,
    delivered: u64,
    inflight: u64,
    lost: u64,
    cwnd: u64,
    prior_cwnd: u64,
    pacing_rate: f64,
    pacing_gain: f64,
    cwnd_gain: f64,
    state: BbrState,
    round_count: u64,
    round_start: bool,
    next_round_delivered: u64,
    idle_restart: bool,
    cycle_count: u64,
    max_bw: f64,
    bw_shortterm: f64,
    bw: f64,
    bw_latest: f64,
    inflight_latest: u64,
    max_bw_filter: MaxFilter,
    min_rtt: Duration,
    min_rtt_stamp: Option<Instant>,
    probe_rtt_min_delay: Duration,
    probe_rtt_min_stamp: Option<Instant>,
    probe_rtt_expired: bool,
    probe_rtt_done_stamp: Option<Instant>,
    probe_rtt_round_done: bool,
    bdp: u64,
    extra_acked: u64,
    extra_acked_interval_start: Option<Instant>,
    extra_acked_delivered: u64,
    extra_acked_filter: MaxFilter,
    max_inflight: u64,
    inflight_longterm: u64,
    inflight_shortterm: u64,
    full_bw_reached: bool,
    full_bw_now: bool,
    full_bw: f64,
    full_bw_count: u64,
    drain_start_round: u64,
    delivered_time: Option<Instant>,
    first_send_time: Option<Instant>,
    app_limited: u64,
    packets: VecDeque<TrackedPkt>,
    rs: Option<RateSample>,
    rs_has_data: bool,
    rs_newest_sent: Option<Instant>,
    newly_acked: u64,
    rounds_since_bw_probe: u64,
    bw_probe_wait: Duration,
    bw_probe_up_rounds: u32,
    bw_probe_up_acked: u64,
    probe_up_acked_per_inc: u64,
    cycle_stamp: Option<Instant>,
    ack_phase: AckPhase,
    bw_probe_samples: bool,
    prev_probe_too_high: bool,
    prev_probe_precautionary: bool,
    loss_in_round: bool,
    loss_round_start: bool,
    loss_round_delivered: u64,
    loss_events_in_round: u64,
    recovery_start_time: Option<Instant>,
    recovery_start_round: u64,
    in_recovery: bool,
    last_latest_rtt: Duration,
    prng_state: u64,
}

impl Bbr3Quinn011 {
    pub fn new(config: Arc<Bbr3Quinn011Config>, current_mtu: u16) -> Self {
        let smss =
            (current_mtu.max(MIN_MAX_DATAGRAM_SIZE) as u64).min(MAX_DATAGRAM_SIZE);
        let min_pipe_cwnd = 4 * smss;
        let initial_cwnd = config.initial_window.max(min_pipe_cwnd);
        Self {
            cwnd_gain: config.default_cwnd_gain,
            config,
            smss,
            initial_cwnd,
            min_pipe_cwnd,
            delivered: 0,
            inflight: 0,
            lost: 0,
            cwnd: initial_cwnd,
            prior_cwnd: initial_cwnd,
            pacing_rate: 0.0,
            pacing_gain: STARTUP_PACING_GAIN,
            state: BbrState::Startup,
            round_count: 0,
            round_start: true,
            next_round_delivered: 0,
            idle_restart: false,
            cycle_count: 0,
            max_bw: 0.0,
            bw_shortterm: f64::INFINITY,
            bw: 0.0,
            bw_latest: 0.0,
            inflight_latest: 0,
            max_bw_filter: MaxFilter::new(1),
            min_rtt: Duration::from_secs(u64::MAX),
            min_rtt_stamp: None,
            probe_rtt_min_delay: Duration::from_secs(u64::MAX),
            probe_rtt_min_stamp: None,
            probe_rtt_expired: false,
            probe_rtt_done_stamp: None,
            probe_rtt_round_done: false,
            bdp: 0,
            extra_acked: 0,
            extra_acked_interval_start: None,
            extra_acked_delivered: 0,
            extra_acked_filter: MaxFilter::new(10),
            max_inflight: initial_cwnd,
            inflight_longterm: u64::MAX,
            inflight_shortterm: u64::MAX,
            full_bw_reached: false,
            full_bw_now: false,
            full_bw: 0.0,
            full_bw_count: 0,
            drain_start_round: 0,
            delivered_time: None,
            first_send_time: None,
            app_limited: 0,
            packets: VecDeque::with_capacity(256),
            rs: None,
            rs_has_data: false,
            rs_newest_sent: None,
            newly_acked: 0,
            rounds_since_bw_probe: 0,
            bw_probe_wait: Duration::from_millis(MIN_PROBE_WAIT_MS),
            bw_probe_up_rounds: 0,
            bw_probe_up_acked: 0,
            probe_up_acked_per_inc: u64::MAX,
            cycle_stamp: None,
            ack_phase: AckPhase::Init,
            bw_probe_samples: false,
            prev_probe_too_high: false,
            prev_probe_precautionary: false,
            loss_in_round: false,
            loss_round_start: false,
            loss_round_delivered: 0,
            loss_events_in_round: 0,
            recovery_start_time: None,
            recovery_start_round: 0,
            in_recovery: false,
            last_latest_rtt: Duration::ZERO,
            prng_state: 0x9E37_79B9_7F4A_7C15 ^ (current_mtu as u64),
        }
    }

    fn next_rand_u64(&mut self) -> u64 {
        // Lightweight xorshift64* for non-cryptographic ProbeBW wait jitter.
        let mut x = self.prng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.prng_state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn is_queue_free_for_loss_relaxation(&self) -> Option<RttGatedLossConfig> {
        let gate = self.config.rtt_gated_loss?;
        if self.min_rtt == Duration::from_secs(u64::MAX)
            || self.min_rtt.is_zero()
            || self.last_latest_rtt.is_zero()
        {
            return None;
        }
        let slack_secs =
            self.min_rtt.as_secs_f64() * (gate.rtt_ratio_limit - 1.0).max(0.0);
        let ratio_slack = Duration::try_from_secs_f64(slack_secs)
            .unwrap_or(gate.max_queue_inflation);
        let allowed_inflation = ratio_slack.min(gate.max_queue_inflation);
        if self.last_latest_rtt <= self.min_rtt.saturating_add(allowed_inflation) {
            Some(gate)
        } else {
            None
        }
    }

    fn effective_loss_thresh(&self) -> f64 {
        self.is_queue_free_for_loss_relaxation()
            .map_or(self.config.loss_thresh, |g| g.relaxed_loss_thresh)
    }

    fn effective_beta(&self) -> f64 {
        self.is_queue_free_for_loss_relaxation()
            .map_or(self.config.beta, |g| g.relaxed_beta)
    }

    fn effective_startup_full_loss_cnt(&self) -> u64 {
        self.is_queue_free_for_loss_relaxation()
            .map_or(self.config.startup_full_loss_cnt, |g| {
                g.relaxed_startup_full_loss_cnt
            })
    }

    fn bdp_multiple(&self, bw: f64, gain: f64) -> u64 {
        if self.min_rtt == Duration::from_secs(u64::MAX) || bw <= 0.0 {
            return self.initial_cwnd;
        }
        let bdp = (bw * self.min_rtt.as_secs_f64()).round() as u64;
        (gain * bdp as f64) as u64
    }

    fn inflight_with_headroom(&self) -> u64 {
        if self.inflight_longterm == u64::MAX {
            return u64::MAX;
        }
        let headroom = self
            .smss
            .max((self.config.headroom * self.inflight_longterm as f64) as u64);
        self.inflight_longterm
            .saturating_sub(headroom)
            .max(self.min_pipe_cwnd)
    }

    fn target_inflight(&self) -> u64 {
        self.bdp.min(self.cwnd)
    }

    fn probe_rtt_cwnd(&self) -> u64 {
        self.bdp_multiple(self.bw, PROBE_RTT_CWND_GAIN)
            .max(self.min_pipe_cwnd)
    }

    fn reset_short_term_model(&mut self) {
        self.bw_shortterm = f64::INFINITY;
        self.inflight_shortterm = u64::MAX;
    }

    fn reset_full_bw(&mut self) {
        self.full_bw = 0.0;
        self.full_bw_count = 0;
        self.full_bw_now = false;
    }

    fn start_round(&mut self) {
        self.next_round_delivered = self.delivered;
    }

    fn pick_probe_wait(&mut self) {
        let r = self.next_rand_u64();
        self.rounds_since_bw_probe = r & 1;
        let added_ms = (r >> 8) % (MAX_ADDED_PROBE_WAIT_MS + 1);
        self.bw_probe_wait = Duration::from_millis(MIN_PROBE_WAIT_MS + added_ms);
    }

    fn raise_inflight_longterm_slope(&mut self) {
        let growth = 1u64
            .checked_shl(self.bw_probe_up_rounds)
            .unwrap_or(u64::MAX);
        self.bw_probe_up_rounds =
            (self.bw_probe_up_rounds + 1).min(MAX_LONG_TERM_PROBE_UP_ROUNDS);
        self.probe_up_acked_per_inc = (self.cwnd / growth).max(self.smss);
    }

    fn enter_startup(&mut self) {
        self.state = BbrState::Startup;
        self.pacing_gain = STARTUP_PACING_GAIN;
        self.cwnd_gain = self.config.default_cwnd_gain;
    }

    fn enter_drain(&mut self) {
        self.state = BbrState::Drain;
        self.pacing_gain = DRAIN_PACING_GAIN;
        self.cwnd_gain = self.config.default_cwnd_gain;
        self.drain_start_round = self.round_count;
    }

    fn start_probe_bw_down(&mut self, now: Instant) {
        self.loss_in_round = false;
        self.bw_latest = 0.0;
        self.inflight_latest = 0;
        self.probe_up_acked_per_inc = u64::MAX;
        self.pick_probe_wait();
        self.cycle_stamp = Some(now);
        self.ack_phase = AckPhase::ProbeStopping;
        self.start_round();
        self.pacing_gain = PROBE_BW_DOWN_PACING_GAIN;
        self.cwnd_gain = self.config.default_cwnd_gain;
        self.state = BbrState::ProbeBw(ProbeBwSubstate::Down);
    }

    fn start_probe_bw_cruise(&mut self) {
        self.state = BbrState::ProbeBw(ProbeBwSubstate::Cruise);
        self.pacing_gain = DEFAULT_PACING_GAIN;
        self.cwnd_gain = self.config.default_cwnd_gain;
    }

    fn start_probe_bw_refill(&mut self) {
        self.reset_short_term_model();
        self.bw_probe_up_rounds = 0;
        self.bw_probe_up_acked = 0;
        self.prev_probe_precautionary = false;
        self.ack_phase = AckPhase::Refilling;
        self.start_round();
        self.cwnd_gain = self.config.default_cwnd_gain;
        self.pacing_gain = DEFAULT_PACING_GAIN;
        self.state = BbrState::ProbeBw(ProbeBwSubstate::Refill);
    }

    fn start_probe_bw_up(&mut self) {
        self.ack_phase = AckPhase::ProbeStarting;
        self.start_round();
        self.reset_full_bw();
        if let Some(rs) = self.rs {
            self.full_bw = rs.delivery_rate;
        }
        self.state = BbrState::ProbeBw(ProbeBwSubstate::Up);
        self.pacing_gain = self.config.probe_bw_up_pacing_gain;
        self.cwnd_gain = self.config.probe_bw_up_cwnd_gain;
        self.raise_inflight_longterm_slope();
    }

    fn is_inflight_too_high(&self, lost: u64, tx_in_flight: u64) -> bool {
        lost as f64 > tx_in_flight as f64 * self.effective_loss_thresh()
    }

    fn handle_inflight_too_high(
        &mut self,
        now: Instant,
        tx_in_flight: u64,
        is_app_limited: bool,
    ) {
        self.bw_probe_samples = false;
        self.prev_probe_too_high = true;
        self.prev_probe_precautionary = false;
        if !is_app_limited {
            self.inflight_longterm = tx_in_flight
                .max((self.target_inflight() as f64 * self.effective_beta()) as u64);
        }
        if self.state == BbrState::ProbeBw(ProbeBwSubstate::Up) {
            self.start_probe_bw_down(now);
        }
    }

    fn find_tracked_packet(&self, sent: Instant) -> Option<TrackedPkt> {
        if self.packets.is_empty() {
            return None;
        }
        match self.packets.binary_search_by_key(&sent, |p| p.send_time) {
            Ok(mut idx) => {
                // In same-timestamp GSO bursts, pick the latest matching entry.
                while idx + 1 < self.packets.len()
                    && self.packets[idx + 1].send_time == sent
                {
                    idx += 1;
                }
                Some(self.packets[idx])
            }
            Err(idx) if idx > 0 => Some(self.packets[idx - 1]),
            // Packet is older than our pruned window: never fabricate a sample
            // from a newer unrelated packet.
            Err(_) => None,
        }
    }

    fn update_model_and_state(
        &mut self,
        rs: RateSample,
        newly_acked: u64,
        now: Instant,
    ) {
        // 1. Latest delivery signals & loss round boundary
        self.loss_round_start = false;
        self.bw_latest = self.bw_latest.max(rs.delivery_rate);
        self.inflight_latest = self.inflight_latest.max(rs.delivered);
        if rs.prior_delivered >= self.loss_round_delivered {
            self.loss_round_delivered = self.delivered;
            self.loss_round_start = true;
        }

        // 2. Round advancement & 2-cycle max_bw filter
        if rs.pkt_delivered >= self.next_round_delivered {
            self.start_round();
            self.round_count += 1;
            self.rounds_since_bw_probe += 1;
            self.round_start = true;
        } else {
            self.round_start = false;
        }

        if rs.delivery_rate > 0.0
            && (rs.delivery_rate >= self.max_bw || !rs.is_app_limited)
        {
            self.max_bw_filter
                .update(self.cycle_count, rs.delivery_rate.round() as u64);
            self.max_bw = self.max_bw_filter.get() as f64;
        }

        // 3. Adapt short-term lower bounds on loss
        if self.loss_round_start {
            match self.state {
                BbrState::ProbeBw(ProbeBwSubstate::Refill)
                | BbrState::ProbeBw(ProbeBwSubstate::Up)
                | BbrState::Startup => {}
                _ if self.loss_in_round => {
                    if self.bw_shortterm == f64::INFINITY {
                        self.bw_shortterm = self.max_bw;
                    }
                    if self.inflight_shortterm == u64::MAX {
                        self.inflight_shortterm = self.cwnd;
                    }
                    let beta = self.effective_beta();
                    self.bw_shortterm = self.bw_latest.max(beta * self.bw_shortterm);
                    self.inflight_shortterm = self
                        .inflight_latest
                        .max((beta * self.inflight_shortterm as f64) as u64);
                }
                _ => {}
            }
            self.loss_in_round = false;
        }

        // 4. ACK aggregation
        let interval = self
            .extra_acked_interval_start
            .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        let mut expected = (self.bw * interval.as_secs_f64()) as u64;
        if self.extra_acked_delivered <= expected {
            self.extra_acked_delivered = 0;
            self.extra_acked_interval_start = Some(now);
            expected = 0;
        }
        self.extra_acked_delivered =
            self.extra_acked_delivered.saturating_add(newly_acked);
        let extra = self
            .extra_acked_delivered
            .saturating_sub(expected)
            .min(self.cwnd);
        if self.full_bw_reached {
            self.extra_acked_filter.update(self.round_count, extra);
            self.extra_acked = self.extra_acked_filter.get();
        } else if self.round_start {
            self.extra_acked = extra;
        } else {
            self.extra_acked = self.extra_acked.max(extra);
        }

        // 5. Startup plateau & Startup high-loss check
        if !self.full_bw_now && self.round_start && !rs.is_app_limited {
            if rs.delivery_rate >= self.full_bw * FULL_BW_GROWTH {
                self.reset_full_bw();
                self.full_bw = rs.delivery_rate;
            } else {
                self.full_bw_count += 1;
                if self.full_bw_count >= MAX_FULL_BW_COUNT {
                    self.full_bw_now = true;
                    self.full_bw_reached = true;
                }
            }
        }
        if !self.full_bw_reached {
            let in_full_round_recovery =
                self.in_recovery && self.round_count > self.recovery_start_round;
            if self.loss_round_start
                && in_full_round_recovery
                && self.loss_events_in_round
                    >= self.effective_startup_full_loss_cnt()
                && self.is_inflight_too_high(rs.lost, rs.tx_in_flight)
            {
                let hi = self.bdp.max(self.inflight_latest).max(rs.delivered);
                self.inflight_longterm = hi;
                self.full_bw_reached = true;
                self.full_bw_now = true;
            }
            if self.loss_round_start {
                self.loss_events_in_round = 0;
            }
        }
        if self.state == BbrState::Startup && self.full_bw_reached {
            self.enter_drain();
        }

        // 6. Drain -> ProbeBW
        if self.state == BbrState::Drain
            && (self.inflight
                <= self.bdp_multiple(self.bw, 1.0).max(self.min_pipe_cwnd)
                || self.round_count > self.drain_start_round + 3)
        {
            self.cwnd_gain = self.config.default_cwnd_gain;
            self.start_probe_bw_down(now);
        }

        // 7. ProbeBW cycle phase
        if self.full_bw_reached {
            self.update_probe_bw(rs, newly_acked, now);
        }

        // 8. MinRTT & ProbeRTT
        self.update_min_rtt_and_probe_rtt(rs, now);

        // 9. Advance latest delivery signals & bound model bandwidth
        if self.loss_round_start {
            self.bw_latest = rs.delivery_rate;
            self.inflight_latest = rs.delivered;
        }
        self.bw = self.max_bw.min(self.bw_shortterm);
        if self.min_rtt != Duration::from_secs(u64::MAX) && self.bw > 0.0 {
            self.bdp = (self.bw * self.min_rtt.as_secs_f64()).round() as u64;
        }
    }

    fn update_probe_bw(&mut self, rs: RateSample, newly_acked: u64, now: Instant) {
        if self.ack_phase == AckPhase::ProbeStarting && self.round_start {
            self.ack_phase = AckPhase::ProbeFeedback;
        }
        if self.ack_phase == AckPhase::ProbeStopping && self.round_start {
            self.bw_probe_samples = false;
            self.ack_phase = AckPhase::Init;
            if matches!(self.state, BbrState::ProbeBw(_)) && !rs.is_app_limited {
                self.cycle_count = self.cycle_count.saturating_add(1);
            }
            if matches!(self.state, BbrState::ProbeBw(_))
                && self.prev_probe_precautionary
                && !self.prev_probe_too_high
            {
                self.start_probe_bw_refill();
                return;
            }
        }
        if !self.is_inflight_too_high(rs.lost, rs.tx_in_flight)
            && self.inflight_longterm != u64::MAX
        {
            if rs.tx_in_flight > self.inflight_longterm {
                self.inflight_longterm = rs.tx_in_flight;
            }
            if self.state == BbrState::ProbeBw(ProbeBwSubstate::Up)
                && self.cwnd >= self.inflight_longterm
            {
                self.bw_probe_up_acked =
                    self.bw_probe_up_acked.saturating_add(newly_acked);
                if self.bw_probe_up_acked >= self.probe_up_acked_per_inc
                    && self.probe_up_acked_per_inc > 0
                {
                    let delta = self.bw_probe_up_acked / self.probe_up_acked_per_inc;
                    self.bw_probe_up_acked = self
                        .bw_probe_up_acked
                        .saturating_sub(delta * self.probe_up_acked_per_inc);
                    self.inflight_longterm =
                        self.inflight_longterm.saturating_add(delta * self.smss);
                }
                if self.round_start {
                    self.raise_inflight_longterm_slope();
                }
            }
        }

        let time_to_probe = self
            .cycle_stamp
            .is_none_or(|t| now.saturating_duration_since(t) > self.bw_probe_wait)
            || {
                let reno_rounds = (self.target_inflight() / self.smss).min(63);
                reno_rounds > 0 && self.rounds_since_bw_probe >= reno_rounds
            };

        match self.state {
            BbrState::ProbeBw(ProbeBwSubstate::Down) => {
                if time_to_probe {
                    self.start_probe_bw_refill();
                } else if self.inflight <= self.inflight_with_headroom()
                    && self.inflight
                        <= self
                            .bdp_multiple(self.max_bw, 1.0)
                            .max(self.min_pipe_cwnd)
                {
                    self.start_probe_bw_cruise();
                }
            }
            BbrState::ProbeBw(ProbeBwSubstate::Cruise) if time_to_probe => {
                self.start_probe_bw_refill();
            }
            BbrState::ProbeBw(ProbeBwSubstate::Refill) if self.round_start => {
                self.bw_probe_samples = true;
                self.start_probe_bw_up();
            }
            BbrState::ProbeBw(ProbeBwSubstate::Up) => {
                let pre_ack = self.inflight.saturating_add(newly_acked);
                if self.prev_probe_too_high && pre_ack >= self.inflight_longterm {
                    self.prev_probe_precautionary = true;
                    self.prev_probe_too_high = false;
                    self.start_probe_bw_down(now);
                } else if self.cwnd >= self.inflight_longterm {
                    self.reset_full_bw();
                    self.full_bw = rs.delivery_rate;
                } else if self.full_bw_now {
                    self.prev_probe_too_high = false;
                    self.start_probe_bw_down(now);
                }
            }
            _ => {}
        }
    }

    fn update_min_rtt_and_probe_rtt(&mut self, rs: RateSample, now: Instant) {
        self.probe_rtt_expired = self
            .probe_rtt_min_stamp
            .is_some_and(|t| now.saturating_duration_since(t) > PROBE_RTT_INTERVAL);
        if !rs.rtt.is_zero()
            && (rs.rtt < self.probe_rtt_min_delay || self.probe_rtt_expired)
        {
            self.probe_rtt_min_delay = rs.rtt;
            self.probe_rtt_min_stamp = Some(now);
        }
        let min_rtt_expired = self
            .min_rtt_stamp
            .is_none_or(|t| now.saturating_duration_since(t) > MIN_RTT_FILTER_LEN);
        if self.probe_rtt_min_delay < self.min_rtt || min_rtt_expired {
            self.min_rtt = self.probe_rtt_min_delay;
            self.min_rtt_stamp = self.probe_rtt_min_stamp;
        }

        if self.state != BbrState::ProbeRtt
            && self.probe_rtt_expired
            && !self.idle_restart
        {
            if matches!(self.state, BbrState::ProbeBw(_))
                && matches!(
                    self.ack_phase,
                    AckPhase::ProbeStarting
                        | AckPhase::ProbeFeedback
                        | AckPhase::ProbeStopping
                )
                && !rs.is_app_limited
            {
                self.cycle_count = self.cycle_count.saturating_add(1);
            }
            self.state = BbrState::ProbeRtt;
            self.prev_probe_precautionary = false;
            self.pacing_gain = DEFAULT_PACING_GAIN;
            self.cwnd_gain = PROBE_RTT_CWND_GAIN;
            self.prior_cwnd = if !self.in_recovery {
                self.cwnd
            } else {
                self.prior_cwnd.max(self.cwnd)
            };
            self.probe_rtt_done_stamp = None;
            self.ack_phase = AckPhase::ProbeStopping;
            self.start_round();
        }

        if self.state == BbrState::ProbeRtt {
            self.app_limited = (self.delivered + self.inflight).max(1);
            if self.probe_rtt_done_stamp.is_none()
                && self.inflight <= self.probe_rtt_cwnd()
            {
                self.probe_rtt_done_stamp = Some(now + PROBE_RTT_DURATION);
                self.probe_rtt_round_done = false;
                self.start_round();
            } else if let Some(done) = self.probe_rtt_done_stamp {
                if self.round_start {
                    self.probe_rtt_round_done = true;
                }
                if self.probe_rtt_round_done && now >= done {
                    self.probe_rtt_min_stamp = Some(now);
                    self.cwnd = self.cwnd.max(self.prior_cwnd);
                    self.reset_short_term_model();
                    if self.full_bw_reached {
                        self.start_probe_bw_down(now);
                        self.start_probe_bw_cruise();
                    } else {
                        self.enter_startup();
                    }
                }
            }
        }

        if rs.delivered > 0 {
            self.idle_restart = false;
        }
    }

    fn update_control_parameters(&mut self, newly_acked: u64) {
        let rate =
            self.pacing_gain * self.bw * (100.0 - PACING_MARGIN_PERCENT) / 100.0;
        if self.full_bw_reached || rate > self.pacing_rate {
            self.pacing_rate = rate;
        }

        let mut inflight_cap = self.bdp_multiple(self.bw, self.cwnd_gain);
        inflight_cap = inflight_cap.saturating_add(self.extra_acked);
        if self.state == BbrState::ProbeBw(ProbeBwSubstate::Up) {
            inflight_cap = inflight_cap.saturating_add(2 * self.smss);
        }
        self.max_inflight = inflight_cap.max(self.min_pipe_cwnd);

        if self.full_bw_reached {
            self.cwnd =
                (self.cwnd.saturating_add(newly_acked)).min(self.max_inflight);
        } else if self.cwnd < self.max_inflight || self.delivered < self.initial_cwnd
        {
            self.cwnd = self.cwnd.saturating_add(newly_acked);
        }
        self.cwnd = self.cwnd.max(self.min_pipe_cwnd);

        if self.state == BbrState::ProbeRtt {
            self.cwnd = self.cwnd.min(self.probe_rtt_cwnd());
        }

        let mut cap = match self.state {
            BbrState::ProbeRtt | BbrState::ProbeBw(ProbeBwSubstate::Cruise) => {
                self.inflight_with_headroom()
            }
            BbrState::ProbeBw(_) => self.inflight_longterm,
            _ => u64::MAX,
        };
        cap = cap.min(self.inflight_shortterm).max(self.min_pipe_cwnd);
        self.cwnd = self.cwnd.min(cap);
    }

    fn record_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        app_limited: bool,
        fallback_srtt: Duration,
        fallback_min_rtt: Duration,
    ) {
        let sample_rtt = now.saturating_duration_since(sent);
        if !sample_rtt.is_zero() {
            self.last_latest_rtt = sample_rtt;
        } else {
            self.last_latest_rtt = fallback_srtt;
        }

        if self.in_recovery
            && self.recovery_start_time.is_some_and(|start| sent > start)
        {
            self.cwnd = self.cwnd.max(self.prior_cwnd);
            self.in_recovery = false;
        }

        self.delivered = self.delivered.saturating_add(bytes);
        self.newly_acked = self.newly_acked.saturating_add(bytes);
        self.delivered_time = Some(now);

        if self.rs_has_data && self.rs_newest_sent.is_some_and(|prev| sent < prev) {
            return;
        }

        if let Some(p) = self.find_tracked_packet(sent) {
            self.rs_has_data = true;
            self.rs_newest_sent = Some(sent);
            self.first_send_time = Some(p.send_time);
            self.rs = Some(RateSample {
                delivery_rate: 0.0,
                is_app_limited: p.is_app_limited || app_limited,
                interval: Duration::ZERO,
                delivered: 0,
                prior_delivered: p.delivered,
                send_elapsed: p
                    .send_time
                    .saturating_duration_since(p.first_send_time),
                ack_elapsed: now.saturating_duration_since(p.delivered_time),
                rtt: if sample_rtt.is_zero() {
                    fallback_min_rtt
                } else {
                    sample_rtt
                },
                tx_in_flight: p.tx_in_flight,
                lost: self.lost.saturating_sub(p.lost),
                pkt_delivered: p.delivered,
            });
        }
    }
}

impl Controller for Bbr3Quinn011 {
    fn on_sent(&mut self, now: Instant, bytes: u64, _last_packet_number: u64) {
        if self.inflight == 0 && self.app_limited != 0 {
            self.idle_restart = true;
            self.extra_acked_interval_start = Some(now);
        }
        if self.inflight == 0 {
            self.first_send_time = Some(now);
            self.delivered_time = Some(now);
        }
        self.inflight = self.inflight.saturating_add(bytes);
        let send_time = self
            .packets
            .back()
            .map_or(now, |last| now.max(last.send_time));
        if self.packets.len() >= MAX_TRACKED_PACKETS {
            self.packets.pop_front();
        }
        self.packets.push_back(TrackedPkt {
            send_time,
            delivered: self.delivered,
            delivered_time: self.delivered_time.unwrap_or(send_time),
            first_send_time: self.first_send_time.unwrap_or(send_time),
            tx_in_flight: self.inflight,
            lost: self.lost,
            is_app_limited: self.app_limited != 0,
        });
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        app_limited: bool,
        rtt: &RttEstimator,
    ) {
        self.record_ack(now, sent, bytes, app_limited, rtt.get(), rtt.min());
    }

    fn on_end_acks(
        &mut self,
        now: Instant,
        in_flight: u64,
        app_limited: bool,
        _largest_packet_num_acked: Option<u64>,
    ) {
        self.inflight = in_flight;
        if self.app_limited != 0 && self.delivered > self.app_limited {
            self.app_limited = 0;
        }
        if app_limited && in_flight < self.cwnd {
            self.app_limited = (self.delivered + self.inflight).max(1);
        }

        // Prune packets older than max(2s, 4 * min_rtt) to keep lookup fast.
        let prune_horizon = if self.min_rtt != Duration::from_secs(u64::MAX) {
            self.min_rtt.saturating_mul(4).max(Duration::from_secs(2))
        } else {
            Duration::from_secs(2)
        };
        while let Some(front) = self.packets.front() {
            if now.saturating_duration_since(front.send_time) > prune_horizon {
                self.packets.pop_front();
            } else {
                break;
            }
        }

        let newly_acked = std::mem::take(&mut self.newly_acked);
        self.rs_newest_sent = None;
        if !std::mem::take(&mut self.rs_has_data) {
            return;
        }
        let Some(mut rs) = self.rs else {
            return;
        };
        rs.interval = rs.send_elapsed.max(rs.ack_elapsed);
        rs.delivered = self.delivered.saturating_sub(rs.prior_delivered);
        let reliable = rs.interval >= self.min_rtt.min(rs.rtt);
        if reliable && !rs.interval.is_zero() {
            rs.delivery_rate = rs.delivered as f64 / rs.interval.as_secs_f64();
        }
        if !rs.rtt.is_zero() {
            self.last_latest_rtt = rs.rtt;
        }
        self.rs = Some(rs);
        self.update_model_and_state(rs, newly_acked, now);
        self.update_control_parameters(newly_acked);
    }

    fn on_congestion_event(
        &mut self,
        now: Instant,
        sent: Instant,
        is_persistent_congestion: bool,
        lost_bytes: u64,
    ) {
        // quinn-proto 0.11 signals ECN-CE with `lost_bytes == 0` and
        // `is_persistent_congestion == false`; treat as one SMSS of loss per
        // draft-ietf-ccwg-bbr-06 §3.7 without subtracting from `inflight`.
        let is_ecn = lost_bytes == 0 && !is_persistent_congestion;
        let effective_lost = if is_ecn { self.smss } else { lost_bytes };
        if effective_lost > 0 {
            self.lost = self.lost.saturating_add(effective_lost);
            if !is_ecn {
                self.inflight = self.inflight.saturating_sub(lost_bytes);
            }
            if !self.in_recovery
                && !self.recovery_start_time.is_some_and(|start| sent <= start)
            {
                self.prior_cwnd = match self.state {
                    BbrState::ProbeRtt => self.prior_cwnd.max(self.cwnd),
                    _ => self.cwnd,
                };
                self.recovery_start_time = Some(now);
                self.recovery_start_round = self.round_count;
                self.in_recovery = true;
            }
            if !self.loss_in_round {
                self.loss_round_delivered = self.delivered;
            }
            self.loss_in_round = true;
            self.loss_events_in_round = self.loss_events_in_round.saturating_add(1);

            if self.bw_probe_samples
                && let Some(p) = self.find_tracked_packet(sent)
            {
                let lost_since = self.lost.saturating_sub(p.lost);
                if self.is_inflight_too_high(lost_since, p.tx_in_flight) {
                    self.handle_inflight_too_high(
                        now,
                        p.tx_in_flight,
                        p.is_app_limited,
                    );
                }
            }
        }
        if is_persistent_congestion {
            self.prior_cwnd = self.cwnd;
            self.cwnd = self.min_pipe_cwnd;
            self.in_recovery = false;
            self.recovery_start_time = None;
        }
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.smss =
            (new_mtu.max(MIN_MAX_DATAGRAM_SIZE) as u64).min(MAX_DATAGRAM_SIZE);
        self.min_pipe_cwnd = 4 * self.smss;
        self.cwnd = self.cwnd.max(self.min_pipe_cwnd);
    }

    fn window(&self) -> u64 {
        match self.state {
            BbrState::ProbeRtt => {
                self.cwnd.min(self.probe_rtt_cwnd()).max(self.min_pipe_cwnd)
            }
            // quinn-proto 0.11 paces at ~1.25 * window / srtt (no separate
            // pacing_rate hook): tighten window in Drain/Down to actively drain
            // queues, and cap Cruise/Refill near 1*BDP + extra_acked so clean
            // links do not build a self-inflicted standing queue that would
            // inflate RTT and defeat AutoRTT12.
            BbrState::Drain | BbrState::ProbeBw(ProbeBwSubstate::Down)
                if self.bdp > 0 =>
            {
                let drain_cap =
                    ((self.bdp as f64) * self.pacing_gain).round() as u64;
                self.cwnd.min(drain_cap.max(self.min_pipe_cwnd))
            }
            BbrState::ProbeBw(ProbeBwSubstate::Cruise | ProbeBwSubstate::Refill)
                if self.bdp > 0 =>
            {
                let cruise_cap = self
                    .bdp
                    .saturating_add(self.extra_acked)
                    .max(self.min_pipe_cwnd);
                self.cwnd.min(cruise_cap).max(self.min_pipe_cwnd)
            }
            _ => self.cwnd.max(self.min_pipe_cwnd),
        }
    }

    fn metrics(&self) -> ControllerMetrics {
        let mut m = ControllerMetrics::default();
        m.congestion_window = self.window();
        m.ssthresh = None;
        m.pacing_rate = (self.pacing_rate > 0.0)
            .then_some((self.pacing_rate * 8.0).round() as u64);
        m
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(self.clone())
    }

    fn initial_window(&self) -> u64 {
        self.initial_cwnd
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_rtt_gating_relaxes_without_queue_and_snaps_back_on_queue_buildup() {
        let mut ctrl =
            Bbr3Quinn011::new(Arc::new(Bbr3Quinn011Config::adaptive()), 1200);
        // Before RTT samples are seen, strict defaults apply
        assert!((ctrl.effective_loss_thresh() - LOSS_THRESH).abs() < 1e-6);
        assert!((ctrl.effective_beta() - BETA).abs() < 1e-6);

        // Low-queue sample (100ms base, 105ms latest <= 115ms) -> relaxes to
        // AutoRTT12
        ctrl.min_rtt = Duration::from_millis(100);
        ctrl.last_latest_rtt = Duration::from_millis(105);
        assert!(
            (ctrl.effective_loss_thresh() - AUTO_RTT_RELAXED_LOSS_THRESH).abs()
                < 1e-6
        );
        assert!((ctrl.effective_beta() - AUTO_RTT_RELAXED_BETA).abs() < 1e-6);
        assert_eq!(
            ctrl.effective_startup_full_loss_cnt(),
            AUTO_RTT_RELAXED_STARTUP_LOSS_CNT
        );

        // Standing queue sample (120ms > 115ms) -> snaps back to strict 2% /
        // 0.70
        ctrl.last_latest_rtt = Duration::from_millis(120);
        assert!((ctrl.effective_loss_thresh() - LOSS_THRESH).abs() < 1e-6);
        assert!((ctrl.effective_beta() - BETA).abs() < 1e-6);
        assert_eq!(
            ctrl.effective_startup_full_loss_cnt(),
            STARTUP_FULL_LOSS_CNT
        );

        // High-RTT absolute inflation cap (200ms base: min(30ms, 15ms) = 15ms
        // cap!)
        ctrl.min_rtt = Duration::from_millis(200);
        ctrl.last_latest_rtt = Duration::from_millis(214);
        assert!(
            (ctrl.effective_loss_thresh() - AUTO_RTT_RELAXED_LOSS_THRESH).abs()
                < 1e-6
        );
        ctrl.last_latest_rtt = Duration::from_millis(216);
        assert!((ctrl.effective_loss_thresh() - LOSS_THRESH).abs() < 1e-6);
    }

    #[test]
    fn bbr3_quinn011_grows_cwnd_on_acks_and_respects_min_pipe_on_persistent_congestion()
     {
        let mut ctrl =
            Bbr3Quinn011::new(Arc::new(Bbr3Quinn011Config::standard()), 1200);
        let base = Instant::now();
        let t0 = base + Duration::from_secs(10);
        let initial = ctrl.window();

        // Simulate 4 rounds of clean packet delivery
        let mut now = t0;
        let mut pn = 0u64;
        for _ in 0..4 {
            for _ in 0..10 {
                ctrl.on_sent(now, 1200, pn);
                pn += 1;
                now += Duration::from_millis(1);
            }
            let ack_time = now + Duration::from_millis(40);
            for i in 0..10 {
                let sent_at = now - Duration::from_millis(10 - i);
                ctrl.record_ack(
                    ack_time,
                    sent_at,
                    1200,
                    false,
                    Duration::from_millis(40),
                    Duration::from_millis(40),
                );
            }
            ctrl.on_end_acks(ack_time, 0, false, Some(pn - 1));
            now = ack_time;
        }

        assert!(ctrl.window() > initial, "cwnd should grow in Startup");
        assert!(ctrl.max_bw > 0.0, "max_bw should be measured");

        ctrl.on_congestion_event(now, now, true, 1200);
        assert_eq!(ctrl.window(), 4 * 1200);

        // Regression check (5a): subsequent ACK after recovery exited must NOT
        // jump cwnd back to stale `prior_cwnd` after persistent congestion.
        let t_post = now + Duration::from_millis(50);
        ctrl.on_sent(t_post, 1200, pn);
        ctrl.record_ack(
            t_post + Duration::from_millis(40),
            t_post,
            1200,
            false,
            Duration::from_millis(40),
            Duration::from_millis(40),
        );
        assert!(
            ctrl.window() <= 4 * 1200 + 1200,
            "stale prior_cwnd must not undo persistent congestion collapse"
        );

        // Regression check (5b): querying a timestamp older than tracked window
        // returns None.
        assert!(ctrl.find_tracked_packet(base).is_none());
    }
}
