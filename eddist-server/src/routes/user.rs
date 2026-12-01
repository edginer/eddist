use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use http::{HeaderMap, HeaderValue};
use serde::Deserialize;
use serde_json::json;

use crate::{
    AppState,
    services::{
        AppService,
        server_settings_cache::ServerSettingKey,
        user_authz_idp_callback_service::{
            CallbackKind, UserAuthzIdpCallbackError, UserAuthzIdpCallbackServiceInput,
            UserAuthzIdpCallbackServiceOutput,
        },
        user_login_idp_redirection_service::UserLoginIdpRedirectionServiceInput,
        user_login_page_service::{UserLoginPageServiceInput, UserLoginPageServiceOutput},
        user_logout_service::UserLogoutServiceInput,
        user_page_service::{UserPageError, UserPageServiceInput, UserPageServiceOutput},
        user_reg_idp_redirection_service::{
            UserRegIdpRedirectionError, UserRegIdpRedirectionServiceInput,
        },
        user_reg_temp_url_service::{UserRegTempUrlServiceInput, UserRegTempUrlServiceOutput},
    },
    utils::{get_asn_num, get_origin_ip, get_ua},
};

const USER_RESTRICTED_MESSAGE: &str =
    "このアカウントには利用制限中の書き込み認証があるため、新しい書き込み認証を紐付けられません。";

pub fn user_routes(app_state: &AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(get_user_page))
        .route("/register/{tempUrlPath}", get(get_user_register_temp_url))
        .route(
            "/register/authz/idp/{idpName}",
            get(get_user_reg_redirect_to_idp_authz),
        )
        .route("/login", get(get_user_login))
        .route(
            "/login/authz/idp/{idpName}",
            get(get_user_login_redirect_to_idp_authz),
        )
        .route("/logout", post(post_user_logout))
        .route("/auth/callback", get(get_user_authz_idp_callback))
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            |State(state): State<AppState>, req, next: axum::middleware::Next| async move {
                if !state
                    .ctx
                    .server_settings
                    .snapshot()
                    .is_enabled(ServerSettingKey::EnableIdpLinking)
                {
                    return Response::builder()
                        .status(404)
                        .body(Body::from("User registration is disabled"))
                        .unwrap();
                }
                let mut response = next.run(req).await;
                response
                    .headers_mut()
                    .entry("Cache-Control")
                    .or_insert_with(|| HeaderValue::from_static("no-store"));
                response
            },
        ))
}

async fn get_user_page(State(state): State<AppState>, jar: CookieJar) -> impl IntoResponse {
    let user_sid = jar.get("user-sid").map(|cookie| cookie.value().to_string());
    let Some(user_sid) = user_sid else {
        // TODO: more user-friendly error page
        return Response::builder()
            .status(302)
            .header("Location", "/user/login?utm_source=user-page")
            .body(Body::from("User is not registered"))
            .unwrap();
    };

    let user = match state
        .services
        .user_page()
        .execute(UserPageServiceInput {
            user_sid: user_sid.clone(),
        })
        .await
    {
        Ok(UserPageServiceOutput { user }) => user,
        Err(UserPageError::Other(e)) => {
            log::error!("Failed to get user page: {e:?}");
            return Response::builder()
                .status(500)
                .body(Body::from("Failed to get user"))
                .unwrap();
        }
        Err(UserPageError::SessionNotFound | UserPageError::UserDisabled) => {
            return Response::builder()
                .status(302)
                .header(
                    "Set-Cookie",
                    HeaderValue::from_str(&reset_user_sid_cookie().to_string()).unwrap(),
                )
                .header("Location", "/user/login?utm_source=user-page")
                .body(Body::from("User not found"))
                .unwrap();
        }
    };

    let html = state
        .template_engine
        .render(
            "user-page-simple.get",
            &serde_json::json!({
                "user_name": user.user_name,
            }),
        )
        .unwrap();

    Response::builder()
        .status(200)
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Cache-Control", "private, max-age=0")
        .header("X-Frame-Options", "DENY")
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .body(Body::from(html))
        .unwrap()
}

async fn get_user_register_temp_url(
    State(state): State<AppState>,
    Path(temp_url_path): Path<String>,
    jar: CookieJar,
) -> impl IntoResponse {
    let user_sid = jar.get("user-sid").map(|cookie| cookie.value().to_string());

    let svc = state.get_container().user_reg_temp_url();
    let Ok(output) = svc
        .execute(UserRegTempUrlServiceInput {
            temp_url_path,
            user_sid,
        })
        .await
    else {
        return Response::builder()
            .status(200)
            .header("Cache-Control", "s-maxage=3600")
            .body(Body::from("User registration is not available"))
            .unwrap();
    };

    match output {
        UserRegTempUrlServiceOutput::NotFound => Response::builder()
            .status(404)
            .body(Body::from("Not found"))
            .unwrap(),
        UserRegTempUrlServiceOutput::Restricted => {
            (http::StatusCode::FORBIDDEN, USER_RESTRICTED_MESSAGE).into_response()
        }
        UserRegTempUrlServiceOutput::Registered => Response::builder()
            .status(302)
            .header("Location", "/user/")
            .body(Body::empty())
            .unwrap(),
        UserRegTempUrlServiceOutput::NotRegistered {
            available_idps,
            state_cookie,
        } => {
            let html = state
                .template_engine
                .render(
                    "user-reg-temp-url.get",
                    &json!(
                        {
                            "available_idps": available_idps,
                        }
                    ),
                )
                .unwrap();

            let userreg_state_id_cookie = Cookie::build(("userreg-state-id", state_cookie))
                .path("/")
                .http_only(true)
                .secure(true)
                .max_age(time::Duration::seconds(60 * 3))
                .build();

            Response::builder()
                .header("Set-Cookie", reset_user_sid_cookie().to_string())
                .header("Set-Cookie", userreg_state_id_cookie.to_string())
                .status(200)
                .body(Body::from(html))
                .unwrap()
        }
    }
}

async fn get_user_reg_redirect_to_idp_authz(
    State(state): State<AppState>,
    Path(idp_name): Path<String>,
    jar: CookieJar,
) -> Response {
    if jar.get("user-sid").is_some() {
        return Response::builder()
            .status(400)
            .body(Body::from("User is already registered"))
            .unwrap();
    }

    let Some(user_reg_state_id) = jar
        .get("userreg-state-id")
        .map(|cookie| cookie.value().to_string())
    else {
        return Response::builder()
            .status(400)
            .body(Body::from("User registration state session is not found"))
            .unwrap();
    };

    let svc = state.get_container().user_reg_idp_redirection();

    let output = match svc
        .execute(UserRegIdpRedirectionServiceInput {
            idp_name,
            user_reg_state_id,
        })
        .await
    {
        Ok(o) => o,
        Err(UserRegIdpRedirectionError::StateNotFound) => {
            return Response::builder()
                .header("Set-Cookie", reset_userreg_state_id_cookie().to_string())
                .status(400)
                .body(Body::from("User registration state session is not found"))
                .unwrap();
        }
        Err(UserRegIdpRedirectionError::UnknownIdp) => {
            return Response::builder()
                .status(400)
                .body(Body::from("Unknown IdP"))
                .unwrap();
        }
        Err(UserRegIdpRedirectionError::Other(e)) => {
            log::error!("Failed to redirect to IdP: {e:?}");
            return Response::builder()
                .status(500)
                .body(Body::from("Failed to redirect to IDP"))
                .unwrap();
        }
    };

    Response::builder()
        .status(302)
        .header("Location", output.authz_url)
        .body(Body::empty())
        .unwrap()
}

async fn get_user_login(State(state): State<AppState>, jar: CookieJar) -> Response {
    let user_cookie = jar.get("user-sid").map(|cookie| cookie.value().to_string());

    let svc = state.get_container().user_login_page();
    let Ok(output) = svc
        .execute(UserLoginPageServiceInput {
            user_sid: user_cookie,
        })
        .await
    else {
        return Response::builder()
            .status(200)
            .body(Body::from("User registration is not available"))
            .unwrap();
    };

    match output {
        UserLoginPageServiceOutput::LoggedIn => Response::builder()
            .status(302)
            .header("Location", "/user/")
            .body(Body::empty())
            .unwrap(),
        UserLoginPageServiceOutput::NotLoggedIn { available_idps } => {
            let html = state
                .template_engine
                .render(
                    "login-idp-selection.get",
                    &json!({ "available_idps": available_idps }),
                )
                .unwrap();

            Response::builder()
                .header("Set-Cookie", reset_user_sid_cookie().to_string())
                .header("Set-Cookie", reset_user_login_state_id_cookie().to_string())
                .status(200)
                .body(Body::from(html))
                .unwrap()
        }
    }
}

async fn get_user_login_redirect_to_idp_authz(
    State(state): State<AppState>,
    Path(idp_name): Path<String>,
    jar: CookieJar,
) -> Response {
    if jar.get("user-sid").is_some() {
        return Response::builder()
            .status(400)
            .body(Body::from("User is already logged in"))
            .unwrap();
    }

    let svc = state.get_container().user_login_idp_redirection();

    let output = match svc
        .execute(UserLoginIdpRedirectionServiceInput { idp_name })
        .await
    {
        Ok(o) => o,
        Err(e) => {
            log::error!("Failed to redirect to IDP: {e}");
            return Response::builder()
                .status(400)
                .body(Body::from("Failed to redirect to IDP"))
                .unwrap();
        }
    };

    let user_login_state_id_cookie =
        Cookie::build(("user-login-state-id", &output.user_login_state_id))
            .path("/")
            .http_only(true)
            .secure(true)
            .max_age(time::Duration::seconds(60 * 15))
            .build();

    Response::builder()
        .status(302)
        .header(
            "Set-Cookie",
            HeaderValue::from_str(&user_login_state_id_cookie.to_string()).unwrap(),
        )
        .header("Location", output.authz_url)
        .body(Body::empty())
        .unwrap()
}

async fn post_user_logout(State(state): State<AppState>, jar: CookieJar) -> impl IntoResponse {
    let user_sid = jar.get("user-sid").map(|cookie| cookie.value().to_string());

    if let Some(user_sid) = user_sid {
        state
            .get_container()
            .user_logout()
            .execute(UserLogoutServiceInput { user_sid })
            .await
            .unwrap();
    }

    Response::builder()
        .status(302)
        .header("Set-Cookie", reset_user_sid_cookie().to_string())
        .header("Location", "/?utm_source=user-logout")
        .body(Body::empty())
        .unwrap()
}

#[derive(Debug, Clone, Deserialize)]
struct AuthzIdpCallbackQuery {
    code: String,
    state: String,
}

async fn get_user_authz_idp_callback(
    headers: HeaderMap,
    State(state): State<AppState>,
    jar: CookieJar,
    query: axum::extract::Query<AuthzIdpCallbackQuery>,
) -> Response {
    let (state_cookie, callback_kind) =
        match (jar.get("userreg-state-id"), jar.get("user-login-state-id")) {
            (Some(reg_state_cookie), None) => (reg_state_cookie.value(), CallbackKind::Register),
            (None, Some(login_state_cookie)) => (login_state_cookie.value(), CallbackKind::Login),
            _ => {
                return Response::builder()
                    .status(400)
                    .header("Set-Cookie", reset_userreg_state_id_cookie().to_string())
                    .header("Set-Cookie", reset_user_login_state_id_cookie().to_string())
                    .body(Body::from("Invalid state"))
                    .unwrap();
            }
        };

    if state_cookie != query.state {
        return Response::builder()
            .status(400)
            .body(Body::from("Invalid state"))
            .unwrap();
    }

    let browser_edge_token = jar.get("edge-token").map(|c| c.value().to_string());
    let (Some(ip_addr), Some(user_agent), Some(asn_num)) = (
        get_origin_ip(&headers),
        get_ua(&headers),
        get_asn_num(&headers, &state.ctx.config.asn_header_name),
    ) else {
        return Response::builder()
            .status(403)
            .body(Body::from("Access denied"))
            .unwrap();
    };

    let (user_sid, edge_token) = match state
        .services
        .user_authz_idp_callback()
        .execute(UserAuthzIdpCallbackServiceInput {
            code: query.code.clone(),
            state_id: state_cookie.to_string(),
            callback_kind,
            browser_edge_token,
            ip_addr: ip_addr.to_string(),
            user_agent: user_agent.to_string(),
            asn_num: asn_num.try_into().unwrap(),
        })
        .await
    {
        Ok(UserAuthzIdpCallbackServiceOutput {
            user_sid,
            edge_token,
        }) => (user_sid, edge_token),
        Err(UserAuthzIdpCallbackError::UserNotFound) => {
            return Response::builder()
                .header("Set-Cookie", reset_user_login_state_id_cookie().to_string())
                .status(400)
                .body(Body::from("Failed to get user (maybe unregistered)"))
                .unwrap();
        }
        Err(UserAuthzIdpCallbackError::RegistrationRateLimited) => {
            return Response::builder()
                .header("Set-Cookie", reset_user_login_state_id_cookie().to_string())
                .header("Set-Cookie", reset_userreg_state_id_cookie().to_string())
                .status(429)
                .body(Body::from("Too many user registration attempts"))
                .unwrap();
        }
        Err(UserAuthzIdpCallbackError::UserRestricted) => {
            return Response::builder()
                .header("Set-Cookie", reset_user_login_state_id_cookie().to_string())
                .header("Set-Cookie", reset_userreg_state_id_cookie().to_string())
                .status(403)
                .header("Content-Type", "text/plain; charset=utf-8")
                .body(Body::from(USER_RESTRICTED_MESSAGE))
                .unwrap();
        }
        Err(
            e @ (UserAuthzIdpCallbackError::StateNotFound | UserAuthzIdpCallbackError::Rejected(_)),
        ) => {
            log::warn!("Rejected IdP callback: {e}");
            return Response::builder()
                .header("Set-Cookie", reset_user_login_state_id_cookie().to_string())
                .header("Set-Cookie", reset_userreg_state_id_cookie().to_string())
                .status(400)
                .body(Body::from("Failed to get user".to_string()))
                .unwrap();
        }
        // The state cookies are cleared because the authorization state and code are single-use.
        Err(UserAuthzIdpCallbackError::Other(e)) => {
            log::error!("Failed to get user: {e:?}");
            return Response::builder()
                .header("Set-Cookie", reset_user_login_state_id_cookie().to_string())
                .header("Set-Cookie", reset_userreg_state_id_cookie().to_string())
                .status(500)
                .body(Body::from("Failed to get user".to_string()))
                .unwrap();
        }
    };

    let user_sid_cookie = Cookie::build(("user-sid", &user_sid))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax)
        .max_age(time::Duration::seconds(60 * 60 * 24 * 365))
        .build();

    let mut response = Response::builder()
        .status(302)
        .header("Set-Cookie", user_sid_cookie.to_string())
        .header("Set-Cookie", reset_userreg_state_id_cookie().to_string())
        .header("Set-Cookie", reset_user_login_state_id_cookie().to_string())
        .header("Location", "/user/");

    // Set edge-token cookie if present (from Register flow)
    if let Some(edge_token) = edge_token {
        let edge_token_cookie = Cookie::build(("edge-token", edge_token))
            .path("/")
            .http_only(true)
            .secure(true)
            .max_age(time::Duration::seconds(60 * 60 * 24 * 365))
            .build();
        response = response.header("Set-Cookie", edge_token_cookie.to_string());
    }

    response.body(Body::empty()).unwrap()
}

fn reset_user_sid_cookie() -> Cookie<'static> {
    Cookie::build(("user-sid", ""))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax)
        .max_age(time::Duration::ZERO)
        .build()
}
fn reset_userreg_state_id_cookie() -> Cookie<'static> {
    Cookie::build(("userreg-state-id", ""))
        .path("/")
        .http_only(true)
        .secure(true)
        .max_age(time::Duration::ZERO)
        .build()
}

fn reset_user_login_state_id_cookie() -> Cookie<'static> {
    Cookie::build(("user-login-state-id", ""))
        .path("/")
        .http_only(true)
        .secure(true)
        .max_age(time::Duration::ZERO)
        .build()
}
