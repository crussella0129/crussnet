//! Peer-list cache fed by a background refresher.
//!
//! [`Discovery::start`] spawns a Tokio task that polls a
//! [`TailscaleClient`] at `interval` and atomically swaps the most recent
//! [`Status`] into a shared slot. Read-side callers (the daemon, the
//! Phase-2 web UI) take cheap snapshots via [`Discovery::current`].
//!
//! Refresh failures are logged and the previous snapshot stays in place —
//! a transient tailscale daemon hiccup must not blank the peer list.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::tailscale::{Status, TailscaleClient};

#[derive(Clone)]
pub struct Discovery {
    current: Arc<RwLock<Option<Arc<Status>>>>,
}

impl Discovery {
    /// Spawn the background refresher. The returned `Discovery` is cheap
    /// to clone and pass into request handlers. The `JoinHandle` is
    /// returned so the daemon can cancel the task on shutdown.
    pub fn start<C: TailscaleClient>(client: C, interval: Duration) -> (Self, JoinHandle<()>) {
        let current = Arc::new(RwLock::new(None::<Arc<Status>>));
        let writer = current.clone();
        let handle = tokio::spawn(async move {
            // tokio::time::interval's first tick fires immediately
            // (MissedTickBehavior::Burst by default), so the initial fetch
            // happens at start-up, not after one full interval.
            let mut ticker = tokio::time::interval(interval);
            loop {
                ticker.tick().await;
                match client.status().await {
                    Ok(status) => {
                        let peer_count = status.peer_count();
                        let backend = status.backend_state.clone();
                        if let Ok(mut w) = writer.write() {
                            *w = Some(Arc::new(status));
                        }
                        info!(peers = peer_count, %backend, "tailnet status refreshed");
                    }
                    Err(e) => {
                        warn!(error = %e, "tailnet status refresh failed; keeping previous snapshot")
                    }
                }
            }
        });
        (Self { current }, handle)
    }

    /// Most recent successfully fetched status, if any has arrived yet.
    /// Consumed by the Phase 2 web-UI handlers (peer list + detail
    /// pages); Phase 1 only writes into the cache via the background task.
    #[allow(dead_code)]
    pub fn current(&self) -> Option<Arc<Status>> {
        self.current.read().ok().and_then(|g| g.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tailscale::TailscaleError;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    #[derive(Clone)]
    struct FakeClient {
        status_to_return: Arc<Mutex<Status>>,
        call_count: Arc<AtomicUsize>,
    }

    impl FakeClient {
        fn new(s: Status) -> Self {
            Self {
                status_to_return: Arc::new(Mutex::new(s)),
                call_count: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl TailscaleClient for FakeClient {
        async fn status(&self) -> std::result::Result<Status, TailscaleError> {
            self.call_count.fetch_add(1, Ordering::SeqCst);
            Ok(self.status_to_return.lock().unwrap().clone())
        }
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn initial_fetch_happens_immediately() {
        let s = Status {
            backend_state: "Running".into(),
            ..Status::default()
        };
        let fake = FakeClient::new(s);
        let counter = fake.call_count.clone();

        let (disc, _h) = Discovery::start(fake, Duration::from_secs(30));

        // Yield so the spawned task gets to run; with paused time, the
        // interval's first tick (t=0) fires right away.
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(1)).await;

        let snap = disc.current().expect("first refresh must populate cache");
        assert_eq!(snap.backend_state, "Running");
        assert!(counter.load(Ordering::SeqCst) >= 1);
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn refresh_happens_on_interval() {
        let fake = FakeClient::new(Status::default());
        let counter = fake.call_count.clone();

        let (_disc, _h) = Discovery::start(fake, Duration::from_secs(5));
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(1)).await; // first tick
        let after_first = counter.load(Ordering::SeqCst);

        tokio::time::advance(Duration::from_secs(5)).await;
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(1)).await; // second tick

        let after_second = counter.load(Ordering::SeqCst);
        assert!(
            after_second > after_first,
            "expected another refresh after one interval; got first={after_first} second={after_second}"
        );
    }
}
