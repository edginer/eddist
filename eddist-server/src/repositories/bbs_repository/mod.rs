mod authed_token;
mod board;
mod response;
#[cfg(feature = "backend-postgres")]
mod response_pg;
mod thread;
#[cfg(feature = "backend-postgres")]
mod thread_pg;

pub use authed_token::{AuthedTokenRepository, CreatingAuthedToken};
pub use board::BoardRepository;
pub use eddist_core::domain::pubsub_repository::CreatingThread;
pub use response::ResponseRepository;
pub use thread::{CreateThreadError, ThreadRepository, ThreadStatus};

use sea_orm::DatabaseConnection;

#[cfg(not(feature = "backend-postgres"))]
type Pool = sqlx::MySqlPool;
#[cfg(feature = "backend-postgres")]
type Pool = sqlx::PgPool;

#[async_trait::async_trait]
pub trait BbsRepository:
    BoardRepository + ThreadRepository + ResponseRepository + AuthedTokenRepository
{
}

#[derive(Debug, Clone)]
pub struct BbsRepositoryImpl {
    pub(super) pool: Pool,
    pub(super) db: DatabaseConnection,
}

impl BbsRepositoryImpl {
    pub fn new(db: DatabaseConnection) -> Self {
        // The remaining SQLx queries use a handle to the SeaORM-owned pool.
        #[cfg(not(feature = "backend-postgres"))]
        let pool = db.get_mysql_connection_pool().clone();
        #[cfg(feature = "backend-postgres")]
        let pool = db.get_postgres_connection_pool().clone();
        Self { pool, db }
    }
}

impl BbsRepository for BbsRepositoryImpl {}

#[cfg(all(test, not(feature = "backend-postgres")))]
mod tests {
    use super::*;
    use sea_orm::{
        ConnectionTrait, SqlxMySqlConnector,
        sea_query::{Expr, Query},
    };

    #[tokio::test]
    async fn closing_sqlx_pool_also_closes_the_orm_connection() {
        // A lazy pool keeps this ownership check independent of a running DB.
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .max_connections(8)
            .connect_lazy("mysql://localhost/test")
            .unwrap();
        let db = SqlxMySqlConnector::from_sqlx_mysql_pool(pool.clone());
        let repo = BbsRepositoryImpl::new(db);
        pool.close().await;
        assert!(repo.pool.is_closed());
        assert!(repo.db.get_mysql_connection_pool().is_closed());
        assert!(
            repo.db
                .query_one(&Query::select().expr(Expr::val(1)).to_owned())
                .await
                .is_err()
        );
    }
}
