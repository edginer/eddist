use chrono::Utc;
use sqlx::MySqlPool;
use uuid::Uuid;

/// Create a test board directly in the database
pub async fn create_test_board(pool: &MySqlPool, board_key: &str, name: &str) -> Uuid {
    let board_id = Uuid::now_v7();
    sqlx::query(
        r#"
        INSERT INTO boards (id, name, board_key, default_name)
        VALUES (?, ?, ?, ?)
        "#,
    )
    .bind(board_id)
    .bind(name)
    .bind(board_key)
    .bind("名無しさん")
    .execute(pool)
    .await
    .expect("Failed to create test board");

    sqlx::query(
        r#"
        INSERT INTO boards_info (id, local_rules, created_at, updated_at)
        VALUES (?, ?, ?, ?)
        "#,
    )
    .bind(board_id)
    .bind("テストルール")
    .bind(Utc::now())
    .bind(Utc::now())
    .execute(pool)
    .await
    .expect("Failed to create board info");

    board_id
}

/// Create a test authed token
pub async fn create_test_authed_token(
    pool: &MySqlPool,
    origin_ip: &str,
    auth_code: &str,
) -> (Uuid, String) {
    let token_id = Uuid::now_v7();
    let token = format!("test-token-{}", Uuid::now_v7());

    sqlx::query(
        r#"
        INSERT INTO authed_tokens
        (id, token, origin_ip, reduced_origin_ip, asn_num, writing_ua, authed_ua, auth_code, created_at, authed_at, validity, last_wrote_at, additional_info)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(token_id)
    .bind(&token)
    .bind(origin_ip)
    .bind(origin_ip)
    .bind(0i32)
    .bind("Test User Agent")
    .bind("Test User Agent")
    .bind(auth_code)
    .bind(Utc::now())
    .bind(Utc::now())
    .bind(true)
    .bind(Option::<chrono::DateTime<Utc>>::None)
    .bind(Option::<serde_json::Value>::None)
    .execute(pool)
    .await
    .expect("Failed to create authed token");

    (token_id, token)
}

/// Create a test thread
pub async fn create_test_thread(
    pool: &MySqlPool,
    board_id: Uuid,
    thread_number: i64,
    title: &str,
    authed_token_id: Uuid,
) -> Uuid {
    let thread_id = Uuid::now_v7();

    sqlx::query(
        r#"
        INSERT INTO threads
        (id, board_id, thread_number, last_modified_at, sage_last_modified_at,
         title, authed_token_id, metadent, response_count, no_pool, active, archived, archive_converted)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(thread_id)
    .bind(board_id)
    .bind(thread_number)
    .bind(Utc::now())
    .bind(Utc::now())
    .bind(title)
    .bind(authed_token_id)
    .bind("")
    .bind(0)
    .bind(false)
    .bind(true)
    .bind(false)
    .bind(false)
    .execute(pool)
    .await
    .expect("Failed to create thread");

    thread_id
}

/// Create a test response
pub async fn create_test_response(
    pool: &MySqlPool,
    board_id: Uuid,
    thread_id: Uuid,
    authed_token_id: Uuid,
    res_order: i32,
    body: &str,
) -> Uuid {
    let res_id = Uuid::now_v7();
    let client_info = serde_json::json!({
        "user_agent": "Test UA",
        "ip_addr": "127.0.0.1",
        "asn_num": 0,
        "tinker": null
    });

    sqlx::query(
        r#"
        INSERT INTO responses
        (id, author_name, mail, body, created_at, author_id, ip_addr,
         authed_token_id, board_id, thread_id, is_abone, res_order, client_info)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(res_id)
    .bind("名無しさん")
    .bind("")
    .bind(body)
    .bind(Utc::now())
    .bind("test-id")
    .bind("127.0.0.1")
    .bind(authed_token_id)
    .bind(board_id)
    .bind(thread_id)
    .bind(false)
    .bind(res_order)
    .bind(client_info.to_string())
    .execute(pool)
    .await
    .expect("Failed to create response");

    // Update thread response count
    sqlx::query(
        r#"
        UPDATE threads SET response_count = response_count + 1, last_modified_at = ?
        WHERE id = ?
        "#,
    )
    .bind(Utc::now())
    .bind(thread_id)
    .execute(pool)
    .await
    .expect("Failed to update thread response count");

    res_id
}

/// Encode form data to Shift-JIS URL encoding
pub fn encode_sjis_form(params: &[(&str, &str)]) -> String {
    use encoding_rs::SHIFT_JIS;

    params
        .iter()
        .map(|(key, value)| {
            let (encoded_value, _, _) = SHIFT_JIS.encode(value);
            let url_encoded: String = encoded_value
                .iter()
                .map(|&b| {
                    if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b'~'
                    {
                        (b as char).to_string()
                    } else {
                        format!("%{:02X}", b)
                    }
                })
                .collect();
            format!("{key}={url_encoded}")
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// Decode Shift-JIS response
pub fn decode_sjis(bytes: &[u8]) -> String {
    use encoding_rs::SHIFT_JIS;
    let (decoded, _, _) = SHIFT_JIS.decode(bytes);
    decoded.into_owned()
}

pub async fn create_test_idp(pool: &MySqlPool, idp_name: &str) -> Uuid {
    let idp_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO idps (id, idp_name, idp_display_name, oidc_config_url, client_id, client_secret, enabled)
         VALUES (?, ?, 'Test', 'https://idp.example/config', 'client', 'secret', TRUE)",
    )
    .bind(idp_id)
    .bind(idp_name)
    .execute(pool)
    .await
    .expect("Failed to create idp");
    idp_id
}

pub async fn create_test_user(
    pool: &MySqlPool,
    idp_id: Uuid,
    subject: &str,
    enabled: bool,
) -> Uuid {
    let user_id = Uuid::now_v7();
    sqlx::query("INSERT INTO users VALUES (?, 'Test', ?, UTC_TIMESTAMP(3), UTC_TIMESTAMP(3))")
        .bind(user_id)
        .bind(enabled)
        .execute(pool)
        .await
        .expect("Failed to create user");

    sqlx::query(
        "INSERT INTO user_idp_bindings VALUES (?, ?, ?, ?, UTC_TIMESTAMP(3), UTC_TIMESTAMP(3))",
    )
    .bind(Uuid::now_v7())
    .bind(user_id)
    .bind(idp_id)
    .bind(subject)
    .execute(pool)
    .await
    .expect("Failed to bind user to idp");

    user_id
}

pub struct TestResponse<'a> {
    pub board_id: Uuid,
    pub thread_id: Uuid,
    pub authed_token_id: Uuid,
    pub author_id: &'a str,
    pub created_at: chrono::DateTime<Utc>,
    pub is_abone: bool,
    pub res_order: i32,
}

pub async fn insert_test_response(pool: &MySqlPool, res: &TestResponse<'_>) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO responses (id, author_name, mail, body, created_at, author_id, ip_addr,
            authed_token_id, board_id, thread_id, is_abone, res_order, client_info)
         VALUES (?, '', '', 'body', ?, ?, '192.0.2.10', ?, ?, ?, ?, ?, JSON_OBJECT())",
    )
    .bind(id)
    .bind(res.created_at)
    .bind(res.author_id)
    .bind(res.authed_token_id)
    .bind(res.board_id)
    .bind(res.thread_id)
    .bind(res.is_abone)
    .bind(res.res_order)
    .execute(pool)
    .await
    .expect("Failed to insert response");

    id
}

/// Moves a thread and its responses to the archive tables the way eddist-cron does.
pub async fn archive_test_thread(pool: &MySqlPool, thread_id: Uuid) {
    for statement in [
        "INSERT INTO archived_threads (id, board_id, thread_number, last_modified_at,
            sage_last_modified_at, title, authed_token_id, metadent, response_count, no_pool,
            active, archived)
         SELECT id, board_id, thread_number, last_modified_at, sage_last_modified_at, title,
            authed_token_id, metadent, response_count, no_pool, active, archived
         FROM threads WHERE id = ?",
        "INSERT INTO archived_responses (id, author_name, mail, body, created_at, author_id,
            ip_addr, authed_token_id, board_id, thread_id, is_abone, res_order, client_info)
         SELECT id, author_name, mail, body, created_at, author_id, ip_addr, authed_token_id,
            board_id, thread_id, is_abone, res_order, client_info
         FROM responses WHERE thread_id = ?",
        "DELETE FROM threads WHERE id = ?",
    ] {
        sqlx::query(statement)
            .bind(thread_id)
            .execute(pool)
            .await
            .expect("Failed to archive thread");
    }
}
