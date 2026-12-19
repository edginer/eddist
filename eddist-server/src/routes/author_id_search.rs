use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use axum_extra::extract::CookieJar;
use chrono::{NaiveDate, Utc};
use eddist_core::{
    domain::{board::validate_board_key, ip_addr::ReducedIpAddr},
    redis_keys::{
        AUTHOR_ID_SEARCH_GLOBAL_RATE_LIMIT_KEY, author_id_search_ip_rate_limit_key,
        author_id_search_user_rate_limit_key,
    },
    server_settings::author_id_search_window,
    utils::to_ja_datetime,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    AppState,
    repositories::response_lookup_repository::PAGE_SIZE,
    services::{
        AppService, BoardLookupError,
        board_info_service::BoardInfoServiceInput,
        server_settings_cache::{AuthorIdSearchMode, ServerSettingKey},
        user_page_service::UserPageError,
    },
    utils::{get_origin_ip, incr_fixed_window},
};

/// Applies per registered user, or per reduced client IP when anyone may search.
const USER_WINDOW: i64 = 60;
const USER_LIMIT: i64 = 10;
const GLOBAL_WINDOW: i64 = 1;
const GLOBAL_LIMIT: i64 = 5;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SearchPath {
    board_key: String,
    date: Option<String>,
    author_id: Option<String>,
    page: Option<String>,
}

struct SearchTarget {
    date: NaiveDate,
    author_id: String,
    page: u32,
}

impl SearchTarget {
    /// Rejects every spelling but the canonical one so each search has exactly one URL.
    fn parse(date: &str, author_id: &str, page: Option<&str>) -> Option<Self> {
        let parsed_date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
        if parsed_date.format("%Y-%m-%d").to_string() != date || author_id.contains('/') {
            return None;
        }

        let author_id = author_id.replace('_', "/");
        if !valid_author_id(&author_id) {
            return None;
        }

        let page = match page {
            None => 1,
            Some(raw) => raw
                .parse::<u32>()
                .ok()
                .filter(|page| *page >= 2 && page.to_string() == raw)?,
        };

        Some(Self {
            date: parsed_date,
            author_id,
            page,
        })
    }
}

enum Requester {
    User(Uuid),
    Anonymous(String),
}

impl Requester {
    fn rate_limit_key(&self) -> String {
        match self {
            Self::User(user_id) => author_id_search_user_rate_limit_key(*user_id),
            Self::Anonymous(reduced_ip) => author_id_search_ip_rate_limit_key(reduced_ip),
        }
    }
}

#[derive(Serialize)]
struct LookupPage {
    date: NaiveDate,
    oldest_date: NaiveDate,
    board_name: String,
    posts: Vec<Option<LookupPost>>,
    next_page: Option<u32>,
}

#[derive(Serialize)]
struct LookupPost {
    posted_at: String,
    thread_number: i64,
    title: String,
    name: String,
    body: String,
}

pub(crate) async fn get_author_id_search(
    State(state): State<AppState>,
    Path(path): Path<SearchPath>,
    jar: CookieJar,
    headers: HeaderMap,
) -> Response {
    respond(lookup(&state, path, jar, &headers).await)
}

fn respond(result: Result<LookupPage, Response>) -> Response {
    let mut response = match result {
        Ok(page) => Json(page).into_response(),
        Err(response) => response,
    };

    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );

    response
}

async fn lookup(
    state: &AppState,
    path: SearchPath,
    jar: CookieJar,
    headers: &HeaderMap,
) -> Result<LookupPage, Response> {
    let settings = state.ctx.server_settings.snapshot();
    let window = author_id_search_window(
        Utc::now(),
        settings.get(ServerSettingKey::AuthorIdSearchDays),
    );

    let user_page = state.services.user_page();
    let requester = match settings.author_id_search_mode() {
        AuthorIdSearchMode::Off => return Err(StatusCode::NOT_FOUND.into_response()),
        AuthorIdSearchMode::RegisteredOnly => {
            let session = jar
                .get("user-sid")
                .ok_or_else(|| StatusCode::UNAUTHORIZED.into_response())?;
            let user_id = user_page
                .session_user_id(session.value())
                .await
                .map_err(auth_error)?;
            Requester::User(user_id)
        }
        AuthorIdSearchMode::Everyone | AuthorIdSearchMode::EveryoneHidden => {
            // Requests that bypass the CDN carry no client IP and share one bucket.
            let ip = get_origin_ip(headers).unwrap_or("unknown");
            Requester::Anonymous(ReducedIpAddr::from(ip.to_owned()).to_string())
        }
    };

    let target = match (&path.date, &path.author_id) {
        (Some(date), Some(author_id)) => Some(
            SearchTarget::parse(date, author_id, path.page.as_deref())
                .ok_or_else(|| StatusCode::BAD_REQUEST.into_response())?,
        ),
        _ => None,
    };

    if validate_board_key(&path.board_key).is_err() {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    let date = target.as_ref().map_or(*window.end(), |target| target.date);
    if !window.contains(&date) {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }

    if target.is_some() {
        let mut redis = state.redis_conn.clone();
        for (key, window, limit) in [
            (requester.rate_limit_key(), USER_WINDOW, USER_LIMIT),
            (
                AUTHOR_ID_SEARCH_GLOBAL_RATE_LIMIT_KEY.to_owned(),
                GLOBAL_WINDOW,
                GLOBAL_LIMIT,
            ),
        ] {
            let count = incr_fixed_window(&mut redis, &key, window)
                .await
                .map_err(unavailable)?;
            if count > limit {
                return Err((
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, window.to_string())],
                )
                    .into_response());
            }
        }
    }

    if let Requester::User(user_id) = requester {
        user_page.enabled_user(user_id).await.map_err(auth_error)?;
    }

    let board = state
        .services
        .board_info()
        .execute(BoardInfoServiceInput {
            board_key: path.board_key,
        })
        .await
        .map_err(|error| match error {
            BoardLookupError::NotFound => StatusCode::NOT_FOUND.into_response(),
            error => unavailable(error),
        })?;

    let mut page = LookupPage {
        date,
        oldest_date: *window.start(),
        board_name: board.name,
        posts: Vec::new(),
        next_page: None,
    };

    let Some(target) = target else {
        return Ok(page);
    };

    let offset = u64::from(target.page - 1) * PAGE_SIZE as u64;
    let mut candidates = state
        .response_lookup_repo
        .candidates(date, board.board_id, target.author_id.as_bytes(), offset)
        .await
        .map_err(unavailable)?;

    if candidates.len() > PAGE_SIZE {
        page.next_page = target.page.checked_add(1);
    }
    candidates.truncate(PAGE_SIZE);

    page.posts = candidates
        .into_iter()
        .map(|candidate| {
            if candidate.is_abone != Some(false) {
                return None;
            }
            Some(LookupPost {
                posted_at: to_ja_datetime(candidate.created_at.and_utc()),
                thread_number: candidate.thread_number?,
                title: candidate.title?,
                name: candidate
                    .author_name
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| board.default_name.clone()),
                body: candidate.body?,
            })
        })
        .collect();

    Ok(page)
}

fn valid_author_id(id: &str) -> bool {
    id.len() == 9
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'/'))
}

fn auth_error(error: UserPageError) -> Response {
    match error {
        UserPageError::SessionNotFound => StatusCode::UNAUTHORIZED.into_response(),
        UserPageError::UserDisabled => StatusCode::FORBIDDEN.into_response(),
        error => unavailable(error),
    }
}

fn unavailable(error: impl std::fmt::Display) -> Response {
    tracing::warn!(%error, "Post ID lookup unavailable");
    StatusCode::SERVICE_UNAVAILABLE.into_response()
}
