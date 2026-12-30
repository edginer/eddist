mod common;

use axum::body::Bytes;
use common::{TestContext, fixtures::*};
use eddist_core::{redis_keys::thread_cache_key, utils::to_ja_datetime};
use http::{HeaderName, HeaderValue};
use redis::AsyncCommands;

#[tokio::test]
async fn test_author_id_search_authentication_limits_and_live_and_archived_results() {
    use chrono::{TimeDelta, Utc};
    use eddist_core::{
        redis_keys::{
            AUTHOR_ID_SEARCH_GLOBAL_RATE_LIMIT_KEY, author_id_search_user_rate_limit_key,
        },
        server_settings::{
            KEY_AUTHOR_ID_SEARCH_DAYS, KEY_AUTHOR_ID_SEARCH_MODE, KEY_ENABLE_IDP_LINKING,
        },
    };
    use uuid::Uuid;

    let today = eddist_core::utils::jst_date(Utc::now());
    let yesterday = today - TimeDelta::days(1);
    let start = (today.and_hms_opt(0, 0, 0).unwrap() - TimeDelta::hours(9)).and_utc();
    let ctx = TestContext::with_server_settings(&[
        (KEY_AUTHOR_ID_SEARCH_MODE, "registered_only"),
        (KEY_ENABLE_IDP_LINKING, "true"),
        (KEY_AUTHOR_ID_SEARCH_DAYS, "2"),
    ])
    .await;
    let enabled_features = async || {
        ctx.server
            .get("/.well-known/appspecific/cc.eddibb.eddist.json")
            .await
            .json::<serde_json::Value>()["enabled_features"]
            .clone()
    };
    assert_eq!(
        enabled_features().await,
        serde_json::json!(["user_registration", "author_id_search"])
    );

    let search =
        |date: chrono::NaiveDate| format!("/api/experiment/author-id-search/{date}/AbC.123_x");
    let path = &search(today);
    let request = |path: &str, sid: &str| {
        ctx.server
            .get(path)
            .add_header("cookie", format!("user-sid={sid}"))
    };

    let mut redis = ctx.redis_conn.clone();
    let mut set_global_count = async |count: Option<i64>| match count {
        Some(count) => redis
            .set_ex::<_, _, ()>(AUTHOR_ID_SEARCH_GLOBAL_RATE_LIMIT_KEY, count, 60)
            .await
            .unwrap(),
        None => redis
            .del::<_, ()>(AUTHOR_ID_SEARCH_GLOBAL_RATE_LIMIT_KEY)
            .await
            .unwrap(),
    };

    assert_eq!(ctx.server.get(path).await.status_code(), 401);
    assert_eq!(request(path, "invalid").await.status_code(), 401);

    let idp_id = create_test_idp(&ctx.pool, "author-id-search-idp").await;
    let user_id = create_test_user(&ctx.pool, idp_id, "enabled", true).await;
    let disabled_id = create_test_user(&ctx.pool, idp_id, "disabled", false).await;
    ctx.set_user_session("enabled", user_id).await;
    ctx.set_user_session("disabled", disabled_id).await;
    assert_eq!(request(path, "disabled").await.status_code(), 403);

    let board_id = Uuid::parse_str("01815522-2d2b-728f-af94-a234aabb6b20").unwrap();
    let (token, _) = create_test_authed_token(&ctx.pool, "192.0.2.10", "search-code").await;
    let live = create_test_thread(&ctx.pool, board_id, 1_700_000_000, "通常", token).await;
    let archived = create_test_thread(&ctx.pool, board_id, 1_700_000_001, "過去ログ", token).await;

    for (thread_id, author_id, seconds, is_abone) in [
        (live, "AbC.123/x", -1, false),
        (live, "AbC.123/x", 1, false),
        (live, "abC.123/x", 2, false),
        (archived, "AbC.123/x", 3, false),
        (archived, "AbC.123/x", 4, true),
        (live, "AbC.123/x", 5, true),
        (archived, "AbC.123/x", 51, false),
        (archived, "AbC.123/x", 51, false),
    ]
    .into_iter()
    .chain((6..=50).map(|seconds| (live, "AbC.123/x", seconds, false)))
    {
        let created_at = start + TimeDelta::seconds(seconds);
        let id = insert_test_response(
            &ctx.pool,
            &TestResponse {
                board_id,
                thread_id,
                authed_token_id: token,
                author_id,
                created_at,
                is_abone,
                res_order: seconds as i32,
            },
        )
        .await;
        ctx.app
            .state
            .ctx
            .response_lookup
            .record(id, board_id, author_id, created_at);
    }

    // A form view without an ID costs no rate-limit budget even when the global window is full.
    set_global_count(Some(5)).await;
    let form = request("/api/experiment/author-id-search", "enabled").await;
    form.assert_status_ok();
    let form = form.json::<serde_json::Value>();
    assert_eq!(form["date"], today.to_string());
    assert_eq!(form["oldest_date"], yesterday.to_string());
    assert_eq!(form["posts"], serde_json::json!([]));
    set_global_count(None).await;

    let empty = request(path, "enabled").await;
    empty.assert_status_ok();
    assert_eq!(
        empty.json::<serde_json::Value>()["posts"],
        serde_json::json!([])
    );

    // Archiving can move the posts before the search index is flushed.
    archive_test_thread(&ctx.pool, archived).await;
    ctx.app.flush_response_lookup().await.unwrap();
    let results = request(path, "enabled").await;
    results.assert_status_ok();
    assert_eq!(results.header("cache-control"), "private, no-store");

    let page = results.json::<serde_json::Value>();
    let posts = page["posts"].as_array().unwrap();
    assert_eq!(posts.len(), 50);
    assert_eq!(posts[0]["title"], "通常");
    assert_eq!(
        posts[0]["posted_at"],
        to_ja_datetime(start + TimeDelta::seconds(1))
    );
    assert!(posts[0].get("res_order").is_none());
    assert_eq!(posts[0]["name"], "ポッドの名無し");
    assert_eq!(posts[0]["body"], "body");
    assert_eq!(posts[1]["title"], "過去ログ");
    assert_eq!(
        posts[1]["posted_at"],
        to_ja_datetime(start + TimeDelta::seconds(3))
    );
    assert_eq!(posts[1]["body"], "body");
    assert!(posts[2].is_null());
    assert!(posts[3].is_null());
    assert_eq!(posts[49]["title"], "過去ログ");

    let visible_times = posts.iter().filter_map(|post| post["posted_at"].as_str());
    assert!(visible_times.is_sorted());
    assert_eq!(page["next_page"], 2);

    let page = request(&format!("{path}/2"), "enabled")
        .await
        .json::<serde_json::Value>();
    assert_eq!(page["posts"].as_array().unwrap().len(), 1);
    assert_eq!(page["posts"][0]["title"], "過去ログ");
    assert!(page.get("next_page").unwrap().is_null());

    for malformed in [
        format!("{path}/0"),
        format!("{path}/1"),
        format!("{path}/02"),
        format!("/api/experiment/author-id-search/{today}/AbC.123%2Fx"),
        format!(
            "/api/experiment/author-id-search/{}/AbC.123_x",
            today.format("%Y%m%d")
        ),
        "/api/experiment/author-id-search/today/AbC.123_x".to_owned(),
    ] {
        assert_eq!(
            request(&malformed, "enabled").await.status_code(),
            400,
            "{malformed}"
        );
    }

    let page = request(&search(yesterday), "enabled")
        .await
        .json::<serde_json::Value>();
    assert_eq!(page["date"], yesterday.to_string());
    assert_eq!(page["posts"].as_array().unwrap().len(), 1);
    assert_eq!(page["posts"][0]["title"], "通常");

    let too_old = today - TimeDelta::days(2);
    assert_eq!(
        request(&search(too_old), "enabled").await.status_code(),
        400
    );

    set_global_count(Some(5)).await;
    let limited = request(path, "enabled").await;
    assert_eq!(limited.status_code(), 429);
    assert_eq!(limited.header("retry-after"), "1");
    set_global_count(None).await;

    let user_limit_key = author_id_search_user_rate_limit_key(user_id);
    ctx.redis_conn
        .clone()
        .set_ex::<_, _, ()>(&user_limit_key, 10, 60)
        .await
        .unwrap();

    ctx.set_user_session("another-session", user_id).await;
    let limited = request(path, "another-session").await;
    assert_eq!(limited.status_code(), 429);
    assert_eq!(limited.header("retry-after"), "60");

    ctx.set_server_setting(KEY_AUTHOR_ID_SEARCH_MODE, "off")
        .await;
    let closed = request(path, "enabled").await;
    assert_eq!(closed.status_code(), 404);
    assert_eq!(closed.header("cache-control"), "private, no-store");
    let user_count: i64 = ctx.redis_conn.clone().get(&user_limit_key).await.unwrap();
    assert_eq!(user_count, 11);
    assert_eq!(
        enabled_features().await,
        serde_json::json!(["user_registration"])
    );

    // Nothing is indexed while the search is off.
    let indexed = async || -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM daily_response_lookup WHERE board_id = ?")
            .bind(board_id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap()
    };
    let before = indexed().await;
    ctx.app
        .state
        .ctx
        .response_lookup
        .record(Uuid::now_v7(), board_id, "AbC.123/x", Utc::now());
    ctx.app.flush_response_lookup().await.unwrap();
    assert_eq!(indexed().await, before);

    // Nobody can log in while IdP linking is off, so registered_only closes the search.
    ctx.set_server_setting(KEY_AUTHOR_ID_SEARCH_MODE, "registered_only")
        .await;
    ctx.set_server_setting(KEY_ENABLE_IDP_LINKING, "false")
        .await;
    assert_eq!(request(path, "enabled").await.status_code(), 404);
    assert_eq!(enabled_features().await, serde_json::json!([]));
}

#[tokio::test]
async fn test_author_id_search_for_everyone_is_limited_per_client_ip() {
    use chrono::Utc;
    use eddist_core::{
        redis_keys::author_id_search_ip_rate_limit_key, server_settings::KEY_AUTHOR_ID_SEARCH_MODE,
    };

    let ctx = TestContext::with_server_settings(&[(KEY_AUTHOR_ID_SEARCH_MODE, "everyone")]).await;
    let enabled_features = async || {
        ctx.server
            .get("/.well-known/appspecific/cc.eddibb.eddist.json")
            .await
            .json::<serde_json::Value>()["enabled_features"]
            .clone()
    };
    assert_eq!(
        enabled_features().await,
        serde_json::json!(["author_id_search"])
    );

    let today = eddist_core::utils::jst_date(Utc::now());
    let path = &format!("/api/experiment/author-id-search/{today}/AbC.123_x");
    // Replaces the server-wide `CF-Connecting-IP: localhost` so each request has its own client IP.
    let request = |ip: &str| {
        ctx.server
            .get(path)
            .clear_headers()
            .add_header("cf-connecting-ip", ip)
    };

    let found = request("192.0.2.1").await;
    found.assert_status_ok();
    assert_eq!(
        found.json::<serde_json::Value>()["posts"],
        serde_json::json!([])
    );

    // Addresses in one IPv6 /64 share a budget; other clients keep theirs.
    ctx.redis_conn
        .clone()
        .set_ex::<_, _, ()>(author_id_search_ip_rate_limit_key("2001:db8:0:1"), 10, 60)
        .await
        .unwrap();
    let limited = request("2001:db8:0:1::2").await;
    assert_eq!(limited.status_code(), 429);
    assert_eq!(limited.header("retry-after"), "60");
    request("192.0.2.2").await.assert_status_ok();

    // everyone_hidden keeps the API open but tells web clients not to offer it.
    ctx.set_server_setting(KEY_AUTHOR_ID_SEARCH_MODE, "everyone_hidden")
        .await;
    assert_eq!(enabled_features().await, serde_json::json!([]));
    request("192.0.2.3").await.assert_status_ok();
}

#[tokio::test]
async fn test_auth_code_missing_or_empty_is_bad_request() {
    let ctx = TestContext::new().await;
    for form in [
        std::collections::HashMap::new(),
        std::collections::HashMap::from([("auth-code", "")]),
        std::collections::HashMap::from([("auth-code", "  ")]),
    ] {
        let response = ctx.server.post("/auth-code").form(&form).await;
        assert_eq!(response.status_code(), 400);
    }
}

#[tokio::test]
async fn test_dat_database_failure_does_not_increment_not_found_counter() {
    use eddist_core::redis_keys::not_found_access_count_key;
    let ctx = TestContext::new().await;
    let key = not_found_access_count_key("localhost");
    let mut redis_conn = ctx.redis_conn.clone();
    redis_conn.del::<_, ()>(&key).await.unwrap();
    ctx.pool.close().await;

    let response = ctx.server.get("/bbs/dat/1234567890.dat").await;
    assert_eq!(response.status_code(), 500);
    assert!(!redis_conn.exists::<_, bool>(&key).await.unwrap());
}

#[tokio::test]
async fn test_not_found_limit_blocks_only_kako_for_the_whole_ipv6_48() {
    use eddist_core::redis_keys::not_found_access_count_key;
    let ctx = TestContext::new().await;
    let board_id = create_test_board(&ctx.pool, "bbs", "テスト板").await;
    let (token_id, _) = create_test_authed_token(&ctx.pool, "127.0.0.1", "test-code").await;
    let thread_id = create_test_thread(&ctx.pool, board_id, 1234567890, "スレッド", token_id).await;
    create_test_response(&ctx.pool, board_id, thread_id, token_id, 1, "レス").await;

    let get_from = |path: &'static str, ip: &'static str| {
        ctx.server
            .get(path)
            .clear_headers()
            .add_header("Cf-Connecting-IP", HeaderValue::from_static(ip))
            .add_header("X-ASN-Num", "1")
            .add_header("User-Agent", "eddist-integration-test")
    };
    ctx.redis_conn
        .clone()
        .set::<_, _, ()>(not_found_access_count_key("2001:db8:1::/48"), 100)
        .await
        .unwrap();

    let missing = get_from("/bbs/dat/9999999999.dat", "2001:db8:1:a::1").await;
    assert_eq!(missing.status_code(), 404);

    let kako = get_from("/bbs/kako/1234/12345/1234567890.dat", "2001:db8:1:b::2").await;
    assert_eq!(kako.status_code(), 429);
    assert_eq!(
        get_from("/bbs/subject.txt", "2001:db8:1:b::2")
            .await
            .status_code(),
        200
    );
    assert_eq!(
        get_from("/bbs/dat/1234567890.dat", "2001:db8:1:b::2")
            .await
            .status_code(),
        200
    );
}

#[tokio::test]
async fn test_dat_board_without_board_info_is_not_found() {
    let ctx = TestContext::new().await;
    let board_id = create_test_board(&ctx.pool, "noinfo", "テスト板").await;
    sqlx::query("DELETE FROM boards_info WHERE id = ?")
        .bind(board_id)
        .execute(&ctx.pool)
        .await
        .unwrap();

    let response = ctx.server.get("/noinfo/dat/1234567890.dat").await;
    assert_eq!(response.status_code(), 404);
}

#[tokio::test]
async fn test_dat_redis_failure_falls_back_to_database() {
    let ctx = TestContext::new().await;
    let board_id = create_test_board(&ctx.pool, "fallback", "テスト板").await;
    let (token_id, _) = create_test_authed_token(&ctx.pool, "127.0.0.1", "test-code").await;
    let thread_id = create_test_thread(&ctx.pool, board_id, 1234567890, "スレッド", token_id).await;
    create_test_response(&ctx.pool, board_id, thread_id, token_id, 1, "DB fallback").await;
    // A wrong-type key makes LRANGE fail while the database remains available.
    ctx.redis_conn
        .clone()
        .set::<_, _, ()>(thread_cache_key("fallback", 1234567890), "wrong-type")
        .await
        .unwrap();
    let response = ctx.server.get("/fallback/dat/1234567890.dat").await;
    assert_eq!(response.status_code(), 200);
    assert!(decode_sjis(response.as_bytes()).contains("DB fallback"));
}

#[tokio::test]
async fn test_apps_load_settings_before_serving_and_do_not_share_them() {
    let closed =
        TestContext::with_server_settings(&[("bbs.close_new_authentication", "true")]).await;
    let open = TestContext::new().await;
    let empty_form = std::collections::HashMap::<&str, &str>::new();

    let response = closed.server.post("/auth-code").form(&empty_form).await;
    assert_eq!(response.status_code(), 503);
    let response = open.server.post("/auth-code").form(&empty_form).await;
    assert_eq!(response.status_code(), 400);
}

#[tokio::test]
async fn test_app_metadata_replaces_client_config_endpoint() {
    let ctx = TestContext::with_server_settings(&[("user.enable_idp_linking", "true")]).await;
    let response = ctx
        .server
        .get("/.well-known/appspecific/cc.eddibb.eddist.json")
        .add_header("host", "other.localhost")
        .await;

    assert_eq!(response.status_code(), 200);
    assert_eq!(response.header("content-type"), "application/json");
    assert_eq!(response.header("cache-control"), "s-maxage=60");
    let metadata: serde_json::Value = response.json();
    assert_eq!(metadata["schema_version"], 1);
    assert_eq!(metadata["domain"], "localhost");
    assert_eq!(metadata["bbs_name"], "エッヂ掲示板");
    assert_eq!(
        metadata["version"],
        option_env!("EDDIST_VERSION").unwrap_or("dev"),
    );
    assert_eq!(
        metadata["enabled_features"],
        serde_json::json!(["user_registration"]),
    );

    assert_eq!(
        ctx.server.get("/api/client-config").await.status_code(),
        404
    );
    assert_eq!(
        ctx.server
            .get("/api/experiment/author-id-search")
            .await
            .status_code(),
        404
    );
}

#[tokio::test]
async fn test_board_lookup_separates_missing_board_from_database_failure() {
    let ctx = TestContext::with_server_settings(&[("bbs.enable_safe_mode", "true")]).await;
    let paths = [
        "/nosuch/SETTING.TXT",
        "/nosuch/head.txt",
        "/api/nosuch/unsafe-thread-ids",
    ];
    for path in paths {
        assert_eq!(ctx.server.get(path).await.status_code(), 404, "{path}");
    }

    ctx.pool.close().await;
    for path in paths {
        assert_eq!(ctx.server.get(path).await.status_code(), 500, "{path}");
    }
}

#[tokio::test]
async fn test_post_to_missing_board_is_not_found_error() {
    let ctx = TestContext::new().await;
    let (_token_id, token) = create_test_authed_token(&ctx.pool, "192.168.1.1", "code-nb").await;
    let form_data = encode_sjis_form(&[
        ("bbs", "nosuch"),
        ("submit", "新規スレッド作成"),
        ("subject", "存在しない板"),
        ("FROM", ""),
        ("mail", ""),
        ("MESSAGE", "本文"),
    ]);

    let response = ctx
        .server
        .post("/test/bbs.cgi")
        .content_type("application/x-www-form-urlencoded")
        .add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_str(&format!("edge-token={}", token)).unwrap(),
        )
        .bytes(Bytes::from(form_data.into_bytes()))
        .await;

    assert_eq!(response.status_code(), 200);
    assert!(decode_sjis(response.as_bytes()).contains("E-NotFound"));
}

#[tokio::test]
async fn test_user_page_internal_failure_keeps_session_cookie() {
    use eddist_core::redis_keys::user_session_key;
    let ctx = TestContext::with_server_settings(&[("user.enable_idp_linking", "true")]).await;
    ctx.redis_conn
        .clone()
        .set::<_, _, ()>(
            user_session_key("live-sid"),
            uuid::Uuid::now_v7().to_string(),
        )
        .await
        .unwrap();
    ctx.pool.close().await;

    let response = ctx
        .server
        .get("/user")
        .add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_static("user-sid=live-sid"),
        )
        .await;

    assert_eq!(response.status_code(), 500);
    assert!(response.headers().get("set-cookie").is_none());
}

#[tokio::test]
async fn test_user_page_malformed_session_resets_session_cookie() {
    use eddist_core::redis_keys::user_session_key;
    let ctx = TestContext::with_server_settings(&[("user.enable_idp_linking", "true")]).await;
    ctx.redis_conn
        .clone()
        .set::<_, _, ()>(user_session_key("bad-sid"), "not-a-uuid")
        .await
        .unwrap();

    let response = ctx
        .server
        .get("/user")
        .add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_static("user-sid=bad-sid"),
        )
        .await;

    assert_eq!(response.status_code(), 302);
    assert!(response.headers().get("set-cookie").is_some());
}

#[tokio::test]
async fn test_idp_registration_redirect_separates_unknown_idp_from_internal_failure() {
    let ctx = TestContext::with_server_settings(&[("user.enable_idp_linking", "true")]).await;
    let request = || {
        ctx.server
            .get("/user/register/authz/idp/nosuch")
            .add_header(
                HeaderName::from_static("cookie"),
                HeaderValue::from_static("userreg-state-id=reg-state"),
            )
    };

    assert_eq!(request().await.status_code(), 400);

    ctx.pool.close().await;
    let response = request().await;
    assert_eq!(response.status_code(), 500);
    assert!(response.headers().get("set-cookie").is_none());
}

#[tokio::test]
async fn test_idp_callback_separates_rejection_from_internal_failure() {
    use eddist_core::redis_keys::user_login_oauth2_authreq_key;
    let ctx = TestContext::with_server_settings(&[("user.enable_idp_linking", "true")]).await;
    let request = || {
        ctx.server
            .get("/user/auth/callback?code=code&state=login-state")
            .add_header(
                HeaderName::from_static("cookie"),
                HeaderValue::from_static("user-login-state-id=login-state"),
            )
            .add_header(
                HeaderName::from_static("x-forwarded-for"),
                HeaderValue::from_static("127.0.0.1"),
            )
            .add_header(
                HeaderName::from_static("user-agent"),
                HeaderValue::from_static("test-agent"),
            )
            .add_header(
                HeaderName::from_static("x-asn-num"),
                HeaderValue::from_static("1"),
            )
    };

    assert_eq!(request().await.status_code(), 400);

    ctx.redis_conn
        .clone()
        .set::<_, _, ()>(user_login_oauth2_authreq_key("login-state"), "not-json")
        .await
        .unwrap();
    assert_eq!(request().await.status_code(), 500);
}

#[tokio::test]
async fn test_user_login_registers_unregistered_identity() {
    use axum::{
        Form, Json, Router,
        routing::{get, post},
    };
    use eddist_core::redis_keys::{authed_token_suspended_key, user_registration_rate_limit_key};
    use serde_json::json;

    const CLIENT_ID: &str = "test-client";
    const CLIENT_SECRET: &str = "test-secret";
    let ctx = TestContext::with_server_settings(&[("user.enable_idp_linking", "true")]).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let discovery = json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "jwks_uri": format!("{issuer}/jwks"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["HS256"],
    });
    let app = Router::new()
        .route("/.well-known/openid-configuration", get(move || async { Json(discovery) }))
        .route("/jwks", get(|| async { Json(json!({ "keys": [] })) }))
        .route("/token", post({
            let issuer = issuer.clone();
            move |Form(form): Form<std::collections::HashMap<String, String>>| {
                let issuer = issuer.clone();
                async move {
                    let (nonce, subject) = form["code"].split_once(':').unwrap();
                    let now = chrono::Utc::now().timestamp();
                    let claims = json!({
                        "iss": issuer, "aud": CLIENT_ID, "sub": subject,
                        "preferred_username": subject,
                        "iat": now, "exp": now + 600, "nonce": nonce,
                    });
                    let id_token = jsonwebtoken::encode(
                        &jsonwebtoken::Header::default(),
                        &claims,
                        &jsonwebtoken::EncodingKey::from_secret(CLIENT_SECRET.as_bytes()),
                    ).unwrap();
                    Json(json!({ "access_token": "test-token", "token_type": "Bearer", "id_token": id_token }))
                }
            }
        }));
    let idp_server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    sqlx::query(
        "INSERT INTO idps (id, idp_name, idp_display_name, oidc_config_url, client_id, client_secret, enabled)
         VALUES (UUID_TO_BIN(UUID()), 'test', 'Test', ?, ?, ?, TRUE)",
    )
    .bind(&issuer).bind(CLIENT_ID).bind(CLIENT_SECRET).execute(&ctx.pool).await.unwrap();
    let (token_id, token) = create_test_authed_token(&ctx.pool, "192.0.2.1", "first").await;
    let (other_token_id, other_token) =
        create_test_authed_token(&ctx.pool, "192.0.2.2", "second").await;

    let login = async |subject: &str, browser_token: Option<&str>| {
        let redirect = ctx.server.get("/user/login/authz/idp/test").await;
        assert_eq!(redirect.status_code(), 302, "{}", redirect.text());
        let auth = url::Url::parse(redirect.header("location").to_str().unwrap()).unwrap();
        let query: std::collections::HashMap<_, _> = auth.query_pairs().collect();
        let state = &query["state"];
        let nonce = &query["nonce"];
        let mut cookies = format!("user-login-state-id={state}");
        if let Some(token) = browser_token {
            cookies.push_str(&format!("; edge-token={token}"));
        }
        ctx.server
            .get(&format!(
                "/user/auth/callback?state={state}&code={nonce}:{subject}"
            ))
            .add_header("cookie", cookies)
            .await
    };

    let count_users = async || -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&ctx.pool)
            .await
            .unwrap()
    };
    let token_owner = async |id: uuid::Uuid| -> Option<uuid::Uuid> {
        sqlx::query_scalar("SELECT registered_user_id FROM authed_tokens WHERE id = ?")
            .bind(id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap()
    };
    let token_owner_by_value = async |token: &str| -> Option<uuid::Uuid> {
        sqlx::query_scalar("SELECT registered_user_id FROM authed_tokens WHERE token = ?")
            .bind(token)
            .fetch_one(&ctx.pool)
            .await
            .unwrap()
    };

    assert_eq!(login("first-user", None).await.status_code(), 400);
    assert_eq!(count_users().await, 0);

    let board_id = create_test_board(&ctx.pool, "regquota", "登録板").await;
    create_test_thread(&ctx.pool, board_id, 1333333334, "登録", token_id).await;
    for _ in 0..5 {
        let body = post_response(&ctx, "regquota", 1333333334, &token, "!userreg").await;
        assert!(body.contains("E-UserRegTempUrl"), "{body}");
    }

    let response = login("first-user", Some(&token)).await;
    assert_eq!(response.status_code(), 302, "{}", response.text());
    assert_eq!(response.header("location"), "/user/");
    assert_eq!(response.cookie("edge-token").value(), token);
    let user_id = token_owner(token_id).await.unwrap();
    let session_user: String = ctx
        .redis_conn
        .clone()
        .get(eddist_core::redis_keys::user_session_key(
            response.cookie("user-sid").value(),
        ))
        .await
        .unwrap();
    assert_eq!(session_user, user_id.to_string());

    let existing = login("first-user", Some(&other_token)).await;
    assert_eq!(existing.status_code(), 302, "{}", existing.text());
    assert_eq!(existing.cookie("edge-token").value(), other_token);
    assert_eq!(token_owner(other_token_id).await, Some(user_id));
    assert_eq!(login("first-user", None).await.status_code(), 302);

    let quota_key = user_registration_rate_limit_key("localhost");
    let used: i64 = ctx.redis_conn.clone().get(&quota_key).await.unwrap();
    assert_eq!(used, 1);
    ctx.redis_conn
        .clone()
        .set::<_, _, ()>(&quota_key, 5)
        .await
        .unwrap();
    let (limited_id, limited) = create_test_authed_token(&ctx.pool, "192.0.2.4", "limited").await;
    assert_eq!(
        login("second-user", Some(&limited)).await.status_code(),
        429
    );
    assert_eq!(count_users().await, 1);
    assert_eq!(token_owner(limited_id).await, None);

    ctx.redis_conn
        .clone()
        .del::<_, ()>(&quota_key)
        .await
        .unwrap();
    let response = login("second-user", Some(&limited)).await;
    assert_eq!(response.status_code(), 302, "{}", response.text());
    let second_user_id = token_owner(limited_id).await.unwrap();

    let switched = login("second-user", Some(&token)).await;
    assert_eq!(switched.status_code(), 302, "{}", switched.text());
    let replacement = switched.cookie("edge-token");
    assert_ne!(replacement.value(), token);
    assert_eq!(
        token_owner_by_value(replacement.value()).await,
        Some(second_user_id)
    );
    assert_eq!(token_owner(token_id).await, Some(user_id));

    let sets_edge_token = |response: &axum_test::TestResponse| {
        response
            .cookies()
            .iter()
            .any(|cookie| cookie.name() == "edge-token")
    };
    let unrestricted = login("first-user", None).await;
    assert!(sets_edge_token(&unrestricted));
    let first_sid = unrestricted.cookie("user-sid").value().to_string();

    let suspended_key = authed_token_suspended_key(&token_id.to_string());
    ctx.redis_conn
        .clone()
        .set::<_, _, ()>(&suspended_key, 1)
        .await
        .unwrap();
    let suspended = login("first-user", None).await;
    assert_eq!(suspended.status_code(), 302, "{}", suspended.text());
    assert!(!sets_edge_token(&suspended));
    let (fresh_id, fresh) = create_test_authed_token(&ctx.pool, "192.0.2.5", "fresh").await;
    let body = post_response(&ctx, "regquota", 1333333334, &fresh, "!userreg").await;
    let path = &body.split("/user/register/").nth(1).unwrap()[..5];
    let temp_url = ctx
        .server
        .get(&format!("/user/register/{path}"))
        .add_header("cookie", format!("user-sid={first_sid}"))
        .await;
    assert_eq!(temp_url.status_code(), 403, "{}", temp_url.text());
    assert!(token_owner(fresh_id).await.is_none());
    ctx.redis_conn
        .clone()
        .del::<_, ()>(&suspended_key)
        .await
        .unwrap();

    for (restrict, restore) in [
        (
            "UPDATE authed_tokens SET require_reauth = TRUE WHERE id = ?",
            "UPDATE authed_tokens SET require_reauth = FALSE WHERE id = ?",
        ),
        (
            "UPDATE authed_tokens SET validity = FALSE WHERE id = ?",
            "UPDATE authed_tokens SET validity = TRUE WHERE id = ?",
        ),
    ] {
        let update = |sql: &'static str| sqlx::query(sql).bind(other_token_id).execute(&ctx.pool);
        update(restrict).await.unwrap();
        let restricted = login("first-user", None).await;
        assert_eq!(restricted.status_code(), 302, "{}", restricted.text());
        assert!(!sets_edge_token(&restricted), "{restrict}");
        update(restore).await.unwrap();
    }
    assert!(sets_edge_token(&login("first-user", None).await));
    idp_server.abort();
}

/// Test 1: GET thread list via HTTP
#[tokio::test]
async fn test_get_thread_list() {
    let ctx = TestContext::new().await;

    // Setup: Create test board with some threads
    let board_id = create_test_board(&ctx.pool, "bbs", "テスト板").await;
    let (token_id, _) = create_test_authed_token(&ctx.pool, "127.0.0.1", "test-code").await;

    let thread1_id =
        create_test_thread(&ctx.pool, board_id, 1234567890, "テストスレッド1", token_id).await;
    let thread2_id =
        create_test_thread(&ctx.pool, board_id, 1234567891, "テストスレッド2", token_id).await;

    // Add some responses to make threads appear in the list
    create_test_response(&ctx.pool, board_id, thread1_id, token_id, 1, "レス1").await;
    create_test_response(&ctx.pool, board_id, thread2_id, token_id, 1, "レス2").await;

    // Test: GET /bbs/subject.txt
    let response = ctx.server.get("/bbs/subject.txt").await;

    assert_eq!(response.status_code(), 200);
    // Check content-type (case-insensitive, trimming trailing semicolon)
    let header_value = response.header("content-type");
    let content_type = header_value.to_str().unwrap().trim_end_matches(';');
    assert!(
        content_type.eq_ignore_ascii_case("text/plain; charset=shift_jis"),
        "Expected 'text/plain; charset=shift_jis' but got '{}'",
        content_type
    );

    // Verify the response body contains thread data in Shift-JIS
    let body_bytes = response.as_bytes();
    let body_text = decode_sjis(body_bytes);

    println!("Response Body:\n{}", body_text);
}

/// Test 2: GET thread via HTTP
#[tokio::test]
async fn test_get_thread() {
    let ctx = TestContext::new().await;

    // Setup: Create board, thread with responses
    let board_id = create_test_board(&ctx.pool, "test2", "テスト板2").await;
    let (token_id, _) = create_test_authed_token(&ctx.pool, "127.0.0.1", "code-test2").await;
    let thread_id =
        create_test_thread(&ctx.pool, board_id, 1234567892, "テストスレッド", token_id).await;

    create_test_response(
        &ctx.pool,
        board_id,
        thread_id,
        token_id,
        1,
        "1番目のレスポンス",
    )
    .await;
    create_test_response(
        &ctx.pool,
        board_id,
        thread_id,
        token_id,
        2,
        "2番目のレスポンス",
    )
    .await;
    create_test_response(
        &ctx.pool,
        board_id,
        thread_id,
        token_id,
        3,
        "3番目のレスポンス",
    )
    .await;

    // Test: GET /test2/dat/1234567892.dat
    let response = ctx.server.get("/test2/dat/1234567892.dat").await;

    assert_eq!(response.status_code(), 200);
    // Check content-type (case-insensitive, trimming trailing semicolon)
    let header_value = response.header("content-type");
    let content_type = header_value.to_str().unwrap().trim_end_matches(';');
    assert!(
        content_type.eq_ignore_ascii_case("text/plain; charset=shift_jis"),
        "Expected 'text/plain; charset=shift_jis' but got '{}'",
        content_type
    );

    let body_bytes = response.as_bytes();
    let body_text = decode_sjis(body_bytes);

    // Verify DAT format contains all 3 responses
    assert!(body_text.contains("1番目のレスポンス"));
    assert!(body_text.contains("2番目のレスポンス"));
    assert!(body_text.contains("3番目のレスポンス"));
}

/// Test 3: POST create thread via HTTP
#[tokio::test]
async fn test_create_thread() {
    let ctx = TestContext::with_server_settings(&[(
        eddist_core::server_settings::KEY_AUTHOR_ID_SEARCH_MODE,
        "everyone",
    )])
    .await;

    // Setup: Create board and authed token
    let board_id = create_test_board(&ctx.pool, "test3", "テスト板3").await;
    let (_token_id, token) = create_test_authed_token(&ctx.pool, "192.168.1.1", "code-test3").await;

    // Test: POST /test/bbs.cgi to create thread
    let form_data = encode_sjis_form(&[
        ("bbs", "test3"),
        ("submit", "新規スレッド作成"),
        ("subject", "新しいテストスレッド"),
        ("FROM", "テスト太郎"),
        ("mail", ""),
        ("MESSAGE", "これはテスト投稿です"),
    ]);

    let response = ctx
        .server
        .post("/test/bbs.cgi")
        .content_type("application/x-www-form-urlencoded")
        .add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_str(&format!("edge-token={}", token)).unwrap(),
        )
        .bytes(Bytes::from(form_data.into_bytes()))
        .await;

    assert_eq!(response.status_code(), 200);

    let response = ctx.server.get("/test3/subject.txt").await;
    let resp_bytes = response.as_bytes();
    let resp_text = decode_sjis(resp_bytes);
    assert!(resp_text.contains("新しいテストスレッド"));

    ctx.app.flush_response_lookup().await.unwrap();
    let indexed: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM daily_response_lookup WHERE board_id = ?")
            .bind(board_id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(indexed, 1);
}

/// Test 4: POST create response via HTTP
#[tokio::test]
async fn test_create_response() {
    let ctx = TestContext::with_server_settings(&[(
        eddist_core::server_settings::KEY_AUTHOR_ID_SEARCH_MODE,
        "everyone",
    )])
    .await;

    // Setup: Create board, thread, and token
    let board_id = create_test_board(&ctx.pool, "test4", "テスト板4").await;
    let (token_id, token) = create_test_authed_token(&ctx.pool, "192.168.1.2", "code-test4").await;
    let _thread_id =
        create_test_thread(&ctx.pool, board_id, 1111111111, "既存スレッド", token_id).await;

    // Test: POST /test/bbs.cgi to create response
    let form_data = encode_sjis_form(&[
        ("bbs", "test4"),
        ("submit", "書き込む"),
        ("key", "1111111111"),
        ("FROM", "レス太郎"),
        ("mail", ""),
        ("MESSAGE", "これはテストレスポンスです"),
    ]);

    let response = ctx
        .server
        .post("/test/bbs.cgi")
        .content_type("application/x-www-form-urlencoded")
        .add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_str(&format!("edge-token={}", token)).unwrap(),
        )
        .bytes(Bytes::from(form_data.into_bytes()))
        .await;

    let resp_bytes = response.as_bytes();
    let resp_text = decode_sjis(resp_bytes);

    assert_eq!(response.status_code(), 200);
    assert!(resp_text.contains("書きこみました"));

    ctx.get_thread_dat_with_retry("test4", "1111111111", |text| {
        text.contains("これはテストレスポンスです")
    })
    .await
    .expect("Failed to get correct DAT response");

    ctx.app.shutdown().await;
    let indexed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM daily_response_lookup l
         JOIN responses r ON r.id = l.response_id
         JOIN threads t ON t.id = r.thread_id
         WHERE l.board_id = ? AND t.thread_number = 1111111111",
    )
    .bind(board_id)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(indexed, 1);
}

/// Test 5: Auth code flow with response creation
#[tokio::test]
async fn test_auth_code_with_create_response() {
    println!("{:?}", std::env::current_dir().unwrap());

    let ctx = TestContext::new().await;

    // Setup: Create board and thread
    let board_id = create_test_board(&ctx.pool, "test5", "テスト板5").await;
    let (token_id, _) = create_test_authed_token(&ctx.pool, "10.0.0.1", "code-test5").await;
    let _thread_id = create_test_thread(
        &ctx.pool,
        board_id,
        2222222222,
        "認証テストスレッド",
        token_id,
    )
    .await;

    // Step 1: Try to create a response WITHOUT a token - should get auth code error
    let form_data = encode_sjis_form(&[
        ("bbs", "test5"),
        ("submit", "書き込む"),
        ("key", "2222222222"),
        ("FROM", "認証ユーザー"),
        ("mail", ""),
        ("MESSAGE", "認証されたレスポンスです"),
    ]);

    let response = ctx
        .server
        .post("/test/bbs.cgi")
        .content_type("application/x-www-form-urlencoded")
        .bytes(Bytes::from(form_data.clone().into_bytes()))
        .await;

    // Extract the edge-token cookie from the response
    let set_cookie = response.header("set-cookie");
    let cookie_str = set_cookie.to_str().unwrap();

    // Should get error page with auth code
    let resp_bytes = response.as_bytes();
    let resp_text = decode_sjis(resp_bytes);

    println!("First POST response (without token):\n{}", resp_text);

    // Extract auth code from error page
    // The error page contains text like: 認証コード'XXXXXX'を用いて
    let auth_code = if let Some(start) = resp_text.find("認証コード'") {
        let code_start = start + "認証コード'".len();
        if let Some(end) = resp_text[code_start..].find('\'') {
            &resp_text[code_start..code_start + end]
        } else {
            panic!("Could not find end of auth code in response: {}", resp_text);
        }
    } else {
        panic!("Could not find auth code in error response: {}", resp_text);
    };

    println!("Extracted auth code: {}", auth_code);

    // Step 2: POST the auth code to complete authentication and get token
    // (Skipping GET /auth-code since it requires template rendering which isn't set up in tests)
    let auth_form_data = format!("auth-code={}", auth_code);
    ctx.server
        .post("/auth-code")
        .content_type("application/x-www-form-urlencoded")
        .bytes(Bytes::from(auth_form_data.into_bytes()))
        .await;

    println!("Set-Cookie header: {}", cookie_str);

    let edge_token = if let Some(start) = cookie_str.find("edge-token=") {
        let token_start = start + 11;
        if let Some(end) = cookie_str[token_start..].find(';') {
            &cookie_str[token_start..token_start + end]
        } else {
            &cookie_str[token_start..]
        }
    } else {
        panic!(
            "Could not find edge-token in Set-Cookie header: {}",
            cookie_str
        );
    };

    println!("Extracted edge-token: {}", edge_token);

    // Step 3: Retry the original POST with the token
    let retry_response = ctx
        .server
        .post("/test/bbs.cgi")
        .content_type("application/x-www-form-urlencoded")
        .add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_str(&format!("edge-token={}", edge_token)).unwrap(),
        )
        .bytes(Bytes::from(form_data.into_bytes()))
        .await;

    assert_eq!(retry_response.status_code(), 200);

    let retry_bytes = retry_response.as_bytes();
    let retry_text = decode_sjis(retry_bytes);

    println!("Retry POST response (with token):\n{}", retry_text);

    assert!(retry_text.contains("書きこみました") || retry_text.contains("書き込みました"));

    // Step 4: Verify the response was created
    ctx.get_thread_dat_with_retry("test5", "2222222222", |text| {
        text.contains("認証されたレスポンスです")
    })
    .await
    .expect("Failed to get correct DAT response");
}

#[tokio::test]
async fn test_prefilled_auth_code_requires_the_issuing_browser() {
    let ctx = TestContext::new().await;
    create_test_board(&ctx.pool, "prefill", "自動入力テスト板").await;
    let form_data = encode_sjis_form(&[
        ("bbs", "prefill"),
        ("submit", "新規スレッド作成"),
        ("subject", "自動入力テスト"),
        ("FROM", ""),
        ("mail", ""),
        ("MESSAGE", "本文"),
    ]);

    for (prefilled, send_own_cookie, expected) in [
        ("1", None, false),
        ("1", Some(false), false),
        ("1", Some(true), true),
        ("", None, true),
    ] {
        let response = ctx
            .server
            .post("/test/bbs.cgi")
            .content_type("application/x-www-form-urlencoded")
            .bytes(Bytes::from(form_data.clone().into_bytes()))
            .await;
        let token = response.cookie("edge-token").value().to_string();
        let (auth_code,): (String,) =
            sqlx::query_as("SELECT auth_code FROM authed_tokens WHERE token = ?")
                .bind(&token)
                .fetch_one(&ctx.pool)
                .await
                .unwrap();

        let mut request = ctx
            .server
            .post("/auth-code")
            .form(&[("auth-code", auth_code.as_str()), ("prefilled", prefilled)]);
        if let Some(own) = send_own_cookie {
            let cookie = if own {
                token.as_str()
            } else {
                "another-browser"
            };
            request = request.add_header(
                HeaderName::from_static("cookie"),
                HeaderValue::from_str(&format!("edge-token={cookie}")).unwrap(),
            );
        }
        request.await;

        let (validity,): (bool,) =
            sqlx::query_as("SELECT validity FROM authed_tokens WHERE token = ?")
                .bind(&token)
                .fetch_one(&ctx.pool)
                .await
                .unwrap();
        assert_eq!(
            validity, expected,
            "prefilled={prefilled:?} own_cookie={send_own_cookie:?}"
        );
    }
}

#[tokio::test]
async fn test_missing_edge_token_row_issues_auth_code_immediately() {
    let ctx = TestContext::new().await;
    let board_id = create_test_board(&ctx.pool, "missingtoken", "テスト板").await;
    let (owner_id, _) = create_test_authed_token(&ctx.pool, "10.0.0.1", "owner-code").await;
    create_test_thread(&ctx.pool, board_id, 2222222223, "認証テスト", owner_id).await;

    let form_data = encode_sjis_form(&[
        ("bbs", "missingtoken"),
        ("submit", "書き込む"),
        ("key", "2222222223"),
        ("FROM", "認証ユーザー"),
        ("mail", ""),
        ("MESSAGE", "テストレスポンス"),
    ]);
    let missing_token = "00000000000000000000000000000000";
    let response = ctx
        .server
        .post("/test/bbs.cgi")
        .content_type("application/x-www-form-urlencoded")
        .add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_str(&format!("edge-token={missing_token}")).unwrap(),
        )
        .bytes(Bytes::from(form_data.into_bytes()))
        .await;

    assert_eq!(response.status_code(), 200);
    let set_cookie = response.header("set-cookie");
    let cookie = set_cookie.to_str().unwrap();
    let new_token = cookie
        .strip_prefix("edge-token=")
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert_ne!(new_token, missing_token);

    let auth_code: (String,) = sqlx::query_as(
        "SELECT auth_code FROM authed_tokens WHERE token = ? AND validity = false AND authed_at IS NULL",
    )
    .bind(new_token)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    let body = decode_sjis(response.as_bytes());
    assert!(body.contains(&format!("認証コード'{}'", auth_code.0)));
}

/// Test 6: Cache and DB return identical dat bytes
#[tokio::test]
async fn test_dat_cache_and_db_parity() {
    let mut ctx = TestContext::new().await;

    let board_key = "test6";
    let _board_id = create_test_board(&ctx.pool, board_key, "テスト板6").await;
    let (_token_id, token) = create_test_authed_token(&ctx.pool, "192.168.1.6", "code-test6").await;

    // Create a thread with multiple responses via bbs.cgi so Redis cache is populated
    let form_data = encode_sjis_form(&[
        ("bbs", board_key),
        ("submit", "新規スレッド作成"),
        ("subject", "キャッシュ整合性テスト"),
        ("FROM", "テスト太郎"),
        ("mail", ""),
        ("MESSAGE", "1番目のレスポンス"),
    ]);
    ctx.server
        .post("/test/bbs.cgi")
        .content_type("application/x-www-form-urlencoded")
        .add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_str(&format!("edge-token={}", token)).unwrap(),
        )
        .bytes(Bytes::from(form_data.into_bytes()))
        .await;

    // Fetch the thread number from MySQL (thread_number = unix timestamp set at creation)
    let row: (i64,) = sqlx::query_as("SELECT thread_number FROM threads WHERE board_id = (SELECT id FROM boards WHERE board_key = ?) LIMIT 1")
        .bind(board_key)
        .fetch_one(&ctx.pool)
        .await
        .expect("Failed to fetch thread number");
    let thread_number = row.0 as u64;

    // Add more responses so the cache list has multiple items
    for (i, body) in ["2番目のレスポンス", "3番目のレスポンス"]
        .iter()
        .enumerate()
    {
        let form_data = encode_sjis_form(&[
            ("bbs", board_key),
            ("submit", "書き込む"),
            ("key", &thread_number.to_string()),
            ("FROM", &format!("ユーザー{}", i + 2)),
            ("mail", ""),
            ("MESSAGE", body),
        ]);
        ctx.server
            .post("/test/bbs.cgi")
            .content_type("application/x-www-form-urlencoded")
            .add_header(
                HeaderName::from_static("cookie"),
                HeaderValue::from_str(&format!("edge-token={}", token)).unwrap(),
            )
            .bytes(Bytes::from(form_data.into_bytes()))
            .await;
    }

    // Fetch from cache (Redis key should be populated by bbs.cgi writes)
    let cache_response = ctx
        .server
        .get(&format!("/{board_key}/dat/{thread_number}.dat"))
        .await;
    assert_eq!(cache_response.status_code(), 200);
    let cache_bytes = cache_response.as_bytes().to_vec();

    // Verify cache was actually used: the Redis key must exist
    let key = thread_cache_key(board_key, thread_number);
    let list_len: usize = ctx
        .redis_conn
        .llen(&key)
        .await
        .expect("Failed to check Redis key");
    assert!(
        list_len > 0,
        "Redis cache key should exist after bbs.cgi writes"
    );

    // Delete the Redis key to force the next request through the DB path
    ctx.redis_conn
        .del::<_, ()>(&key)
        .await
        .expect("Failed to delete Redis key");

    // Fetch from DB (cache miss)
    let db_response = ctx
        .server
        .get(&format!("/{board_key}/dat/{thread_number}.dat"))
        .await;
    assert_eq!(db_response.status_code(), 200);
    let db_bytes = db_response.as_bytes().to_vec();

    assert_eq!(
        cache_bytes, db_bytes,
        "Cache and DB must return identical dat bytes"
    );
}

/// A dat ETag is scoped to its board and thread: a tag from another resource must
/// not produce 304 even when the byte size is identical.
#[tokio::test]
async fn test_dat_etag_is_scoped_to_its_resource() {
    let mut ctx = TestContext::new().await;

    let board_key = "etag1";
    create_test_board(&ctx.pool, board_key, "ETag板").await;
    let (_token_id, token) = create_test_authed_token(&ctx.pool, "192.168.1.10", "code-etag").await;

    let form_data = encode_sjis_form(&[
        ("bbs", board_key),
        ("submit", "新規スレッド作成"),
        ("subject", "ETagテスト"),
        ("FROM", "テスト太郎"),
        ("mail", ""),
        ("MESSAGE", "ETag確認用レス"),
    ]);
    ctx.server
        .post("/test/bbs.cgi")
        .content_type("application/x-www-form-urlencoded")
        .add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_str(&format!("edge-token={}", token)).unwrap(),
        )
        .bytes(Bytes::from(form_data.into_bytes()))
        .await;

    let row: (i64,) = sqlx::query_as("SELECT thread_number FROM threads WHERE board_id = (SELECT id FROM boards WHERE board_key = ?) LIMIT 1")
        .bind(board_key)
        .fetch_one(&ctx.pool)
        .await
        .expect("Failed to fetch thread number");
    let thread_number = row.0 as u64;

    let dat_key = thread_cache_key(board_key, thread_number);
    let list_len: usize = ctx.redis_conn.llen(&dat_key).await.unwrap();
    assert!(list_len > 0, "the cache path must serve this request");

    let dat_path = format!("/{board_key}/dat/{thread_number}.dat");
    let response = ctx.server.get(&dat_path).await;
    assert_eq!(response.status_code(), 200);
    let etag = response
        .headers()
        .get("etag")
        .expect("dat responses carry an ETag")
        .to_str()
        .unwrap()
        .to_string();
    let byte_size = response.as_bytes().len();

    // The client's own tag returns 304.
    let response = ctx
        .server
        .get(&dat_path)
        .add_header(
            HeaderName::from_static("if-none-match"),
            HeaderValue::from_str(&etag).unwrap(),
        )
        .await;
    assert_eq!(response.status_code(), 304);

    // Tags from other resources with the same byte size must return 200.
    for foreign in [
        format!("W/\"other-{thread_number}-{byte_size}\""),
        format!("W/\"{board_key}-9999999999-{byte_size}\""),
    ] {
        let response = ctx
            .server
            .get(&dat_path)
            .add_header(
                HeaderName::from_static("if-none-match"),
                HeaderValue::from_str(&foreign).unwrap(),
            )
            .await;
        assert_eq!(response.status_code(), 200, "{foreign}");
    }

    // The database path applies the same conditional check after a cache miss.
    ctx.redis_conn.del::<_, ()>(&dat_key).await.unwrap();
    let response = ctx
        .server
        .get(&dat_path)
        .add_header(
            HeaderName::from_static("if-none-match"),
            HeaderValue::from_str(&etag).unwrap(),
        )
        .await;
    assert_eq!(response.status_code(), 304);
    assert_eq!(response.headers()["etag"], etag);
    assert!(response.as_bytes().is_empty());
}

#[tokio::test]
async fn test_thread_creation_records_dat_ttl_and_posting_limits() {
    let mut ctx = TestContext::new().await;

    let board_key = "postlimit";
    create_test_board(&ctx.pool, board_key, "投稿制限板").await;
    let (_token_id, token) = create_test_authed_token(&ctx.pool, "192.168.1.7", "code-test7").await;
    let post = |form: Vec<(&str, String)>| {
        let form: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
        ctx.server
            .post("/test/bbs.cgi")
            .content_type("application/x-www-form-urlencoded")
            .add_header(
                HeaderName::from_static("cookie"),
                HeaderValue::from_str(&format!("edge-token={token}")).unwrap(),
            )
            .bytes(Bytes::from(encode_sjis_form(&form).into_bytes()))
    };

    let response = post(vec![
        ("bbs", board_key.into()),
        ("submit", "新規スレッド作成".into()),
        ("subject", "制限テスト".into()),
        ("FROM", "".into()),
        ("mail", "".into()),
        ("MESSAGE", "1".into()),
    ])
    .await;
    assert!(decode_sjis(response.as_bytes()).contains("書きこみました"));

    let (thread_number,): (i64,) = sqlx::query_as(
        "SELECT thread_number FROM threads WHERE board_id = (SELECT id FROM boards WHERE board_key = ?)",
    )
    .bind(board_key)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    let dat_key = thread_cache_key(board_key, thread_number as u64);

    let dat_ttl: i64 = ctx.redis_conn.ttl(&dat_key).await.unwrap();
    assert!((60 * 60 * 24 * 7 - 60..=60 * 60 * 24 * 7).contains(&dat_ttl));

    // Board defaults: thread span 120s, response span 5s (the auth-IP key keeps 3x the span).
    for (pattern, span) in [
        ("thread_creation_span:*", 120),
        ("thread_creation_span_ip:*", 120),
        ("res_creation_span:*", 15),
        ("res_creation_span_ip:*", 5),
    ] {
        let keys: Vec<String> = ctx.redis_conn.keys(pattern).await.unwrap();
        assert_eq!(keys.len(), 1, "{pattern}");
        let ttl: i64 = ctx.redis_conn.ttl(&keys[0]).await.unwrap();
        assert!((1..=span).contains(&ttl), "{pattern}: ttl {ttl}");
    }

    let response = post(vec![
        ("bbs", board_key.into()),
        ("submit", "書き込む".into()),
        ("key", thread_number.to_string()),
        ("FROM", "".into()),
        ("mail", "".into()),
        ("MESSAGE", "2".into()),
    ])
    .await;
    assert!(decode_sjis(response.as_bytes()).contains("E-ResCreationSpanRestriction"));
    let dat_len: usize = ctx.redis_conn.llen(&dat_key).await.unwrap();
    assert_eq!(dat_len, 1);
}

async fn post_response(
    ctx: &TestContext,
    board_key: &str,
    thread_number: i64,
    token: &str,
    body: &str,
) -> String {
    let form = encode_sjis_form(&[
        ("bbs", board_key),
        ("submit", "書き込む"),
        ("key", &thread_number.to_string()),
        ("FROM", ""),
        ("mail", ""),
        ("MESSAGE", body),
    ]);
    let response = ctx
        .server
        .post("/test/bbs.cgi")
        .content_type("application/x-www-form-urlencoded")
        .add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_str(&format!("edge-token={token}")).unwrap(),
        )
        .bytes(Bytes::from(form.into_bytes()))
        .await;
    decode_sjis(response.as_bytes())
}

#[tokio::test]
async fn test_reauth_code_is_reused_until_consumed_once() {
    use eddist_core::redis_keys::reauth_lock_key;
    let ctx = TestContext::new().await;

    let board_id = create_test_board(&ctx.pool, "reauth", "再認証板").await;
    let (token_id, token) = create_test_authed_token(&ctx.pool, "192.168.1.8", "code-test8").await;
    create_test_thread(&ctx.pool, board_id, 1222222222, "再認証", token_id).await;
    sqlx::query("UPDATE authed_tokens SET require_reauth = TRUE WHERE id = ?")
        .bind(token_id)
        .execute(&ctx.pool)
        .await
        .unwrap();

    let temp_key = |body: &str| {
        assert!(body.contains("E-ReAuthRequired"), "{body}");
        body.split("再認証コード'").nth(1).unwrap()[..8].to_string()
    };
    let first = temp_key(&post_response(&ctx, "reauth", 1222222222, &token, "1").await);
    let second = temp_key(&post_response(&ctx, "reauth", 1222222222, &token, "2").await);
    assert_eq!(first, second);

    let reauth = || {
        ctx.server
            .post("/re-auth")
            .form(&[("temp_key", first.as_str())])
    };
    reauth().await;
    let (require_reauth,): (bool,) =
        sqlx::query_as("SELECT require_reauth FROM authed_tokens WHERE id = ?")
            .bind(token_id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert!(!require_reauth);
    let lock_exists: bool = ctx
        .redis_conn
        .clone()
        .exists(reauth_lock_key(&token_id.to_string()))
        .await
        .unwrap();
    assert!(!lock_exists);

    let replay = reauth().await.text();
    assert!(
        replay.contains("書き込み時のIPアドレスと異なるか"),
        "{replay}"
    );
}

#[tokio::test]
async fn test_user_reg_temp_url_is_consumed_once() {
    use eddist_core::redis_keys::user_reg_oauth2_state_key;
    let ctx = TestContext::with_server_settings(&[("user.enable_idp_linking", "true")]).await;

    let board_id = create_test_board(&ctx.pool, "userreg", "登録板").await;
    let (token_id, token) = create_test_authed_token(&ctx.pool, "192.168.1.9", "code-test9").await;
    create_test_thread(&ctx.pool, board_id, 1333333333, "登録", token_id).await;
    sqlx::query(
        "INSERT INTO idps (id, idp_name, idp_display_name, oidc_config_url, client_id, client_secret, enabled)
         VALUES (UUID_TO_BIN(UUID()), 'test', 'Test', 'http://localhost/none', 'id', 'secret', TRUE)",
    )
    .execute(&ctx.pool)
    .await
    .unwrap();

    let body = post_response(&ctx, "userreg", 1333333333, &token, "!userreg").await;
    assert!(body.contains("E-UserRegTempUrl"), "{body}");
    let path = &body.split("/user/register/").nth(1).unwrap()[..5];

    let response = ctx.server.get(&format!("/user/register/{path}")).await;
    assert_eq!(response.status_code(), 200);
    let state_id = response
        .iter_headers_by_name("set-cookie")
        .filter_map(|v| v.to_str().ok()?.strip_prefix("userreg-state-id="))
        .map(|v| v.split(';').next().unwrap().to_string())
        .next()
        .unwrap();
    let ttl: i64 = ctx
        .redis_conn
        .clone()
        .ttl(user_reg_oauth2_state_key(&state_id))
        .await
        .unwrap();
    assert!((1..=180).contains(&ttl), "ttl {ttl}");

    let replay = ctx.server.get(&format!("/user/register/{path}")).await;
    assert_eq!(replay.status_code(), 404);
}

/// Shared NG: a value is served board-wide only once enough distinct contributors
/// have marked it, and stays board-wide even after a contributor retracts — it only
/// expires via TTL.
#[tokio::test]
async fn test_shared_ng_promotion_threshold() {
    const BOARD_KEY: &str = "sharedng";
    const NG_ID: &str = "AbCdEf01";

    async fn mark(server: &axum_test::TestServer, token: &str, add: bool) -> u16 {
        let (req, body) = if add {
            (
                server.post(&format!("/api/{BOARD_KEY}/ng-ids")),
                serde_json::json!({ "ng_id": NG_ID }),
            )
        } else {
            (
                server.delete(&format!("/api/{BOARD_KEY}/ng-ids")),
                serde_json::json!({ "ng_ids": [NG_ID] }),
            )
        };

        req.add_header(
            HeaderName::from_static("cookie"),
            HeaderValue::from_str(&format!("edge-token={token}")).unwrap(),
        )
        .json(&body)
        .await
        .status_code()
        .as_u16()
    }

    async fn shared_ng_ids(server: &axum_test::TestServer) -> Vec<String> {
        let response = server.get(&format!("/api/{BOARD_KEY}/shared-ng")).await;
        assert_eq!(response.status_code(), 200);
        let body: serde_json::Value = response.json();
        body["ng_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    }

    let ctx = TestContext::new().await;
    create_test_board(&ctx.pool, BOARD_KEY, "共有NG板").await;

    let mut tokens = Vec::new();
    for i in 0..5 {
        let (_, token) =
            create_test_authed_token(&ctx.pool, &format!("192.168.50.{i}"), &format!("sng-{i}"))
                .await;
        tokens.push(token);
    }

    for token in tokens.iter().take(4) {
        assert_eq!(mark(&ctx.server, token, true).await, 204);
    }
    assert!(
        shared_ng_ids(&ctx.server).await.is_empty(),
        "4 contributors must not reach the threshold"
    );

    assert_eq!(mark(&ctx.server, &tokens[4], true).await, 204);
    assert_eq!(shared_ng_ids(&ctx.server).await, vec![NG_ID.to_string()]);

    assert_eq!(mark(&ctx.server, &tokens[0], false).await, 204);
    assert_eq!(
        shared_ng_ids(&ctx.server).await,
        vec![NG_ID.to_string()],
        "a promoted value must stay board-wide even after a contributor retracts"
    );
}
