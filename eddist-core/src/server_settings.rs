pub const KEY_CLOSE_NEW_AUTHENTICATION: &str = "bbs.close_new_authentication";
pub const KEY_ENABLE_IDP_LINKING: &str = "user.enable_idp_linking";
pub const KEY_REQUIRE_IDP_LINKING: &str = "user.require_idp_linking";
pub const KEY_AI_OPENAI_API_KEY: &str = "ai.openai_api_key";
pub const KEY_AI_MODERATION_ON_RES: &str = "ai.moderation_on_res";
pub const KEY_AI_MODERATION_ON_THREAD: &str = "ai.moderation_on_thread";
pub const KEY_ENABLE_SAFE_MODE: &str = "bbs.enable_safe_mode";
pub const KEY_AUTHOR_ID_SEARCH_MODE: &str = "bbs.author_id_search_mode";
pub const KEY_AUTHOR_ID_SEARCH_DAYS: &str = "bbs.author_id_search_days";
pub const KEY_AI_LLM_MODERATION_ON_THREAD: &str = "ai.llm_moderation_on_thread";
pub const KEY_AI_LLM_MODERATION_UNSAFE_THREADS: &str = "ai.llm_moderation_unsafe_threads";
pub const KEY_AI_LLM_MODERATION_MODEL: &str = "ai.llm_moderation_model";
pub const KEY_AI_LLM_MODERATION_INSTRUCTIONS: &str = "ai.llm_moderation_instructions";
pub const KEY_AI_LLM_MODERATION_INTERVAL_SECONDS: &str = "ai.llm_moderation_interval_seconds";
pub const KEY_CDN_CLOUDFLARE_PURGE_ENABLED: &str = "cdn.cloudflare_purge_enabled";
pub const KEY_CDN_CLOUDFLARE_API_TOKEN: &str = "cdn.cloudflare_api_token";
pub const KEY_CDN_CLOUDFLARE_ZONE_ID: &str = "cdn.cloudflare_zone_id";
pub const KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS: &str = "cdn.cloudflare_purge_base_urls";

/// Settings stored encrypted with TINKER_SECRET and masked when listed.
pub const SECRET_KEYS: &[&str] = &[KEY_AI_OPENAI_API_KEY, KEY_CDN_CLOUDFLARE_API_TOKEN];

pub enum ServerSettingKey {
    CloseNewAuthentication,
    EnableIdpLinking,
    RequireIdpLinking,
    AiOpenAiApiKey,
    AiModerationOnRes,
    AiModerationOnThread,
    EnableSafeMode,
    AuthorIdSearchMode,
    AuthorIdSearchDays,
    AiLlmModerationOnThread,
    AiLlmModerationUnsafeThreads,
    AiLlmModerationModel,
    AiLlmModerationInstructions,
    AiLlmModerationIntervalSeconds,
    CdnCloudflarePurgeEnabled,
    CdnCloudflareApiToken,
    CdnCloudflareZoneId,
    CdnCloudflarePurgeBaseUrls,
}

impl ServerSettingKey {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::CloseNewAuthentication => KEY_CLOSE_NEW_AUTHENTICATION,
            Self::EnableIdpLinking => KEY_ENABLE_IDP_LINKING,
            Self::RequireIdpLinking => KEY_REQUIRE_IDP_LINKING,
            Self::AiOpenAiApiKey => KEY_AI_OPENAI_API_KEY,
            Self::AiModerationOnRes => KEY_AI_MODERATION_ON_RES,
            Self::AiModerationOnThread => KEY_AI_MODERATION_ON_THREAD,
            Self::EnableSafeMode => KEY_ENABLE_SAFE_MODE,
            Self::AuthorIdSearchMode => KEY_AUTHOR_ID_SEARCH_MODE,
            Self::AuthorIdSearchDays => KEY_AUTHOR_ID_SEARCH_DAYS,
            Self::AiLlmModerationOnThread => KEY_AI_LLM_MODERATION_ON_THREAD,
            Self::AiLlmModerationUnsafeThreads => KEY_AI_LLM_MODERATION_UNSAFE_THREADS,
            Self::AiLlmModerationModel => KEY_AI_LLM_MODERATION_MODEL,
            Self::AiLlmModerationInstructions => KEY_AI_LLM_MODERATION_INSTRUCTIONS,
            Self::AiLlmModerationIntervalSeconds => KEY_AI_LLM_MODERATION_INTERVAL_SECONDS,
            Self::CdnCloudflarePurgeEnabled => KEY_CDN_CLOUDFLARE_PURGE_ENABLED,
            Self::CdnCloudflareApiToken => KEY_CDN_CLOUDFLARE_API_TOKEN,
            Self::CdnCloudflareZoneId => KEY_CDN_CLOUDFLARE_ZONE_ID,
            Self::CdnCloudflarePurgeBaseUrls => KEY_CDN_CLOUDFLARE_PURGE_BASE_URLS,
        }
    }

    pub const ALL: &[ServerSettingKey] = &[
        ServerSettingKey::CloseNewAuthentication,
        ServerSettingKey::EnableIdpLinking,
        ServerSettingKey::RequireIdpLinking,
        ServerSettingKey::AiOpenAiApiKey,
        ServerSettingKey::AiModerationOnRes,
        ServerSettingKey::AiModerationOnThread,
        ServerSettingKey::EnableSafeMode,
        ServerSettingKey::AuthorIdSearchMode,
        ServerSettingKey::AuthorIdSearchDays,
        ServerSettingKey::AiLlmModerationOnThread,
        ServerSettingKey::AiLlmModerationUnsafeThreads,
        ServerSettingKey::AiLlmModerationModel,
        ServerSettingKey::AiLlmModerationInstructions,
        ServerSettingKey::AiLlmModerationIntervalSeconds,
        ServerSettingKey::CdnCloudflarePurgeEnabled,
        ServerSettingKey::CdnCloudflareApiToken,
        ServerSettingKey::CdnCloudflareZoneId,
        ServerSettingKey::CdnCloudflarePurgeBaseUrls,
    ];

    pub const fn description(&self) -> &'static str {
        match self {
            Self::CloseNewAuthentication => {
                "Close new authentication while allowing existing users to post and re-authenticate (true/false)"
            }
            Self::EnableIdpLinking => "Enable the IdP account linking feature (true/false)",
            Self::RequireIdpLinking => {
                "Require users to link an external IdP account before posting. Only applies to auth tokens issued after enabling this setting. (true/false)"
            }
            Self::AiOpenAiApiKey => {
                "OpenAI API key for content moderation (encrypted with TINKER_SECRET)"
            }
            Self::AiModerationOnRes => {
                "Enable OpenAI content moderation for responses (true/false)"
            }
            Self::AiModerationOnThread => {
                "Enable OpenAI content moderation for thread creation (true/false)"
            }
            Self::EnableSafeMode => {
                "Enable safe mode thread filtering — hides threads with unsafe content from clients that support it (true/false)"
            }
            Self::AuthorIdSearchMode => {
                "Who can search posts by author ID: off (default; posts are not indexed while off, so turning it on covers only later posts), registered_only (treated as off while IdP linking is disabled), everyone, or everyone_hidden (everyone, but only through the API; web clients hide it)"
            }
            Self::AuthorIdSearchDays => {
                "JST days searchable by author ID, including today (default: 1, clamped to 1-31); eddist-cron cleanup-response-lookup deletes older index rows"
            }
            Self::AiLlmModerationOnThread => {
                "Check each new thread (title + body) with an LLM in batches in eddist-persistence and publish verdicts on bbs:event:thread_moderation_verdict (true/false)"
            }
            Self::AiLlmModerationUnsafeThreads => {
                "Use LLM verdicts (violations and NSFW threads) instead of the OpenAI moderation API's flagged result to decide which threads safe mode hides (true/false)"
            }
            Self::AiLlmModerationModel => "Model for LLM thread moderation (default: gpt-5.6-luna)",
            Self::AiLlmModerationInstructions => {
                "Moderation policy (system prompt) for LLM thread moderation, written against your terms of service; required, batches are dropped while it is empty"
            }
            Self::AiLlmModerationIntervalSeconds => {
                "Seconds of new threads batched into one LLM moderation request (default: 120, clamped to 10-3600)"
            }
            Self::CdnCloudflarePurgeEnabled => {
                "Purge archived dat URLs from the Cloudflare cache when eddist-admin deletes or edits them, and let Cloudflare cache /kako/ dat and the dat-to-kako redirect for 7 days (true/false)"
            }
            Self::CdnCloudflareApiToken => {
                "Cloudflare API token with the Zone > Cache Purge permission (encrypted with TINKER_SECRET)"
            }
            Self::CdnCloudflareZoneId => "Cloudflare zone ID the BBS is served from",
            Self::CdnCloudflarePurgeBaseUrls => {
                "Comma-separated public origins whose URLs are purged, e.g. https://bbs.example.com,https://alt.example.com"
            }
        }
    }
}

impl std::fmt::Display for ServerSettingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorIdSearchMode {
    Off,
    RegisteredOnly,
    Everyone,
    EveryoneHidden,
}

impl AuthorIdSearchMode {
    /// Resolves the setting to the mode in effect. Unknown values fail closed, and
    /// `registered_only` is off while nobody can register or log in.
    pub fn resolve(value: Option<&str>, idp_linking_enabled: bool) -> Self {
        match value.map(str::trim) {
            Some("registered_only") if idp_linking_enabled => Self::RegisteredOnly,
            Some("everyone") => Self::Everyone,
            Some("everyone_hidden") => Self::EveryoneHidden,
            _ => Self::Off,
        }
    }

    /// Whether web clients should offer the search in their UI.
    pub fn is_advertised(self) -> bool {
        matches!(self, Self::RegisteredOnly | Self::Everyone)
    }
}

const DEFAULT_AUTHOR_ID_SEARCH_DAYS: u32 = 1;
const MAX_AUTHOR_ID_SEARCH_DAYS: u32 = 31;

fn author_id_search_days(value: Option<&str>) -> u32 {
    value
        .and_then(|value| value.trim().parse::<u32>().ok())
        .unwrap_or(DEFAULT_AUTHOR_ID_SEARCH_DAYS)
        .clamp(1, MAX_AUTHOR_ID_SEARCH_DAYS)
}

/// The JST days the server lets users search; eddist-cron deletes index rows before its start.
pub fn author_id_search_window(
    now: chrono::DateTime<chrono::Utc>,
    days_setting: Option<&str>,
) -> std::ops::RangeInclusive<chrono::NaiveDate> {
    let today = crate::utils::jst_date(now);
    let days = author_id_search_days(days_setting);
    today - chrono::TimeDelta::days(i64::from(days) - 1)..=today
}

#[cfg(test)]
mod tests {
    use super::AuthorIdSearchMode::{self, *};

    #[test]
    fn author_id_search_mode_resolves_to_mode_in_effect() {
        for (value, idp_linking_enabled, expected) in [
            (None, true, Off),
            (Some("off"), true, Off),
            (Some("true"), true, Off),
            (Some("registered_only"), true, RegisteredOnly),
            (Some("registered_only"), false, Off),
            (Some(" everyone "), false, Everyone),
            (Some("everyone_hidden"), false, EveryoneHidden),
        ] {
            assert_eq!(
                AuthorIdSearchMode::resolve(value, idp_linking_enabled),
                expected,
                "{value:?}, {idp_linking_enabled}"
            );
        }
    }
}
