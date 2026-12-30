use chrono::{DateTime, Utc};
use eddist_core::domain::{
    client_info::ClientInfo,
    ip_addr::{IpAddr, ReducedIpAddr},
};
use eddist_entity::db_time::truncate_to_millis;
use sqlx::types::Json;
use uuid::Uuid;

use crate::domain::{authed_token::AuthedToken, thread::Thread};

use super::{
    BbsRepositoryImpl, CreatingThread,
    thread::{CreateThreadError, ThreadRepository, ThreadStatus},
};

#[async_trait::async_trait]
impl ThreadRepository for BbsRepositoryImpl {
    async fn get_threads(
        &self,
        board_id: Uuid,
        status: ThreadStatus,
    ) -> anyhow::Result<Vec<Thread>> {
        let rows = match status {
            ThreadStatus::Active => {
                sqlx::query_as!(
                    ThreadPg,
                    r#"
                SELECT id AS "id: Uuid", board_id AS "board_id: Uuid", thread_number,
                       last_modified_at, sage_last_modified_at, title,
                       authed_token_id AS "authed_token_id: Uuid", metadent, response_count,
                       no_pool, active, archived
                FROM threads
                WHERE board_id = $1 AND active = TRUE
                "#,
                    board_id,
                )
                .fetch_all(&self.pool)
                .await?
            }
            ThreadStatus::Archived => {
                sqlx::query_as!(
                    ThreadPg,
                    r#"
                SELECT id AS "id: Uuid", board_id AS "board_id: Uuid", thread_number,
                       last_modified_at, sage_last_modified_at, title,
                       authed_token_id AS "authed_token_id: Uuid", metadent, response_count,
                       no_pool, active, archived
                FROM threads
                WHERE board_id = $1 AND archived = TRUE
                "#,
                    board_id,
                )
                .fetch_all(&self.pool)
                .await?
            }
            ThreadStatus::Inactive => {
                sqlx::query_as!(
                    ThreadPg,
                    r#"
                SELECT id AS "id: Uuid", board_id AS "board_id: Uuid", thread_number,
                       last_modified_at, sage_last_modified_at, title,
                       authed_token_id AS "authed_token_id: Uuid", metadent, response_count,
                       no_pool, active, archived
                FROM threads
                WHERE board_id = $1 AND active = FALSE AND archived = FALSE
                "#,
                    board_id,
                )
                .fetch_all(&self.pool)
                .await?
            }
            ThreadStatus::Unarchived => {
                sqlx::query_as!(
                    ThreadPg,
                    r#"
                SELECT id AS "id: Uuid", board_id AS "board_id: Uuid", thread_number,
                       last_modified_at, sage_last_modified_at, title,
                       authed_token_id AS "authed_token_id: Uuid", metadent, response_count,
                       no_pool, active, archived
                FROM threads
                WHERE board_id = $1 AND archived = FALSE
                ORDER BY sage_last_modified_at DESC
                "#,
                    board_id,
                )
                .fetch_all(&self.pool)
                .await?
            }
        };

        Ok(rows.into_iter().map(ThreadPg::into_thread).collect())
    }

    async fn get_threads_with_metadent(
        &self,
        board_id: Uuid,
    ) -> anyhow::Result<Vec<(Thread, ClientInfo, AuthedToken)>> {
        let rows = sqlx::query_as!(
            ThreadWithMetadentPg,
            r#"
            SELECT
                t.id AS "id: Uuid", t.board_id AS "board_id: Uuid", t.thread_number,
                t.last_modified_at, t.sage_last_modified_at,
                t.title, t.authed_token_id, t.metadent, t.response_count, t.no_pool, t.active, t.archived,
                (
                    SELECT r.client_info
                    FROM responses r
                    WHERE r.thread_id = t.id AND r.res_order = 1
                ) AS "client_info!: Json<ClientInfo>",
                at.token, at.origin_ip, at.reduced_origin_ip, at.writing_ua, at.authed_ua, at.auth_code,
                at.created_at AS at_created_at, at.authed_at, at.validity, at.last_wrote_at,
                at.author_id_seed, at.require_user_registration, at.registered_user_id, at.require_reauth
            FROM threads AS t
            INNER JOIN authed_tokens AS at ON t.authed_token_id = at.id
            WHERE t.board_id = $1 AND t.archived = FALSE
            ORDER BY t.sage_last_modified_at DESC
            "#,
            board_id,
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|x| {
                (
                    Thread {
                        id: x.id,
                        board_id: x.board_id,
                        thread_number: x.thread_number,
                        last_modified_at: x.last_modified_at,
                        sage_last_modified_at: x.sage_last_modified_at,
                        title: x.title,
                        authed_token_id: x.authed_token_id,
                        metadent: x.metadent,
                        response_count: x.response_count as u32,
                        no_pool: x.no_pool,
                        active: x.active,
                        archived: x.archived,
                    },
                    x.client_info.0,
                    AuthedToken {
                        id: x.authed_token_id,
                        token: x.token,
                        origin_ip: IpAddr::new(x.origin_ip),
                        reduced_ip: ReducedIpAddr::from(x.reduced_origin_ip),
                        asn_num: 0,
                        writing_ua: x.writing_ua,
                        authed_ua: x.authed_ua,
                        auth_code: x.auth_code,
                        created_at: x.at_created_at,
                        authed_at: x.authed_at,
                        validity: x.validity,
                        last_wrote_at: x.last_wrote_at,
                        author_id_seed: x.author_id_seed,
                        require_user_registration: x.require_user_registration,
                        registered_user_id: x.registered_user_id,
                        require_reauth: x.require_reauth,
                    },
                )
            })
            .collect())
    }

    async fn get_thread_by_board_key_and_thread_number(
        &self,
        board_key: &str,
        thread_number: u64,
    ) -> anyhow::Result<Option<Thread>> {
        let row = sqlx::query_as!(
            ThreadPg,
            r#"
            SELECT id AS "id: Uuid", board_id AS "board_id: Uuid", thread_number,
                   last_modified_at, sage_last_modified_at,
                   title, authed_token_id AS "authed_token_id: Uuid", metadent, response_count,
                   no_pool, active, archived
            FROM threads
            WHERE thread_number = $1
              AND board_id = (SELECT id FROM boards WHERE board_key = $2 LIMIT 1)
            "#,
            thread_number as i64,
            board_key,
        )
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(ThreadPg::into_thread))
    }

    async fn create_thread(&self, thread: CreatingThread) -> Result<(), CreateThreadError> {
        let metadent = Option::<&str>::from(thread.metadent).unwrap_or("");
        let client_info_json =
            serde_json::to_value(&thread.client_info).map_err(anyhow::Error::from)?;
        let created_at = truncate_to_millis(thread.created_at);

        let mut tx = self.pool.begin().await?;

        sqlx::query!(
            r#"
            INSERT INTO threads
                (id, board_id, thread_number, last_modified_at, sage_last_modified_at,
                 title, authed_token_id, metadent, response_count)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1)
            "#,
            thread.thread_id,
            thread.board_id,
            thread.unix_time as i64,
            created_at,
            created_at,
            &thread.title,
            thread.authed_token_id,
            metadent,
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            if e.as_database_error()
                .is_some_and(|de| de.is_unique_violation())
            {
                CreateThreadError::ThreadNumberConflict
            } else {
                e.into()
            }
        })?;

        sqlx::query!(
            r#"
            INSERT INTO responses
                (id, author_name, mail, author_id, body, thread_id, board_id,
                 ip_addr, authed_token_id, created_at, client_info, res_order)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 1)
            "#,
            thread.response_id,
            &thread.name,
            &thread.mail,
            &thread.author_ch5id,
            &thread.body,
            thread.thread_id,
            thread.board_id,
            &thread.ip_addr,
            thread.authed_token_id,
            created_at,
            client_info_json,
        )
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }
}

#[derive(Debug)]
struct ThreadPg {
    id: Uuid,
    board_id: Uuid,
    thread_number: i64,
    last_modified_at: DateTime<Utc>,
    sage_last_modified_at: DateTime<Utc>,
    title: String,
    authed_token_id: Uuid,
    metadent: String,
    response_count: i32,
    no_pool: bool,
    active: bool,
    archived: bool,
}

impl ThreadPg {
    fn into_thread(self) -> Thread {
        Thread {
            id: self.id,
            board_id: self.board_id,
            thread_number: self.thread_number,
            last_modified_at: self.last_modified_at,
            sage_last_modified_at: self.sage_last_modified_at,
            title: self.title,
            authed_token_id: self.authed_token_id,
            metadent: self.metadent,
            response_count: self.response_count as u32,
            no_pool: self.no_pool,
            active: self.active,
            archived: self.archived,
        }
    }
}

#[derive(Debug)]
struct ThreadWithMetadentPg {
    id: Uuid,
    board_id: Uuid,
    thread_number: i64,
    last_modified_at: DateTime<Utc>,
    sage_last_modified_at: DateTime<Utc>,
    title: String,
    authed_token_id: Uuid,
    metadent: String,
    response_count: i32,
    no_pool: bool,
    active: bool,
    archived: bool,
    client_info: Json<ClientInfo>,
    token: String,
    origin_ip: String,
    reduced_origin_ip: String,
    writing_ua: String,
    authed_ua: Option<String>,
    auth_code: String,
    at_created_at: DateTime<Utc>,
    authed_at: Option<DateTime<Utc>>,
    validity: bool,
    last_wrote_at: Option<DateTime<Utc>>,
    author_id_seed: Vec<u8>,
    require_user_registration: bool,
    registered_user_id: Option<Uuid>,
    require_reauth: bool,
}
