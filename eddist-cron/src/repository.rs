use chrono::{DateTime, Utc};
use eddist_core::domain::{client_info::ClientInfo, res::ResView};
use eddist_entity::support::{board_id_by_key, thread_number_from_db, thread_number_to_db};
use eddist_entity::{
    archived_response, archived_thread, authed_token, board, board_info, daily_response_lookup,
    response, server_settings, thread, user_authed_token,
};
use sea_orm::sea_query::{Expr, Func, LockType, Order, Query};
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, ExprTrait,
    QueryFilter, QueryOrder, QuerySelect, QueryTrait, TransactionTrait,
};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct Repository(DatabaseConnection);

impl Repository {
    pub fn new(db: DatabaseConnection) -> Self {
        Self(db)
    }

    pub async fn get_server_setting(&self, key: &str) -> anyhow::Result<Option<String>> {
        Ok(server_settings::Entity::find()
            .select_only()
            .column(server_settings::Column::Value)
            .filter(server_settings::Column::SettingKey.eq(key))
            .into_tuple()
            .one(&self.0)
            .await?)
    }

    pub async fn delete_response_lookup_before(
        &self,
        day: chrono::NaiveDate,
        limit: u64,
    ) -> anyhow::Result<u64> {
        use daily_response_lookup::Column;

        let mut delete = Query::delete();
        delete.from_table(daily_response_lookup::Entity);
        if self.0.get_database_backend() == DbBackend::Postgres {
            // PostgreSQL has no DELETE ... LIMIT.
            let batch = Query::select()
                .column("ctid")
                .from(daily_response_lookup::Entity)
                .and_where(Expr::col(Column::DayJst).lt(day))
                .order_by(Column::DayJst, Order::Asc)
                .limit(limit)
                .to_owned();
            delete.and_where(Expr::col("ctid").in_subquery(batch));
        } else {
            delete
                .and_where(Expr::col(Column::DayJst).lt(day))
                .order_by(Column::DayJst, Order::Asc)
                .limit(limit);
        }
        Ok(self.0.execute(&delete).await?.rows_affected())
    }
}

fn into_response(model: response::Model) -> anyhow::Result<(ResView, ClientInfo, Uuid)> {
    let response::Model {
        author_name,
        mail,
        body,
        created_at,
        author_id,
        is_abone,
        is_abone_keep_id,
        authed_token_id,
        client_info,
        ..
    } = model;
    let client_info = serde_json::from_value::<ClientInfo>(client_info)?;

    Ok((
        ResView {
            author_name,
            mail,
            body,
            created_at,
            author_id,
            is_abone,
            is_abone_keep_id,
        },
        client_info,
        authed_token_id,
    ))
}

impl Repository {
    pub async fn get_all_boards_info(&self) -> anyhow::Result<Vec<SelectionBoardInfo>> {
        let boards = board::Entity::find()
            .find_also_related(board_info::Entity)
            .all(&self.0)
            .await?;

        Ok(boards
            .into_iter()
            .filter_map(|(board, board_info)| {
                board_info.map(|board_info| SelectionBoardInfo {
                    board_key: board.board_key,
                    default_name: board.default_name,
                    threads_archive_cron: board_info.threads_archive_cron,
                    threads_archive_trigger_thread_count: board_info
                        .threads_archive_trigger_thread_count,
                    enable_1001_message: board_info.enable_1001_message,
                    custom_1001_message: board_info.custom_1001_message,
                })
            })
            .collect())
    }

    pub async fn get_inactive_thread_numbers_for_board(
        &self,
        board_key: &str,
    ) -> anyhow::Result<Vec<u64>> {
        let Some(board_id) = board_id_by_key(&self.0, board_key).await? else {
            return Ok(Vec::new());
        };

        let numbers = thread::Entity::find()
            .select_only()
            .column(thread::Column::ThreadNumber)
            .filter(thread::Column::BoardId.eq(board_id))
            .filter(thread::Column::Active.eq(false))
            .into_tuple::<i64>()
            .all(&self.0)
            .await?;

        numbers.into_iter().map(thread_number_from_db).collect()
    }

    pub async fn update_threads_to_inactive(
        &self,
        board_key: &str,
        max_thread_count: u32,
    ) -> anyhow::Result<()> {
        thread::Entity::update_many()
            .col_expr(thread::Column::Archived, Expr::value(true))
            .filter(thread::Column::Active.eq(false))
            .exec(&self.0)
            .await?;

        let Some(board_id) = board_id_by_key(&self.0, board_key).await? else {
            return Ok(());
        };

        let ids = thread::Entity::find()
            .select_only()
            .column(thread::Column::Id)
            .filter(thread::Column::BoardId.eq(board_id))
            .filter(thread::Column::Archived.eq(false))
            .order_by_desc(thread::Column::LastModifiedAt)
            .limit(1_000_000)
            .offset(u64::from(max_thread_count))
            .into_tuple::<Uuid>()
            .all(&self.0)
            .await?;

        if ids.is_empty() {
            return Ok(());
        }

        thread::Entity::update_many()
            .col_expr(thread::Column::Archived, Expr::value(true))
            .col_expr(thread::Column::Active, Expr::value(false))
            .filter(thread::Column::Id.is_in(ids))
            .exec(&self.0)
            .await?;

        Ok(())
    }

    pub async fn get_threads_with_archive_converted(
        &self,
        board_key: &str,
        is_archive_converted: bool,
    ) -> anyhow::Result<Vec<(String, u64, Uuid, DateTime<Utc>)>> {
        let Some(board_id) = board_id_by_key(&self.0, board_key).await? else {
            return Ok(Vec::new());
        };

        let threads = thread::Entity::find()
            .filter(thread::Column::BoardId.eq(board_id))
            .filter(thread::Column::Active.eq(false))
            .filter(thread::Column::Archived.eq(true))
            .filter(thread::Column::ArchiveConverted.eq(is_archive_converted))
            .all(&self.0)
            .await?;

        threads
            .into_iter()
            .map(|thread| {
                Ok((
                    thread.title,
                    thread_number_from_db(thread.thread_number)?,
                    thread.id,
                    thread.last_modified_at,
                ))
            })
            .collect()
    }

    pub async fn get_archived_threads(
        &self,
        board_key: &str,
        start: u64,
        end: u64,
    ) -> anyhow::Result<Vec<(String, u64, Uuid)>> {
        let Some(board_id) = board_id_by_key(&self.0, board_key).await? else {
            return Ok(Vec::new());
        };
        let start = thread_number_to_db(start)?;
        let end = thread_number_to_db(end)?;

        let threads = archived_thread::Entity::find()
            .filter(archived_thread::Column::BoardId.eq(board_id))
            .filter(archived_thread::Column::ThreadNumber.between(start, end))
            .all(&self.0)
            .await?;

        threads
            .into_iter()
            .map(|thread| {
                Ok((
                    thread.title,
                    thread_number_from_db(thread.thread_number)?,
                    thread.id,
                ))
            })
            .collect()
    }

    pub async fn update_archive_converted(&self, thread_id: Uuid) -> anyhow::Result<()> {
        thread::Entity::update_many()
            .col_expr(thread::Column::ArchiveConverted, Expr::value(true))
            .filter(thread::Column::Id.eq(thread_id))
            .exec(&self.0)
            .await?;
        Ok(())
    }

    pub async fn get_thread_responses(
        &self,
        thread_id: Uuid,
    ) -> anyhow::Result<Vec<(ResView, ClientInfo, Uuid)>> {
        response::Entity::find()
            .filter(response::Column::ThreadId.eq(thread_id))
            .order_by_asc(response::Column::ResOrder)
            .order_by_asc(response::Column::Id)
            .all(&self.0)
            .await?
            .into_iter()
            .map(into_response)
            .collect()
    }

    pub async fn get_archived_thread_responses(
        &self,
        thread_id: Uuid,
    ) -> anyhow::Result<Vec<(ResView, ClientInfo, Uuid)>> {
        // `archived_responses` has no `is_abone_keep_id` column. Reporting false is safe because
        // this only feeds `backfill-convert`, which regenerates a dat solely when the S3 object is
        // missing, so an already-published keep-id line is never overwritten.
        archived_response::Entity::find()
            .filter(archived_response::Column::ThreadId.eq(thread_id))
            .column_as(Expr::value(false), "is_abone_keep_id")
            .order_by_asc(archived_response::Column::ResOrder)
            .order_by_asc(archived_response::Column::Id)
            .into_model::<response::Model>()
            .all(&self.0)
            .await?
            .into_iter()
            .map(into_response)
            .collect()
    }

    pub async fn archive_thread_and_responses(&self, thread_id: Uuid) -> anyhow::Result<()> {
        let tx = self.0.begin().await?;

        // Blocks a late response insert (FK check on the thread row) so it cannot be cascaded
        // away by the delete below without being archived.
        let locked = thread::Entity::find_by_id(thread_id)
            .select_only()
            .column(thread::Column::Id)
            .lock_exclusive()
            .into_tuple::<Uuid>()
            .one(&tx)
            .await?;
        if locked.is_none() {
            return Ok(());
        }

        let mut insert_thread = Query::insert();
        insert_thread
            .into_table(archived_thread::Entity)
            .columns([
                archived_thread::Column::Id,
                archived_thread::Column::BoardId,
                archived_thread::Column::ThreadNumber,
                archived_thread::Column::LastModifiedAt,
                archived_thread::Column::SageLastModifiedAt,
                archived_thread::Column::Title,
                archived_thread::Column::AuthedTokenId,
                archived_thread::Column::Metadent,
                archived_thread::Column::ResponseCount,
                archived_thread::Column::NoPool,
                archived_thread::Column::Active,
                archived_thread::Column::Archived,
            ])
            .select_from(
                thread::Entity::find()
                    .select_only()
                    .columns([
                        thread::Column::Id,
                        thread::Column::BoardId,
                        thread::Column::ThreadNumber,
                        thread::Column::LastModifiedAt,
                        thread::Column::SageLastModifiedAt,
                        thread::Column::Title,
                        thread::Column::AuthedTokenId,
                        thread::Column::Metadent,
                        thread::Column::ResponseCount,
                        thread::Column::NoPool,
                        thread::Column::Active,
                        thread::Column::Archived,
                    ])
                    .filter(thread::Column::Id.eq(thread_id))
                    .into_query(),
            )?;
        tx.execute(&insert_thread).await?;

        let mut insert_responses = Query::insert();
        insert_responses
            .into_table(archived_response::Entity)
            .columns([
                archived_response::Column::Id,
                archived_response::Column::AuthorName,
                archived_response::Column::Mail,
                archived_response::Column::Body,
                archived_response::Column::CreatedAt,
                archived_response::Column::AuthorId,
                archived_response::Column::IpAddr,
                archived_response::Column::AuthedTokenId,
                archived_response::Column::BoardId,
                archived_response::Column::ThreadId,
                archived_response::Column::IsAbone,
                archived_response::Column::ResOrder,
                archived_response::Column::ClientInfo,
            ])
            .select_from(
                response::Entity::find()
                    .select_only()
                    .columns([
                        response::Column::Id,
                        response::Column::AuthorName,
                        response::Column::Mail,
                        response::Column::Body,
                        response::Column::CreatedAt,
                        response::Column::AuthorId,
                        response::Column::IpAddr,
                        response::Column::AuthedTokenId,
                        response::Column::BoardId,
                        response::Column::ThreadId,
                        response::Column::IsAbone,
                        response::Column::ResOrder,
                        response::Column::ClientInfo,
                    ])
                    .filter(response::Column::ThreadId.eq(thread_id))
                    .into_query(),
            )?;
        tx.execute(&insert_responses).await?;

        thread::Entity::delete_by_id(thread_id).exec(&tx).await?;
        tx.commit().await?;

        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum StaleAuthedTokenKind {
    /// Initiated but never authenticated; revoked tokens also have `validity = false`
    /// but keep `authed_at`, so they are not matched.
    Pending,
    Idle,
}

fn stale_authed_token_condition(kind: StaleAuthedTokenKind, cutoff: DateTime<Utc>) -> Condition {
    let condition = match kind {
        StaleAuthedTokenKind::Pending => Condition::all()
            .add(authed_token::Column::Validity.eq(false))
            .add(authed_token::Column::AuthedAt.is_null())
            .add(authed_token::Column::CreatedAt.lt(cutoff)),
        StaleAuthedTokenKind::Idle => Condition::all()
            .add(authed_token::Column::Validity.eq(true))
            .add(authed_token::Column::RegisteredUserId.is_null())
            .add(
                Expr::expr(Func::coalesce([
                    Expr::col(authed_token::Column::LastWroteAt),
                    Expr::col(authed_token::Column::AuthedAt),
                ]))
                .lt(cutoff),
            ),
    };

    // threads.authed_token_id has no ON DELETE, and a user's first linked token carries
    // the author_id_seed that later linked tokens inherit.
    condition
        .add(
            authed_token::Column::Id.not_in_subquery(
                Query::select()
                    .column(thread::Column::AuthedTokenId)
                    .from(thread::Entity)
                    .to_owned(),
            ),
        )
        .add(
            authed_token::Column::Id.not_in_subquery(
                Query::select()
                    .column(user_authed_token::Column::AuthedTokenId)
                    .from(user_authed_token::Entity)
                    .to_owned(),
            ),
        )
}

impl Repository {
    pub async fn delete_stale_authed_tokens(
        &self,
        kind: StaleAuthedTokenKind,
        cutoff: DateTime<Utc>,
        batch_size: u64,
    ) -> anyhow::Result<Vec<Uuid>> {
        let mut deleted = Vec::new();
        let mut cursor = Uuid::nil();

        loop {
            let candidates = authed_token::Entity::find()
                .select_only()
                .column(authed_token::Column::Id)
                .filter(authed_token::Column::Id.gt(cursor))
                .filter(stale_authed_token_condition(kind, cutoff))
                .order_by_asc(authed_token::Column::Id)
                .limit(batch_size)
                .into_tuple::<Uuid>()
                .all(&self.0)
                .await?;
            let Some(&last) = candidates.last() else {
                break;
            };
            cursor = last;
            let is_last_batch = (candidates.len() as u64) < batch_size;

            // Re-check under lock: the token may have written since the unlocked scan.
            let tx = self.0.begin().await?;
            let mut locking = authed_token::Entity::find()
                .select_only()
                .column(authed_token::Column::Id)
                .filter(authed_token::Column::Id.is_in(candidates))
                .filter(stale_authed_token_condition(kind, cutoff));
            QueryTrait::query(&mut locking)
                .lock_with_tables(LockType::Update, [authed_token::Entity]);
            let ids = locking.into_tuple::<Uuid>().all(&tx).await?;

            if !ids.is_empty() {
                authed_token::Entity::delete_many()
                    .filter(authed_token::Column::Id.is_in(ids.clone()))
                    .exec(&tx)
                    .await?;
            }
            tx.commit().await?;
            deleted.extend(ids);

            if is_last_batch {
                break;
            }
        }

        Ok(deleted)
    }
}

#[derive(Debug, Clone)]
pub struct SelectionBoardInfo {
    pub board_key: String,
    pub default_name: String,
    pub threads_archive_cron: Option<String>,
    pub threads_archive_trigger_thread_count: Option<i32>,
    pub enable_1001_message: bool,
    pub custom_1001_message: Option<String>,
}
