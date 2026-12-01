use eddist_core::domain::cap::calculate_cap_hash;
use uuid::Uuid;

use crate::{
    config::TinkerSecret,
    domain::{
        authed_token::AuthedToken,
        res::{AuthorIdUninitialized, Res},
        service::bbscgi_auth_service::UserCreationRateLimit,
    },
    error::BbsCgiError,
    repositories::{bbs_repository::BbsRepository, user_repository::UserRepository},
    stores::auth_state_store::AuthStateStore,
};

use super::server_settings_cache::{ServerSettingKey, ServerSettingsSnapshot};
use crate::domain::service::bbscgi_user_reg_temp_url_service::{
    UserRegUrlKind, create_userreg_temp_url,
};

/// Token restrictions are keyed by token, so a restricted user must not gain another token.
pub(super) async fn is_user_restricted(
    user_repo: &impl UserRepository,
    auth_state: &dyn AuthStateStore,
    user_id: Uuid,
) -> anyhow::Result<bool> {
    if user_repo.has_revoked_or_reauth_token(user_id).await? {
        return Ok(true);
    }
    let token_ids = user_repo.get_all_authed_tokens_by_user_id(user_id).await?;
    Ok(auth_state.is_any_token_suspended(&token_ids).await)
}

pub(super) async fn find_unbound_active_token(
    repo: &impl BbsRepository,
    auth_state: &dyn AuthStateStore,
    browser_token: &str,
) -> anyhow::Result<Option<AuthedToken>> {
    let Some(token) = repo.get_authed_token(browser_token).await?.filter(|token| {
        token.validity && !token.require_reauth && token.registered_user_id.is_none()
    }) else {
        return Ok(None);
    };
    Ok((!auth_state.is_token_suspended(token.id).await).then_some(token))
}

/// Returns `Some(err)` if `body` is a `!userreg` command and execution should halt,
/// `None` if the command is not triggered.
pub async fn check_userreg(
    body: &str,
    authed_token: &AuthedToken,
    auth_state: &dyn AuthStateStore,
    settings: &ServerSettingsSnapshot,
    base_url: &str,
    rate_limit: &UserCreationRateLimit,
) -> Result<Option<BbsCgiError>, BbsCgiError> {
    if !settings.is_enabled(ServerSettingKey::EnableIdpLinking) || !body.starts_with("!userreg") {
        return Ok(None);
    }

    if !rate_limit.check_and_add(&authed_token.token).await {
        return Ok(Some(BbsCgiError::TooManyUserCreationAttempt));
    }

    let err = match create_userreg_temp_url(auth_state, base_url, authed_token).await? {
        UserRegUrlKind::Registered => BbsCgiError::UserAlreadyRegistered,
        UserRegUrlKind::NotRegistered(url) => BbsCgiError::UserRegTempUrl { url },
    };
    Ok(Some(err))
}

/// Resolves the cap display name for a response, if a valid cap hash is present.
pub async fn resolve_cap_name(
    repo: &impl BbsRepository,
    res: &Res<AuthorIdUninitialized>,
    board_key: &str,
    tinker_secret: &TinkerSecret,
) -> Result<Option<String>, BbsCgiError> {
    if let Some(cap) = res.cap() {
        let hash = calculate_cap_hash(cap.get(), tinker_secret.raw());
        Ok(repo
            .get_cap_by_board_key(&hash, board_key)
            .await?
            .map(|x| x.name))
    } else {
        Ok(None)
    }
}
