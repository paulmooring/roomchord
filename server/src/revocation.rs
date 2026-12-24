use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use sqlx::{PgPool, postgres::PgListener};
use tokio::{sync::watch, time::MissedTickBehavior};
use uuid::Uuid;

#[derive(Clone)]
pub struct Revocation {
    inner: Arc<Inner>,
}

struct Inner {
    pool: PgPool,
    live: Mutex<HashMap<(Uuid, u64), Live>>,
    next_id: AtomicU64,
}

struct Live {
    account_id: Uuid,
    tx: watch::Sender<Option<String>>,
}

pub struct LiveGuard {
    revocation: Revocation,
    session_id: Uuid,
    live_id: u64,
    pub revoked: watch::Receiver<Option<String>>,
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        let mut live = self.revocation.inner.live.lock().unwrap();
        live.remove(&(self.session_id, self.live_id));
    }
}

impl Revocation {
    pub fn new(pool: PgPool) -> Self {
        Self {
            inner: Arc::new(Inner {
                pool,
                live: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
            }),
        }
    }

    pub fn start(&self) {
        let this = self.clone();
        tokio::spawn(async move {
            this.listen_forever().await;
        });
        let this = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                this.sweep().await;
            }
        });
    }

    pub fn register(&self, session_id: Uuid, account_id: Uuid) -> LiveGuard {
        let (tx, rx) = watch::channel::<Option<String>>(None);
        let live_id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        self.inner
            .live
            .lock()
            .unwrap()
            .insert((session_id, live_id), Live { account_id, tx });
        LiveGuard {
            revocation: self.clone(),
            session_id,
            live_id,
            revoked: rx,
        }
    }

    #[cfg(test)]
    pub fn live_count(&self, session_id: Uuid) -> usize {
        self.inner
            .live
            .lock()
            .unwrap()
            .keys()
            .filter(|(id, _)| *id == session_id)
            .count()
    }

    async fn listen_forever(self) {
        loop {
            if let Err(error) = self.listen_once().await {
                tracing::warn!(%error, "session revocation listener failed");
            }
            // Revalidate before reconnecting so a revocation committed
            // during the gap is not missed.
            self.sweep().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn listen_once(&self) -> Result<(), sqlx::Error> {
        let mut listener = PgListener::connect_with(&self.inner.pool).await?;
        listener.eager_reconnect(false);
        listener.listen("session_revoked").await?;

        // An immediate revalidation covers any revocations that committed
        // while the listener was down or reconnecting.
        self.sweep().await;
        self.receive_notifications(listener).await
    }

    #[cfg(test)]
    pub async fn start_listener_for_test(
        &self,
    ) -> tokio::task::JoinHandle<Result<(), sqlx::Error>> {
        let mut listener = PgListener::connect_with(&self.inner.pool).await.unwrap();
        listener.listen("session_revoked").await.unwrap();
        let this = self.clone();
        tokio::spawn(async move { this.receive_notifications(listener).await })
    }

    async fn receive_notifications(&self, mut listener: PgListener) -> Result<(), sqlx::Error> {
        loop {
            match listener.try_recv().await {
                Ok(Some(notification)) => {
                    self.handle_account(notification.payload()).await;
                }
                Ok(None) => continue,
                Err(error) => {
                    // With eager_reconnect(false), an Err means the connection
                    // was dropped and sqlx will not silently reconnect.
                    tracing::warn!(%error, "session revocation listener connection dropped");
                    return Err(error);
                }
            }
        }
    }

    async fn handle_account(&self, payload: &str) {
        let Ok(account_id) = payload.parse::<Uuid>() else {
            return;
        };
        let ids: Vec<Uuid> = self
            .inner
            .live
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, live)| live.account_id == account_id)
            .map(|((session_id, _), _)| *session_id)
            .collect();
        self.revalidate(ids).await;
    }

    async fn sweep(&self) {
        let ids: Vec<Uuid> = self
            .inner
            .live
            .lock()
            .unwrap()
            .keys()
            .map(|(session_id, _)| *session_id)
            .collect();
        self.revalidate(ids).await;
    }

    async fn revalidate(&self, ids: Vec<Uuid>) {
        if ids.is_empty() {
            return;
        }

        let mut reasons: HashMap<Uuid, Option<&'static str>> = ids
            .iter()
            .map(|id| (*id, Some("session_revoked")))
            .collect();

        let query_ids = ids.clone();
        let rows: Result<Vec<(Uuid, bool, bool, bool)>, sqlx::Error> = sqlx::query_as(
            "SELECT id,
                    revoked_at IS NOT NULL,
                    expires_at <= now(),
                    last_used_at <= now() - interval '30 days'
             FROM sessions
             WHERE id = ANY($1)",
        )
        .bind(query_ids)
        .fetch_all(&self.inner.pool)
        .await;

        match rows {
            Ok(rows) => {
                for (id, revoked, expired, idle) in rows {
                    let reason = if revoked {
                        Some("session_revoked")
                    } else if expired || idle {
                        Some("session_expired")
                    } else {
                        None
                    };
                    reasons.insert(id, reason);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "failed to revalidate live sessions");
                return;
            }
        }

        for (session_id, reason) in reasons {
            if let Some(reason) = reason {
                self.signal(session_id, reason);
            }
        }
    }

    fn signal(&self, session_id: Uuid, reason: &'static str) {
        let live = self.inner.live.lock().unwrap();
        for ((id, _), entry) in live.iter() {
            if *id == session_id {
                entry.tx.send_replace(Some(reason.to_string()));
            }
        }
    }
}
