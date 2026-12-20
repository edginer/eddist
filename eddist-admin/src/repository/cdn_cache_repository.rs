use serde::Deserialize;

/// Cloudflare's per-request URL limit on the lowest plans.
const MAX_URLS_PER_PURGE: usize = 30;

#[async_trait::async_trait]
pub trait CdnCacheRepository: Send + Sync {
    /// Purges `urls` from the cache of `zone_id`.
    async fn purge_urls(
        &self,
        api_token: &str,
        zone_id: &str,
        urls: &[String],
    ) -> anyhow::Result<()>;
}

#[derive(Clone)]
pub struct CloudflareCacheRepository {
    client: reqwest::Client,
}

impl CloudflareCacheRepository {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .expect("reqwest client builds with static options"),
        }
    }
}

#[derive(Deserialize)]
struct CloudflareResponse {
    success: bool,
    #[serde(default)]
    errors: Vec<CloudflareError>,
}

#[derive(Deserialize)]
struct CloudflareError {
    code: i64,
    message: String,
}

#[async_trait::async_trait]
impl CdnCacheRepository for CloudflareCacheRepository {
    async fn purge_urls(
        &self,
        api_token: &str,
        zone_id: &str,
        urls: &[String],
    ) -> anyhow::Result<()> {
        let endpoint = format!("https://api.cloudflare.com/client/v4/zones/{zone_id}/purge_cache");
        for chunk in urls.chunks(MAX_URLS_PER_PURGE) {
            let response = self
                .client
                .post(&endpoint)
                .bearer_auth(api_token)
                .json(&serde_json::json!({ "files": chunk }))
                .send()
                .await?;
            let status = response.status();
            let body = response.json::<CloudflareResponse>().await.map_err(|e| {
                anyhow::anyhow!(
                    "Cloudflare purge returned HTTP {status} with an unreadable body: {e}"
                )
            })?;
            if !body.success {
                let errors = body
                    .errors
                    .iter()
                    .map(|e| format!("{}: {}", e.code, e.message))
                    .collect::<Vec<_>>()
                    .join("; ");
                anyhow::bail!("Cloudflare purge failed (HTTP {status}): {errors}");
            }
        }
        Ok(())
    }
}
