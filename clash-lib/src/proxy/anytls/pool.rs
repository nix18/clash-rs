//! Idle AnyTLS sessions, kept for later requests.

use std::{
    sync::{Arc, Mutex, MutexGuard, Once, PoisonError, Weak, atomic::Ordering},
    time::Duration,
};

use portable_atomic::AtomicU64;
use tokio::time::Instant;

use super::session::Session;
use crate::{
    app::dns::{ClashResolver, ThreadSafeDNSResolver},
    common::socket_mark::SocketMark,
    session::Session as ProxySession,
};

/// As in anytls-go, for values that are missing or too small.
const DEFAULT_INTERVAL: Duration = Duration::from_secs(30);
const MIN_INTERVAL: Duration = Duration::from_secs(5);
/// Upper bound on cached idle sessions per handler to avoid unbounded memory
/// retention after concurrency spikes.
const MAX_IDLE_SESSIONS: usize = 32;
/// Idle sessions older than this are probed with `CMD_HEART_REQUEST` before
/// handing them to a caller so NAT/firewall drops recover transparently.
pub(super) const IDLE_PING_THRESHOLD: Duration = Duration::from_secs(8);

#[derive(Default)]
pub struct PoolOptions {
    pub check_interval: Option<Duration>,
    pub idle_timeout: Option<Duration>,
    /// Idle sessions to keep even after the timeout.
    pub min_idle: usize,
}

/// How a connection leaves this host. Only sessions with the same route can
/// replace each other.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Route {
    iface: Option<(String, u32)>,
    so_mark: Option<SocketMark>,
}

impl From<&ProxySession> for Route {
    fn from(sess: &ProxySession) -> Self {
        Self {
            iface: sess.iface.as_ref().map(|i| (i.name.clone(), i.index)),
            so_mark: sess.so_mark,
        }
    }
}

struct IdleSession {
    session: Arc<Session>,
    route: Route,
    since: Instant,
}

pub(super) struct SessionPool {
    check_interval: Duration,
    idle_timeout: Duration,
    min_idle: usize,
    max_idle: usize,
    idle: Mutex<Vec<IdleSession>>,
    /// Highest network generation observed by this pool.
    network_generation: AtomicU64,
    /// Weak handle to the active resolver so background cleanup detects network
    /// switches even when no new requests arrive.
    resolver: Mutex<Option<Weak<dyn ClashResolver>>>,
    cleaner: Once,
}

impl SessionPool {
    pub(super) fn new(opts: PoolOptions) -> Self {
        let or_default = |value: Option<Duration>| {
            value
                .filter(|v| *v > MIN_INTERVAL)
                .unwrap_or(DEFAULT_INTERVAL)
        };
        Self {
            check_interval: or_default(opts.check_interval),
            idle_timeout: or_default(opts.idle_timeout),
            min_idle: opts.min_idle.min(MAX_IDLE_SESSIONS),
            max_idle: MAX_IDLE_SESSIONS,
            idle: Default::default(),
            network_generation: AtomicU64::new(0),
            resolver: Mutex::new(None),
            cleaner: Once::new(),
        }
    }

    fn idle(&self) -> MutexGuard<'_, Vec<IdleSession>> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records the active resolver weakly so `put()` and `clean()` can observe
    /// `reset_connections()` network-change bumps without leaking the runtime.
    pub(super) fn observe_resolver(&self, resolver: &ThreadSafeDNSResolver) {
        let weak = Arc::downgrade(resolver);
        let mut slot = self.resolver.lock().unwrap_or_else(PoisonError::into_inner);
        if !slot.as_ref().is_some_and(|prev| prev.ptr_eq(&weak)) {
            *slot = Some(weak);
        }
    }

    fn current_generation(&self, hint: Option<u64>) -> u64 {
        let observed = hint.unwrap_or_else(|| {
            // Release the lock before calling `network_generation()` or
            // dropping the last strong reference to a retired resolver.
            let resolver = self
                .resolver
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .and_then(Weak::upgrade);
            resolver.map_or(0, |r| r.network_generation())
        });
        self.network_generation
            .fetch_max(observed, Ordering::AcqRel)
            .max(observed)
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.idle().len()
    }

    #[cfg(test)]
    pub(super) fn age_all(&self, by: Duration) {
        let mut idle = self.idle();
        for entry in idle.iter_mut() {
            if let Some(earlier) = entry.since.checked_sub(by) {
                entry.since = earlier;
            }
        }
    }

    /// Takes an open, same-generation session for `route`, preferring fresh
    /// sessions (`elapsed < IDLE_PING_THRESHOLD`) over aged ones and breaking
    /// ties by newest `seq`. When `allow_aged` is `false`, only fresh sessions
    /// are returned.
    pub(super) fn take(
        &self,
        route: &Route,
        generation: u64,
        allow_aged: bool,
    ) -> Option<(Arc<Session>, Instant)> {
        let generation = self.current_generation(Some(generation));
        let now = Instant::now();
        let mut evicted = Vec::new();
        let taken = {
            let mut idle = self.idle();
            retain_or_collect(&mut idle, &mut evicted, |i| {
                !i.session.is_closed() && i.session.network_generation >= generation
            });
            let chosen = idle
                .iter()
                .enumerate()
                .filter(|(_, i)| {
                    i.route == *route
                        && (allow_aged
                            || now.saturating_duration_since(i.since)
                                < IDLE_PING_THRESHOLD)
                })
                .max_by_key(|(_, i)| {
                    let fresh =
                        now.saturating_duration_since(i.since) < IDLE_PING_THRESHOLD;
                    (fresh, i.session.seq)
                })
                .map(|(idx, _)| idx);
            chosen.map(|idx| idle.swap_remove(idx))
        };
        drop(evicted);
        taken.map(|entry| (entry.session, entry.since))
    }

    /// Drops idle sessions on `route` that have been idle at least as long as
    /// `dead_since` after a liveness probe fails, preserving freshly returned
    /// healthy sessions regardless of creation `seq`.
    pub(super) fn evict_older(&self, route: &Route, dead_since: Instant) {
        let mut evicted = Vec::new();
        {
            let mut idle = self.idle();
            retain_or_collect(&mut idle, &mut evicted, |i| {
                i.route != *route || i.since > dead_since
            });
        }
        drop(evicted);
    }

    pub(super) fn put(self: &Arc<Self>, session: Arc<Session>, route: Route) {
        if !session.is_reusable() {
            return;
        }
        let generation = self.current_generation(None);
        if session.network_generation < generation {
            return;
        }
        let mut evicted = Vec::new();
        {
            let mut idle = self.idle();
            retain_or_collect(&mut idle, &mut evicted, |i| {
                !i.session.is_closed() && i.session.network_generation >= generation
            });
            idle.push(IdleSession {
                session,
                route,
                since: Instant::now(),
            });
            while idle.len() > self.max_idle {
                if let Some((oldest, _)) =
                    idle.iter().enumerate().min_by_key(|(_, i)| i.session.seq)
                {
                    evicted.push(idle.swap_remove(oldest));
                } else {
                    break;
                }
            }
        }
        drop(evicted);
        self.cleaner.call_once(|| {
            tokio::spawn(Self::clean_regularly(
                Arc::downgrade(self),
                self.check_interval,
            ));
        });
    }

    async fn clean_regularly(pool: Weak<Self>, interval: Duration) {
        loop {
            tokio::time::sleep(interval).await;
            let Some(pool) = pool.upgrade() else { return };
            pool.clean();
        }
    }

    /// Closes sessions from older network generations and those idle for too
    /// long, the oldest first.
    fn clean(&self) {
        let generation = self.current_generation(None);
        let mut evicted = Vec::new();
        {
            let mut idle = self.idle();
            retain_or_collect(&mut idle, &mut evicted, |i| {
                !i.session.is_closed() && i.session.network_generation >= generation
            });
            idle.sort_by_key(|i| std::cmp::Reverse(i.session.seq));
            let mut kept = 0;
            retain_or_collect(&mut idle, &mut evicted, |i| {
                let keep =
                    i.since.elapsed() < self.idle_timeout || kept < self.min_idle;
                kept += usize::from(keep);
                keep
            });
        }
        drop(evicted);
    }
}

/// Keeps elements matching `pred` in `vec`, moving removed elements into
/// `removed` so their destructors run outside the pool mutex.
fn retain_or_collect<T>(
    vec: &mut Vec<T>,
    removed: &mut Vec<T>,
    mut pred: impl FnMut(&T) -> bool,
) {
    let mut i = 0;
    while i < vec.len() {
        if pred(&vec[i]) {
            i += 1;
        } else {
            removed.push(vec.swap_remove(i));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::session::tests::{connected, connected_with_generation},
        *,
    };

    fn route(so_mark: u32) -> Route {
        Route {
            iface: None,
            so_mark: Some(so_mark.into()),
        }
    }

    #[tokio::test]
    async fn takes_the_newest_open_session_of_the_route() -> anyhow::Result<()> {
        let pool = Arc::new(SessionPool::new(PoolOptions::default()));
        let (old, _old_server) = connected().await?;
        let (new, _new_server) = connected().await?;
        let (other, _other_server) = connected().await?;
        let (dead, dead_server) = connected().await?;
        let newest = new.seq;
        pool.put(new, route(1));
        pool.put(old, route(1));
        pool.put(other, route(2));
        pool.put(dead.clone(), route(1));
        drop(dead_server);
        dead.closed().await;

        assert_eq!(
            pool.take(&route(1), 0, true).map(|(s, _)| s.seq),
            Some(newest)
        );
        assert_eq!(pool.len(), 2);
        assert!(pool.take(&route(3), 0, true).is_none());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn closes_the_oldest_idle_sessions() -> anyhow::Result<()> {
        let pool = Arc::new(SessionPool::new(PoolOptions {
            check_interval: Some(Duration::from_secs(10)),
            idle_timeout: Some(Duration::from_secs(15)),
            min_idle: 1,
        }));
        let (old, _old_server) = connected().await?;
        let (new, _new_server) = connected().await?;
        let newest = new.seq;
        pool.put(old, route(1));
        pool.put(new, route(1));

        tokio::time::sleep(Duration::from_secs(11)).await;
        assert_eq!(pool.len(), 2);
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(pool.len(), 1);
        assert_eq!(
            pool.take(&route(1), 0, true).map(|(s, _)| s.seq),
            Some(newest)
        );
        Ok(())
    }

    #[tokio::test]
    async fn evicts_oldest_when_max_idle_exceeded() -> anyhow::Result<()> {
        let pool = Arc::new(SessionPool::new(PoolOptions::default()));
        let mut servers = Vec::new();
        let mut seqs = Vec::new();
        for _ in 0..(MAX_IDLE_SESSIONS + 5) {
            let (session, server) = connected().await?;
            seqs.push(session.seq);
            servers.push(server);
            pool.put(session, route(1));
        }
        assert_eq!(pool.len(), MAX_IDLE_SESSIONS);
        let newest = *seqs.last().unwrap();
        assert_eq!(
            pool.take(&route(1), 0, true).map(|(s, _)| s.seq),
            Some(newest)
        );
        Ok(())
    }

    #[tokio::test]
    async fn discards_stale_network_generation_sessions() -> anyhow::Result<()> {
        let pool = Arc::new(SessionPool::new(PoolOptions {
            min_idle: 2,
            ..Default::default()
        }));
        let (old_gen, _s1) = connected_with_generation(0).await?;
        let (new_gen, _s2) = connected_with_generation(1).await?;
        let new_seq = new_gen.seq;
        pool.put(old_gen, route(1));
        assert_eq!(pool.len(), 1);

        // Taking with generation 1 evicts the generation-0 session even with
        // min_idle > 0.
        assert!(pool.take(&route(1), 1, true).is_none());
        assert_eq!(pool.len(), 0);

        // Putting a late generation-0 session after generation 1 is observed is
        // rejected immediately.
        let (late_old, _s3) = connected_with_generation(0).await?;
        pool.put(late_old, route(1));
        assert_eq!(pool.len(), 0);

        pool.put(new_gen, route(1));
        assert_eq!(
            pool.take(&route(1), 1, true).map(|(s, _)| s.seq),
            Some(new_seq)
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn clean_evicts_stale_network_generation_without_take()
    -> anyhow::Result<()> {
        let resolver: ThreadSafeDNSResolver =
            Arc::new(crate::app::dns::SystemResolver::new(false)?);
        let pool = Arc::new(SessionPool::new(PoolOptions {
            check_interval: Some(Duration::from_secs(10)),
            idle_timeout: Some(Duration::from_secs(60)),
            min_idle: 1,
        }));
        pool.observe_resolver(&resolver);
        let (s, _srv) = connected_with_generation(0).await?;
        pool.put(s, route(1));
        assert_eq!(pool.len(), 1);

        resolver.reset_connections().await;
        tokio::time::sleep(Duration::from_secs(11)).await;
        assert_eq!(
            pool.len(),
            0,
            "background clean must evict stale sessions without new requests"
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn evict_older_preserves_freshly_returned_older_seq() -> anyhow::Result<()>
    {
        let pool = Arc::new(SessionPool::new(PoolOptions::default()));
        // s1 has smaller seq, s2 has larger seq; s2 goes idle first (aged),
        // then s1 returns freshly active later.
        let (s1, _srv1) = connected().await?;
        let (s2, _srv2) = connected().await?;
        let (s3, _srv3) = connected().await?;
        let (other, _srv4) = connected().await?;
        let (seq1, other_seq) = (s1.seq, other.seq);

        pool.put(s3, route(1));
        tokio::time::sleep(Duration::from_secs(2)).await;
        pool.put(s2, route(1));
        let dead_since = Instant::now();
        tokio::time::sleep(IDLE_PING_THRESHOLD + Duration::from_secs(1)).await;
        pool.put(s1, route(1));
        pool.put(other, route(2));

        // Fresh s1 must be preferred over aged s2 despite lower seq.
        let (taken, _) = pool
            .take(&route(1), 0, true)
            .expect("fresh s1 must be returned");
        assert_eq!(taken.seq, seq1);

        // Re-park the same lower-seq s1 as fresh and simulate aged s2 failing
        // ping: evict_older by dead_since drops aged s3 & s2 while keeping
        // fresh s1 (despite seq1 < s2.seq) and route 2.
        pool.put(taken, route(1));
        pool.evict_older(&route(1), dead_since);
        assert_eq!(pool.len(), 2);
        assert_eq!(
            pool.take(&route(1), 0, true).map(|(s, _)| s.seq),
            Some(seq1)
        );
        assert_eq!(
            pool.take(&route(2), 0, true).map(|(s, _)| s.seq),
            Some(other_seq)
        );
        Ok(())
    }
}
