use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

mod access;
mod backpressure;
mod history_cache;
pub(crate) mod request;
mod snapshot;
#[cfg(test)]
mod spec006_e2e_tests;
#[cfg(test)]
mod spec007_e2e_tests;
#[cfg(test)]
mod test_support;
pub(crate) mod v2;

use crate::revocation::LiveGuard;
use crate::throttle::DirectLookupLimiter;
use anyhow::{Result, ensure};
use axum::{
    extract::{
        ConnectInfo, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use chat_core::valid_body;
use sqlx::PgPool;
use tokio::{sync::watch, time::timeout};
use uuid::Uuid;

use crate::{auth::Auth, messages, revocation::Revocation, store};

#[derive(Clone)]
pub struct Chat {
    pool: PgPool,
    pub(crate) admission: crate::admission::Admission,
    trusted_proxy: bool,
    pub(crate) origin: HeaderValue,
    events: tokio::sync::broadcast::Sender<snapshot::BusEvent>,
    requests: request::RequestLayer,
    auth: Auth,
    #[allow(dead_code)]
    direct_lookup: Arc<DirectLookupLimiter>,
    revocation: Revocation,
    history_cache: history_cache::HistoryCache,
    backpressure: Arc<Mutex<backpressure::RequestLimiter>>,
    access: access::AccessRegistry,
    previews: v2::preview::PreviewService,
    #[cfg(test)]
    stages: Option<tokio::sync::mpsc::UnboundedSender<&'static str>>,
    #[cfg(test)]
    registration_gate: Option<Arc<tokio::sync::Semaphore>>,
    #[cfg(test)]
    snapshot_gate: Option<Arc<tokio::sync::Semaphore>>,
    #[cfg(test)]
    chunk_gate: Option<Arc<tokio::sync::Semaphore>>,
    #[cfg(test)]
    response_gate: Option<Arc<tokio::sync::Semaphore>>,
    #[cfg(test)]
    snapshot_marker_gate: Option<v2::ReadStateHandoff>,
    #[cfg(test)]
    live_marker_gate: Option<v2::ReadStateHandoff>,
}

impl Chat {
    pub fn new(
        pool: PgPool,
        origin: HeaderValue,
        auth: Auth,
        revocation: Revocation,
        direct_lookup: Arc<DirectLookupLimiter>,
    ) -> Self {
        let events = tokio::sync::broadcast::channel(backpressure::QUEUE_MAX_EVENTS).0;
        let history_cache = history_cache::HistoryCache::new();
        let access = access::AccessRegistry::default();
        let mut requests = request::RequestLayer::new(
            pool.clone(),
            events.clone(),
            history_cache.clone(),
            direct_lookup.clone(),
        );
        requests.registry = access.clone();
        Self {
            pool,
            admission: crate::admission::Admission::new(32, 4096),
            trusted_proxy: false,
            requests,
            origin,
            events,
            auth,
            direct_lookup,
            revocation,
            history_cache,
            backpressure: Default::default(),
            access,
            previews: v2::preview::PreviewService::new(),
            #[cfg(test)]
            stages: None,
            #[cfg(test)]
            registration_gate: None,
            #[cfg(test)]
            snapshot_gate: None,
            #[cfg(test)]
            chunk_gate: None,
            #[cfg(test)]
            response_gate: None,
            #[cfg(test)]
            snapshot_marker_gate: None,
            #[cfg(test)]
            live_marker_gate: None,
        }
    }

    pub fn with_group_dm_max_participants(mut self, limit: usize) -> Self {
        self.requests.group_dm_max_participants = limit;
        self
    }

    pub fn with_admission(mut self, per_ip: u32, total: u32, trusted_proxy: bool) -> Self {
        self.admission = crate::admission::Admission::new(per_ip, total);
        self.trusted_proxy = trusted_proxy;
        self
    }
}

pub async fn upgrade(
    State(chat): State<Chat>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if headers
        .get(header::ORIGIN)
        .is_some_and(|origin| origin != chat.origin)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let ip = crate::auth_http::client_ip(&headers, peer, chat.trusted_proxy);
    let Some(permit) = chat.admission.reserve(ip) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    upgrade
        .max_frame_size(v2::ADAPTER_CAP)
        .max_message_size(v2::ADAPTER_CAP)
        .on_upgrade(move |mut socket| async move {
            if let Err(error) = v2::dispatch(&chat, &mut socket, permit).await {
                tracing::debug!(%error, "chat connection ended");
            }
        })
}
