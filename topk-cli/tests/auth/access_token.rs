#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use rstest::rstest;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::time::timeout;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::transport::{Endpoint, Server};
use tonic::{Request, Response, Status};

use topk::auth::{Auth, OAuthConfig};
use topk::client::{AccessTokenProvider, Error as ClientError, ManagementClient};
use topk::host::Host;
use topk::management::proto::data_plane_service_server::{
    DataPlaneService, DataPlaneServiceServer,
};
use topk::management::proto::region_service_server::{RegionService, RegionServiceServer};
use topk::management::proto::{
    ListRegionsRequest, ListRegionsResponse, MintAccessTokenRequest, MintAccessTokenResponse,
};
use topk::ProjectId;
use topk_rs::proto::v1::data::write_service_server::{WriteService, WriteServiceServer};
use topk_rs::proto::v1::data::{
    DeleteDocumentsRequest, DeleteDocumentsResponse, UpdateDocumentsRequest,
    UpdateDocumentsResponse, UpsertDocumentsRequest, UpsertDocumentsResponse,
};
use topk_rs::{doc, Client, ClientConfig, Error};

use super::common::{
    config_with, host, jwt, response, seed, session_dir, tenant_dir, Server as OAuthServer,
    ACCESS_TOKEN,
};

type Reply = Result<MintAccessTokenResponse, Status>;

fn access_token(
    endpoint: Endpoint,
    config: &OAuthConfig,
    config_dir: &Path,
    project: &str,
) -> AccessTokenProvider {
    let config = config_with(host(), config.clone(), config_dir.to_owned());
    AccessTokenProvider::new(
        ManagementClient::connect(endpoint, Auth::new(config.clone()).unwrap()),
        config,
        project.parse().unwrap(),
    )
}

struct Service {
    requests: mpsc::UnboundedSender<(String, String)>,
    replies: Mutex<mpsc::UnboundedReceiver<oneshot::Receiver<Reply>>>,
}

#[tonic::async_trait]
impl DataPlaneService for Service {
    async fn mint_access_token(
        &self,
        request: Request<MintAccessTokenRequest>,
    ) -> Result<Response<MintAccessTokenResponse>, Status> {
        let bearer = request
            .metadata()
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        self.requests
            .send((request.into_inner().project_id, bearer))
            .unwrap();
        let reply = self
            .replies
            .lock()
            .await
            .recv()
            .await
            .ok_or_else(|| Status::unavailable("test server stopped"))?;
        reply
            .await
            .unwrap_or_else(|_| Err(Status::unavailable("test reply dropped")))
            .map(Response::new)
    }
}

#[tonic::async_trait]
impl RegionService for Service {
    async fn list_regions(
        &self,
        request: Request<ListRegionsRequest>,
    ) -> Result<Response<ListRegionsResponse>, Status> {
        assert_eq!(
            request.metadata().get("authorization").unwrap(),
            format!("Bearer {ACCESS_TOKEN}").as_str()
        );
        Ok(Response::new(ListRegionsResponse::default()))
    }
}

#[tonic::async_trait]
impl WriteService for Service {
    async fn upsert_documents(
        &self,
        request: Request<UpsertDocumentsRequest>,
    ) -> Result<Response<UpsertDocumentsResponse>, Status> {
        assert_eq!(
            request.get_ref().docs,
            vec![doc!("_id" => "one", "title" => "Book")]
        );
        self.requests
            .send((
                request
                    .metadata()
                    .get("x-topk-collection")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .into(),
                request
                    .metadata()
                    .get("authorization")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .into(),
            ))
            .unwrap();
        Ok(Response::new(UpsertDocumentsResponse { lsn: "1".into() }))
    }
    async fn update_documents(
        &self,
        _: Request<UpdateDocumentsRequest>,
    ) -> Result<Response<UpdateDocumentsResponse>, Status> {
        Err(Status::unimplemented("unused"))
    }
    async fn delete_documents(
        &self,
        _: Request<DeleteDocumentsRequest>,
    ) -> Result<Response<DeleteDocumentsResponse>, Status> {
        Err(Status::unimplemented("unused"))
    }
}

struct Fixture {
    oauth: OAuthServer,
    dir: TempDir,
    endpoint: Endpoint,
    requests: mpsc::UnboundedReceiver<(String, String)>,
    replies: mpsc::UnboundedSender<oneshot::Receiver<Reply>>,
    _shutdown: oneshot::Sender<()>,
}

impl Fixture {
    async fn new() -> Self {
        let oauth = OAuthServer::new().await;
        let dir = TempDir::new().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint =
            Endpoint::from_shared(format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let (requests_tx, requests) = mpsc::unbounded_channel();
        let (replies, replies_rx) = mpsc::unbounded_channel();
        let (shutdown, stopped) = oneshot::channel();
        tokio::spawn(async move {
            let service = Arc::new(Service {
                requests: requests_tx,
                replies: Mutex::new(replies_rx),
            });
            Server::builder()
                .add_service(DataPlaneServiceServer::from_arc(service.clone()))
                .add_service(RegionServiceServer::from_arc(service.clone()))
                .add_service(WriteServiceServer::from_arc(service))
                .serve_with_incoming_shutdown(TcpListenerStream::new(listener), async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            oauth,
            dir,
            endpoint,
            requests,
            replies,
            _shutdown: shutdown,
        }
    }

    async fn login(&mut self, expires_in: u64) {
        self.oauth
            .reply(200, response(expires_in, Some("refresh")))
            .await;
        seed(&self.oauth.auth(self.dir.path())).await;
        self.oauth.request().await;
    }

    fn provider(&self, project: &str) -> Arc<AccessTokenProvider> {
        Arc::new(access_token(
            self.endpoint.clone(),
            &self.oauth.config(),
            self.dir.path(),
            project,
        ))
    }

    fn pending_reply(&self) -> oneshot::Sender<Reply> {
        let (sender, receiver) = oneshot::channel();
        self.replies.send(receiver).unwrap();
        sender
    }

    fn reply(&self, token: &str, seconds: i64) {
        self.pending_reply()
            .send(Ok(MintAccessTokenResponse {
                token: token.into(),
                expires_at: Utc::now().timestamp() + seconds,
            }))
            .unwrap();
    }

    fn credentials(&self) -> toml::Table {
        toml::from_str(
            &std::fs::read_to_string(
                session_dir(self.dir.path(), &self.oauth.url, &host()).join("credentials.toml"),
            )
            .unwrap(),
        )
        .unwrap()
    }

    fn token_path(&self, project: &str) -> PathBuf {
        self.projects_dir()
            .join("tokens")
            .join(format!("{project}.toml"))
    }

    fn lock_path(&self, project: &str) -> PathBuf {
        self.projects_dir()
            .join("locks")
            .join(format!("{project}.lock"))
    }

    fn projects_dir(&self) -> PathBuf {
        session_dir(self.dir.path(), &self.oauth.url, &host()).join("projects")
    }

    async fn request(&mut self, project: &str) {
        assert_eq!(
            timeout(Duration::from_secs(5), self.requests.recv())
                .await
                .unwrap()
                .unwrap(),
            (project.into(), format!("Bearer {ACCESS_TOKEN}"))
        );
    }
}

#[rstest]
#[case::other_host("other.test", true)]
#[case::other_scheme("topk.test", false)]
#[case::other_port("topk.test:8443", true)]
#[tokio::test]
async fn another_host_with_the_same_issuer_starts_logged_out(
    #[case] name: &str,
    #[case] https: bool,
) {
    let mut ctx = Fixture::new().await;
    ctx.login(3600).await;
    ctx.reply("minted", 3600);
    ctx.provider("p1").token().await.unwrap();
    ctx.request("p1").await;

    let other = config_with(
        Host {
            host: name.into(),
            https,
        },
        ctx.oauth.config(),
        ctx.dir.path().to_owned(),
    );
    assert!(other.access_tokens().load("p1").unwrap().is_none());
    let auth = Auth::new(other).unwrap();
    assert!(auth
        .access_token()
        .await
        .unwrap_err()
        .to_string()
        .contains("not logged in"));
    auth.logout().await.unwrap();

    assert_eq!(
        ctx.oauth.auth(ctx.dir.path()).access_token().await.unwrap(),
        ACCESS_TOKEN
    );
    let config = config_with(host(), ctx.oauth.config(), ctx.dir.path().to_owned());
    assert_eq!(
        config.access_tokens().load("p1").unwrap().unwrap().token,
        "minted"
    );
}

#[rstest]
#[case::login(true)]
#[case::logout(false)]
#[tokio::test]
async fn legacy_session_is_ignored_and_cleaned_up(#[case] login: bool) {
    let mut ctx = Fixture::new().await;
    ctx.login(3600).await;
    ctx.reply("legacy", 3600);
    ctx.provider("p1").token().await.unwrap();
    ctx.request("p1").await;

    // Recreate the issuer-only layout used by older CLI versions.
    let tenant = tenant_dir(ctx.dir.path(), &ctx.oauth.url);
    let session = session_dir(ctx.dir.path(), &ctx.oauth.url, &host());
    for name in ["credentials.toml", "session.lock", "projects"] {
        std::fs::rename(session.join(name), tenant.join(name)).unwrap();
    }
    let config = config_with(host(), ctx.oauth.config(), ctx.dir.path().to_owned());
    assert!(config.session().await.unwrap().load().unwrap().is_none());
    assert!(config.access_tokens().load("p1").unwrap().is_none());

    if login {
        ctx.login(3600).await;
        assert_eq!(
            ctx.oauth.auth(ctx.dir.path()).access_token().await.unwrap(),
            ACCESS_TOKEN
        );
    } else {
        let auth = Auth::new(config).unwrap();
        let lock = std::fs::File::open(tenant.join("session.lock")).unwrap();
        lock.lock().unwrap();
        assert!(timeout(Duration::from_millis(100), auth.logout())
            .await
            .is_err());
        assert!(tenant.join("credentials.toml").exists());
        assert!(tenant.join("projects/tokens/p1.toml").exists());
        drop(lock);
        auth.logout().await.unwrap();
    }
    assert!(!tenant.join("credentials.toml").exists());
    assert!(!tenant.join("projects/tokens").exists());
    assert!(tenant.join("session.lock").exists());
    assert!(tenant.join("projects/locks/p1.lock").exists());
    assert!(ctx.oauth.revocations.try_recv().is_err());
}

#[tokio::test]
async fn cache_mints_once_and_renews_early() {
    let mut ctx = Fixture::new().await;
    ctx.login(3600).await;
    let credentials_path =
        session_dir(ctx.dir.path(), &ctx.oauth.url, &host()).join("credentials.toml");
    let credentials = std::fs::read(&credentials_path).unwrap();
    ctx.reply("one", 3600);
    let jobs: Vec<_> = (0..12)
        .map(|_| {
            let provider = ctx.provider("p1");
            tokio::spawn(async move { provider.token().await.unwrap().token })
        })
        .collect();
    for job in jobs {
        assert_eq!(job.await.unwrap(), "one");
    }
    ctx.request("p1").await;
    ctx.reply("early", 59);
    assert_eq!(ctx.provider("p2").token().await.unwrap().token, "early");
    ctx.request("p2").await;
    ctx.reply("renewed", 3600);
    assert_eq!(ctx.provider("p2").token().await.unwrap().token, "renewed");
    ctx.request("p2").await;
    assert_eq!(ctx.provider("p1").token().await.unwrap().token, "one");
    assert_eq!(ctx.provider("p2").token().await.unwrap().token, "renewed");
    assert!(ctx.requests.try_recv().is_err());
    assert!(ctx.oauth.requests.try_recv().is_err());
    assert_eq!(std::fs::read(&credentials_path).unwrap(), credentials);
    #[cfg(unix)]
    {
        assert_eq!(
            std::fs::metadata(ctx.token_path("p2"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

// Child process exercises the public provider using the parent's logged-in session.
#[tokio::test]
async fn mint_child() {
    let Ok(dir) = std::env::var("TOPK_TEST_TOKEN_DIR") else {
        return;
    };
    let config = OAuthConfig {
        issuer: std::env::var("TOPK_TEST_TOKEN_ISSUER")
            .unwrap()
            .parse()
            .unwrap(),
        client_id: "test-client".into(),
        audience: "https://api.test".into(),
    };
    let provider = access_token(
        Endpoint::from_shared(std::env::var("TOPK_TEST_TOKEN_ENDPOINT").unwrap()).unwrap(),
        &config,
        Path::new(&dir),
        "p1",
    );
    assert_eq!(provider.token().await.unwrap().token, "shared");
}

#[tokio::test]
async fn processes_share_one_mint() {
    let mut ctx = Fixture::new().await;
    ctx.login(3600).await;
    ctx.reply("shared", 3600);
    let mut children = Vec::new();
    for _ in 0..3 {
        children.push(
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "auth::access_token::mint_child"])
                .env("TOPK_TEST_TOKEN_DIR", ctx.dir.path())
                .env("TOPK_TEST_TOKEN_ISSUER", ctx.oauth.url.as_str())
                .env("TOPK_TEST_TOKEN_ENDPOINT", ctx.endpoint.uri().to_string())
                .kill_on_drop(true)
                .spawn()
                .unwrap(),
        );
    }
    for mut child in children {
        assert!(timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success());
    }
    ctx.request("p1").await;
    assert!(ctx.requests.try_recv().is_err());
}

#[tokio::test]
async fn mint_does_not_hold_the_session_lock() {
    let mut ctx = Fixture::new().await;
    ctx.login(0).await;
    ctx.oauth
        .reply(200, response(0, Some("first-rotation")))
        .await;
    let reply = ctx.pending_reply();
    let management =
        ManagementClient::connect(ctx.endpoint.clone(), ctx.oauth.auth(ctx.dir.path()));
    let provider = ctx.provider("p1");
    let mint = tokio::spawn(async move { provider.token().await });
    ctx.oauth.request().await;
    ctx.request("p1").await;
    // Both refresh the account while the first mint is still pending.
    ctx.oauth
        .reply(200, response(3600, Some("second-rotation")))
        .await;
    timeout(Duration::from_secs(2), management.regions().list())
        .await
        .unwrap()
        .unwrap();
    assert!(ctx
        .oauth
        .request()
        .await
        .contains("refresh_token=first-rotation"));
    ctx.reply("two", 3600);
    assert_eq!(
        timeout(Duration::from_secs(2), ctx.provider("p2").token())
            .await
            .unwrap()
            .unwrap()
            .token,
        "two"
    );
    ctx.request("p2").await;
    reply
        .send(Ok(MintAccessTokenResponse {
            token: "one".into(),
            expires_at: Utc::now().timestamp() + 3600,
        }))
        .unwrap();
    assert_eq!(mint.await.unwrap().unwrap().token, "one");
    assert_eq!(
        ctx.credentials()["refresh_token"].as_str(),
        Some("second-rotation")
    );
    assert!(ctx.requests.try_recv().is_err());
}

#[tokio::test]
async fn cached_token_needs_no_account_but_renewal_uses_current_login() {
    let mut ctx = Fixture::new().await;
    ctx.login(0).await;
    ctx.oauth.reply(200, response(0, Some("rotated"))).await;
    ctx.reply("cached", 3600);
    let provider = ctx.provider("p1");
    assert_eq!(provider.token().await.unwrap().token, "cached");
    ctx.oauth.request().await;
    ctx.request("p1").await;
    // A rejected refresh removes the account session but keeps access tokens.
    ctx.oauth
        .reply(400, serde_json::json!({"error": "invalid_grant"}))
        .await;
    assert!(ctx.oauth.auth(ctx.dir.path()).access_token().await.is_err());
    ctx.oauth.request().await;
    assert_eq!(provider.token().await.unwrap().token, "cached");
    let path = ctx.token_path("p1");
    let mut token: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    token["expires_at"] = (Utc::now().timestamp() - 1).into();
    std::fs::write(path, toml::to_string(&token).unwrap()).unwrap();
    let error = provider.token().await.err().unwrap();
    assert!(format!("{error:#}").contains("not logged in"));
    let mut account = response(3600, Some("new-refresh"));
    account["access_token"] = jwt("new-account").into();
    ctx.oauth.reply(200, account).await;
    seed(&ctx.oauth.auth(ctx.dir.path())).await;
    ctx.oauth.request().await;
    ctx.reply("renewed", 3600);
    assert_eq!(provider.token().await.unwrap().token, "renewed");
    assert_eq!(
        ctx.requests.recv().await.unwrap(),
        ("p1".into(), format!("Bearer {}", jwt("new-account")))
    );
}

#[tokio::test]
async fn rejected_account_session_suggests_login() {
    let mut ctx = Fixture::new().await;
    ctx.login(3600).await;
    ctx.pending_reply()
        .send(Err(Status::unauthenticated("invalid token")))
        .unwrap();
    let error = ctx.provider("p1").token().await.err().unwrap();
    assert!(error.to_string().contains("Run `topk login`"));
    assert!(matches!(
        error.downcast_ref::<ClientError>(),
        Some(ClientError::Status(status)) if status.code() == tonic::Code::Unauthenticated
    ));
    ctx.request("p1").await;
}

#[tokio::test]
async fn cancellation_releases_project_lock() {
    let mut ctx = Fixture::new().await;
    ctx.login(3600).await;
    let _reply = ctx.pending_reply();
    let provider = ctx.provider("p1");
    let mint = tokio::spawn(async move { provider.token().await });
    ctx.request("p1").await;
    mint.abort();
    assert!(mint.await.err().unwrap().is_cancelled());
    ctx.reply("retry", 3600);
    assert_eq!(
        timeout(Duration::from_secs(2), ctx.provider("p1").token())
            .await
            .unwrap()
            .unwrap()
            .token,
        "retry"
    );
}

#[tokio::test]
async fn corrupt_access_token_is_repaired_once() {
    let mut ctx = Fixture::new().await;
    ctx.login(3600).await;
    let path = ctx.token_path("p1");
    for malformed in ["invalid TOML", "token = 'missing expiry'"] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, malformed).unwrap();
        ctx.reply("repaired", 3600);
        let first = ctx.provider("p1");
        let second = ctx.provider("p1");
        let (first, second) = tokio::join!(first.token(), second.token());
        assert_eq!(first.unwrap().token, "repaired");
        assert_eq!(second.unwrap().token, "repaired");
        ctx.request("p1").await;
        assert!(ctx.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn failed_mint_stops_upsert_without_retrying() {
    let mut ctx = Fixture::new().await;
    ctx.login(3600).await;
    ctx.pending_reply()
        .send(Err(Status::unavailable("mint service unavailable")))
        .unwrap();
    let client = Client::from_channel(
        ClientConfig::default()
            .with_region("test")
            .with_interceptor(ctx.provider("p1")),
        ctx.endpoint.connect_lazy(),
    );
    let error = client
        .collection("books")
        .upsert(vec![doc!("_id" => "one", "title" => "Book")])
        .await
        .unwrap_err();
    let Error::Interceptor(source) = error else {
        panic!("expected interceptor error, got {error:?}");
    };
    assert!(matches!(
        source.downcast_ref::<ClientError>(),
        Some(ClientError::Status(status)) if status.code() == tonic::Code::Unavailable
    ));
    ctx.request("p1").await;
    assert!(ctx.requests.try_recv().is_err());
}

#[tokio::test]
async fn clear_removes_access_tokens_and_preserves_lock_files() {
    let mut ctx = Fixture::new().await;
    ctx.login(3600).await;
    for project in ["p1", "p2"] {
        ctx.reply(project, 3600);
        ctx.provider(project).token().await.unwrap();
        ctx.request(project).await;
    }
    let lock_path = ctx.lock_path("p1");
    let lock = std::fs::File::open(&lock_path).unwrap();
    lock.lock().unwrap();
    let config = config_with(host(), ctx.oauth.config(), ctx.dir.path().to_owned());
    for _ in 0..2 {
        config.access_tokens().clear().unwrap();
    }
    for project in ["p1", "p2"] {
        assert!(!ctx.token_path(project).exists());
    }
    let same_lock = std::fs::File::open(lock_path).unwrap();
    assert!(matches!(
        same_lock.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
}

#[test]
fn project_ids_cannot_escape_the_cache() {
    // Project IDs name cache files, so anything path-like is rejected when parsed.
    for id in ["../p1", "", "a/b", "p1 "] {
        assert!(
            id.parse::<ProjectId>().is_err(),
            "{id:?} should be rejected"
        );
    }
    assert!("6sSGyL".parse::<ProjectId>().is_ok());
}
