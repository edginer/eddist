use std::sync::Arc;

use auth_with_code_service::AuthWithCodeService;
use bind_token_to_user_service::BindTokenToUserService;
use board_info_service::BoardInfoService;
use captcha_verification_service::CaptchaVerificationService;
use edge_token_validation_service::EdgeTokenValidationService;
use kako_thread_retrieval_service::KakoThreadRetrievalService;
use list_boards_service::ListBoardsService;
use metadent_thread_list_service::MetadentThreadListService;
use reauth_service::ReAuthService;
use redis::aio::ConnectionManager;
use res_creation_service::ResCreationService;
use thread_creation_service::ThreadCreationService;
use thread_list_service::ThreadListService;
use thread_retrieval_service::ThreadRetrievalService;
use user_authz_idp_callback_service::UserAuthzIdpCallbackService;
use user_login_idp_redirection_service::UserLoginIdpRedirectionService;
use user_login_page_service::UserLoginPageService;
use user_logout_service::UserLogoutService;
use user_page_service::UserPageService;
use user_reg_idp_redirection_service::UserRegIdpRedirectionService;
use user_reg_temp_url_service::UserRegTempUrlService;
use user_restriction_service::UserRestrictionService;

use crate::{
    context::AppContext,
    error::BbsCgiError,
    repositories::{
        bbs_pubsub_repository::{CreationEventRepository, PubRepository},
        bbs_repository::BbsRepository,
        idp_repository::IdpRepository,
        user_repository::UserRepository,
    },
    stores::{
        PostingStores,
        oidc_state_store::{OidcStateStore, RedisOidcStateStore},
        user_session_store::{RedisUserSessionStore, UserSessionStore},
    },
};

/// Groups the two pub/sub repositories to keep `AppServiceContainer::new` within argument limits.
pub struct PubSubRepos<P: PubRepository, E: CreationEventRepository> {
    pub pub_repo: P,
    pub event_repo: E,
}

// Defined above the `mod` declarations so child modules see it by textual scope.
macro_rules! impl_from_for_other {
    ($err:ty: $($src:ty),+ $(,)?) => {
        $(
            impl From<$src> for $err {
                fn from(e: $src) -> Self {
                    Self::Other(e.into())
                }
            }
        )+
    };
}

pub(crate) mod app_attestation_service;
pub(crate) mod auth_with_code_service;
pub(crate) mod bind_token_to_user_service;
pub(crate) mod board_info_service;
pub mod captcha_config_cache;
pub(crate) mod captcha_verification_service;
pub(crate) mod edge_token_validation_service;
pub(crate) mod kako_thread_retrieval_service;
pub(crate) mod list_boards_service;
pub(crate) mod metadent_thread_list_service;
pub(crate) mod openai_moderation_service;
pub(crate) mod posting_preparation_service;
pub(crate) mod reauth_service;
pub(crate) mod res_creation_service;
pub mod server_settings_cache;
pub(crate) mod snapshot_cache;
pub mod stats_counter;
pub(crate) mod thread_creation_service;
pub(crate) mod thread_list_service;
pub(crate) mod thread_retrieval_service;
pub(crate) mod user_authz_idp_callback_service;
pub(crate) mod user_login_idp_redirection_service;
pub(crate) mod user_login_page_service;
pub(crate) mod user_logout_service;
pub(crate) mod user_page_service;
pub(crate) mod user_reg_idp_redirection_service;
pub(crate) mod user_reg_temp_url_service;
pub mod user_restriction_service;
pub(crate) mod validation;

#[async_trait::async_trait]
pub trait AppService<I: Send + Sync, O: Send + Sync, E = anyhow::Error> {
    async fn execute(&self, input: I) -> Result<O, E>;
}

#[derive(Debug, thiserror::Error)]
pub enum BoardLookupError {
    #[error("board not found")]
    NotFound,
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl axum::response::IntoResponse for BoardLookupError {
    fn into_response(self) -> axum::response::Response {
        match self {
            BoardLookupError::NotFound => http::StatusCode::NOT_FOUND.into_response(),
            BoardLookupError::Other(e) => {
                tracing::error!(error = ?e, "failed to look up board");
                http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}

#[mockall::automock]
#[async_trait::async_trait]
pub trait BbsCgiService<I: Send + Sync, O: Send + Sync> {
    async fn execute(&self, input: I) -> Result<O, BbsCgiError>;
}

#[derive(Clone)]
pub struct AppServiceContainer<
    B: BbsRepository + 'static,
    U: UserRepository + 'static,
    I: IdpRepository + 'static,
    P: PubRepository,
    E: CreationEventRepository + 'static,
> {
    auth_with_code: AuthWithCodeService<B, E>,
    reauth: ReAuthService<B>,
    board_info: BoardInfoService<B>,
    edge_token_validation: EdgeTokenValidationService<B>,
    list_boards: ListBoardsService<B>,
    res_creation: ResCreationService<B, P, E>,
    thread_creation: ThreadCreationService<B, E>,
    thread_list: ThreadListService<B>,
    metadent_thread_list: MetadentThreadListService<B>,
    thread_retrieval: ThreadRetrievalService<B>,
    kako_thread_retrieval: KakoThreadRetrievalService,

    user_reg_temp_url: UserRegTempUrlService<I, U, B>,
    user_reg_idp_redirection: UserRegIdpRedirectionService,
    user_authz_idp_callback: UserAuthzIdpCallbackService<U, B>,
    user_page: UserPageService<U>,
    user_login_page: UserLoginPageService<U, I>,
    user_login_idp_redirection: UserLoginIdpRedirectionService,
    user_logout: UserLogoutService,
    user_restriction: UserRestrictionService,
    bind_token_to_user: BindTokenToUserService<U>,
}

impl<
    B: BbsRepository + Clone,
    U: UserRepository + Clone,
    I: IdpRepository + Clone,
    P: PubRepository,
    E: CreationEventRepository + Clone,
> AppServiceContainer<B, U, I, P, E>
{
    pub(crate) fn new(
        bbs_repo: B,
        user_repo: U,
        idp_repo: I,
        redis_conn: ConnectionManager,
        pubsub: PubSubRepos<P, E>,
        kako_thread_retrieval: KakoThreadRetrievalService,
        ctx: &AppContext,
    ) -> Self {
        let posting_stores = PostingStores::redis(redis_conn.clone(), bbs_repo.clone());
        let auth_state = posting_stores.auth_state.clone();
        let sessions: Arc<dyn UserSessionStore> =
            Arc::new(RedisUserSessionStore::new(redis_conn.clone()));
        let oidc_state: Arc<dyn OidcStateStore> =
            Arc::new(RedisOidcStateStore::new(redis_conn.clone()));
        let captcha = CaptchaVerificationService::new(redis_conn.clone());
        AppServiceContainer {
            auth_with_code: AuthWithCodeService::new(
                bbs_repo.clone(),
                auth_state.clone(),
                captcha.clone(),
                pubsub.event_repo.clone(),
                ctx.background_tasks.clone(),
            ),
            reauth: ReAuthService::new(bbs_repo.clone(), auth_state.clone(), captcha),
            board_info: BoardInfoService::new(bbs_repo.clone(), ctx.board_info.clone()),
            edge_token_validation: EdgeTokenValidationService::new(bbs_repo.clone()),
            list_boards: ListBoardsService::new(bbs_repo.clone()),
            res_creation: ResCreationService::new(
                bbs_repo.clone(),
                posting_stores.clone(),
                pubsub.pub_repo.clone(),
                pubsub.event_repo.clone(),
                ctx.clone(),
            ),
            thread_creation: ThreadCreationService::new(
                bbs_repo.clone(),
                posting_stores.clone(),
                pubsub.event_repo.clone(),
                ctx.clone(),
            ),
            thread_list: ThreadListService::new(bbs_repo.clone()),
            metadent_thread_list: MetadentThreadListService::new(bbs_repo.clone()),
            thread_retrieval: ThreadRetrievalService::new(
                bbs_repo.clone(),
                posting_stores.dat_cache.clone(),
            ),
            kako_thread_retrieval,

            user_reg_temp_url: UserRegTempUrlService::new(
                idp_repo.clone(),
                user_repo.clone(),
                bbs_repo.clone(),
                sessions.clone(),
                auth_state.clone(),
                oidc_state.clone(),
            ),
            user_reg_idp_redirection: UserRegIdpRedirectionService::new(
                ctx.oidc_clients.clone(),
                oidc_state.clone(),
            ),
            user_authz_idp_callback: UserAuthzIdpCallbackService::new(
                user_repo.clone(),
                bbs_repo,
                sessions.clone(),
                oidc_state.clone(),
                ctx.oidc_clients.clone(),
                auth_state.clone(),
            ),
            user_page: UserPageService::new(user_repo.clone(), sessions.clone()),
            user_login_page: UserLoginPageService::new(
                user_repo.clone(),
                idp_repo.clone(),
                sessions.clone(),
            ),
            user_login_idp_redirection: UserLoginIdpRedirectionService::new(
                ctx.oidc_clients.clone(),
                oidc_state,
            ),
            user_logout: UserLogoutService::new(sessions.clone()),
            user_restriction: UserRestrictionService::new(ctx.user_restrictions.clone()),
            bind_token_to_user: BindTokenToUserService::new(user_repo, sessions, auth_state),
        }
    }
}

impl<
    B: BbsRepository + 'static,
    U: UserRepository + 'static,
    I: IdpRepository + 'static,
    P: PubRepository,
    E: CreationEventRepository + 'static,
> AppServiceContainer<B, U, I, P, E>
{
    pub fn auth_with_code(&self) -> &AuthWithCodeService<B, E> {
        &self.auth_with_code
    }

    pub fn reauth(&self) -> &ReAuthService<B> {
        &self.reauth
    }

    pub fn board_info(&self) -> &BoardInfoService<B> {
        &self.board_info
    }

    pub fn edge_token_validation(&self) -> &EdgeTokenValidationService<B> {
        &self.edge_token_validation
    }

    pub fn res_creation(&self) -> &ResCreationService<B, P, E> {
        &self.res_creation
    }

    pub fn thread_creation(&self) -> &ThreadCreationService<B, E> {
        &self.thread_creation
    }

    pub fn thread_list(&self) -> &ThreadListService<B> {
        &self.thread_list
    }

    pub fn metadent_thread_list(&self) -> &MetadentThreadListService<B> {
        &self.metadent_thread_list
    }

    pub fn thread_retrieval(&self) -> &ThreadRetrievalService<B> {
        &self.thread_retrieval
    }

    pub fn list_boards(&self) -> &ListBoardsService<B> {
        &self.list_boards
    }

    pub fn kako_thread_retrieval(&self) -> &KakoThreadRetrievalService {
        &self.kako_thread_retrieval
    }

    pub fn user_reg_temp_url(&self) -> &UserRegTempUrlService<I, U, B> {
        &self.user_reg_temp_url
    }

    pub fn user_reg_idp_redirection(&self) -> &UserRegIdpRedirectionService {
        &self.user_reg_idp_redirection
    }

    pub fn user_authz_idp_callback(&self) -> &UserAuthzIdpCallbackService<U, B> {
        &self.user_authz_idp_callback
    }

    pub fn user_page(&self) -> &UserPageService<U> {
        &self.user_page
    }

    pub fn user_login_page(&self) -> &UserLoginPageService<U, I> {
        &self.user_login_page
    }

    pub fn user_logout(&self) -> &UserLogoutService {
        &self.user_logout
    }

    pub fn user_login_idp_redirection(&self) -> &UserLoginIdpRedirectionService {
        &self.user_login_idp_redirection
    }

    pub fn user_restriction(&self) -> &UserRestrictionService {
        &self.user_restriction
    }

    pub fn bind_token_to_user(&self) -> &BindTokenToUserService<U> {
        &self.bind_token_to_user
    }
}
