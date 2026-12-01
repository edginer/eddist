use std::sync::Arc;

use chrono::Utc;
use md5::Digest;
use openidconnect::{AuthorizationCode, Nonce, PkceCodeVerifier};
use rand::{RngExt, distr::Alphanumeric};
use sha2::Sha256;
use uuid::Uuid;

use crate::{
    domain::{
        authed_token::AuthedToken,
        service::oidc_client_service::{MetadataFreshness, OidcClientRegistry},
        user::{
            User,
            user_login_state::UserLoginState,
            user_reg_state::{RegistrationSource, UserRegState},
        },
    },
    repositories::{
        bbs_repository::{BbsRepository, CreatingAuthedToken},
        user_repository::{CreatingUser, UserRepository},
    },
    stores::{
        auth_state_store::AuthStateStore, oidc_state_store::OidcStateStore,
        user_session_store::UserSessionStore,
    },
};
use eddist_core::{domain::ip_addr::ReducedIpAddr, utils::to_hex};

use super::{
    AppService,
    validation::{find_unbound_active_token, is_user_restricted},
};

#[derive(Clone)]
pub struct UserAuthzIdpCallbackService<U: UserRepository, B: BbsRepository> {
    user_repo: U,
    bbs_repo: B,
    sessions: Arc<dyn UserSessionStore>,
    oidc_state: Arc<dyn OidcStateStore>,
    oidc_clients: Arc<OidcClientRegistry>,
    auth_state: Arc<dyn AuthStateStore>,
}

impl<U: UserRepository + Clone, B: BbsRepository + Clone> UserAuthzIdpCallbackService<U, B> {
    pub fn new(
        user_repo: U,
        bbs_repo: B,
        sessions: Arc<dyn UserSessionStore>,
        oidc_state: Arc<dyn OidcStateStore>,
        oidc_clients: Arc<OidcClientRegistry>,
        auth_state: Arc<dyn AuthStateStore>,
    ) -> Self {
        Self {
            user_repo,
            bbs_repo,
            sessions,
            oidc_state,
            oidc_clients,
            auth_state,
        }
    }
}

#[async_trait::async_trait]
impl<U: UserRepository + Clone, B: BbsRepository + Clone>
    AppService<
        UserAuthzIdpCallbackServiceInput,
        UserAuthzIdpCallbackServiceOutput,
        UserAuthzIdpCallbackError,
    > for UserAuthzIdpCallbackService<U, B>
{
    async fn execute(
        &self,
        input: UserAuthzIdpCallbackServiceInput,
    ) -> Result<UserAuthzIdpCallbackServiceOutput, UserAuthzIdpCallbackError> {
        match input.callback_kind {
            CallbackKind::Register => {
                let reg_state = self
                    .oidc_state
                    .take_user_reg_authreq(&input.state_id)
                    .await?
                    .ok_or(UserAuthzIdpCallbackError::StateNotFound)?;
                self.register_user_with_idp(
                    reg_state,
                    input.code,
                    input.browser_edge_token,
                    &input.ip_addr,
                )
                .await
            }
            CallbackKind::Login => {
                let login_state = self
                    .oidc_state
                    .take_user_login_authreq(&input.state_id)
                    .await?
                    .ok_or(UserAuthzIdpCallbackError::StateNotFound)?;
                self.login_user_with_idp(
                    login_state,
                    input.code,
                    input.browser_edge_token,
                    input.ip_addr,
                    input.user_agent,
                    input.asn_num,
                )
                .await
            }
        }
    }
}

impl<U: UserRepository + Clone, B: BbsRepository + Clone> UserAuthzIdpCallbackService<U, B> {
    async fn register_user_with_idp(
        &self,
        user_reg_state: UserRegState,
        code: String,
        browser_edge_token: Option<String>,
        ip_addr: &str,
    ) -> Result<UserAuthzIdpCallbackServiceOutput, UserAuthzIdpCallbackError> {
        let edge_token = user_reg_state.edge_token.clone();
        let authed_token_id = user_reg_state.authed_token.clone();

        // For AuthCode-initiated registrations the callback must arrive in the same browser.
        // BbsCgi registrations may legitimately hand off to a system browser (different cookie jar).
        if matches!(user_reg_state.source, RegistrationSource::AuthCode)
            && browser_edge_token.as_deref() != edge_token.as_deref()
        {
            return Err(UserAuthzIdpCallbackError::Rejected(
                "edge-token mismatch: registration was initiated from auth-code page \
                 but callback arrived with a different browser token"
                    .to_string(),
            ));
        }

        let idp_name = user_reg_state.idp_name.clone().unwrap_or_default();
        let (idp, idp_client) = self
            .oidc_clients
            .get(&idp_name, MetadataFreshness::Fresh)
            .await?
            .ok_or_else(|| {
                UserAuthzIdpCallbackError::Rejected(format!("idp client not found: {idp_name}"))
            })?;

        let id_token_claims = idp_client
            .exchange_code(
                AuthorizationCode::new(code),
                PkceCodeVerifier::new(user_reg_state.code_verifier.unwrap()),
                Nonce::new(user_reg_state.nonce.unwrap()),
            )
            .await
            .map_err(|e| {
                UserAuthzIdpCallbackError::Rejected(format!("code exchange failed: {e}"))
            })?;

        let sub_hash = hash_idp_sub(
            &id_token_claims.subject().to_string(),
            &id_token_claims.issuer().to_string(),
        );
        let authed_token_uuid = Uuid::parse_str(&authed_token_id)?;

        let user_id = if let Some(user) = self
            .user_repo
            .get_user_by_idp_sub(&idp.idp_name, &sub_hash)
            .await?
        {
            if is_user_restricted(&self.user_repo, self.auth_state.as_ref(), user.id).await? {
                return Err(UserAuthzIdpCallbackError::UserRestricted);
            }
            bind_existing_user_token(&self.user_repo, &user, authed_token_uuid).await?;
            user.id
        } else {
            self.take_registration_quota(ip_addr).await?;
            let user_id = Uuid::now_v7();
            self.user_repo
                .register_user_and_bind_token(
                    new_user(user_id, idp.id, sub_hash),
                    authed_token_uuid,
                )
                .await?;
            user_id
        };

        // Also bind the browser's current edge-token if it differs from the reg-state token
        if let Some(browser_token) = browser_edge_token
            && edge_token.as_deref() != Some(&browser_token)
            && let Ok(Some(token)) = self.bbs_repo.get_authed_token(&browser_token).await
            && token.validity
            && token.registered_user_id.is_none()
        {
            self.user_repo
                .bind_user_authed_token(user_id, token.id)
                .await?;
        }

        self.sign_in(user_id, edge_token).await
    }

    async fn login_user_with_idp(
        &self,
        user_login_state: UserLoginState,
        code: String,
        browser_edge_token: Option<String>,
        ip_addr: String,
        user_agent: String,
        asn_num: i32,
    ) -> Result<UserAuthzIdpCallbackServiceOutput, UserAuthzIdpCallbackError> {
        let (idp, idp_client) = self
            .oidc_clients
            .get(&user_login_state.idp_name, MetadataFreshness::Fresh)
            .await?
            .ok_or_else(|| {
                UserAuthzIdpCallbackError::Rejected(format!(
                    "idp client not found: {}",
                    user_login_state.idp_name
                ))
            })?;

        let id_token_claims = idp_client
            .exchange_code(
                AuthorizationCode::new(code),
                PkceCodeVerifier::new(user_login_state.code_verifier),
                Nonce::new(user_login_state.nonce),
            )
            .await
            .map_err(|e| {
                UserAuthzIdpCallbackError::Rejected(format!("code exchange failed: {e}"))
            })?;

        let sub_hash = hash_idp_sub(
            &id_token_claims.subject().to_string(),
            &id_token_claims.issuer().to_string(),
        );

        let user = self
            .user_repo
            .get_user_by_idp_sub(&idp.idp_name, &sub_hash)
            .await?;

        match user {
            Some(user) if !user.enabled => Err(UserAuthzIdpCallbackError::Rejected(
                "user is disabled".to_string(),
            )),
            Some(user) => {
                let edge_token = self
                    .login_edge_token(user.id, browser_edge_token, ip_addr, user_agent, asn_num)
                    .await?;
                self.sign_in(user.id, edge_token).await
            }
            None if idp.enabled => {
                let token = match browser_edge_token.as_deref() {
                    Some(browser_token) => {
                        find_unbound_active_token(
                            &self.bbs_repo,
                            self.auth_state.as_ref(),
                            browser_token,
                        )
                        .await?
                    }
                    None => None,
                }
                .ok_or(UserAuthzIdpCallbackError::UserNotFound)?;

                self.take_registration_quota(&ip_addr).await?;
                let user_id = Uuid::now_v7();
                self.user_repo
                    .register_user_and_bind_token(new_user(user_id, idp.id, sub_hash), token.id)
                    .await?;
                self.sign_in(user_id, Some(token.token)).await
            }
            None => Err(UserAuthzIdpCallbackError::UserNotFound),
        }
    }

    /// Reuses the browser's token when it is valid and unbound; otherwise issues a new one,
    /// since the user's other bound tokens belong to other browser sessions.
    async fn login_edge_token(
        &self,
        user_id: Uuid,
        browser_edge_token: Option<String>,
        ip_addr: String,
        user_agent: String,
        asn_num: i32,
    ) -> Result<Option<String>, UserAuthzIdpCallbackError> {
        if is_user_restricted(&self.user_repo, self.auth_state.as_ref(), user_id).await? {
            return Ok(None);
        }
        if let Some(browser_token) = browser_edge_token
            && let Ok(Some(token)) = self.bbs_repo.get_authed_token(&browser_token).await
            && token.validity
            && token.registered_user_id.is_none()
        {
            self.user_repo
                .bind_user_authed_token(user_id, token.id)
                .await?;
            return Ok(Some(browser_token));
        }

        // The verified IdP account authenticates the new token, so it is valid immediately.
        let new_token = AuthedToken::new(ip_addr, user_agent.clone(), asn_num);
        let created_at = Utc::now();
        self.bbs_repo
            .create_authed_token(CreatingAuthedToken {
                id: new_token.id,
                token: new_token.token.clone(),
                origin_ip: new_token.origin_ip,
                asn_num: new_token.asn_num,
                writing_ua: new_token.writing_ua,
                auth_code: "000000".to_string(),
                created_at,
                author_id_seed: new_token.author_id_seed,
                require_user_registration: false,
            })
            .await?;
        self.bbs_repo
            .activate_authed_status(&new_token.token, &user_agent, created_at, None)
            .await?;
        self.user_repo
            .bind_user_authed_token(user_id, new_token.id)
            .await?;
        Ok(Some(new_token.token))
    }

    async fn take_registration_quota(
        &self,
        ip_addr: &str,
    ) -> Result<(), UserAuthzIdpCallbackError> {
        let reduced_ip = ReducedIpAddr::from(ip_addr.to_owned()).to_string();
        if !self
            .auth_state
            .take_user_registration_quota(&reduced_ip)
            .await?
        {
            return Err(UserAuthzIdpCallbackError::RegistrationRateLimited);
        }
        Ok(())
    }

    async fn sign_in(
        &self,
        user_id: Uuid,
        edge_token: Option<String>,
    ) -> Result<UserAuthzIdpCallbackServiceOutput, UserAuthzIdpCallbackError> {
        Ok(UserAuthzIdpCallbackServiceOutput {
            user_sid: self.sessions.create(user_id).await?,
            edge_token,
        })
    }
}

fn new_user(user_id: Uuid, idp_id: Uuid, idp_sub: String) -> CreatingUser {
    CreatingUser {
        user_id,
        user_name: user_name_generator(),
        idp_id,
        idp_sub,
    }
}

async fn bind_existing_user_token<U: UserRepository>(
    repo: &U,
    user: &User,
    token_id: Uuid,
) -> Result<(), UserAuthzIdpCallbackError> {
    if !user.enabled {
        return Err(UserAuthzIdpCallbackError::Rejected(
            "user is disabled".to_string(),
        ));
    }
    repo.bind_user_authed_token(user.id, token_id).await?;
    Ok(())
}

pub struct UserAuthzIdpCallbackServiceInput {
    pub code: String,
    pub state_id: String,
    pub callback_kind: CallbackKind,
    pub browser_edge_token: Option<String>,
    pub ip_addr: String,
    pub user_agent: String,
    pub asn_num: i32,
}

pub enum CallbackKind {
    Register,
    Login,
}

#[derive(Debug, thiserror::Error)]
pub enum UserAuthzIdpCallbackError {
    #[error("user not found")]
    UserNotFound,
    #[error("too many user registration attempts")]
    RegistrationRateLimited,
    #[error("user has a restricted authed token")]
    UserRestricted,
    #[error("authorization request state not found")]
    StateNotFound,
    #[error("callback rejected: {0}")]
    Rejected(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl_from_for_other!(UserAuthzIdpCallbackError: uuid::Error);

pub struct UserAuthzIdpCallbackServiceOutput {
    pub user_sid: String,
    pub edge_token: Option<String>,
}

/// Hashes an IdP `sub` claim with its issuer so the raw value is never persisted.
fn hash_idp_sub(sub: &str, issuer: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(sub.as_bytes());
    hasher.update(b"|");
    hasher.update(issuer.as_bytes());
    to_hex(hasher.finalize())
}

fn user_name_generator() -> String {
    // This code is from moby/moby/pkg/namesgenerator/names-generator.go
    // This code is licensed under the Apache License 2.0
    let left = [
        "admiring",
        "adoring",
        "affectionate",
        "agitated",
        "amazing",
        "angry",
        "awesome",
        "beautiful",
        "blissful",
        "bold",
        "boring",
        "brave",
        "busy",
        "charming",
        "clever",
        "compassionate",
        "competent",
        "condescending",
        "confident",
        "cool",
        "cranky",
        "crazy",
        "dazzling",
        "determined",
        "distracted",
        "dreamy",
        "eager",
        "ecstatic",
        "elastic",
        "elated",
        "elegant",
        "eloquent",
        "epic",
        "exciting",
        "fervent",
        "festive",
        "flamboyant",
        "focused",
        "friendly",
        "frosty",
        "funny",
        "gallant",
        "gifted",
        "goofy",
        "gracious",
        "great",
        "happy",
        "hardcore",
        "heuristic",
        "hopeful",
        "hungry",
        "infallible",
        "inspiring",
        "intelligent",
        "interesting",
        "jolly",
        "jovial",
        "keen",
        "kind",
        "laughing",
        "loving",
        "lucid",
        "magical",
        "modest",
        "musing",
        "mystifying",
        "naughty",
        "nervous",
        "nice",
        "nifty",
        "nostalgic",
        "objective",
        "optimistic",
        "peaceful",
        "pedantic",
        "pensive",
        "practical",
        "priceless",
        "quirky",
        "quizzical",
        "recursing",
        "relaxed",
        "reverent",
        "romantic",
        "sad",
        "serene",
        "sharp",
        "silly",
        "sleepy",
        "stoic",
        "strange",
        "stupefied",
        "suspicious",
        "sweet",
        "tender",
        "thirsty",
        "trusting",
        "unruffled",
        "upbeat",
        "vibrant",
        "vigilant",
        "vigorous",
        "wizardly",
        "wonderful",
        "xenodochial",
        "youthful",
        "zealous",
        "zen",
    ];

    // List of home appliance
    let right = [
        ("air", "conditioner"),
        ("washing", "machine"),
        ("microwave", "oven"),
        ("vacuum", "cleaner"),
        ("toaster", "oven"),
        ("coffee", "maker"),
        ("rice", "cooker"),
        ("bread", "maker"),
        ("water", "heater"),
        ("electric", "kettle"),
        ("food", "processor"),
        ("slow", "cooker"),
        ("pressure", "cooker"),
        ("electric", "stove"),
        ("induction", "cooker"),
        ("gas", "oven"),
        ("desk", "fan"),
        ("space", "heater"),
        ("window", "fan"),
        ("food", "steamer"),
        ("ice", "maker"),
        ("hair", "dryer"),
        ("water", "dispenser"),
        ("clothes", "dryer"),
        ("clothes", "washer"),
        ("garment", "steamer"),
        ("electric", "grill"),
        ("electric", "skillet"),
        ("deep", "fryer"),
        ("convection", "oven"),
        ("wine", "cooler"),
        ("air", "purifier"),
        ("espresso", "machine"),
        ("induction", "range"),
        ("mixer", "grinder"),
    ];

    let mut rng = rand::rng();

    let (left_index, right_family_index, right_first_index) = (
        rng.random_range(0..left.len()),
        rng.random_range(0..right.len()),
        rng.random_range(0..right.len()),
    );

    let random_str = rng
        .sample_iter(&Alphanumeric)
        .take(7)
        .map(char::from)
        .collect::<String>();

    let user_name = format!(
        "{}-{}-{}-{random_str}",
        left[left_index], right[right_family_index].0, right[right_first_index].1
    );

    user_name
}

#[cfg(test)]
mod probe_tests {
    #[tokio::test]
    async fn disabled_existing_user_is_rejected_before_opening_a_transaction() {
        use super::*;
        use crate::repositories::user_repository::UserRepositoryImpl;

        let repo = UserRepositoryImpl::new(Default::default());
        let now = Utc::now().naive_utc();
        let user = User {
            id: Uuid::now_v7(),
            user_name: "disabled".into(),
            enabled: false,
            idps: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        let error = bind_existing_user_token(&repo, &user, Uuid::now_v7())
            .await
            .unwrap_err();
        // Any attempted DB operation would fail on the disconnected connection.
        assert!(matches!(error, UserAuthzIdpCallbackError::Rejected(_)));
    }

    #[test]
    fn hash_idp_sub_is_deterministic_and_namespaced_by_issuer() {
        use super::hash_idp_sub;

        let a = hash_idp_sub("108234567890123456789", "https://accounts.google.com");
        let b = hash_idp_sub("108234567890123456789", "https://accounts.google.com");
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));

        // Same sub, different issuer must not collide — sub alone is not a safe key.
        let c = hash_idp_sub("108234567890123456789", "https://example.auth0.com/");
        assert_ne!(a, c);
    }
}
