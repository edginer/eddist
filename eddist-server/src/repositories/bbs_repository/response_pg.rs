use chrono::{DateTime, Utc};
use eddist_core::domain::{pubsub_repository::CreatingRes, res::ResView};
use eddist_entity::db_time::truncate_to_millis;
use uuid::Uuid;

use super::{BbsRepositoryImpl, response::ResponseRepository};

#[async_trait::async_trait]
impl ResponseRepository for BbsRepositoryImpl {
    async fn get_responses(&self, thread_id: Uuid) -> anyhow::Result<Vec<ResView>> {
        let rows = sqlx::query_as!(
            ResPg,
            r#"
            SELECT author_name, mail, body, created_at, author_id, is_abone,
                   is_abone_keep_id AS "is_abone_keep_id: bool"
            FROM responses
            WHERE thread_id = $1
            ORDER BY res_order, id
            "#,
            thread_id,
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| ResView {
                author_name: r.author_name,
                mail: r.mail,
                body: r.body,
                created_at: r.created_at,
                author_id: r.author_id,
                is_abone: r.is_abone,
                is_abone_keep_id: r.is_abone_keep_id,
            })
            .collect())
    }

    async fn create_response(&self, res: CreatingRes) -> anyhow::Result<()> {
        let client_info_json = serde_json::to_value(&res.client_info)?;
        let created_at = truncate_to_millis(res.created_at);

        let mut tx = self.pool.begin().await?;

        // Unlike MySQL, SET expressions here read the row as it was before the update.
        sqlx::query!(
            r#"
            UPDATE threads SET
                last_modified_at = $1,
                response_count = response_count + 1,
                sage_last_modified_at = CASE WHEN $2 THEN sage_last_modified_at ELSE $3 END,
                active = response_count + 1 < 1000
            WHERE id = $4
            "#,
            created_at,
            res.is_sage,
            created_at,
            res.thread_id,
        )
        .execute(&mut *tx)
        .await?;

        sqlx::query!(
            r#"
            INSERT INTO responses
                (id, author_name, mail, author_id, body, thread_id, board_id,
                 ip_addr, authed_token_id, created_at, client_info, res_order)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            "#,
            res.id,
            &res.name,
            &res.mail,
            &res.author_ch5id,
            &res.body,
            res.thread_id,
            res.board_id,
            &res.ip_addr,
            res.authed_token_id,
            created_at,
            client_info_json,
            res.res_order,
        )
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }
}

#[derive(Debug)]
struct ResPg {
    author_name: String,
    mail: String,
    body: String,
    created_at: DateTime<Utc>,
    author_id: String,
    is_abone: bool,
    is_abone_keep_id: bool,
}
