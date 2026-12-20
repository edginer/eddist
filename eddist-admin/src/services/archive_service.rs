use std::{collections::HashMap, sync::Arc};

use chrono::{DateTime, Utc};
use eddist_core::{
    cdn_cache::{archived_thread_paths, purge_urls},
    server_settings::{
        KEY_CDN_CLOUDFLARE_API_TOKEN, KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS,
        KEY_CDN_CLOUDFLARE_PURGE_ENABLED, KEY_CDN_CLOUDFLARE_ZONE_ID,
    },
};

use crate::{
    auth::AdminIdentity,
    error::ServiceError,
    models::{Res, Thread},
    repository::{
        admin_archive_repository::{
            AdminArchiveRepository, ArchivedAdminThread, ArchivedResUpdate, ArchivedThread,
        },
        admin_response_repository::AdminResponseRepository,
        admin_thread_repository::AdminThreadRepository,
        cdn_cache_repository::CdnCacheRepository,
        server_settings_repository::ServerSettingsRepository,
    },
};

#[async_trait::async_trait]
pub trait AdminArchiveService: Send + Sync {
    async fn get_archived_threads(
        &self,
        board_key: &str,
        keyword: Option<&str>,
        date_range: (Option<DateTime<Utc>>, Option<DateTime<Utc>>),
        page: u64,
        limit: u64,
    ) -> anyhow::Result<Vec<Thread>>;
    async fn get_archived_thread(
        &self,
        board_key: &str,
        thread_id: u64,
    ) -> anyhow::Result<Option<Thread>>;
    async fn get_archived_responses(
        &self,
        board_key: &str,
        thread_id: u64,
    ) -> anyhow::Result<Vec<Res>>;
    async fn get_dat_archived_thread(
        &self,
        board_key: &str,
        thread_number: u64,
    ) -> anyhow::Result<ArchivedThread>;
    async fn get_admin_dat_archived_thread(
        &self,
        board_key: &str,
        thread_number: u64,
    ) -> anyhow::Result<ArchivedAdminThread>;
    async fn update_archived_res(
        &self,
        actor: &AdminIdentity,
        board_key: &str,
        thread_number: u64,
        updates: &[ArchivedResUpdate],
    ) -> anyhow::Result<()>;
    async fn delete_archived_res(
        &self,
        actor: &AdminIdentity,
        board_key: &str,
        thread_number: u64,
        res_order: u64,
        keep_id: bool,
    ) -> anyhow::Result<()>;
    async fn delete_archived_thread(
        &self,
        actor: &AdminIdentity,
        board_key: &str,
        thread_number: u64,
    ) -> anyhow::Result<()>;
}

pub struct ArchiveServiceImpl {
    thread_repo: Arc<dyn AdminThreadRepository>,
    response_repo: Arc<dyn AdminResponseRepository>,
    archive_repo: Arc<dyn AdminArchiveRepository>,
    cdn_cache_repo: Arc<dyn CdnCacheRepository>,
    server_settings_repo: Arc<dyn ServerSettingsRepository>,
}

impl ArchiveServiceImpl {
    pub fn new(
        thread_repo: Arc<dyn AdminThreadRepository>,
        response_repo: Arc<dyn AdminResponseRepository>,
        archive_repo: Arc<dyn AdminArchiveRepository>,
        cdn_cache_repo: Arc<dyn CdnCacheRepository>,
        server_settings_repo: Arc<dyn ServerSettingsRepository>,
    ) -> Self {
        Self {
            thread_repo,
            response_repo,
            archive_repo,
            cdn_cache_repo,
            server_settings_repo,
        }
    }

    /// Purges the archived thread's URLs from Cloudflare when purging is enabled.
    /// Called after the dat on R2 has changed; every caller is idempotent, so the
    /// admin can retry the operation when this fails.
    async fn purge_archived_thread(
        &self,
        board_key: &str,
        thread_number: u64,
    ) -> anyhow::Result<()> {
        let settings = self
            .server_settings_repo
            .get_values(&[
                KEY_CDN_CLOUDFLARE_PURGE_ENABLED,
                KEY_CDN_CLOUDFLARE_API_TOKEN,
                KEY_CDN_CLOUDFLARE_ZONE_ID,
                KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS,
            ])
            .await?;
        let Some(request) = PurgeRequest::from_settings(&settings, board_key, thread_number)?
        else {
            return Ok(());
        };

        self.cdn_cache_repo
            .purge_urls(request.api_token, request.zone_id, &request.urls)
            .await
            .map_err(|e| {
                ServiceError::Upstream(format!(
                    "The archive was updated, but purging it from the Cloudflare cache failed; retry to purge again: {e}"
                ))
                .into()
            })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct PurgeRequest<'a> {
    api_token: &'a str,
    zone_id: &'a str,
    urls: Vec<String>,
}

impl<'a> PurgeRequest<'a> {
    /// `None` while purging is disabled; an error when it is enabled but incomplete.
    fn from_settings(
        settings: &'a HashMap<String, String>,
        board_key: &str,
        thread_number: u64,
    ) -> Result<Option<Self>, ServiceError> {
        if settings
            .get(KEY_CDN_CLOUDFLARE_PURGE_ENABLED)
            .map(String::as_str)
            != Some("true")
        {
            return Ok(None);
        }
        let setting = |key: &str| {
            settings
                .get(key)
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    ServiceError::Upstream(format!(
                        "The archive was updated, but Cloudflare purging is enabled without {key}"
                    ))
                })
        };
        let urls = purge_urls(
            setting(KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS)?,
            &archived_thread_paths(board_key, thread_number),
        );
        if urls.is_empty() {
            return Err(ServiceError::Upstream(format!(
                "The archive was updated, but {KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS} lists no origin"
            )));
        }
        Ok(Some(Self {
            api_token: setting(KEY_CDN_CLOUDFLARE_API_TOKEN)?,
            zone_id: setting(KEY_CDN_CLOUDFLARE_ZONE_ID)?,
            urls,
        }))
    }
}

#[async_trait::async_trait]
impl AdminArchiveService for ArchiveServiceImpl {
    async fn get_archived_threads(
        &self,
        board_key: &str,
        keyword: Option<&str>,
        date_range: (Option<DateTime<Utc>>, Option<DateTime<Utc>>),
        page: u64,
        limit: u64,
    ) -> anyhow::Result<Vec<Thread>> {
        self.thread_repo
            .get_archived_threads_by_filter(board_key, keyword, date_range, page, limit)
            .await
    }

    async fn get_archived_thread(
        &self,
        board_key: &str,
        thread_id: u64,
    ) -> anyhow::Result<Option<Thread>> {
        let threads = self
            .thread_repo
            .get_archived_threads_by_thread_id(board_key, Some(vec![thread_id]))
            .await?;
        Ok(threads.into_iter().next())
    }

    async fn get_archived_responses(
        &self,
        board_key: &str,
        thread_id: u64,
    ) -> anyhow::Result<Vec<Res>> {
        self.response_repo
            .get_archived_reses_by_thread_id(board_key, thread_id)
            .await
    }

    async fn get_dat_archived_thread(
        &self,
        board_key: &str,
        thread_number: u64,
    ) -> anyhow::Result<ArchivedThread> {
        self.archive_repo.get_thread(board_key, thread_number).await
    }

    async fn get_admin_dat_archived_thread(
        &self,
        board_key: &str,
        thread_number: u64,
    ) -> anyhow::Result<ArchivedAdminThread> {
        self.archive_repo
            .get_archived_admin_thread(board_key, thread_number)
            .await
    }

    async fn update_archived_res(
        &self,
        _actor: &AdminIdentity,
        board_key: &str,
        thread_number: u64,
        updates: &[ArchivedResUpdate],
    ) -> anyhow::Result<()> {
        self.archive_repo
            .update_response(board_key, thread_number, updates)
            .await?;
        self.purge_archived_thread(board_key, thread_number).await
    }

    async fn delete_archived_res(
        &self,
        _actor: &AdminIdentity,
        board_key: &str,
        thread_number: u64,
        res_order: u64,
        keep_id: bool,
    ) -> anyhow::Result<()> {
        self.archive_repo
            .delete_response(board_key, thread_number, res_order, keep_id)
            .await?;
        self.purge_archived_thread(board_key, thread_number).await
    }

    async fn delete_archived_thread(
        &self,
        _actor: &AdminIdentity,
        board_key: &str,
        thread_number: u64,
    ) -> anyhow::Result<()> {
        self.archive_repo
            .delete_thread(board_key, thread_number)
            .await?;
        self.purge_archived_thread(board_key, thread_number).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(entries: &[(&str, &str)]) -> HashMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn purge_is_skipped_unless_enabled() {
        for enabled in [None, Some("false"), Some("")] {
            let mut entries = vec![
                (KEY_CDN_CLOUDFLARE_API_TOKEN, "token"),
                (KEY_CDN_CLOUDFLARE_ZONE_ID, "zone"),
                (KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS, "https://bbs.example"),
            ];
            if let Some(enabled) = enabled {
                entries.push((KEY_CDN_CLOUDFLARE_PURGE_ENABLED, enabled));
            }
            let settings = settings(&entries);
            assert_eq!(
                PurgeRequest::from_settings(&settings, "news", 1700000000).unwrap(),
                None,
                "{enabled:?}"
            );
        }
    }

    #[test]
    fn enabled_purge_targets_the_kako_dat_and_its_redirect() {
        let settings = settings(&[
            (KEY_CDN_CLOUDFLARE_PURGE_ENABLED, "true"),
            (KEY_CDN_CLOUDFLARE_API_TOKEN, " token "),
            (KEY_CDN_CLOUDFLARE_ZONE_ID, "zone"),
            (KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS, "https://bbs.example/"),
        ]);
        assert_eq!(
            PurgeRequest::from_settings(&settings, "news", 1700000000).unwrap(),
            Some(PurgeRequest {
                api_token: "token",
                zone_id: "zone",
                urls: vec![
                    "https://bbs.example/news/dat/1700000000.dat".to_string(),
                    "https://bbs.example/news/kako/1700/17000/1700000000.dat".to_string(),
                ],
            })
        );
    }

    #[test]
    fn enabled_purge_without_configuration_fails() {
        for (missing, blank) in [
            (KEY_CDN_CLOUDFLARE_API_TOKEN, " "),
            (KEY_CDN_CLOUDFLARE_ZONE_ID, " "),
            (KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS, " "),
            (KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS, " , "),
        ] {
            let mut settings = settings(&[
                (KEY_CDN_CLOUDFLARE_PURGE_ENABLED, "true"),
                (KEY_CDN_CLOUDFLARE_API_TOKEN, "token"),
                (KEY_CDN_CLOUDFLARE_ZONE_ID, "zone"),
                (KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS, "https://bbs.example"),
            ]);
            settings.insert(missing.to_string(), blank.to_string());
            assert!(
                PurgeRequest::from_settings(&settings, "news", 1700000000).is_err(),
                "{missing}"
            );
        }
    }
}
