use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbErr,
    entity::prelude::Uuid,
    sea_query::{OnConflict, Query},
};

use crate::{
    daily_response_lookup::{Column, Entity},
    db_time::truncate_to_millis,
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

    pub async fn flush(&self) -> Result<(), DbErr> {
        let pending = std::mem::take(&mut *self.pending.lock().unwrap());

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
