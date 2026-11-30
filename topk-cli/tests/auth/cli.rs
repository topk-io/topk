use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;

use clap::{Args, Command as ClapCommand, FromArgMatches};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::time::{timeout, Duration};
use url::Url;

use topk::auth::OAuthConfig;
use topk::scope::ScopeArgs;

use super::common::{config_with, host, tenant_dir};

const AUTH_ISSUER: &str = "https://auth.example.test/";

fn tenant_path(dir: &TempDir) -> PathBuf {
    tenant_dir(&dir.path().join("topk"), &Url::parse(AUTH_ISSUER).unwrap())
}

fn command(dir: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_topk"));
    for key in [
        "TOPK_PROJECT_ID",
        "TOPK_CONFIG_DIR",
        "TOPK_REGION",
        "TOPK_HOST",
        "TOPK_HTTPS",
        "TOPK_AUTH_ISSUER",
        "TOPK_AUTH_CLIENT_ID",
        "TOPK_AUTH_AUDIENCE",
        "TOPK_AUTH_CALLBACK_PORTS",
    ] {
        cmd.env_remove(key);
    }
    cmd.env("TOPK_AUTH_ISSUER", AUTH_ISSUER)
        .env("TOPK_AUTH_CLIENT_ID", "cli")
        .env("TOPK_AUTH_AUDIENCE", "https://api.example.test")
        .env("TOPK_CONFIG_DIR", dir.path().join("topk"))
        .env("TOPK_AUTH_CALLBACK_PORTS", "0");
    cmd
}

#[test]
fn logout_of_missing_session_is_idempotent_across_configurations() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("topk")).unwrap();
    for audience in [
        "https://api.one.test",
        "https://api.two.test",
        "https://api.one.test",
    ] {
        assert!(command(&dir)
            .args(["logout", "--auth-audience", audience])
            .output()
            .unwrap()
            .status
            .success());
    }
    assert!(!tenant_path(&dir).join("credentials.toml").exists());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("topk/config.toml")).unwrap(),
        "[profiles]\n"
    );
    assert!(tenant_path(&dir).join("session.lock").exists());
}

#[tokio::test]
async fn no_browser_prints_login_url_without_saving_credentials() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("topk")).unwrap();
    let mut child = tokio::process::Command::from(command(&dir))
        .kill_on_drop(true)
        .args(["login", "--no-browser"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    timeout(Duration::from_secs(10), stderr.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    assert!(line.contains("Open this URL"), "{line}");
    assert!(!dir.path().join("topk/config.toml").exists());
    assert!(!tenant_path(&dir).join("credentials.toml").exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn login_asks_for_the_login_code_when_browser_fails_to_open() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("topk")).unwrap();
    let mut command = command(&dir);
    command
        .arg("login")
        .env_remove("SSH_CONNECTION")
        .env_remove("SSH_TTY")
        .env("DISPLAY", ":0")
        // No browser launcher can be found.
        .env("PATH", "");
    let mut child = tokio::process::Command::from(command)
        .kill_on_drop(true)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut output = String::new();
    while !output.contains("Open this URL in any browser") {
        let line = timeout(Duration::from_secs(10), stderr.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap_or_else(|| panic!("login exited early: {output}"));
        output.push_str(&line);
        output.push('\n');
    }
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    assert!(output.contains("Failed opening a web browser"), "{output}");
    assert!(!tenant_path(&dir).join("credentials.toml").exists());
}

#[test]
fn invalid_authentication_configuration_is_rejected_during_parsing() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("topk")).unwrap();
    for issuer in ["", "example.com", "https://", "https://invalid host/"] {
        for from_env in [false, true] {
            let mut cmd = command(&dir);
            cmd.arg("logout");
            if from_env {
                cmd.env("TOPK_AUTH_ISSUER", issuer);
            } else {
                cmd.args(["--auth-issuer", issuer]);
            }
            let output = cmd.output().unwrap();
            assert_eq!(output.status.code(), Some(2), "issuer: {issuer:?}");
            assert!(String::from_utf8(output.stderr)
                .unwrap()
                .contains("--auth-issuer"));
        }
    }
    let output = command(&dir)
        .args(["logout", "--auth-client-id", ""])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(!tenant_path(&dir).join("credentials.toml").exists());
}

#[test]
fn logout_without_a_session_cleans_up_legacy_api_key() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("topk")).unwrap();
    let path = dir.path().join("topk/config.toml");
    std::fs::write(
        &path,
        "api_key = 'legacy-secret'\n[preferences]\ncolor = false\n",
    )
    .unwrap();
    for _ in 0..2 {
        let output = command(&dir).arg("logout").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), "[profiles]\n");
    assert!(tenant_path(&dir).join("session.lock").exists());
}

#[test]
fn config_directory_override_is_not_a_cli_option() {
    let dir = TempDir::new().unwrap();
    let output = command(&dir)
        .args(["logout", "--config-dir"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8(output.stderr)
        .unwrap()
        .contains("unexpected argument '--config-dir'"));
}

#[cfg(feature = "import")]
#[test]
fn import_accepts_project_option() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("books.jsonl");
    std::fs::write(&source, "{\"_id\":\"one\",\"title\":\"Book\"}\n").unwrap();
    let output = command(&dir)
        .arg("import")
        .arg(&source)
        .args(["--dry-run", "--to", "books", "--project-id", "p1"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(feature = "import")]
#[test]
fn import_requires_project_and_region() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("books.jsonl");
    std::fs::write(&source, "{\"_id\":\"one\",\"title\":\"Book\"}\n").unwrap();
    for (args, message) in [
        (
            vec!["--region", "test"],
            "or select a default project with `topk project select`",
        ),
        (
            vec!["--project-id", "p1"],
            "or select a default region with `topk region select`",
        ),
    ] {
        for mode in ["--yes", "--dry-run"] {
            let output = command(&dir)
                .arg("import")
                .arg(&source)
                .args(["--to", "books", mode])
                .args(&args)
                .output()
                .unwrap();
            assert!(!output.status.success());
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(message),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[tokio::test]
async fn endpoint_authenticates_with_the_project() {
    let try_parse = |args: &[&str]| {
        let matches = ScopeArgs::augment_args(ClapCommand::new("test"))
            .mut_args(|arg| arg.env(None::<&str>))
            .try_get_matches_from(args)?;
        ScopeArgs::from_arg_matches(&matches)
    };
    let parse = |args: &[&str]| try_parse(args).unwrap();
    let dir = TempDir::new().unwrap();
    let config = config_with(
        host(),
        OAuthConfig {
            issuer: Url::parse(AUTH_ISSUER).unwrap(),
            client_id: "test-client".into(),
            audience: "https://api.test".into(),
        },
        dir.path().to_owned(),
    );
    assert!(try_parse(&["test", "--region", "test", "--api-key", "key"])
        .err()
        .unwrap()
        .to_string()
        .contains("unexpected argument '--api-key'"));
    let scope = parse(&["test", "--project-id", "p1", "--region", "test"])
        .resolve(&config)
        .await
        .unwrap();
    let client = config.data_client(scope.project_id, &scope.region).unwrap();
    assert!(!client.config().headers().contains_key("authorization"));
    assert_eq!(client.config().region(), Some("test"));
}

#[test]
fn logout_clears_access_tokens() {
    let dir = TempDir::new().unwrap();
    let tokens = tenant_path(&dir).join("projects").join("tokens");
    std::fs::create_dir_all(&tokens).unwrap();
    std::fs::write(
        tenant_path(&dir).join("credentials.toml"),
        "account credentials",
    )
    .unwrap();
    std::fs::write(tokens.join("p1.toml"), "access token").unwrap();
    let result = command(&dir).arg("logout").output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!tenant_path(&dir).join("credentials.toml").exists());
    assert!(!tokens.exists());
}

#[cfg(feature = "import")]
#[test]
fn project_environment_is_validated_and_overridden_by_flag() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("books.jsonl");
    std::fs::write(&source, "{\"_id\":\"one\",\"title\":\"Book\"}\n").unwrap();
    let run = |project: &str, extra: &[&str]| {
        command(&dir)
            .arg("import")
            .arg(&source)
            .args(["--dry-run", "--to", "books"])
            .env("TOPK_PROJECT_ID", project)
            .args(extra)
            .output()
            .unwrap()
    };
    assert_eq!(run("p1", &[]).status.code(), Some(1));
    assert_eq!(run("../invalid", &[]).status.code(), Some(2));
    assert_eq!(
        run("../invalid", &["--project-id", "p2"]).status.code(),
        Some(1)
    );
}
