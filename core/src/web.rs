use std::{net::SocketAddr, sync::Arc};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{OnceCell, Semaphore};
use uuid::Uuid;

use crate::{
    auth::{AuthError, OpenAISubscription, PendingWrite, random_secret},
    clients::llm::anthropic_client::AnthropicChat,
    clients::llm::openai_client::{OpenAIAuthentication, OpenAIChat},
    common::config::{LLMProviderConfig, OpenAIAuthMode, ProviderKind, SecretString},
    llm::{LLMChat, LLMError},
};

struct AppState {
    config: LLMProviderConfig,
    host: String,
    origin: String,
    bootstrap: SecretString,
    session: SecretString,
    csrf_token: String,
    subscription: OnceCell<OpenAISubscription>,
    invocation: Semaphore,
    #[cfg(test)]
    providers: tests::TestProviders,
}

impl AppState {
    async fn subscription(&self) -> Result<&OpenAISubscription, AuthError> {
        #[cfg(not(test))]
        let restore = OpenAISubscription::restore;
        #[cfg(test)]
        let restore = || self.providers.restore();
        self.subscription.get_or_try_init(restore).await
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Connection {
    OpenaiApiKey,
    OpenaiSubscription,
    AnthropicApiKey,
}

pub(crate) fn build_router(
    config: LLMProviderConfig,
    address: SocketAddr,
    bootstrap: SecretString,
    subscription: Option<OpenAISubscription>,
) -> std::io::Result<Router> {
    // Browsers omit the default HTTP port from both Host and Origin.
    let host = if address.port() == 80 {
        address.ip().to_string()
    } else {
        address.to_string()
    };
    Ok(router(Arc::new(AppState {
        config,
        origin: format!("http://{host}"),
        host,
        bootstrap,
        session: SecretString::new(random_secret())?,
        csrf_token: Uuid::new_v4().to_string(),
        subscription: OnceCell::new_with(subscription),
        invocation: Semaphore::new(1),
        #[cfg(test)]
        providers: tests::TestProviders::default(),
    })))
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(javascript))
        .route("/style.css", get(stylesheet))
        .route("/api/session", get(session))
        .route("/api/status", get(status))
        .route("/api/invoke", post(invoke))
        .route("/api/openai/login", post(login))
        .route("/api/openai/disconnect", post(disconnect))
        .route("/auth/callback", get(callback))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            protect_local_app,
        ))
        .with_state(state)
}

async fn protect_local_app(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let allowed = {
        let exact_header = |name: &str, expected: &str| {
            let mut values = request.headers().get_all(name).iter();
            values.next().and_then(|value| value.to_str().ok()) == Some(expected)
                && values.next().is_none()
        };
        // Navigation to the OAuth callback is authenticated by the pending state
        // and PKCE. Only the owner can create that attempt through the account API.
        exact_header("host", &state.host)
            && match request.uri().path() {
                "/api/session" => exact_header("x-tachikoma-bootstrap", state.bootstrap.expose()),
                path if path.starts_with("/api/") => {
                    exact_header("x-tachikoma-session", state.session.expose())
                }
                _ => true,
            }
            && (request.method() != Method::POST
                || (exact_header("origin", &state.origin)
                    && exact_header("x-csrf-token", &state.csrf_token)))
    };
    let mut response = if allowed {
        next.run(request).await
    } else {
        error(
            StatusCode::FORBIDDEN,
            "This request is not from the local Tachikoma page.",
        )
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("content-security-policy", HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"));
    response
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../web/index.html"))
}
async fn javascript() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../web/app.js"),
    )
}
async fn stylesheet() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../web/style.css"),
    )
}

async fn session(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({"session": state.session.expose()}))
}

async fn status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let (subscription, subscription_error) = match state.subscription().await {
        Ok(subscription) => {
            let status = subscription.status().await;
            let error = status.pending_write.map(|operation| match operation {
                PendingWrite::Save => "Subscription changes could not be saved. Unlock the operating system credential store and sign in again.".to_owned(),
                PendingWrite::Disconnect { .. } => "Disconnect is incomplete. Unlock the operating system credential store and retry Disconnect to remove the saved credentials.".to_owned(),
            });
            (Some(status), error)
        }
        Err(error) => (None, Some(error.to_string())),
    };
    let provider = state
        .config
        .preferred_provider
        .map(|provider| match provider {
            ProviderKind::OpenAI => "openai",
            ProviderKind::Anthropic => "anthropic",
        });
    let auth = state.config.openai.preferred_auth.map(|mode| match mode {
        OpenAIAuthMode::ApiKey => "api_key",
        OpenAIAuthMode::Subscription => "subscription",
    });
    let preferred = match state.config.preferred_provider {
        Some(ProviderKind::Anthropic) => Some(Connection::AnthropicApiKey),
        Some(ProviderKind::OpenAI) => match state.config.openai.preferred_auth {
            Some(OpenAIAuthMode::ApiKey) => Some(Connection::OpenaiApiKey),
            Some(OpenAIAuthMode::Subscription) => Some(Connection::OpenaiSubscription),
            None => None,
        },
        None => None,
    };
    Json(json!({
        "csrf_token": state.csrf_token,
        "preferred_provider": provider,
        "preferred_connection": preferred,
        "openai": {
            "preferred_auth": auth,
            "model": state.config.openai.model,
            "api_key_present": state.config.openai.api_key.is_some(),
            "subscription": subscription,
            "subscription_error": subscription_error,
        },
        "anthropic": {
            "model": state.config.anthropic.model,
            "api_key_present": state.config.anthropic.api_key.is_some(),
        },
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InvokeRequest {
    connection: Connection,
    prompt: String,
}

async fn invoke(
    State(state): State<Arc<AppState>>,
    Json(request): Json<InvokeRequest>,
) -> Response {
    let Ok(_permit) = state.invocation.try_acquire() else {
        return error(
            StatusCode::CONFLICT,
            "An invocation is already running. Wait for it to finish.",
        );
    };
    if request.prompt.trim().is_empty() {
        return llm_error(LLMError::InvalidPrompt);
    }
    let capabilities = || state.config.capabilities.clone();
    let result = match request.connection {
        Connection::OpenaiApiKey => {
            match OpenAIChat::new(
                state.config.openai.clone(),
                OpenAIAuthentication::ApiKey,
                state.config.retry,
            ) {
                Ok(chat) => {
                    #[cfg(test)]
                    let chat =
                        chat.with_test_endpoint(format!("{}/responses", state.providers.base));
                    chat.with_model_capabilities(capabilities())
                        .invoke(&request.prompt)
                        .await
                }
                Err(error) => Err(error),
            }
        }
        Connection::OpenaiSubscription => {
            let subscription = match state.subscription().await {
                Ok(subscription) => subscription.clone(),
                Err(auth_error) => return llm_error(LLMError::Authentication(auth_error)),
            };
            match OpenAIChat::new(
                state.config.openai.clone(),
                OpenAIAuthentication::Subscription(subscription),
                state.config.retry,
            ) {
                Ok(chat) => {
                    #[cfg(test)]
                    let chat =
                        chat.with_test_endpoint(format!("{}/responses", state.providers.base));
                    chat.with_model_capabilities(capabilities())
                        .invoke(&request.prompt)
                        .await
                }
                Err(error) => Err(error),
            }
        }
        Connection::AnthropicApiKey => {
            match AnthropicChat::new(state.config.anthropic.clone(), state.config.retry) {
                Ok(chat) => {
                    #[cfg(test)]
                    let chat =
                        chat.with_test_endpoint(format!("{}/messages", state.providers.base));
                    chat.with_model_capabilities(capabilities())
                        .invoke(&request.prompt)
                        .await
                }
                Err(error) => Err(error),
            }
        }
    };
    match result {
        Ok(text) => Json(json!({"text": text})).into_response(),
        Err(error) => llm_error(error),
    }
}

async fn login(State(state): State<Arc<AppState>>) -> Response {
    let result = match state.subscription().await {
        Ok(subscription) => {
            subscription
                .begin_login(&format!("{}/auth/callback", state.origin))
                .await
        }
        Err(error) => Err(error),
    };
    match result {
        Ok(url) => Json(json!({"url": url})).into_response(),
        Err(auth_error) => error(StatusCode::SERVICE_UNAVAILABLE, &auth_error.to_string()),
    }
}

#[derive(Deserialize)]
struct Callback {
    code: Option<String>,
    state: Option<String>,
    client_id: Option<String>,
    error: Option<String>,
}

async fn callback(
    State(state): State<Arc<AppState>>,
    query: Result<Query<Callback>, axum::extract::rejection::QueryRejection>,
) -> Redirect {
    let complete = match (state.subscription.get(), query) {
        (Some(subscription), Ok(Query(callback))) => {
            if let Some(callback_state) = callback.state {
                if callback.error.is_some() {
                    let _ = subscription.cancel_login(&callback_state).await;
                    false
                } else if let Some(code) = callback.code {
                    subscription
                        .complete_login(&code, &callback_state, callback.client_id.as_deref())
                        .await
                        .is_ok()
                } else {
                    let _ = subscription.cancel_login(&callback_state).await;
                    false
                }
            } else {
                false
            }
        }
        _ => false,
    };
    Redirect::to(if complete {
        "/?login=complete"
    } else {
        "/?login=failed"
    })
}

async fn disconnect(State(state): State<Arc<AppState>>) -> Response {
    let result = match state.subscription().await {
        Ok(subscription) => subscription.disconnect().await,
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => Json(json!({"disconnected": true})).into_response(),
        Err(auth_error) => error(StatusCode::SERVICE_UNAVAILABLE, &auth_error.to_string()),
    }
}

fn llm_error(cause: LLMError) -> Response {
    let status = match cause {
        LLMError::Configuration(_) | LLMError::InvalidPrompt => StatusCode::BAD_REQUEST,
        LLMError::Authentication(AuthError::StorageUnavailable) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error": cause.to_string(), "code": "credential_store_unavailable"})),
            )
                .into_response();
        }
        LLMError::Authentication(AuthError::ProviderUnavailable) => StatusCode::SERVICE_UNAVAILABLE,
        LLMError::Authentication(_) => StatusCode::UNAUTHORIZED,
        _ => StatusCode::BAD_GATEWAY,
    };
    error(status, &cause.to_string())
}
fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        auth::tests::MockOAuth,
        common::config::{AnthropicConfig, OpenAIConfig, RetryConfig},
        llm::ModelCapabilities,
    };
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};
    use std::{
        collections::HashMap,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use tower::ServiceExt;

    const HOST: &str = "127.0.0.1:3000";
    const ORIGIN: &str = "http://127.0.0.1:3000";
    const BOOTSTRAP: &str = "test-bootstrap";
    const SESSION: &str = "test-session";
    const CSRF: &str = "test-csrf";
    const CONNECTIONS: [&str; 3] = ["openai_api_key", "openai_subscription", "anthropic_api_key"];

    #[derive(Default)]
    pub(super) struct TestProviders {
        pub(super) base: String,
        restores: AtomicUsize,
    }

    impl TestProviders {
        pub(super) async fn restore(&self) -> Result<OpenAISubscription, AuthError> {
            self.restores.fetch_add(1, Ordering::Relaxed);
            Err(AuthError::StorageUnavailable)
        }
    }

    fn provider_config(with_keys: bool) -> LLMProviderConfig {
        LLMProviderConfig {
            preferred_provider: None,
            retry: Default::default(),
            capabilities: ModelCapabilities::bundled(),
            openai: OpenAIConfig {
                model: None,
                preferred_auth: None,
                api_key: with_keys.then(|| SecretString::new("private-openai-test-key").unwrap()),
            },
            anthropic: AnthropicConfig {
                model: None,
                max_tokens: 1024,
                workspace_id: None,
                api_key: with_keys
                    .then(|| SecretString::new("private-anthropic-test-key").unwrap()),
            },
        }
    }

    fn state(config: LLMProviderConfig, subscription: Option<OpenAISubscription>) -> AppState {
        AppState {
            config,
            host: HOST.into(),
            origin: ORIGIN.into(),
            bootstrap: SecretString::new(BOOTSTRAP).unwrap(),
            session: SecretString::new(SESSION).unwrap(),
            csrf_token: CSRF.into(),
            subscription: OnceCell::new_with(subscription),
            invocation: Semaphore::new(1),
            providers: TestProviders::default(),
        }
    }

    fn configured(mock: &MockOAuth, storage: bool) -> Arc<AppState> {
        let mut config = provider_config(true);
        config.openai.model = Some("test-openai".into());
        config.anthropic.model = Some("test-anthropic".into());
        let mut state = state(config, storage.then(|| mock.auth.clone()));
        state.providers.base = mock.base.clone();
        Arc::new(state)
    }

    fn local(path: &str) -> axum::http::request::Builder {
        Request::builder().uri(path).header("host", HOST)
    }

    fn action(path: &str, body: Value) -> Request<Body> {
        action_at(HOST, ORIGIN, SESSION, CSRF, path, body)
    }

    fn action_at(
        host: &str,
        origin: &str,
        session: &str,
        csrf: &str,
        path: &str,
        body: Value,
    ) -> Request<Body> {
        Request::builder()
            .uri(path)
            .header("host", host)
            .method("POST")
            .header("origin", origin)
            .header("x-csrf-token", csrf)
            .header("x-tachikoma-session", session)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    fn invocation(connection: &str) -> Request<Body> {
        action(
            "/api/invoke",
            json!({"connection": connection, "prompt": "Hello"}),
        )
    }

    fn account_requests() -> Vec<Request<Body>> {
        let mut requests = vec![
            action("/api/openai/login", json!({})),
            action("/api/openai/disconnect", json!({})),
        ];
        for method in ["GET", "HEAD"] {
            requests.push(
                local("/api/status")
                    .method(method)
                    .header("x-tachikoma-session", SESSION)
                    .body(Body::empty())
                    .unwrap(),
            );
        }
        requests.extend(CONNECTIONS.map(invocation));
        requests
    }

    async fn send(app: &Router, request: Request<Body>, expected: StatusCode) -> Response {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), expected);
        let headers = response.headers();
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers["referrer-policy"], "no-referrer");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert!(
            headers["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'")
        );
        assert!(!headers.contains_key(header::SET_COOKIE));
        response
    }

    async fn text(response: Response) -> String {
        String::from_utf8(
            to_bytes(response.into_body(), 65536)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap()
    }

    async fn success(app: &Router, request: Request<Body>) -> Value {
        let response = send(app, request, StatusCode::OK).await;
        serde_json::from_str(&text(response).await).unwrap()
    }

    async fn denied(app: &Router, request: Request<Body>) {
        let head = request.method() == Method::HEAD;
        let body = text(send(app, request, StatusCode::FORBIDDEN).await).await;
        if !(head && body.is_empty()) {
            assert_eq!(
                body,
                json!({"error": "This request is not from the local Tachikoma page."}).to_string()
            );
        }
    }

    fn session_request(host: &str, bootstrap: &str) -> Request<Body> {
        Request::builder()
            .uri("/api/session")
            .header("host", host)
            .header("x-tachikoma-bootstrap", bootstrap)
            .body(Body::empty())
            .unwrap()
    }

    async fn unlock(app: &Router, host: &str, bootstrap: &str) -> String {
        let result = success(app, session_request(host, bootstrap)).await;
        assert_eq!(result.as_object().unwrap().len(), 1);
        result["session"].as_str().unwrap().to_owned()
    }

    async fn owner_status(app: &Router, session: &str) -> Value {
        status_at(app, HOST, session).await
    }

    async fn status_at(app: &Router, host: &str, session: &str) -> Value {
        let request = Request::builder()
            .uri("/api/status")
            .header("host", host)
            .header("x-tachikoma-session", session)
            .body(Body::empty())
            .unwrap();
        success(app, request).await
    }

    async fn reject_header_variants(
        app: &Router,
        request: impl Fn() -> Request<Body>,
        name: &'static str,
        wrong: &[&str],
    ) {
        let mut missing = request();
        let value = missing.headers_mut().remove(name).unwrap();
        denied(app, missing).await;
        let mut duplicate = request();
        duplicate.headers_mut().append(name, value);
        denied(app, duplicate).await;
        for value in wrong {
            let mut invalid = request();
            invalid.headers_mut().insert(name, value.parse().unwrap());
            denied(app, invalid).await;
        }
    }

    #[tokio::test]
    async fn router_uses_one_canonical_loopback_authority_for_requests_and_oauth() {
        for (port, host, origin, other_host, other_origin) in [
            (80, "127.0.0.1", "http://127.0.0.1", HOST, ORIGIN),
            (3000, HOST, ORIGIN, "127.0.0.1", "http://127.0.0.1"),
        ] {
            let mock = MockOAuth::new().await;
            let app = build_router(
                provider_config(true),
                SocketAddr::from(([127, 0, 0, 1], port)),
                SecretString::new(BOOTSTRAP).unwrap(),
                Some(mock.auth.clone()),
            )
            .unwrap();
            let unlock_request = || session_request(host, BOOTSTRAP);
            let wrong_hosts = ["localhost", "example.test", "127.0.0.1:80", other_host];
            reject_header_variants(&app, unlock_request, "host", &wrong_hosts).await;
            reject_header_variants(&app, unlock_request, "x-tachikoma-bootstrap", &["wrong"]).await;
            let session = unlock(&app, host, BOOTSTRAP).await;
            let status = status_at(&app, host, &session).await;
            let csrf = status["csrf_token"].as_str().unwrap();
            let post = |path, body| action_at(host, origin, &session, csrf, path, body);
            let login = || post("/api/openai/login", json!({}));
            for (path, body) in [
                ("/api/openai/login", json!({})),
                (
                    "/api/invoke",
                    json!({"connection":"openai_api_key","prompt":"Hello"}),
                ),
            ] {
                let request = || post(path, body.clone());
                reject_header_variants(&app, request, "host", &wrong_hosts).await;
                reject_header_variants(
                    &app,
                    request,
                    "origin",
                    &[
                        "http://example.test",
                        "http://127.0.0.1:80",
                        other_origin,
                        &format!("https://{host}"),
                    ],
                )
                .await;
                reject_header_variants(&app, request, "x-tachikoma-session", &[BOOTSTRAP]).await;
                reject_header_variants(&app, request, "x-csrf-token", &["wrong"]).await;
            }
            assert!(!mock.has_pending_login().await);
            let result = success(&app, login()).await;
            let query: HashMap<_, _> = reqwest::Url::parse(result["url"].as_str().unwrap())
                .unwrap()
                .query_pairs()
                .into_owned()
                .collect();
            assert_eq!(query["redirect_uri"], format!("{origin}/auth/callback"));
            mock.data.lock().await.nonce = query["nonce"].clone();
            let callback = || {
                Request::builder()
                    .uri(format!(
                        "/auth/callback?state={}&code=fixture&client_id=oaiapp_test",
                        query["state"]
                    ))
                    .header("host", host)
                    .body(Body::empty())
                    .unwrap()
            };
            reject_header_variants(&app, callback, "host", &wrong_hosts).await;
            assert!(mock.has_pending_login().await);
            assert!(mock.data.lock().await.forms.is_empty());
            let response = send(&app, callback(), StatusCode::SEE_OTHER).await;
            assert_eq!(response.headers()[header::LOCATION], "/?login=complete");
            let data = mock.data.lock().await;
            assert_eq!(data.forms.len(), 1);
            assert_eq!(data.forms[0]["redirect_uri"], query["redirect_uri"]);
            assert!(data.model_auth.is_empty() && data.message_auth.is_empty());
        }
    }

    #[tokio::test]
    async fn public_assets_are_inert_and_unlock_is_scoped_to_one_launch() {
        let launch = |code: &str| {
            build_router(
                provider_config(true),
                HOST.parse().unwrap(),
                SecretString::new(code).unwrap(),
                None,
            )
            .unwrap()
        };
        let code = random_secret();
        let previous = launch(&code);
        let old_session = unlock(&previous, HOST, &code).await;
        let new_code = random_secret();
        let app = launch(&new_code);
        let session = unlock(&app, HOST, &new_code).await;
        assert!(session != old_session && session != new_code && code != new_code);
        let status = owner_status(&app, &session).await;
        let csrf = status["csrf_token"].as_str().unwrap();
        assert!(!csrf.is_empty());
        assert_eq!(status["preferred_connection"], Value::Null);
        assert_eq!(status["openai"]["api_key_present"], true);
        assert_eq!(status["anthropic"]["api_key_present"], true);
        for secret in [
            &new_code,
            &session,
            "private-openai-test-key",
            "private-anthropic-test-key",
        ] {
            assert!(!status.to_string().contains(secret));
        }
        for path in ["/", "/app.js", "/style.css"] {
            let request = local(path).body(Body::empty()).unwrap();
            let body = text(send(&app, request, StatusCode::OK).await).await;
            for secret in [
                &new_code,
                &session,
                csrf,
                "private-openai-test-key",
                "private-anthropic-test-key",
            ] {
                assert!(!body.contains(secret));
            }
        }
        for codes in [
            vec![],
            vec![""],
            vec!["wrong"],
            vec![&code],
            vec![&session],
            vec![&new_code, &new_code],
        ] {
            let mut request = local("/api/session");
            for code in codes {
                request = request.header("x-tachikoma-bootstrap", code);
            }
            denied(&app, request.body(Body::empty()).unwrap()).await;
        }
        denied(
            &app,
            local("/api/status")
                .header("x-tachikoma-session", old_session)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    }

    #[tokio::test]
    async fn forged_requests_cannot_read_status_or_start_billable_work() {
        let mock = MockOAuth::new().await;
        mock.login().await;
        let previous = build_router(
            provider_config(false),
            HOST.parse().unwrap(),
            SecretString::new(BOOTSTRAP).unwrap(),
            None,
        )
        .unwrap();
        let stale = unlock(&previous, HOST, BOOTSTRAP).await;
        for storage in [false, true] {
            let state = configured(&mock, storage);
            let app = router(state.clone());
            for sessions in [
                vec![],
                vec![""],
                vec!["wrong"],
                vec![BOOTSTRAP],
                vec![stale.as_str()],
                vec![SESSION, SESSION],
            ] {
                for mut request in account_requests() {
                    let headers = request.headers_mut();
                    headers.remove("x-tachikoma-session");
                    for session in &sessions {
                        headers.append("x-tachikoma-session", session.parse().unwrap());
                    }
                    denied(&app, request).await;
                }
            }
            assert_eq!(state.providers.restores.load(Ordering::Relaxed), 0);
        }
        assert!(!mock.has_pending_login().await);
        assert_eq!(mock.auth.access_token().await.unwrap(), "first-access");
        let data = mock.data.lock().await;
        assert!(data.revocations.is_empty());
        assert_eq!(data.forms.len(), 1);
        assert!(data.model_auth.is_empty() && data.message_auth.is_empty());
    }

    #[tokio::test]
    async fn owner_requests_still_require_exact_browser_headers_and_bounded_bodies() {
        let mock = MockOAuth::new().await;
        mock.login().await;
        let app = router(configured(&mock, true));
        for (name, valid, wrong, alternate) in [
            ("host", HOST, "localhost:3000", "127.0.0.1"),
            ("origin", ORIGIN, "https://evil.example", "http://127.0.0.1"),
            ("x-csrf-token", CSRF, "invalid", SESSION),
        ] {
            for values in [
                vec![],
                vec![""],
                vec![wrong],
                vec![alternate],
                vec!["null"],
                vec![valid, valid],
            ] {
                let mut requests = account_requests();
                requests.push(
                    local("/api/session")
                        .header("x-tachikoma-bootstrap", BOOTSTRAP)
                        .body(Body::empty())
                        .unwrap(),
                );
                for mut request in requests {
                    if name != "host" && request.method() != Method::POST {
                        continue;
                    }
                    request.headers_mut().remove(name);
                    for value in &values {
                        request.headers_mut().append(name, value.parse().unwrap());
                    }
                    denied(&app, request).await;
                }
            }
        }
        let oversized = action(
            "/api/invoke",
            json!({"connection": "openai_api_key", "prompt": "x".repeat(65536)}),
        );
        send(&app, oversized, StatusCode::PAYLOAD_TOO_LARGE).await;

        let data = mock.data.lock().await;
        assert!(data.model_auth.is_empty() && data.message_auth.is_empty());
        drop(data);
        for connection in CONNECTIONS {
            assert_eq!(
                success(&app, invocation(connection)).await["text"],
                "fixture reply"
            );
        }
        let data = mock.data.lock().await;
        assert_eq!(
            data.model_auth,
            ["Bearer private-openai-test-key", "Bearer first-access"]
        );
        assert_eq!(data.message_auth, ["Bearer private-anthropic-test-key"]);
    }

    #[tokio::test]
    async fn missing_configuration_and_invalid_callbacks_fail_locally() {
        let app = router(Arc::new(state(
            provider_config(false),
            Some(OpenAISubscription::empty_for_test()),
        )));
        for connection in CONNECTIONS {
            send(&app, invocation(connection), StatusCode::BAD_REQUEST).await;
        }
        check_callback(
            &app,
            "code=private-code&state=forged-state",
            "/?login=failed",
        )
        .await;
    }

    async fn check_callback(app: &Router, query: &str, location: &str) {
        let request = local(&format!("/auth/callback?{query}"))
            .body(Body::empty())
            .unwrap();
        let response = send(app, request, StatusCode::SEE_OTHER).await;
        assert_eq!(response.headers()[header::LOCATION], location);
        assert!(text(response).await.is_empty());
    }

    async fn begin_login(app: &Router, mock: &MockOAuth) -> HashMap<String, String> {
        // Even a grant that now requires sign-in can still be in the store.
        let mut secrets = mock.saved_login_secrets().await;
        if mock.auth.status().await.connected {
            assert!(!secrets.is_empty());
        }
        let response = send(app, action("/api/openai/login", json!({})), StatusCode::OK).await;
        let headers = response.headers().clone();
        let body = text(response).await;
        let result: Value = serde_json::from_str(&body).unwrap();
        let url = result["url"].as_str().unwrap();
        assert_eq!(result, json!({"url": url}));
        secrets.push(mock.pending_verifier().await);
        secrets.extend(
            [
                BOOTSTRAP,
                SESSION,
                CSRF,
                "id_token",
                "code_verifier",
                "private-openai-test-key",
                "private-anthropic-test-key",
            ]
            .map(str::to_owned),
        );
        for secret in &secrets {
            assert!(!body.contains(secret) && !url.contains(secret));
            assert!(
                headers
                    .values()
                    .all(|value| !value.to_str().unwrap().contains(secret))
            );
        }
        let url = reqwest::Url::parse(url).unwrap();
        assert_eq!(
            url.as_str().split_once('?').unwrap().0,
            format!("{}/authorize", mock.base)
        );
        assert!(url.fragment().is_none());
        let mut query = HashMap::new();
        for (name, value) in url.query_pairs().into_owned() {
            assert!(matches!(
                name.as_str(),
                "client_id"
                    | "ext_agent_host_id"
                    | "response_type"
                    | "redirect_uri"
                    | "scope"
                    | "resource"
                    | "state"
                    | "nonce"
                    | "code_challenge_method"
                    | "code_challenge"
                    | "agent_name_hint"
                    | "prompt"
            ));
            assert!(!secrets.iter().any(|secret| value.contains(secret)));
            assert!(query.insert(name, value).is_none());
        }
        assert_eq!(query["response_type"], "code");
        assert!(
            query["scope"]
                .split_whitespace()
                .any(|scope| scope == "email")
        );
        assert_eq!(query["resource"], "https://api.openai.com/v1");
        assert_eq!(query["redirect_uri"], format!("{ORIGIN}/auth/callback"));
        assert_eq!(query["code_challenge_method"], "S256");
        mock.data.lock().await.nonce = query["nonce"].clone();
        query
    }

    #[tokio::test]
    async fn only_an_owner_started_login_can_complete_and_callback_does_not_unlock() {
        let mock = MockOAuth::new().await;
        let app = router(configured(&mock, true));
        let session = unlock(&app, HOST, BOOTSTRAP).await;
        assert_eq!(session, SESSION);
        assert_eq!(owner_status(&app, &session).await["csrf_token"], CSRF);

        let expired = begin_login(&app, &mock).await;
        mock.expire_login().await;
        check_callback(
            &app,
            &format!(
                "code=expired&state={}&client_id=oaiapp_test",
                expired["state"]
            ),
            "/?login=failed",
        )
        .await;
        let mut previous = expired;
        // Reauthorize once with full permission, then again after a limited grant.
        for (i, client) in ["dynamic_agent_client", "oaiapp_test", "oaiapp_test"]
            .iter()
            .enumerate()
        {
            let query = begin_login(&app, &mock).await;
            assert_eq!(query["client_id"], *client);
            assert_eq!(query["ext_agent_host_id"], previous["ext_agent_host_id"]);
            assert_eq!(
                query.get("agent_name_hint").map(String::as_str),
                (i == 0).then_some("Tachikoma")
            );
            assert_eq!(
                query.get("prompt").map(String::as_str),
                (i == 2).then_some("consent")
            );
            for key in ["state", "nonce", "code_challenge"] {
                assert_ne!(query[key], previous[key]);
            }
            mock.data.lock().await.limited_scope = i == 1;
            for invalid in ["code=missing", "code=mismatch&state=forged"] {
                check_callback(&app, invalid, "/?login=failed").await;
            }
            assert_eq!(mock.data.lock().await.forms.len(), i);
            let mut callback = format!("code=private-code&state={}", query["state"]);
            if i == 0 {
                callback.push_str("&client_id=oaiapp_test");
            }
            check_callback(&app, &callback, "/?login=complete").await;
            check_callback(&app, &callback, "/?login=failed").await;
            let data = mock.data.lock().await;
            assert_eq!(data.forms.len(), i + 1);
            let form = &data.forms[i];
            assert_eq!(form["code"], "private-code");
            assert_eq!(form["client_id"], "oaiapp_test");
            assert_eq!(form["redirect_uri"], query["redirect_uri"]);
            assert_eq!(
                URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes())),
                query["code_challenge"]
            );
            assert!(
                !query
                    .values()
                    .any(|value| value.contains(&form["code_verifier"]))
            );
            drop(data);
            denied(&app, local("/api/status").body(Body::empty()).unwrap()).await;
            let status = owner_status(&app, &session).await;
            assert_eq!(
                status["openai"]["subscription"]["email"],
                "person@example.test"
            );
            assert_eq!(status["openai"]["subscription"]["connected"], true);
            assert_eq!(
                status["openai"]["subscription"]["plan_usage_enabled"],
                i != 1
            );
            previous = query;
        }
        let result = success(&app, action("/api/openai/disconnect", json!({}))).await;
        assert_eq!(result["disconnected"], true);
        assert_eq!(mock.data.lock().await.revocations, ["first-refresh"]);
        assert_eq!(
            owner_status(&app, &session).await["openai"]["subscription"]["connected"],
            false
        );
    }

    #[tokio::test]
    async fn status_retains_each_configured_preference_without_inferring_billing_from_keys() {
        for (provider, name) in [
            (None, None),
            (Some(ProviderKind::OpenAI), Some("openai")),
            (Some(ProviderKind::Anthropic), Some("anthropic")),
        ] {
            for (auth, method, openai_connection) in [
                (None, None, None),
                (
                    Some(OpenAIAuthMode::ApiKey),
                    Some("api_key"),
                    Some("openai_api_key"),
                ),
                (
                    Some(OpenAIAuthMode::Subscription),
                    Some("subscription"),
                    Some("openai_subscription"),
                ),
            ] {
                let mut config = provider_config(true);
                config.preferred_provider = provider;
                config.openai.preferred_auth = auth;
                let app = router(Arc::new(state(config, None)));
                let status = owner_status(&app, SESSION).await;
                assert_eq!(status.get("preferred_provider"), Some(&json!(name)));
                assert_eq!(status["openai"].get("preferred_auth"), Some(&json!(method)));
                assert_eq!(status["openai"]["api_key_present"], true);
                assert_eq!(status["anthropic"]["api_key_present"], true);
                let connection = match provider {
                    Some(ProviderKind::Anthropic) => Some("anthropic_api_key"),
                    Some(ProviderKind::OpenAI) => openai_connection,
                    None => None,
                };
                assert_eq!(status.get("preferred_connection"), Some(&json!(connection)));
            }
        }
    }

    async fn assert_invoke_store_failure(app: &Router) {
        let response = send(
            app,
            invocation("openai_subscription"),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
        let body: Value = serde_json::from_str(&text(response).await).unwrap();
        assert_eq!(body["error"], AuthError::StorageUnavailable.to_string());
        assert_eq!(body["code"], "credential_store_unavailable");
    }

    #[tokio::test]
    async fn failed_login_callback_reports_unsaved_authorization_until_retry() {
        let mock = MockOAuth::new().await;
        mock.data.lock().await.limited_scope = true;
        mock.login().await;
        mock.data.lock().await.limited_scope = false;
        let app = router(configured(&mock, true));
        let attempt = begin_login(&app, &mock).await;
        mock.fail_writes(true);
        check_callback(
            &app,
            &format!("code=test&state={}", attempt["state"]),
            "/?login=failed",
        )
        .await;
        let status = owner_status(&app, SESSION).await;
        let openai = &status["openai"];
        assert_eq!(openai["subscription"]["pending_write"], "save");
        assert_eq!(openai["subscription"]["plan_usage_enabled"], false);
        assert!(
            openai["subscription_error"]
                .as_str()
                .unwrap()
                .contains("sign in again")
        );
        assert_invoke_store_failure(&app).await;
        assert!(mock.data.lock().await.model_auth.is_empty());

        mock.fail_writes(false);
        let retry = begin_login(&app, &mock).await;
        check_callback(
            &app,
            &format!("code=retry&state={}", retry["state"]),
            "/?login=complete",
        )
        .await;
        let status = owner_status(&app, SESSION).await;
        assert!(status["openai"]["subscription_error"].is_null());
        assert!(status["openai"]["subscription"]["pending_write"].is_null());
        assert_eq!(status["openai"]["subscription"]["plan_usage_enabled"], true);
        success(&app, invocation("openai_subscription")).await;
        assert_eq!(mock.data.lock().await.model_auth, ["Bearer first-access"]);

        // Even the pre-redirect write can fail on an already connected tab.
        mock.fail_writes(true);
        send(
            &app,
            action("/api/openai/login", json!({})),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
        assert!(!mock.has_pending_login().await);
        let status = owner_status(&app, SESSION).await;
        assert_eq!(status["openai"]["subscription"]["pending_write"], "save");
        assert_eq!(
            status["openai"]["subscription"]["plan_usage_enabled"],
            false
        );
    }

    #[tokio::test]
    async fn disconnect_reports_local_failure_before_any_remote_warning() {
        for fail_revocation in [false, true] {
            for fail_removal in [false, true] {
                let mock = MockOAuth::new().await;
                mock.login().await;
                mock.data.lock().await.fail_revocation = fail_revocation;
                let app = router(configured(&mock, true));
                let disconnect = || action("/api/openai/disconnect", json!({}));
                if fail_removal {
                    mock.fail_writes(true);
                    let response = send(&app, disconnect(), StatusCode::SERVICE_UNAVAILABLE).await;
                    assert_eq!(
                        text(response).await,
                        json!({"error": AuthError::StorageUnavailable.to_string()}).to_string()
                    );
                    // Another tab may still have a ready subscription selected.
                    assert_invoke_store_failure(&app).await;
                    let status = owner_status(&app, SESSION).await;
                    let openai = &status["openai"];
                    assert_eq!(openai["subscription"]["pending_write"], "disconnect");
                    assert_eq!(openai["subscription"]["can_disconnect"], true);
                    assert_eq!(openai["subscription"]["plan_usage_enabled"], false);
                    assert!(
                        openai["subscription_error"]
                            .as_str()
                            .unwrap()
                            .contains("retry Disconnect")
                    );
                    assert!(!status.to_string().contains("Signed out locally"));
                    mock.fail_writes(false);
                }
                if fail_revocation {
                    let response = send(&app, disconnect(), StatusCode::SERVICE_UNAVAILABLE).await;
                    assert_eq!(
                        text(response).await,
                        json!({"error": AuthError::RemoteRevocationUnconfirmed.to_string()})
                            .to_string()
                    );
                } else {
                    assert_eq!(success(&app, disconnect()).await["disconnected"], true);
                }
                let status = owner_status(&app, SESSION).await;
                assert_eq!(status["openai"]["subscription"]["connected"], false);
                assert_eq!(status["openai"]["subscription"]["can_disconnect"], false);
                assert!(status["openai"]["subscription"]["pending_write"].is_null());
                assert!(status["openai"]["subscription_error"].is_null());
                assert_eq!(mock.data.lock().await.revocations, ["first-refresh"]);
            }
        }
    }

    #[tokio::test]
    async fn invoke_reports_a_failed_rotation_save_without_sending_the_prompt() {
        let mock = MockOAuth::new().await;
        mock.login().await;
        mock.expire().await;
        let app = router(configured(&mock, true));
        let status = owner_status(&app, SESSION).await;
        assert_eq!(status["openai"]["subscription"]["plan_usage_enabled"], true);
        mock.fail_writes_during_refresh(mock.store(), assert_invoke_store_failure(&app))
            .await;
        let status = owner_status(&app, SESSION).await;
        let account = &status["openai"]["subscription"];
        assert_eq!(account["pending_write"], "save");
        assert_eq!(account["plan_usage_enabled"], false);
        assert!(mock.data.lock().await.model_auth.is_empty());

        mock.fail_writes(false);
        success(&app, invocation("openai_subscription")).await;
        let data = mock.data.lock().await;
        assert_eq!(data.forms.len(), 2); // One sign-in and one rotation.
        assert_eq!(data.model_auth, ["Bearer refreshed-access"]);
    }

    #[tokio::test]
    async fn a_grant_without_refresh_requires_sign_in_only_inside_the_refresh_window() {
        let mock = MockOAuth::new().await;
        mock.data.lock().await.access_only_expires_in = Some(30);
        let initial = mock.login().await;
        let app = router(configured(&mock, true));
        let invoke = || invocation("openai_subscription");
        let response = send(&app, invoke(), StatusCode::UNAUTHORIZED).await;
        assert_eq!(
            text(response).await,
            json!({"error": AuthError::SignInRequired.to_string()}).to_string()
        );
        let status = owner_status(&app, SESSION).await;
        let account = &status["openai"]["subscription"];
        assert_eq!(account["connected"], false);
        assert_eq!(account["plan_usage_enabled"], false);
        assert!(!mock.saved_login_secrets().await.is_empty());
        assert_eq!(account["can_disconnect"], true);
        assert_eq!(account["email"], "person@example.test");
        assert!(account["pending_write"].is_null());
        assert!(mock.data.lock().await.model_auth.is_empty());

        mock.data.lock().await.access_only_expires_in = Some(3600);
        let retry = begin_login(&app, &mock).await;
        assert_eq!(retry["client_id"], "oaiapp_test");
        assert_eq!(retry["ext_agent_host_id"], initial["ext_agent_host_id"]);
        check_callback(
            &app,
            &format!("code=retry&state={}", retry["state"]),
            "/?login=complete",
        )
        .await;
        let status = owner_status(&app, SESSION).await;
        assert_eq!(status["openai"]["subscription"]["plan_usage_enabled"], true);
        assert_eq!(status["openai"]["subscription"]["can_disconnect"], true);
        success(&app, invoke()).await;
        let data = mock.data.lock().await;
        assert_eq!(data.forms.len(), 2);
        assert_eq!(data.model_auth, ["Bearer first-access"]);
    }

    #[tokio::test]
    async fn subscription_auth_loss_and_temporary_outages_keep_distinct_http_statuses() {
        let mock = MockOAuth::new().await;
        mock.login().await;
        mock.expire().await;
        let app = router(configured(&mock, true));
        let invoke = || invocation("openai_subscription");
        mock.data.lock().await.refresh_error =
            Some((StatusCode::SERVICE_UNAVAILABLE, "temporary".into()));
        let response = send(&app, invoke(), StatusCode::SERVICE_UNAVAILABLE).await;
        assert_eq!(
            text(response).await,
            json!({"error": AuthError::ProviderUnavailable.to_string()}).to_string()
        );
        let status = owner_status(&app, SESSION).await;
        assert_eq!(status["openai"]["subscription"]["plan_usage_enabled"], true);
        mock.data.lock().await.refresh_error =
            Some((StatusCode::BAD_REQUEST, "invalid_grant".into()));
        send(&app, invoke(), StatusCode::UNAUTHORIZED).await;
        let status = owner_status(&app, SESSION).await;
        assert_eq!(status["openai"]["subscription"]["connected"], false);
        assert_eq!(status["openai"]["subscription"]["can_disconnect"], false);
        mock.login().await;
        mock.expire().await;
        {
            let mut data = mock.data.lock().await;
            data.refresh_error = None;
            data.limited_scope = true;
        }
        send(&app, invoke(), StatusCode::UNAUTHORIZED).await;
        let status = owner_status(&app, SESSION).await;
        assert_eq!(status["openai"]["subscription"]["connected"], true);
        assert_eq!(
            status["openai"]["subscription"]["plan_usage_enabled"],
            false
        );
        let review = begin_login(&app, &mock).await;
        assert_eq!(review["prompt"], "consent");
        assert!(mock.data.lock().await.model_auth.is_empty());
    }

    #[tokio::test]
    async fn only_the_selected_provider_is_billed_even_when_storage_is_unavailable() {
        for storage in [true, false] {
            let mock = MockOAuth::new().await;
            if storage {
                mock.login().await;
            }
            let app = router(configured(&mock, storage));
            let session = unlock(&app, HOST, BOOTSTRAP).await;
            assert_eq!(session, SESSION);
            let status = owner_status(&app, &session).await;
            assert_eq!(status["csrf_token"], CSRF);
            assert_eq!(status["openai"]["subscription_error"].is_null(), storage);
            for connection in CONNECTIONS {
                if !storage && connection == "openai_subscription" {
                    assert_invoke_store_failure(&app).await;
                } else {
                    assert_eq!(
                        success(&app, invocation(connection)).await["text"],
                        "fixture reply"
                    );
                }
            }
            let data = mock.data.lock().await;
            assert_eq!(data.message_auth, ["Bearer private-anthropic-test-key"]);
            let mut expected = vec!["Bearer private-openai-test-key"];
            if storage {
                expected.push("Bearer first-access");
            }
            assert_eq!(data.model_auth, expected);
        }
    }

    #[tokio::test]
    async fn configured_capabilities_reach_every_connection() {
        let mut config = provider_config(true);
        config.openai.model = Some("image-model".into());
        config.anthropic.model = Some("image-model".into());
        // Bounds any accidental network attempt; the check must fail before one.
        config.retry = RetryConfig {
            max_retries: 0,
            initial_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(1),
            timeout: Duration::from_secs(1),
        };
        config.capabilities = ModelCapabilities::parse(
            r#"{"anthropic": {"default": {"input": ["text"], "output": ["image"]}, "models": {}},
                "openai": {"default": {"input": ["text"], "output": ["image"]}, "models": {}}}"#,
        )
        .unwrap();
        let app = router(Arc::new(state(
            config,
            Some(OpenAISubscription::empty_for_test()),
        )));
        for connection in CONNECTIONS {
            let response = send(&app, invocation(connection), StatusCode::BAD_REQUEST).await;
            let body: Value = serde_json::from_str(&text(response).await).unwrap();
            assert_eq!(
                body["error"],
                "The selected model is not configured for text input and output, which core requires.",
                "{connection}"
            );
        }
    }
}
