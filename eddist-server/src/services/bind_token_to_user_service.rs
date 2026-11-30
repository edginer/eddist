use std::sync::Arc;

use uuid::Uuid;

use crate::{
    repositories::user_repository::UserRepository,
    stores::{auth_state_store::AuthStateStore, user_session_store::UserSessionStore},
};

use super::{AppService, validation::is_user_restricted};

#[derive(Clone)]
pub struct BindTokenToUserService<U: UserRepository> {
    user_repo: U,
    sessions: Arc<dyn UserSessionStore>,
    auth_state: Arc<dyn AuthStateStore>,
}

impl<U: UserRepository + Clone> BindTokenToUserService<U> {
    pub fn new(
        user_repo: U,
        sessions: Arc<dyn UserSessionStore>,
        auth_state: Arc<dyn AuthStateStore>,
    ) -> Self {
        Self {
            auth_state,
            user_repo,
            sessions,
        }
    }
}

#[async_trait::async_trait]
impl<U: UserRepository + Clone> AppService<BindTokenToUserServiceInput, ()>
    for BindTokenToUserService<U>
{
    async fn execute(&self, input: BindTokenToUserServiceInput) -> anyhow::Result<()> {
        let Some(user_id_str) = self.sessions.get_user_id(&input.user_sid).await? else {
            // User session not found, silently return
            return Ok(());
        };

        let user_id = Uuid::parse_str(&user_id_str)?;

        // Check if token is already bound to a user
        if self
            .user_repo
            .is_user_binded_authed_token(input.authed_token_id)
            .await?
        {
            // Already bound, no need to re-bind
            return Ok(());
        }

        if is_user_restricted(&self.user_repo, self.auth_state.as_ref(), user_id).await? {
            log::info!(
                "Skipped auto-binding token {} to restricted user {user_id}",
                input.authed_token_id
            );
            return Ok(());
        }

        // Bind the token to the user
        self.user_repo
            .bind_user_authed_token(user_id, input.authed_token_id)
            .await?;

        log::info!(
            "Auto-bound token {} to user {}",
            input.authed_token_id,
            user_id
        );

        Ok(())
    }
}

pub struct BindTokenToUserServiceInput {
    pub user_sid: String,
    pub authed_token_id: Uuid,
}
