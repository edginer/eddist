use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};
use eddist_core::server_settings::{
    AuthorIdSearchMode, KEY_AUTHOR_ID_SEARCH_MODE, KEY_ENABLE_IDP_LINKING,
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DbErr, EntityTrait, QueryFilter, QuerySelect,
    entity::prelude::Uuid,
    sea_query::{OnConflict, Query},
};

use crate::{
    daily_response_lookup::{Column, Entity},
    db_time::truncate_to_millis,
    server_settings,
};

const BATCH_SIZE: usize = 1000;
const FLUSH_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Clone)]
struct LookupEntry {
    response_id: Uuid,
    board_id: Uuid,
    author_id: [u8; 9],
    created_at: NaiveDateTime,
}

#[derive(Clone)]
pub struct ResponseLookupBuffer {
    db: DatabaseConnection,
    pending: Arc<Mutex<Vec<LookupEntry>>>,
}

impl ResponseLookupBuffer {
    pub fn new(db: DatabaseConnection) -> Self {
        Self {
            db,
            pending: Arc::default(),
        }
    }

    pub fn record(
        &self,
        response_id: Uuid,
        board_id: Uuid,
        author_id: &str,
        created_at: DateTime<Utc>,
    ) {
        let Ok(author_id) = author_id.as_bytes().try_into() else {
            return;
        };

        self.pending.lock().unwrap().push(LookupEntry {
            response_id,
            board_id,
            author_id,
            created_at: truncate_to_millis(created_at.naive_utc()),
        });
    }

    /// Writes buffered entries, or drops them while the search is off so nothing is indexed.
    pub async fn flush(&self) -> Result<(), DbErr> {
        let pending = std::mem::take(&mut *self.pending.lock().unwrap());
        if pending.is_empty() {
            return Ok(());
        }

        match self.search_enabled().await {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(error) => {
                self.pending.lock().unwrap().extend(pending);
                return Err(error);
            }
        }

        for (index, batch) in pending.chunks(BATCH_SIZE).enumerate() {
            let mut insert = Query::insert()
                .into_table(Entity)
                .columns([
                    Column::DayJst,
                    Column::BoardId,
                    Column::AuthorId,
                    Column::CreatedAt,
                    Column::ResponseId,
                ])
                .on_conflict(
                    OnConflict::columns([
                        Column::DayJst,
                        Column::BoardId,
                        Column::AuthorId,
                        Column::CreatedAt,
                        Column::ResponseId,
                    ])
                    .do_nothing_on([Column::ResponseId])
                    .to_owned(),
                )
                .to_owned();

            for post in batch {
                insert.values_panic([
                    (post.created_at + TimeDelta::hours(9)).date().into(),
                    post.board_id.into(),
                    post.author_id.to_vec().into(),
                    post.created_at.into(),
                    post.response_id.into(),
                ]);
            }

            if let Err(error) = self.db.execute(&insert).await {
                self.pending
                    .lock()
                    .unwrap()
                    .extend_from_slice(&pending[index * BATCH_SIZE..]);
                return Err(error);
            }
        }

        Ok(())
    }

    async fn search_enabled(&self) -> Result<bool, DbErr> {
        let settings = server_settings::Entity::find()
            .select_only()
            .columns([
                server_settings::Column::SettingKey,
                server_settings::Column::Value,
            ])
            .filter(
                server_settings::Column::SettingKey
                    .is_in([KEY_AUTHOR_ID_SEARCH_MODE, KEY_ENABLE_IDP_LINKING]),
            )
            .into_tuple::<(String, String)>()
            .all(&self.db)
            .await?;
        let value = |key: &str| {
            settings
                .iter()
                .find(|(setting_key, _)| setting_key == key)
                .map(|(_, value)| value.as_str())
        };

        Ok(AuthorIdSearchMode::resolve(
            value(KEY_AUTHOR_ID_SEARCH_MODE),
            value(KEY_ENABLE_IDP_LINKING) == Some("true"),
        ) != AuthorIdSearchMode::Off)
    }

    /// Flushes periodically until `shutdown` resolves; callers still flush once more on exit.
    pub async fn run_flush_loop(&self, shutdown: impl Future<Output = ()>) {
        let mut interval =
            tokio::time::interval_at(tokio::time::Instant::now() + FLUSH_INTERVAL, FLUSH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tokio::pin!(shutdown);

        loop {
            tokio::select! {
                _ = &mut shutdown => return,
                _ = interval.tick() => {
                    if let Err(error) = self.flush().await {
                        tracing::error!(%error, "Failed to flush post ID lookup");
                    }
                }
            }
        }
    }
}
