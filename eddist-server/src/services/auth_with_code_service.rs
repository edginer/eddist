use std::{collections::HashMap, sync::Arc};

use chrono::Utc;
use metrics::counter;
use tracing::info_span;

use crate::{
    domain::{
        captcha_like::CaptchaProviderConfig,
        user::user_reg_state::{RegistrationSource, TempUrlRegistrationRecord},
    },
    error::BbsPostAuthWithCodeError,
    external::captcha_like_client::{
        CaptchaLikeError, CaptchaLikeResult, CaptchaVerificationOutput,
    },
    repositories::{
        bbs_pubsub_repository::{CreationEventRepository, record_event_publish},
        bbs_repository::BbsRepository,
    },
    stores::auth_state_store::AuthStateStore,
    tasks::BackgroundTasks,
};
use eddist_core::{
    domain::{
        ip_addr::ReducedIpAddr,
        pubsub_repository::{AuthTokenRequested, AuthTokenSucceeded},
    },
    utils::is_auth_token_pub_enabled,
};
use uuid::Uuid;

use super::{
    AppService,
    captcha_verification_service::{
        CaptchaVerification, CaptchaVerificationRunError, CaptchaVerificationService,
    },
    server_settings_cache::{ServerSettingKey, ServerSettingsSnapshot},
};

#[derive(Clone)]
pub struct AuthWithCodeService<T: BbsRepository, E: CreationEventRepository> {
    repo: T,
    auth_state: Arc<dyn AuthStateStore>,
    captcha: CaptchaVerificationService,
    event_repo: E,
    background_tasks: BackgroundTasks,
}

impl<T: BbsRepository, E: CreationEventRepository> AuthWithCodeService<T, E> {
    pub fn new(
        repo: T,
        auth_state: Arc<dyn AuthStateStore>,
        captcha: CaptchaVerificationService,
        event_repo: E,
        background_tasks: BackgroundTasks,
    ) -> Self {
        Self {
            repo,
            auth_state,
            captcha,
            event_repo,
            background_tasks,
        }
    }

    /// Generate a new rate limiting token (browser handles expiration via Max-Age)
    fn generate_rate_limit_token(&self) -> String {
        Uuid::now_v7().to_string().replace("-", "")
    }
}

#[async_trait::async_trait]
impl<T: BbsRepository, E: CreationEventRepository>
    AppService<AuthWithCodeServiceInput, AuthWithCodeServiceOutput> for AuthWithCodeService<T, E>
{
    async fn execute(
        &self,
        input: AuthWithCodeServiceInput,
    ) -> anyhow::Result<AuthWithCodeServiceOutput> {
        if input.rate_limit_token.is_some() {
            // User is rate limited (cookie exists and browser hasn't expired it)
            counter!("auth_code_failure", "reason" => "rate_limited").increment(1);
            return Err(BbsPostAuthWithCodeError::RateLimited.into());
        }
        let captcha = match self
            .captcha
            .prepare(&input.captcha_like_configs, &input.responses)
        {
            Ok(captcha) => captcha,
            Err(CaptchaVerificationRunError::MissingResponse) => {
                counter!("auth_code_failure", "reason" => "missing_captcha_response").increment(1);
                return Err(BbsPostAuthWithCodeError::CaptchaError(
                    CaptchaLikeError::FailedToVerifyCaptcha,
                )
                .into());
            }
            Err(CaptchaVerificationRunError::Client(e)) => return Err(e.into()),
        };
        counter!("auth_code_request").increment(1);

        // Get all unauthed tokens with the auth code (non-IP checking)
        let candidate_tokens = self
            .repo
            .get_unauthed_authed_token_by_auth_code(&input.code)
            .await?;

        // Filter out already authed tokens (only check unauthed tokens)
        let unauthed_tokens: Vec<_> = candidate_tokens
            .into_iter()
            .filter(|token| token.authed_at.is_none()) // Only include tokens that are not yet authed
            .collect();

        // Determine the token ID for event publishing (Some only when exactly one token found)
        let event_token_id = if unauthed_tokens.len() == 1 {
            Some(unauthed_tokens[0].id)
        } else {
            None
        };

        if is_auth_token_pub_enabled() {
            let event_repo = self.event_repo.clone();
            let event = AuthTokenRequested {
                authed_token_id: event_token_id,
                origin_ip: input.origin_ip.clone(),
                user_agent: input.user_agent.clone(),
                asn_num: input.asn_num,
                auth_code: input.code.clone(),
            };
            self.background_tasks
                .spawn_detached("auth_token_requested_publish", async move {
                    record_event_publish(
                        "auth_token_requested",
                        event_repo.publish_auth_token_requested(event).await,
                    );
                });
        }

        if let CodeOrigin::Prefilled { browser_edge_token } = &input.code_origin
            && !unauthed_tokens.is_empty()
            && !unauthed_tokens
                .iter()
                .any(|token| browser_edge_token.as_deref() == Some(token.token.as_str()))
        {
            counter!("auth_code_failure", "reason" => "browser_mismatch").increment(1);
            return Err(BbsPostAuthWithCodeError::BrowserMismatch.into());
        }

        // Handle auth_code collisions - if multiple unauthed tokens exist, delete them and return error
        if unauthed_tokens.len() > 1 {
            // Delete all unauthed tokens with this auth_code to resolve collision
            for candidate in &unauthed_tokens {
                self.repo.delete_authed_token(&candidate.token).await?;
            }
            counter!("auth_code_failure", "reason" => "auth_code_collision").increment(1);
            return Err(BbsPostAuthWithCodeError::AuthCodeCollision.into());
        }

        // Check if we found exactly one unauthed token
        let Some(token) = unauthed_tokens.into_iter().next() else {
            counter!("auth_code_failure", "reason" => "not_found").increment(1);
            info_span!("failed to find authed token", code = %input.code);
            return Err(BbsPostAuthWithCodeError::FailedToFindAuthedToken.into());
        };

        let now = Utc::now();
        if token.is_activation_expired(now) {
            counter!("auth_code_failure", "reason" => "expired").increment(1);
            return Err(BbsPostAuthWithCodeError::ExpiredActivationCode.into());
        }

        let assert_ip_equality = |token_reduced_ip: ReducedIpAddr, request_origin_ip: &str| {
            let request_origin_reduced = ReducedIpAddr::from(request_origin_ip.to_string());

            if token_reduced_ip != request_origin_reduced {
                counter!("auth_code_failure", "reason" => "ip_mismatch").increment(1);
                return Err(BbsPostAuthWithCodeError::FailedToFindAuthedToken);
            }

            Ok(())
        };

        let verifications = captcha.run(&input.origin_ip).await;

        // Collect captured data from all verification results
        let mut captured_data_map = HashMap::<String, serde_json::Value>::new();
        let mut has_monocle_style_ip_validation = false;

        for CaptchaVerification {
            provider_type,
            result,
        } in verifications
        {
            match result {
                Ok(CaptchaVerificationOutput {
                    result: CaptchaLikeResult::Failure(CaptchaLikeError::FailedToVerifyIpAddress),
                    captured_data,
                    provider,
                }) => {
                    // Store captured data even on IP verification failure
                    if let Some(data) = captured_data {
                        captured_data_map.insert(provider, data);
                    }
                    // IP verification failed, fall back to token IP check
                    assert_ip_equality(token.reduced_ip.clone(), &input.origin_ip)?
                }
                Ok(CaptchaVerificationOutput {
                    result: CaptchaLikeResult::Failure(e),
                    captured_data,
                    provider,
                }) => {
                    // Store captured data even on failure
                    if let Some(data) = captured_data {
                        captured_data_map.insert(provider, data);
                    }
                    counter!("auth_code_failure", "reason" => format!("captcha_{provider_type}"))
                        .increment(1);
                    return Err(BbsPostAuthWithCodeError::CaptchaError(e).into());
                }
                Ok(CaptchaVerificationOutput {
                    result: CaptchaLikeResult::Success,
                    captured_data,
                    provider,
                }) => {
                    // Store captured data on success
                    if let Some(data) = captured_data {
                        captured_data_map.insert(provider, data);
                    }
                    // Track if provider has built-in IP validation (Monocle)
                    if provider_type == "monocle" {
                        has_monocle_style_ip_validation = true;
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }

        // Check IP equality for users not using a provider with built-in IP validation
        if !has_monocle_style_ip_validation {
            assert_ip_equality(token.reduced_ip.clone(), &input.origin_ip)?;
        }

        // Build additional_info JSON with captured data
        let additional_info = if captured_data_map.is_empty() {
            None
        } else {
            Some(serde_json::json!({
                "captcha_verification": captured_data_map,
                "verified_at": now.to_rfc3339(),
            }))
        };

        self.repo
            .activate_authed_status(
                &token.token,
                &input.user_agent,
                now,
                additional_info.clone(),
            )
            .await?;
        counter!("auth_code_success").increment(1);
        if is_auth_token_pub_enabled() {
            let event_repo = self.event_repo.clone();
            let event = AuthTokenSucceeded {
                authed_token_id: token.id,
                origin_ip: input.origin_ip.clone(),
                user_agent: input.user_agent.clone(),
                asn_num: token.asn_num as u32,
                authed_at: now,
                additional_info,
            };
            self.background_tasks
                .spawn_detached("auth_token_succeeded_publish", async move {
                    record_event_publish(
                        "auth_token_succeeded",
                        event_repo.publish_auth_token_succeeded(event).await,
                    );
                });
        }

        // Generate rate limiting token after successful authentication
        let rate_limit_token = Some(self.generate_rate_limit_token());

        // Generate a temp URL for optional IdP linking if enabled
        let user_reg_url = if input
            .settings
            .is_enabled(ServerSettingKey::EnableIdpLinking)
        {
            let temp_url_path = self
                .auth_state
                .issue_user_reg_temp_url(&TempUrlRegistrationRecord {
                    authed_token_id: token.id.to_string(),
                    source: RegistrationSource::AuthCode,
                })
                .await?;
            Some(format!("/user/register/{temp_url_path}"))
        } else {
            None
        };

        Ok(AuthWithCodeServiceOutput {
            token: token.token,
            authed_token_id: token.id,
            rate_limit_token,
            user_reg_url,
        })
    }
}

pub enum CodeOrigin {
    /// Not tied to a browser: the code may come from a dedicated BBS client with its own cookies.
    Typed,
    /// Filled in from a link, which anyone could have crafted with their own code.
    Prefilled { browser_edge_token: Option<String> },
}

pub struct AuthWithCodeServiceInput {
    pub code: String,
    pub code_origin: CodeOrigin,
    pub origin_ip: String,
    pub user_agent: String,
    pub asn_num: u32,
    pub captcha_like_configs: Vec<CaptchaProviderConfig>,
    pub responses: HashMap<String, String>,
    pub rate_limit_token: Option<String>,
    pub settings: Arc<ServerSettingsSnapshot>,
}

pub struct AuthWithCodeServiceOutput {
    pub token: String,
    pub authed_token_id: Uuid,
    pub rate_limit_token: Option<String>,
    /// URL path for optional user registration/IdP linking (only set when IdP linking is enabled)
    pub user_reg_url: Option<String>,
}
