//! Repository and HTTP regression tests against disposable PostgreSQL.
#![cfg(feature = "backend-postgres")]

use std::time::Duration;

use axum_test::TestServer;
use chrono::{DateTime, TimeDelta, Timelike, Utc};
use eddist::{
    database::connect_database,
    repositories::{
        bbs_repository::{
            AuthedTokenRepository, BbsRepositoryImpl, BoardRepository, CreateThreadError,
            CreatingAuthedToken, CreatingThread, ResponseRepository, ThreadRepository,
            ThreadStatus,
        },
        captcha_config_repository::{CaptchaConfigRepository, CaptchaConfigRepositoryImpl},
        idp_repository::{IdpRepository, IdpRepositoryImpl},
        notice_repository::{NoticeRepository, NoticeRepositoryImpl},
        stats_repository::{StatsRepository, StatsRepositoryImpl},
        terms_repository::{TermsRepository, TermsRepositoryImpl},
        user_repository::{CreatingUser, UserRepository, UserRepositoryImpl},
        user_restriction_repository::{UserRestrictionRepository, UserRestrictionRepositoryImpl},
    },
};
use eddist_core::{
    domain::{
        client_info::ClientInfo, ip_addr::IpAddr, metadent::MetadentType,
        pubsub_repository::CreatingRes,
    },
    server_settings::{KEY_AUTHOR_ID_SEARCH_MODE, KEY_ENABLE_IDP_LINKING},
};
use eddist_entity::{
    authed_token, captcha_config, idp, notice, server_settings, user_authed_token, user_restriction,
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QuerySelect, TransactionTrait, sea_query::Expr,
};
use testcontainers::{ContainerAsync, ImageExt, core::IntoContainerPort, runners::AsyncRunner};
use testcontainers_modules::{postgres::Postgres, redis::Redis};
use uuid::Uuid;

#[path = "common/app.rs"]
mod app;

const BOARD_KEY: &str = "experiment";
const BOARD_ID: Uuid = Uuid::from_u128(0x01815522_2d2b_728f_af94_a234aabb6b20);
const AUTHOR_ID: &str = "AbC.123/x";

struct TestDatabase {
    db: DatabaseConnection,
    _container: ContainerAsync<Postgres>,
}

impl TestDatabase {
    async fn new() -> Self {
        let container = Postgres::default().with_tag("18").start().await.unwrap();
        let port = container.get_host_port_ipv4(5432.tcp()).await.unwrap();
        let db = connect_database(&format!(
            "postgres://postgres:postgres@127.0.0.1:{port}/postgres"
        ))
        .await
        .unwrap();
        sqlx::migrate!("../migrations/pg")
            .run(db.get_postgres_connection_pool())
            .await
            .unwrap();
        Self {
            db,
            _container: container,
        }
    }

    fn bbs(&self) -> BbsRepositoryImpl {
        BbsRepositoryImpl::new(self.db.clone())
    }

    async fn insert_token(&self, name: &str, seed: u8) -> Uuid {
        let id = Uuid::now_v7();
        self.bbs()
            .create_authed_token(CreatingAuthedToken {
                id,
                token: format!("token-{name}"),
                origin_ip: IpAddr::new("192.0.2.10".to_owned()),
                asn_num: 64500,
                writing_ua: "UA".to_owned(),
                auth_code: name.to_owned(),
                created_at: sub_millisecond_time(),
                author_id_seed: vec![seed; 64],
                require_user_registration: false,
            })
            .await
            .unwrap();
        id
    }

    async fn insert_idp(&self) -> Uuid {
        let id = Uuid::now_v7();
        idp::ActiveModel {
            id: Set(id),
            idp_name: Set("idp".to_owned()),
            idp_display_name: Set("認証".to_owned()),
            idp_logo_svg: Set(None),
            oidc_config_url: Set("https://idp.example/config".to_owned()),
            client_id: Set("client".to_owned()),
            client_secret: Set("encrypted".to_owned()),
            enabled: Set(true),
        }
        .insert(&self.db)
        .await
        .unwrap();
        id
    }
}

/// Finer than the schema's millisecond precision, today, and never in the future.
fn sub_millisecond_time() -> DateTime<Utc> {
    Utc::now().with_nanosecond(123_987_000).unwrap() - TimeDelta::seconds(1)
}

fn truncated(value: DateTime<Utc>) -> DateTime<Utc> {
    value.with_nanosecond(123_000_000).unwrap()
}

fn client_info() -> ClientInfo {
    ClientInfo {
        user_agent: "UA".to_owned(),
        asn_num: 64500,
        ip_addr: "192.0.2.10".to_owned(),
        tinker: None,
    }
}

fn thread_fixture(number: u64, token_id: Uuid, created_at: DateTime<Utc>) -> CreatingThread {
    CreatingThread {
        thread_id: Uuid::now_v7(),
        response_id: Uuid::now_v7(),
        title: format!("スレッド{number}"),
        unix_time: number,
        body: "本文1".to_owned(),
        name: "名無し".to_owned(),
        mail: String::new(),
        created_at,
        author_ch5id: AUTHOR_ID.to_owned(),
        authed_token_id: token_id,
        ip_addr: "192.0.2.10".to_owned(),
        board_id: BOARD_ID,
        metadent: MetadentType::VVerbose,
        client_info: client_info(),
        moderation_result: None,
    }
}

fn response_fixture(thread: &CreatingThread, order: i32, is_sage: bool) -> CreatingRes {
    CreatingRes {
        id: Uuid::now_v7(),
        created_at: thread.created_at + TimeDelta::milliseconds(i64::from(order)),
        body: format!("本文{order}"),
        name: "名無し".to_owned(),
        mail: String::new(),
        author_ch5id: AUTHOR_ID.to_owned(),
        authed_token_id: thread.authed_token_id,
        ip_addr: "192.0.2.10".to_owned(),
        thread_id: thread.thread_id,
        board_id: BOARD_ID,
        client_info: client_info(),
        res_order: order,
        is_sage,
        moderation_result: None,
    }
}

#[tokio::test]
async fn threads_and_responses_round_trip() {
    let database = TestDatabase::new().await;
    let bbs = database.bbs();
    let token_id = database.insert_token("post", 1).await;
    let created_at = sub_millisecond_time();
    let thread = thread_fixture(1_700_000_000, token_id, created_at);
    bbs.create_thread(thread.clone()).await.unwrap();

    let duplicate = thread_fixture(1_700_000_000, token_id, created_at);
    assert!(matches!(
        bbs.create_thread(duplicate).await,
        Err(CreateThreadError::ThreadNumberConflict)
    ));

    let bump = response_fixture(&thread, 2, false);
    let sage = response_fixture(&thread, 3, true);
    bbs.create_response(bump.clone()).await.unwrap();
    bbs.create_response(sage.clone()).await.unwrap();

    let stored = bbs
        .get_thread_by_board_key_and_thread_number(BOARD_KEY, 1_700_000_000)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.id, thread.thread_id);
    assert_eq!(stored.title, "スレッド1700000000");
    assert_eq!(stored.metadent, "vv");
    assert_eq!(stored.response_count, 3);
    assert!(stored.active && !stored.archived);
    assert_eq!(
        stored.sage_last_modified_at,
        truncated(created_at) + TimeDelta::milliseconds(2)
    );
    assert_eq!(
        stored.last_modified_at,
        truncated(created_at) + TimeDelta::milliseconds(3)
    );

    for (status, expected) in [
        (ThreadStatus::Active, 1),
        (ThreadStatus::Unarchived, 1),
        (ThreadStatus::Inactive, 0),
        (ThreadStatus::Archived, 0),
    ] {
        assert_eq!(
            bbs.get_threads(BOARD_ID, status).await.unwrap().len(),
            expected,
            "{status:?}"
        );
    }

    let responses = bbs.get_responses(thread.thread_id).await.unwrap();
    let bodies: Vec<_> = responses.iter().map(|res| res.body.as_str()).collect();
    assert_eq!(bodies, ["本文1", "本文2", "本文3"]);
    assert_eq!(responses[0].created_at, truncated(created_at));
    assert!(!responses[0].is_abone && !responses[0].is_abone_keep_id);

    for (existing, still_active) in [(998, true), (999, false)] {
        eddist_entity::thread::Entity::update_many()
            .col_expr(
                eddist_entity::thread::Column::ResponseCount,
                Expr::value(existing),
            )
            .exec(&database.db)
            .await
            .unwrap();
        bbs.create_response(response_fixture(&thread, existing + 1, false))
            .await
            .unwrap();
        let stored = bbs
            .get_thread_by_board_key_and_thread_number(BOARD_KEY, 1_700_000_000)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.active,
            still_active,
            "after response {}",
            existing + 1
        );
    }

    let metadent = bbs.get_threads_with_metadent(BOARD_ID).await.unwrap();
    let (row, info, token) = &metadent[0];
    assert_eq!(row.id, thread.thread_id);
    assert_eq!(info.asn_num, 64500);
    assert_eq!(token.id, token_id);
    assert_eq!(token.author_id_seed, vec![1; 64]);
}

#[tokio::test]
async fn token_binding_uses_the_first_committed_seed() {
    let database = TestDatabase::new().await;
    let users = UserRepositoryImpl::new(database.db.clone());
    let idp_id = database.insert_idp().await;
    let first = database.insert_token("first", 1).await;
    let waiting = database.insert_token("waiting", 2).await;
    let user = CreatingUser {
        user_id: Uuid::now_v7(),
        user_name: "user".to_owned(),
        idp_id,
        idp_sub: "1".repeat(64),
    };
    users
        .register_user_and_bind_token(user.clone(), first)
        .await
        .unwrap();
    let found = users
        .get_user_by_idp_sub("idp", &user.idp_sub)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.id, user.user_id);

    // Leave the user without bindings so the two transactions below race for the seed.
    user_authed_token::Entity::delete_many()
        .exec(&database.db)
        .await
        .unwrap();
    let holder = database.db.begin().await.unwrap();
    eddist_entity::user::Entity::find_by_id(user.user_id)
        .lock_exclusive()
        .one(&holder)
        .await
        .unwrap();
    let blocked = tokio::spawn({
        let (users, user_id) = (users.clone(), user.user_id);
        async move { users.bind_user_authed_token(user_id, waiting).await }
    });
    wait_for_blocked_backend(&database.db).await;
    let now = Utc::now();
    user_authed_token::ActiveModel {
        id: Set(Uuid::now_v7()),
        user_id: Set(user.user_id),
        authed_token_id: Set(first),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(&holder)
    .await
    .unwrap();
    holder.commit().await.unwrap();
    blocked.await.unwrap().unwrap();

    let bound = authed_token::Entity::find_by_id(waiting)
        .one(&database.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bound.registered_user_id, Some(user.user_id));
    assert_eq!(bound.author_id_seed, vec![1; 64]);
}

async fn wait_for_blocked_backend(db: &DatabaseConnection) {
    for _ in 0..100 {
        let blocked: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock'",
        )
        .fetch_one(db.get_postgres_connection_pool())
        .await
        .unwrap();
        if blocked > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the second binding never waited for the user lock");
}

#[tokio::test]
async fn configuration_repositories_read_postgres_types() {
    let database = TestDatabase::new().await;
    let db = &database.db;
    let bbs = database.bbs();
    let now = Utc::now();

    assert_eq!(bbs.get_boards().await.unwrap().len(), 1);
    assert!(bbs.get_board_info(BOARD_ID).await.unwrap().is_some());
    assert!(
        bbs.get_ng_words_by_board_key(BOARD_KEY)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        bbs.get_cap_by_board_key("hash", BOARD_KEY)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        TermsRepositoryImpl::new(db.clone())
            .get_terms()
            .await
            .unwrap()
            .is_some()
    );

    let token_id = database.insert_token("active", 1).await;
    bbs.activate_authed_status(
        "token-active",
        "UA2",
        sub_millisecond_time(),
        Some(serde_json::json!({ "key": "value" })),
    )
    .await
    .unwrap();
    bbs.update_authed_token_last_wrote(token_id, sub_millisecond_time())
        .await
        .unwrap();
    let token = bbs.get_authed_token_by_id(token_id).await.unwrap().unwrap();
    assert!(token.validity);
    assert_eq!(token.last_wrote_at.unwrap().nanosecond(), 123_000_000);

    let restriction = |name: &str, expires_at| user_restriction::ActiveModel {
        id: Set(Uuid::now_v7()),
        name: Set(name.to_owned()),
        rule_type: Set("IP_CIDR".to_owned()),
        target: Set("BOTH".to_owned()),
        rule_value: Set("192.0.2.0/24".to_owned()),
        expires_at: Set(expires_at),
        created_at: Set(now),
        updated_at: Set(now),
        created_by_email: Set("admin@example.com".to_owned()),
    };
    for (name, expires_at) in [
        ("permanent", None),
        ("expired", Some(now - TimeDelta::hours(1))),
    ] {
        restriction(name, expires_at).insert(db).await.unwrap();
    }
    let rules = UserRestrictionRepositoryImpl::new(db.clone())
        .get_all_active_rules()
        .await
        .unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].name, "permanent");

    for (slug, published_at) in [
        ("published", now - TimeDelta::hours(1)),
        ("future", now + TimeDelta::hours(1)),
    ] {
        notice::ActiveModel {
            id: Set(Uuid::now_v7()),
            slug: Set(slug.to_owned()),
            title: Set("お知らせ".to_owned()),
            content: Set("本文".to_owned()),
            created_at: Set(now),
            updated_at: Set(now),
            published_at: Set(published_at),
            author_email: Set(None),
            hide_from_list: Set(false),
        }
        .insert(db)
        .await
        .unwrap();
    }
    let notices = NoticeRepositoryImpl::new(db.clone());
    assert_eq!(notices.count_notices().await.unwrap(), 1);
    assert_eq!(
        notices.get_notices_paginated(0, 10).await.unwrap()[0].slug,
        "published"
    );
    assert!(
        notices
            .get_notice_by_slug("future")
            .await
            .unwrap()
            .is_none()
    );

    captcha_config::ActiveModel {
        id: Set(Uuid::now_v7()),
        name: Set("captcha".to_owned()),
        provider: Set("turnstile".to_owned()),
        site_key: Set("site".to_owned()),
        secret: Set("secret".to_owned()),
        capture_fields: Set(Some(serde_json::json!(["field"]))),
        is_active: Set(true),
        display_order: Set(0),
        endpoint_usage: Set("all".to_owned()),
        created_at: Set(now),
        updated_at: Set(now),
        ..Default::default()
    }
    .insert(db)
    .await
    .unwrap();
    let captchas = CaptchaConfigRepositoryImpl::new(db.clone())
        .get_active_captcha_configs()
        .await
        .unwrap();
    assert_eq!(captchas[0].capture_fields, ["field"]);

    database.insert_idp().await;
    assert_eq!(
        IdpRepositoryImpl::new(db.clone())
            .get_idps()
            .await
            .unwrap()
            .len(),
        1
    );

    let stats = StatsRepositoryImpl::new(db.clone());
    for _ in 0..2 {
        stats
            .flush_board_stats(&[(BOARD_KEY.to_owned(), 3, 1)])
            .await
            .unwrap();
    }
    let today = stats.get_today_stats_per_board().await.unwrap();
    assert_eq!((today[0].total_responses, today[0].new_threads), (6, 2));
}

#[tokio::test]
async fn http_serves_dat_and_author_id_search() {
    unsafe { std::env::set_var("RUST_ENV", "prod") };
    let database = TestDatabase::new().await;
    let now = Utc::now();
    for (key, value) in [
        (KEY_AUTHOR_ID_SEARCH_MODE, "everyone"),
        (KEY_ENABLE_IDP_LINKING, "true"),
    ] {
        server_settings::Entity::delete_many()
            .filter(server_settings::Column::SettingKey.eq(key))
            .exec(&database.db)
            .await
            .unwrap();
        server_settings::ActiveModel {
            id: Set(Uuid::now_v7()),
            setting_key: Set(key.to_owned()),
            value: Set(value.to_owned()),
            description: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(&database.db)
        .await
        .unwrap();
    }

    let redis_container = Redis::default()
        .with_name("valkey/valkey")
        .with_tag("8.0")
        .start()
        .await
        .unwrap();
    let port = redis_container
        .get_host_port_ipv4(6379.tcp())
        .await
        .unwrap();
    let redis_conn = redis::Client::open(format!("redis://127.0.0.1:{port}"))
        .unwrap()
        .get_connection_manager()
        .await
        .unwrap();
    let app = app::create_test_app(database.db.clone(), redis_conn)
        .await
        .unwrap();

    let bbs = database.bbs();
    let token_id = database.insert_token("http", 1).await;
    let thread = thread_fixture(1_700_000_000, token_id, sub_millisecond_time());
    bbs.create_thread(thread.clone()).await.unwrap();
    app.state.ctx.response_lookup.record(
        thread.response_id,
        BOARD_ID,
        AUTHOR_ID,
        thread.created_at,
    );
    app.flush_response_lookup().await.unwrap();

    let mut server = TestServer::new(app.router.clone());
    server.add_header("CF-Connecting-IP", "localhost");
    server.add_header("X-ASN-Num", "1");
    server.add_header("User-Agent", "eddist-integration-test");

    let subject = server.get("/experiment/subject.txt").await;
    subject.assert_status_ok();
    let dat = server.get("/experiment/dat/1700000000.dat").await;
    dat.assert_status_ok();
    let (dat, _, _) = encoding_rs::SHIFT_JIS.decode(dat.as_bytes());
    assert!(dat.contains("本文1"), "{dat}");

    let day = eddist_core::utils::jst_date(thread.created_at);
    let search = server
        .get(&format!("/api/experiment/author-id-search/{day}/AbC.123_x"))
        .await;
    search.assert_status_ok();
    let search = search.json::<serde_json::Value>();
    assert_eq!(search["posts"][0]["title"], "スレッド1700000000");
    assert_eq!(search["posts"][0]["body"], "本文1");
}
