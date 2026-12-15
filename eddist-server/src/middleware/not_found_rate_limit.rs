use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};

use eddist_core::redis_keys::not_found_access_count_key;

use crate::{
    AppState,
    utils::{get_origin_ip, incr_fixed_window},
};

const NOT_FOUND_WINDOW_SECS: i64 = 60;
const NOT_FOUND_THRESHOLD: i64 = 100;
const NOT_FOUND_PENALTY: Duration = Duration::from_secs(5 * 60);
/// Kako brute-forcing has come from one shared IPv6 /48 spread over hundreds of
/// addresses, each staying under the threshold.
const IPV6_PREFIX_SEGMENTS: usize = 3;

/// Only the 404 counter is shared via Redis; the penalty is checked before
/// every kako read, so it stays local to avoid a Redis round-trip there.
#[derive(Clone, Default)]
pub struct NotFoundPenaltyCache {
    penalized_until: Arc<RwLock<HashMap<String, Instant>>>,
}

impl NotFoundPenaltyCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn is_penalized(&self, source: &str) -> bool {
        match self.penalized_until.read().unwrap().get(source) {
            Some(until) if *until > Instant::now() => return true,
            Some(_) => {}
            None => return false,
        }

        self.penalized_until.write().unwrap().remove(source);
        false
    }

    fn penalize(&self, source: &str) {
        self.penalized_until
            .write()
            .unwrap()
            .insert(source.to_string(), Instant::now() + NOT_FOUND_PENALTY);
    }
}

/// IPv6 addresses collapse to their /48; anything unparsable is used verbatim
/// as before.
fn not_found_source(ip: &str) -> String {
    match ip.trim().parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Ok(IpAddr::V6(v6)) => {
            let mut segments = [0u16; 8];
            segments[..IPV6_PREFIX_SEGMENTS]
                .copy_from_slice(&v6.segments()[..IPV6_PREFIX_SEGMENTS]);
            format!("{}/48", std::net::Ipv6Addr::from(segments))
        }
        Err(_) => ip.to_string(),
    }
}

/// Paths probed internally (e.g. by k8s) without going through the CDN, so they
/// never carry a `Cf-Connecting-IP`/`X-Forwarded-For` header.
const SKIP_PATHS: [&str; 2] = ["/health-check", "/metrics"];

pub async fn not_found_rate_limit_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if SKIP_PATHS.contains(&request.uri().path()) {
        return next.run(request).await;
    }

    let Some(source) = get_origin_ip(request.headers()).map(not_found_source) else {
        return next.run(request).await;
    };

    let response = next.run(request).await;

    if response.status() == StatusCode::NOT_FOUND {
        let mut redis_conn = state.redis_conn.clone();
        let key = not_found_access_count_key(&source);

        let count = match incr_fixed_window(&mut redis_conn, &key, NOT_FOUND_WINDOW_SECS).await {
            Ok(count) => count,
            Err(e) => {
                tracing::error!("Failed to increment 404 counter for {source}: {e}");
                return response;
            }
        };

        if count > NOT_FOUND_THRESHOLD {
            tracing::warn!(
                "{source} exceeded 404 rate limit ({count} hits within {NOT_FOUND_WINDOW_SECS}s); blocking kako for {}s",
                NOT_FOUND_PENALTY.as_secs()
            );
            state.not_found_penalty_cache.penalize(&source);
        }
    }

    response
}

/// Rejects penalized sources before the handler reads R2. Other endpoints stay
/// open because a /48 can be shared by unrelated clients.
pub async fn kako_not_found_penalty_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if let Some(source) = get_origin_ip(request.headers()).map(not_found_source)
        && state.not_found_penalty_cache.is_penalized(&source)
    {
        tracing::warn!("{source} is under 404 rate limit penalty; rejecting kako with 429");
        return (StatusCode::TOO_MANY_REQUESTS, "Too Many Requests").into_response();
    }

    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_not_penalized_by_default() {
        let cache = NotFoundPenaltyCache::new();
        assert!(!cache.is_penalized("203.0.113.1"));
    }

    #[test]
    fn test_penalize_marks_source_as_penalized() {
        let cache = NotFoundPenaltyCache::new();
        cache.penalize("203.0.113.1");
        assert!(cache.is_penalized("203.0.113.1"));
        assert!(!cache.is_penalized("203.0.113.2"));
    }

    #[test]
    fn test_expired_penalty_is_cleared() {
        let cache = NotFoundPenaltyCache::new();
        cache.penalized_until.write().unwrap().insert(
            "203.0.113.1".to_string(),
            Instant::now() - Duration::from_secs(1),
        );

        assert!(!cache.is_penalized("203.0.113.1"));
        assert!(
            !cache
                .penalized_until
                .read()
                .unwrap()
                .contains_key("203.0.113.1")
        );
    }

    #[test]
    fn test_ipv6_addresses_share_their_48() {
        for ip in [
            "2001:db8:1::1",
            "2001:db8:1:ffff:ffff:ffff:ffff:ffff",
            "2001:0db8:0001:0002::abcd",
        ] {
            assert_eq!(not_found_source(ip), "2001:db8:1::/48", "{ip}");
        }
        assert_eq!(not_found_source("2001:db8:2::1"), "2001:db8:2::/48");
    }

    #[test]
    fn test_ipv4_stays_per_address() {
        assert_eq!(not_found_source("203.0.113.1"), "203.0.113.1");
        assert_eq!(not_found_source("::ffff:203.0.113.1"), "203.0.113.1");
    }

    #[test]
    fn test_unparsable_source_is_kept_verbatim() {
        assert_eq!(not_found_source("localhost"), "localhost");
    }
}
