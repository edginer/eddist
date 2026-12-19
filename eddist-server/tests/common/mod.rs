use axum_test::TestServer;

mod app;
pub mod fixtures;

use fixtures::decode_sjis;
use sqlx::{MySql, Pool};
use std::time::Duration;
use testcontainers::ImageExt;
use testcontainers::{ContainerAsync, core::IntoContainerPort, runners::AsyncRunner};
use testcontainers_modules::{mysql::Mysql, redis::Redis};

pub struct TestContext {
    pub _mysql_container: ContainerAsync<Mysql>,
    pub _redis_container: ContainerAsync<Redis>,
    pub pool: Pool<MySql>,
    pub server: TestServer,
    pub redis_conn: redis::aio::ConnectionManager,
    pub app: eddist::app::App,
}

impl TestContext {
    pub async fn new() -> Self {
        Self::with_server_settings(&[]).await
    }

    /// Settings are written before the app is built, so they are part of its initial load.
    pub async fn with_server_settings(settings: &[(&str, &str)]) -> Self {
        unsafe { std::env::set_var("RUST_ENV", "prod") };

        let mysql_container = Mysql::default()
            .with_name("mysql")
            .with_tag("8.0")
            .start()
            .await
            .expect("Failed to start MySQL container");

        println!("Waiting for MySQL to be ready...");

        let mysql_port = mysql_container
            .get_host_port_ipv4(3306.tcp())
            .await
            .expect("Failed to get MySQL port");

        let database_url = format!("mysql://root@127.0.0.1:{mysql_port}/test");

        let db = eddist::database::connect_database(&database_url)
            .await
            .expect("Failed to connect to MySQL");
        let pool = db.get_mysql_connection_pool().clone();

        sqlx::migrate!("../migrations")
            .run(&pool)
            .await
            .expect("Failed to run migrations");

        for (key, value) in settings {
            sqlx::query(
                "INSERT INTO server_settings (id, setting_key, value, created_at, updated_at)
                 VALUES (UUID_TO_BIN(UUID()), ?, ?, NOW(3), NOW(3))",
            )
            .bind(key)
            .bind(value)
            .execute(&pool)
            .await
            .expect("Failed to insert server setting");
        }

        println!("MySQL is ready.");

        let redis_container = Redis::default()
            .with_name("valkey/valkey")
            .with_tag("8.0")
            .start()
            .await
            .expect("Failed to start Redis container");

        println!("Waiting for Redis to be ready...");

        let redis_port = redis_container
            .get_host_port_ipv4(6379.tcp())
            .await
            .expect("Failed to get Redis port");

        let redis_url = format!("redis://127.0.0.1:{}", redis_port);
        let redis_client = redis::Client::open(redis_url).expect("Failed to create Redis client");
        let redis_conn = redis_client
            .get_connection_manager()
            .await
            .expect("Failed to get Redis connection manager");

        println!("Redis is ready.");

        let app = app::create_test_app(db, redis_conn.clone())
            .await
            .expect("Failed to build test app");
        let mut server = TestServer::new(app.router.clone());
        server.add_header("CF-Connecting-IP", "localhost");
        server.add_header("X-ASN-Num", "1");
        server.add_header("User-Agent", "eddist-integration-test");

        Self {
            _mysql_container: mysql_container,
            _redis_container: redis_container,
            pool,
            server,
            redis_conn,
            app,
        }
    }

    pub async fn set_user_session(&self, sid: &str, user_id: uuid::Uuid) {
        use redis::AsyncCommands;
        self.redis_conn
            .clone()
            .set::<_, _, ()>(
                eddist_core::redis_keys::user_session_key(sid),
                user_id.to_string(),
            )
            .await
            .expect("Failed to set user session");
    }

    pub async fn set_server_setting(&self, key: &str, value: &str) {
        sqlx::query("UPDATE server_settings SET value = ? WHERE setting_key = ?")
            .bind(value)
            .bind(key)
            .execute(&self.pool)
            .await
            .expect("Failed to update server setting");

        let db = sea_orm::SqlxMySqlConnector::from_sqlx_mysql_pool(self.pool.clone());
        self.app
            .state
            .ctx
            .server_settings
            .refresh(&eddist::repositories::server_settings_repository::ServerSettingsRepositoryImpl::new(db))
            .await
            .expect("Failed to reload server settings");
    }

    pub async fn get_thread_dat_with_retry(
        &self,
        board_key: &str,
        thread_id: &str,
        assertion_fn: fn(&str) -> bool,
    ) -> anyhow::Result<String> {
        let mut retries = 3;
        let mut last_response = String::new();

        while retries > 0 {
            let response = self
                .server
                .get(&format!("/{board_key}/dat/{thread_id}.dat"))
                .await;

            let resp_bytes = response.as_bytes();
            let resp_text = decode_sjis(resp_bytes);

            println!("Thread DAT content:\n{resp_text}");

            if assertion_fn(&resp_text) {
                return Ok(resp_text);
            } else {
                println!(
                    "Assertion failed for DAT response. Retries left: {}",
                    retries - 1
                );

                last_response = resp_text;
                retries -= 1;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }

        Err(anyhow::anyhow!(
            "Failed to get correct DAT response after retries. Last response:\n{}",
            last_response
        ))
    }
}
