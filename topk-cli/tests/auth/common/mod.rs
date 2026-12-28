use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::{header, StatusCode};
use axum::routing::post;
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use clap::{Args, Command, FromArgMatches};
use futures::FutureExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use test_context::AsyncTestContext;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::time::timeout;
use url::Url;

use topk::auth::{Auth, OAuthConfig};
use topk::config::{Args as ConfigArgs, Config};
use topk::host::Host;

/// An unsigned JWT with the claims `{"sub":"user","exp":4102444800}`.
pub const ACCESS_TOKEN: &str = "e30.eyJzdWIiOiJ1c2VyIiwiZXhwIjo0MTAyNDQ0ODAwfQ.e30";

pub fn host() -> Host {
    Host {
        host: "topk.test".into(),
        https: true,
    }
}

pub fn oauth() -> OAuthConfig {
    OAuthConfig {
        issuer: "https://tenant.test/".parse().unwrap(),
        client_id: "test-client".into(),
        audience: "https://api.test".into(),
    }
}

pub struct AuthTestContext {
    pub dir: TempDir,
    pub server: Server,
}

impl AsyncTestContext for AuthTestContext {
    async fn setup() -> Self {
        Self {
            dir: TempDir::new().unwrap(),
            server: Server::new().await,
        }
    }
}

pub struct Server {
    pub url: Url,
    pub requests: mpsc::Receiver<String>,
    pub replies: mpsc::Sender<(u16, String)>,
    pub revocations: mpsc::Receiver<String>,
    pub revoke_status: Arc<AtomicU16>,
    _shutdown: oneshot::Sender<()>,
}

impl Server {
    pub async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let (requests_tx, requests) = mpsc::channel(32);
        let (replies, replies_rx) = mpsc::channel::<(u16, String)>(32);
        let replies_rx = Arc::new(Mutex::new(replies_rx));
        let (revocations_tx, revocations) = mpsc::channel(32);
        let revoke_status = Arc::new(AtomicU16::new(200));
        let status = revoke_status.clone();
        let revoke = post(move |body: String| {
            let revocations_tx = revocations_tx.clone();
            let status = status.clone();
            async move {
                revocations_tx.send(body).await.unwrap();
                StatusCode::from_u16(status.load(Ordering::Relaxed)).unwrap()
            }
        });
        let app = Router::new().route("/oauth/revoke", revoke).route(
            "/oauth/token",
            post(move |body: String| {
                let requests_tx = requests_tx.clone();
                let replies_rx = replies_rx.clone();
                async move {
                    let mut replies_rx = replies_rx.lock().await;
                    requests_tx.send(body).await.unwrap();
                    let (status, body) = replies_rx.recv().await.unwrap_or((503, String::new()));
                    (
                        StatusCode::from_u16(status).unwrap(),
                        [(header::CONTENT_TYPE, "application/json")],
                        body,
                    )
                }
            }),
        );
        let app = app.clone().nest("/tenant", app);
        let (shutdown, stopped) = oneshot::channel::<()>();
        tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            url,
            requests,
            replies,
            revocations,
            revoke_status,
            _shutdown: shutdown,
        }
    }

    pub fn config(&self) -> OAuthConfig {
        OAuthConfig {
            issuer: self.url.clone(),
            ..oauth()
        }
    }

    pub fn auth(&self, config_dir: &Path) -> Auth {
        Auth::new(config_with(host(), self.config(), config_dir.to_owned())).unwrap()
    }

    pub async fn reply(&self, status: u16, body: Value) {
        self.replies.send((status, body.to_string())).await.unwrap();
    }

    pub async fn request(&mut self) -> String {
        timeout(Duration::from_secs(5), self.requests.recv())
            .await
            .unwrap()
            .unwrap()
    }
}

pub async fn seed(auth: &Auth) {
    let login = auth.browser_login(&[0]).await.unwrap();
    let params: HashMap<_, _> = login.url().query_pairs().into_owned().collect();
    let mut callback = Url::parse(&params["redirect_uri"]).unwrap();
    callback
        .query_pairs_mut()
        .append_pair("code", "initial")
        .append_pair("state", &params["state"]);
    let (result, page) = tokio::join!(login.finish(), reqwest::get(callback));
    result.unwrap();
    assert!(page.unwrap().text().await.unwrap().contains("Logged in"));
}

pub fn jwt(sub: &str) -> String {
    let claims = json!({"sub": sub, "exp": 4102444800u64}).to_string();
    format!("e30.{}.e30", URL_SAFE_NO_PAD.encode(claims))
}

pub fn response(expires_in: u64, refresh: Option<&str>) -> Value {
    json!({"token_type": "Bearer", "access_token": ACCESS_TOKEN, "refresh_token": refresh, "expires_in": expires_in})
}

/// The config for the test host and login settings.
pub fn test_config(dir: &Path) -> Config {
    config_with(host(), oauth(), dir.to_owned())
}

/// The config for `host` with these login settings given as flags.
pub fn config_with(host: Host, oauth: OAuthConfig, dir: PathBuf) -> Config {
    let args = args(&[
        "test",
        "--host",
        &host.host,
        "--https",
        &host.https.to_string(),
        "--auth-issuer",
        oauth.issuer.as_str(),
        "--auth-client-id",
        &oauth.client_id,
        "--auth-audience",
        &oauth.audience,
    ]);
    // Nothing is fetched when the login settings are given.
    Config::load(args, dir).now_or_never().unwrap().unwrap()
}

pub fn args(args: &[&str]) -> ConfigArgs {
    let matches = ConfigArgs::augment_args(Command::new("test"))
        .mut_args(|arg| arg.env(None::<&str>))
        .get_matches_from(args);
    ConfigArgs::from_arg_matches(&matches).unwrap()
}

pub fn tenant_dir(config_dir: &Path, issuer: &Url) -> PathBuf {
    config_dir
        .join("profiles/default/tenants")
        .join(format!("{:x}", Sha256::digest(issuer.as_str().as_bytes())))
}

pub fn session_dir(config_dir: &Path, issuer: &Url, host: &Host) -> PathBuf {
    tenant_dir(config_dir, issuer)
        .join("hosts")
        .join(host.session_key())
}
