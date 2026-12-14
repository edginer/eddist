use chrono::{NaiveDate, NaiveDateTime};
use eddist_entity::{
    archived_response, archived_thread, daily_response_lookup as lookup, response, thread,
};
use sea_orm::{
    DatabaseConnection, DbErr, FromQueryResult,
    prelude::Uuid,
    sea_query::{Alias, Expr, ExprTrait, Func, JoinType, Order, Query},
};

pub(crate) const PAGE_SIZE: usize = 50;

#[derive(Clone)]
pub(crate) struct ResponseLookupRepository(DatabaseConnection);

#[derive(FromQueryResult)]
pub(crate) struct LookupCandidate {
    pub(crate) created_at: NaiveDateTime,
    pub(crate) thread_number: Option<i64>,
    pub(crate) title: Option<String>,
    pub(crate) is_abone: Option<bool>,
    pub(crate) res_order: Option<i32>,
    pub(crate) author_name: Option<String>,
    pub(crate) body: Option<String>,
}

impl ResponseLookupRepository {
    pub(crate) fn new(db: DatabaseConnection) -> Self {
        Self(db)
    }

    pub(crate) async fn candidates(
        &self,
        day: NaiveDate,
        board_id: Uuid,
        author_id: &[u8],
        offset: u64,
    ) -> Result<Vec<LookupCandidate>, DbErr> {
        let lookup_col = |column: lookup::Column| (lookup::Entity, column);
        let response_col = |column: response::Column| Expr::col((response::Entity, column));
        let thread_col = |column: thread::Column| Expr::col((thread::Entity, column));
        let archived_response_col =
            |column: archived_response::Column| Expr::col((archived_response::Entity, column));
        let archived_thread_col =
            |column: archived_thread::Column| Expr::col((archived_thread::Entity, column));

        let query = Query::select()
            .expr_as(
                Expr::col(lookup_col(lookup::Column::CreatedAt)),
                Alias::new("created_at"),
            )
            .expr_as(
                Func::coalesce([
                    thread_col(thread::Column::ThreadNumber),
                    archived_thread_col(archived_thread::Column::ThreadNumber),
                ]),
                Alias::new("thread_number"),
            )
            .expr_as(
                Func::coalesce([
                    thread_col(thread::Column::Title),
                    archived_thread_col(archived_thread::Column::Title),
                ]),
                Alias::new("title"),
            )
            .expr_as(
                Func::coalesce([
                    response_col(response::Column::IsAbone),
                    archived_response_col(archived_response::Column::IsAbone),
                ]),
                Alias::new("is_abone"),
            )
            .expr_as(
                Func::coalesce([
                    response_col(response::Column::ResOrder),
                    archived_response_col(archived_response::Column::ResOrder),
                ]),
                Alias::new("res_order"),
            )
            .expr_as(
                Func::coalesce([
                    response_col(response::Column::AuthorName),
                    archived_response_col(archived_response::Column::AuthorName),
                ]),
                Alias::new("author_name"),
            )
            .expr_as(
                Func::coalesce([
                    response_col(response::Column::Body),
                    archived_response_col(archived_response::Column::Body),
                ]),
                Alias::new("body"),
            )
            .from(lookup::Entity)
            .join(
                JoinType::LeftJoin,
                response::Entity,
                response_col(response::Column::Id).equals(lookup_col(lookup::Column::ResponseId)),
            )
            .join(
                JoinType::LeftJoin,
                thread::Entity,
                thread_col(thread::Column::Id)
                    .equals((response::Entity, response::Column::ThreadId)),
            )
            // created_at lets MySQL prune archived_responses' date partitions.
            .join(
                JoinType::LeftJoin,
                archived_response::Entity,
                response_col(response::Column::Id)
                    .is_null()
                    .and(
                        archived_response_col(archived_response::Column::Id)
                            .equals(lookup_col(lookup::Column::ResponseId)),
                    )
                    .and(
                        archived_response_col(archived_response::Column::CreatedAt)
                            .equals(lookup_col(lookup::Column::CreatedAt)),
                    ),
            )
            .join(
                JoinType::LeftJoin,
                archived_thread::Entity,
                archived_thread_col(archived_thread::Column::Id).equals((
                    archived_response::Entity,
                    archived_response::Column::ThreadId,
                )),
            )
            .and_where(Expr::col(lookup_col(lookup::Column::DayJst)).eq(day))
            .and_where(Expr::col(lookup_col(lookup::Column::BoardId)).eq(board_id))
            .and_where(Expr::col(lookup_col(lookup::Column::AuthorId)).eq(author_id.to_vec()))
            .order_by(lookup_col(lookup::Column::CreatedAt), Order::Asc)
            .order_by(lookup_col(lookup::Column::ResponseId), Order::Asc)
            .limit((PAGE_SIZE + 1) as u64)
            .offset(offset)
            .to_owned();

        let backend = self.0.get_database_backend();
        LookupCandidate::find_by_statement(backend.build(&query))
            .all(&self.0)
            .await
    }
}
