use std::sync::Arc;

use serde::Serialize;
use uuid::Uuid;

use crate::{
    domain::{
        service::bbscgi_user_reg_temp_url_service::USER_REG_TEMP_URL_LEN,
        user::user_reg_state::UserRegState,
    },
    repositories::{
        bbs_repository::BbsRepository, idp_repository::IdpRepository,
        user_repository::UserRepository,
    },
    stores::{
        auth_state_store::AuthStateStore, oidc_state_store::OidcStateStore,
        user_session_store::UserSessionStore,
    },
};

use super::{AppService, validation::is_user_restricted};

#[derive(Clone)]
pub struct UserRegTempUrlService<I: IdpRepository, U: UserRepository, B: BbsRepository> {
    idp_repo: I,
    user_repo: U,
    bbs_repo: B,
    sessions: Arc<dyn UserSessionStore>,
    auth_state: Arc<dyn AuthStateStore>,
    oidc_state: Arc<dyn OidcStateStore>,
}

impl<I: IdpRepository + Clone, U: UserRepository + Clone, B: BbsRepository + Clone>
    UserRegTempUrlService<I, U, B>
{
    pub fn new(
        idp_repo: I,
        user_repo: U,
        bbs_repo: B,
        sessions: Arc<dyn UserSessionStore>,
        auth_state: Arc<dyn AuthStateStore>,
        oidc_state: Arc<dyn OidcStateStore>,
    ) -> Self {
        Self {
            idp_repo,
            user_repo,
            bbs_repo,
            sessions,
            auth_state,
            oidc_state,
        }
    }
}

#[async_trait::async_trait]
impl<I: IdpRepository + Clone, U: UserRepository + Clone, B: BbsRepository + Clone>
    AppService<UserRegTempUrlServiceInput, UserRegTempUrlServiceOutput>
    for UserRegTempUrlService<I, U, B>
{
    async fn execute(
        &self,
        input: UserRegTempUrlServiceInput,
    ) -> anyhow::Result<UserRegTempUrlServiceOutput> {
        if input.temp_url_path.len() != USER_REG_TEMP_URL_LEN {
            return Ok(UserRegTempUrlServiceOutput::NotFound);
        }

        if let Some(user_sid) = &input.user_sid
            && let Some(user_id) = self.sessions.get_user_id(user_sid).await?
        {
            let Some(record) = self
                .auth_state
                .consume_user_reg_temp_url(&input.temp_url_path)
                .await?
            else {
                return Ok(UserRegTempUrlServiceOutput::NotFound);
            };

            let user_id = user_id.parse()?;
            if is_user_restricted(&self.user_repo, self.auth_state.as_ref(), user_id).await? {
                return Ok(UserRegTempUrlServiceOutput::Restricted);
            }
            self.user_repo
                .bind_user_authed_token(user_id, record.authed_token_id.parse()?)
                .await?;

            return Ok(UserRegTempUrlServiceOutput::Registered);
        }

        let Some(record) = self
            .auth_state
            .consume_user_reg_temp_url(&input.temp_url_path)
            .await?
        else {
            return Ok(UserRegTempUrlServiceOutput::NotFound);
        };

        let authed_token_id: Uuid = record.authed_token_id.parse()?;
        let authed_token_record = self
            .bbs_repo
            .get_authed_token_by_id(authed_token_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("authed token not found"))?;

        let idps = self.idp_repo.get_idps().await?;
        let available_idps = idps
            .into_iter()
            .filter(|idp| idp.enabled)
            .map(|idp| AvailableIdp {
                idp_name: idp.idp_name,
                idp_display_name: idp.idp_display_name,
                idp_logo_svg: idp.idp_logo_svg,
            })
            .collect::<Vec<_>>();

        if available_idps.is_empty() {
            return Err(anyhow::anyhow!("User registration is not available"));
        }

        let state_cookie = Uuid::now_v7().to_string();
        let user_reg_state = UserRegState {
            authed_token: record.authed_token_id,
            edge_token: Some(authed_token_record.token),
            idp_name: None,
            nonce: None,
            code_verifier: None,
            source: record.source,
        };

        self.oidc_state
            .save_user_reg_state(&state_cookie, &user_reg_state)
            .await?;

        Ok(UserRegTempUrlServiceOutput::NotRegistered {
            available_idps,
            state_cookie,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AvailableIdp {
    pub idp_name: String,
    pub idp_display_name: String,
    pub idp_logo_svg: Option<String>,
}

pub struct UserRegTempUrlServiceInput {
    pub temp_url_path: String,
    pub user_sid: Option<String>,
}

pub enum UserRegTempUrlServiceOutput {
    NotFound,
    Restricted,
    Registered,
    NotRegistered {
        available_idps: Vec<AvailableIdp>,
        state_cookie: String,
    },
}
