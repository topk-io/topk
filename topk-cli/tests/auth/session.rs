use std::fs::{read_dir, read_to_string, write};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use test_context::test_context;
use tokio::time::timeout;

use topk::auth::{Auth, OAuthConfig};

use super::common::{
    config_with, host, jwt, response, seed, session_dir, AuthTestContext, Server, ACCESS_TOKEN,
};

#[test_context(AuthTestContext)]
#[tokio::test]
async fn concurrent_refresh_happens_once_and_preserves_refresh_token(ctx: &mut AuthTestContext) {
    let auth = Arc::new(ctx.server.auth(ctx.dir.path()));
    ctx.server.reply(200, response(0, Some("refresh"))).await;
    seed(&auth).await;
    ctx.server.request().await;
    ctx.server.reply(200, response(3600, None)).await;
    let mut jobs = Vec::new();
    for _ in 0..12 {
        let auth = auth.clone();
        jobs.push(tokio::spawn(
            async move { auth.access_token().await.unwrap() },
        ));
    }
    for job in jobs {
        assert_eq!(job.await.unwrap(), ACCESS_TOKEN);
    }
    let request = ctx.server.request().await;
    assert!(
        request.contains("grant_type=refresh_token") && request.contains("refresh_token=refresh")
    );
    assert!(ctx.server.requests.try_recv().is_err());
    let credentials: toml::Table = toml::from_str(
        &read_to_string(
            session_dir(ctx.dir.path(), &ctx.server.url, &host()).join("credentials.toml"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(credentials["refresh_token"].as_str(), Some("refresh"));
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn logout_waits_for_refresh_and_removes_rotated_session(ctx: &mut AuthTestContext) {
    let auth = Arc::new(ctx.server.auth(ctx.dir.path()));
    ctx.server.reply(200, response(0, Some("refresh"))).await;
    seed(&auth).await;
    ctx.server.request().await;
    let refresh_auth = auth.clone();
    let refresh = tokio::spawn(async move { refresh_auth.access_token().await });
    ctx.server.request().await;
    let logout_auth = ctx.server.auth(ctx.dir.path());
    let mut logout = tokio::spawn(async move { logout_auth.logout().await });
    assert!(timeout(Duration::from_millis(75), &mut logout)
        .await
        .is_err());
    ctx.server.reply(200, response(3600, Some("rotated"))).await;
    refresh.await.unwrap().unwrap();
    logout.await.unwrap().unwrap();
    assert!(auth
        .access_token()
        .await
        .unwrap_err()
        .to_string()
        .contains("not logged in"));
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn logout_revokes_the_refresh_token(ctx: &mut AuthTestContext) {
    let auth = ctx.server.auth(ctx.dir.path());
    ctx.server.reply(200, response(3600, Some("refresh"))).await;
    seed(&auth).await;
    ctx.server.auth(ctx.dir.path()).logout().await.unwrap();
    let revocation: Value =
        serde_json::from_str(&ctx.server.revocations.try_recv().unwrap()).unwrap();
    assert_eq!(
        revocation,
        json!({"client_id": "test-client", "token": "refresh"})
    );
    // Nothing left to revoke
    ctx.server.auth(ctx.dir.path()).logout().await.unwrap();
    assert!(ctx.server.revocations.try_recv().is_err());
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn logout_removes_session_when_revocation_fails(ctx: &mut AuthTestContext) {
    let auth = ctx.server.auth(ctx.dir.path());
    ctx.server.revoke_status.store(503, Ordering::Relaxed);
    ctx.server.reply(200, response(3600, Some("refresh"))).await;
    seed(&auth).await;
    ctx.server.auth(ctx.dir.path()).logout().await.unwrap();
    assert!(ctx.server.revocations.try_recv().is_ok());
    assert!(!session_dir(ctx.dir.path(), &ctx.server.url, &host())
        .join("credentials.toml")
        .exists());
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn invalid_grant_clears_session_and_other_errors_preserve_it(ctx: &mut AuthTestContext) {
    let auth = ctx.server.auth(ctx.dir.path());
    for (status, body, retained, message) in [
        (
            503,
            "<html>unavailable</html>",
            true,
            "Failed to parse server response",
        ),
        (400, r#"{"error":"server_error"}"#, true, "server_error"),
        (
            200,
            r#"{"access_token":"invalid","expires_in":3600}"#,
            true,
            "Failed to parse server response",
        ),
        (
            200,
            r#"{"access_token":"invalid","token_type":"Bearer"}"#,
            true,
            "token response is missing expires_in",
        ),
        (
            400,
            r#"{"error":"invalid_grant"}"#,
            false,
            "session expired",
        ),
    ] {
        ctx.server.reply(200, response(0, Some("refresh"))).await;
        seed(&ctx.server.auth(ctx.dir.path())).await;
        ctx.server.request().await;
        ctx.server
            .replies
            .send((status, body.into()))
            .await
            .unwrap();
        let error = auth.access_token().await.unwrap_err();
        assert!(format!("{error:#}").contains(message));
        ctx.server.request().await;
        assert_eq!(
            session_dir(ctx.dir.path(), &ctx.server.url, &host())
                .join("credentials.toml")
                .exists(),
            retained
        );
    }
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn request_timeout_releases_refresh_lock_and_preserves_session(ctx: &mut AuthTestContext) {
    let auth = Arc::new(ctx.server.auth(ctx.dir.path()));
    ctx.server.reply(200, response(0, Some("refresh"))).await;
    seed(&auth).await;
    ctx.server.request().await;
    let refresh_auth = auth.clone();
    let refresh = tokio::spawn(async move { refresh_auth.access_token().await });
    ctx.server.request().await;
    // The production client has a 30-second request deadline.
    let result = timeout(Duration::from_secs(35), refresh)
        .await
        .unwrap()
        .unwrap();
    assert!(result.is_err());
    assert!(session_dir(ctx.dir.path(), &ctx.server.url, &host())
        .join("credentials.toml")
        .exists());
    timeout(
        Duration::from_secs(1),
        ctx.server.auth(ctx.dir.path()).logout(),
    )
    .await
    .unwrap()
    .unwrap();
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn configuration_mismatches_require_login_and_preserve_existing_credentials(
    ctx: &mut AuthTestContext,
) {
    let auth = ctx.server.auth(ctx.dir.path());
    ctx.server.reply(200, response(3600, Some("refresh"))).await;
    seed(&auth).await;
    for changed in ["client", "audience"] {
        let mut config = ctx.server.config();
        match changed {
            "client" => config.client_id = "other-client".into(),
            _ => config.audience = "https://other-api.test".into(),
        }
        let other = Auth::new(config_with(host(), config, ctx.dir.path().to_owned())).unwrap();
        assert!(other
            .access_token()
            .await
            .unwrap_err()
            .to_string()
            .contains("authentication configuration mismatch"));
        drop(other.browser_login(&[0]).await.unwrap());
        assert_eq!(auth.access_token().await.unwrap(), ACCESS_TOKEN);
    }
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn session_survives_reopening_and_logout_removes_it(ctx: &mut AuthTestContext) {
    let auth = ctx.server.auth(ctx.dir.path());
    ctx.server.reply(200, response(3600, Some("refresh"))).await;
    seed(&auth).await;
    let reopened = ctx.server.auth(ctx.dir.path());
    assert_eq!(reopened.access_token().await.unwrap(), ACCESS_TOKEN);
    reopened.logout().await.unwrap();
    assert!(!session_dir(ctx.dir.path(), &ctx.server.url, &host())
        .join("credentials.toml")
        .exists());
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn login_replaces_the_session_for_the_same_issuer(ctx: &mut AuthTestContext) {
    let auth = ctx.server.auth(ctx.dir.path());
    ctx.server.reply(200, response(3600, Some("refresh"))).await;
    seed(&auth).await;

    let config = OAuthConfig {
        audience: "https://other-api.test".into(),
        ..ctx.server.config()
    };
    let other = Auth::new(config_with(
        host(),
        config.clone(),
        ctx.dir.path().to_owned(),
    ))
    .unwrap();
    ctx.server
        .reply(
            200,
            json!({"token_type": "Bearer", "access_token": jwt("replacement"), "expires_in": 3600}),
        )
        .await;
    seed(&other).await;
    assert_eq!(other.access_token().await.unwrap(), jwt("replacement"));
    assert!(auth
        .access_token()
        .await
        .unwrap_err()
        .to_string()
        .contains("authentication configuration mismatch"));
    let record: toml::Table = toml::from_str(
        &read_to_string(
            session_dir(ctx.dir.path(), &ctx.server.url, &host()).join("credentials.toml"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        record["access_token"].as_str(),
        Some(jwt("replacement").as_str())
    );
    assert_eq!(
        record["client_id"].as_str(),
        Some(config.client_id.as_str())
    );
    assert_eq!(record["audience"].as_str(), Some(config.audience.as_str()));
    assert!(!record.contains_key("store_key"));
    assert!(!read_to_string(ctx.dir.path().join("config.toml"))
        .unwrap()
        .contains("token"));

    let mut files: Vec<_> = read_dir(session_dir(ctx.dir.path(), &ctx.server.url, &host()))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    files.sort();
    assert_eq!(files, ["credentials.toml", "session.lock"]);

    // Logout removes the current session even when invoked with the old configuration.
    ctx.server.auth(ctx.dir.path()).logout().await.unwrap();
    assert!(!session_dir(ctx.dir.path(), &ctx.server.url, &host())
        .join("credentials.toml")
        .exists());
    assert_eq!(
        read_to_string(ctx.dir.path().join("config.toml")).unwrap(),
        "[profiles]\n"
    );
    assert!(other
        .access_token()
        .await
        .unwrap_err()
        .to_string()
        .contains("not logged in"));
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn file_storage_handles_large_sessions(ctx: &mut AuthTestContext) {
    let auth = ctx.server.auth(ctx.dir.path());
    for size in [1_024, 4_096, 16_384] {
        let access_token = jwt(&"a".repeat(size));
        let refresh_token = "r".repeat(size);
        ctx.server
            .reply(
                200,
                json!({
                    "token_type": "Bearer",
                    "access_token": access_token,
                    "refresh_token": refresh_token,
                    "expires_in": 3600,
                }),
            )
            .await;
        seed(&ctx.server.auth(ctx.dir.path())).await;
        assert_eq!(auth.access_token().await.unwrap(), access_token);
        let session: toml::Table = toml::from_str(
            &read_to_string(
                session_dir(ctx.dir.path(), &ctx.server.url, &host()).join("credentials.toml"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            session["refresh_token"].as_str(),
            Some(refresh_token.as_str())
        );
    }
    ctx.server.auth(ctx.dir.path()).logout().await.unwrap();
    assert!(!session_dir(ctx.dir.path(), &ctx.server.url, &host())
        .join("credentials.toml")
        .exists());
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn logout_removes_malformed_credentials(ctx: &mut AuthTestContext) {
    let credentials_path =
        session_dir(ctx.dir.path(), &ctx.server.url, &host()).join("credentials.toml");
    std::fs::create_dir_all(credentials_path.parent().unwrap()).unwrap();
    write(&credentials_path, "existing credentials").unwrap();
    for _ in 0..2 {
        ctx.server.auth(ctx.dir.path()).logout().await.unwrap();
    }
    assert!(!credentials_path.exists());
    assert!(session_dir(ctx.dir.path(), &ctx.server.url, &host())
        .join("session.lock")
        .exists());
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn file_storage_supports_login_refresh_and_logout(ctx: &mut AuthTestContext) {
    let auth = ctx.server.auth(ctx.dir.path());
    // Exercise payloads larger than a small API key.
    let refresh_token = "r".repeat(16_384);
    ctx.server
        .reply(
            200,
            json!({
                "token_type": "Bearer",
                "access_token": jwt(&"a".repeat(16_384)),
                "refresh_token": refresh_token,
                "expires_in": 0,
            }),
        )
        .await;
    seed(&auth).await;
    assert!(ctx
        .server
        .request()
        .await
        .contains("grant_type=authorization_code"));
    assert!(!read_to_string(ctx.dir.path().join("config.toml"))
        .unwrap()
        .contains("token"));
    assert!(session_dir(ctx.dir.path(), &ctx.server.url, &host())
        .join("credentials.toml")
        .exists());

    ctx.server
        .reply(
            200,
            json!({
                "token_type": "Bearer",
                "access_token": "renewed-access",
                "refresh_token": "rotated-refresh",
                "expires_in": 3600,
            }),
        )
        .await;
    let auth = Arc::new(auth);
    let mut jobs = Vec::new();
    for _ in 0..8 {
        let auth = auth.clone();
        jobs.push(tokio::spawn(
            async move { auth.access_token().await.unwrap() },
        ));
    }
    for job in jobs {
        assert_eq!(job.await.unwrap(), "renewed-access");
    }
    let request = ctx.server.request().await;
    assert!(request.contains("grant_type=refresh_token"));
    assert!(request.contains(&format!("refresh_token={refresh_token}")));
    let session: toml::Table = toml::from_str(
        &read_to_string(
            session_dir(ctx.dir.path(), &ctx.server.url, &host()).join("credentials.toml"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(session["refresh_token"].as_str(), Some("rotated-refresh"));
    assert_eq!(auth.access_token().await.unwrap(), "renewed-access");
    assert!(ctx.server.requests.try_recv().is_err());
    for _ in 0..2 {
        ctx.server.auth(ctx.dir.path()).logout().await.unwrap();
    }
    assert!(auth
        .access_token()
        .await
        .unwrap_err()
        .to_string()
        .contains("not logged in"));
    assert!(!session_dir(ctx.dir.path(), &ctx.server.url, &host())
        .join("credentials.toml")
        .exists());
    assert_eq!(
        read_to_string(ctx.dir.path().join("config.toml")).unwrap(),
        "[profiles]\n"
    );
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn switching_issuers_reuses_sessions(ctx: &mut AuthTestContext) {
    let mut second = Server::new().await;
    for (server, token) in [(&ctx.server, "first-access"), (&second, "second-access")] {
        let mut reply = response(3600, Some("refresh"));
        reply["access_token"] = json!(jwt(token));
        server.reply(200, reply).await;
        seed(&server.auth(ctx.dir.path())).await;
    }
    ctx.server.request().await;
    second.request().await;
    for _ in 0..2 {
        assert_eq!(
            ctx.server
                .auth(ctx.dir.path())
                .access_token()
                .await
                .unwrap(),
            jwt("first-access")
        );
        assert_eq!(
            second.auth(ctx.dir.path()).access_token().await.unwrap(),
            jwt("second-access")
        );
    }
    assert!(ctx.server.requests.try_recv().is_err());
    assert!(second.requests.try_recv().is_err());
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn logout_only_removes_the_current_issuer_session(ctx: &mut AuthTestContext) {
    let second = Server::new().await;
    let first_auth = ctx.server.auth(ctx.dir.path());
    let second_auth = second.auth(ctx.dir.path());
    for (server, token) in [(&ctx.server, "first-access"), (&second, "second-access")] {
        let mut reply = response(3600, Some("refresh"));
        reply["access_token"] = json!(jwt(token));
        server.reply(200, reply).await;
        seed(&server.auth(ctx.dir.path())).await;
    }
    ctx.server.auth(ctx.dir.path()).logout().await.unwrap();
    assert!(first_auth
        .access_token()
        .await
        .unwrap_err()
        .to_string()
        .contains("not logged in"));
    assert_eq!(
        second_auth.access_token().await.unwrap(),
        jwt("second-access")
    );
    assert!(session_dir(ctx.dir.path(), &ctx.server.url, &host())
        .join("session.lock")
        .exists());
    assert!(session_dir(ctx.dir.path(), &second.url, &host())
        .join("credentials.toml")
        .exists());
}

#[test_context(AuthTestContext)]
#[tokio::test]
async fn refreshing_one_issuer_does_not_block_another(ctx: &mut AuthTestContext) {
    let mut second = Server::new().await;
    let first_auth = Arc::new(ctx.server.auth(ctx.dir.path()));
    ctx.server
        .reply(200, response(0, Some("first-refresh")))
        .await;
    seed(&first_auth).await;
    ctx.server.request().await;
    let second_auth = second.auth(ctx.dir.path());
    second.reply(200, response(0, Some("second-refresh"))).await;
    seed(&second_auth).await;
    second.request().await;

    let refreshing_auth = first_auth.clone();
    let refresh = tokio::spawn(async move { refreshing_auth.access_token().await });
    assert!(ctx
        .server
        .request()
        .await
        .contains("refresh_token=first-refresh"));
    second
        .reply(200, response(3600, Some("second-rotated")))
        .await;
    assert_eq!(
        timeout(Duration::from_secs(2), second_auth.access_token())
            .await
            .unwrap()
            .unwrap(),
        ACCESS_TOKEN
    );
    assert!(second
        .request()
        .await
        .contains("refresh_token=second-refresh"));
    assert!(!refresh.is_finished());

    ctx.server
        .reply(200, response(3600, Some("first-rotated")))
        .await;
    assert_eq!(refresh.await.unwrap().unwrap(), ACCESS_TOKEN);
    for (server, token) in [(&ctx.server, "first-rotated"), (&second, "second-rotated")] {
        let credentials: toml::Table = toml::from_str(
            &read_to_string(
                session_dir(ctx.dir.path(), &server.url, &host()).join("credentials.toml"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(credentials["refresh_token"].as_str(), Some(token));
    }
}
