//! The CLI's configuration: which API to talk to, the login session, and the
//! access tokens minted with it.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{ensure, Context, Error, Result};
use serde::{Deserialize, Serialize};
use serde_with::{DeserializeFromStr, SerializeDisplay};
use tracing::debug;

use crate::auth::{OAuthArgs, OAuthConfig, Session};
use crate::client::AccessToken;
use crate::host::{Host, HostArgs};
use crate::ProjectId;

pub use crate::storage::{lock, read, read_toml, write_secret_file, write_toml};

const CONFIG_FILE: &str = "config.toml";
pub const DEFAULT_PROFILE: ProfileName = ProfileName(Cow::Borrowed("default"));

#[derive(clap::Args)]
pub struct Args {
    /// Use a named profile
    #[arg(
        long,
        env = "TOPK_PROFILE",
        global = true,
        help_heading = "Global options"
    )]
    pub profile: Option<ProfileName>,

    #[command(flatten)]
    pub host: HostArgs,

    #[command(flatten)]
    pub oauth: OAuthArgs,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, SerializeDisplay, DeserializeFromStr)]
pub struct ProfileName(Cow<'static, str>);

impl Default for ProfileName {
    fn default() -> Self {
        DEFAULT_PROFILE
    }
}

impl FromStr for ProfileName {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self> {
        ensure!(
            name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'),
            "invalid profile name {name:?}: use lowercase letters, digits, `-` and `_`"
        );
        Ok(Self(name.to_owned().into()))
    }
}

impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Profile {
    #[serde(flatten)]
    pub host: Host,
    #[serde(flatten)]
    pub oauth: OAuthConfig,
}

impl Profile {
    /// What is given applies first, then what `saved` holds, then the defaults.
    async fn new(args: &Args, saved: Option<&Profile>) -> Result<Self> {
        let host = match (&args.host.host, saved) {
            (None, Some(saved)) => Host {
                host: saved.host.host.clone(),
                https: args.host.https.unwrap_or(saved.host.https),
            },
            _ => args.host.clone().into(),
        };
        let oauth = match (
            args.oauth.clone().config(),
            saved.filter(|saved| saved.host == host),
        ) {
            // Given on the command line
            (Some(oauth), _) => oauth,
            // Persisted in profile config
            (None, Some(saved)) => saved.oauth.clone(),
            // Built in or fetched from the host
            (None, None) => OAuthConfig::resolve(&host).await?,
        };
        Ok(Self { host, oauth })
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Config {
    selected_profile: Option<ProfileName>,
    #[serde(default)]
    profiles: BTreeMap<ProfileName, Profile>,
    #[serde(skip)]
    dir: PathBuf,
    #[serde(skip)]
    active_profile: ProfileName,
    #[serde(skip)]
    profile: Profile,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Defaults {
    pub project_id: Option<ProjectId>,
    pub region: Option<String>,
}

impl Config {
    pub async fn load(args: &Args, dir: PathBuf) -> Result<Self> {
        let path = dir.join(CONFIG_FILE);
        debug!(path = %path.display(), "loading config");
        let config: Self = read_toml(&path)?.unwrap_or_default();
        let active_profile = match &args.profile {
            Some(name) => name.clone(),
            None => config.selected_profile.clone().unwrap_or_default(),
        };
        let profile = Profile::new(args, config.profiles.get(&active_profile)).await?;
        Ok(Self {
            dir,
            active_profile,
            profile,
            ..config
        })
    }

    fn save(&self) -> Result<()> {
        debug!(path = %self.config_file().display(), "saving config");
        write_toml(&self.config_file(), self)
    }

    pub async fn login(&self, session: Session) -> Result<()> {
        self.session().await?.save(session)?;
        // Clear cached access tokens
        self.access_tokens().clear()?;
        // Remember the profile this login used.
        let mut config = self.clone();
        config
            .profiles
            .insert(self.active_profile.clone(), self.profile.clone());
        config.save()
    }

    pub fn select_profile(&self, name: ProfileName) -> Result<()> {
        ensure!(
            self.profiles.contains_key(&name),
            "profile `{name}` not found; create it with `topk login --profile {name}`"
        );
        Self {
            selected_profile: Some(name),
            ..self.clone()
        }
        .save()
    }

    pub fn clear_profile(&self) -> Result<()> {
        Self {
            selected_profile: None,
            ..self.clone()
        }
        .save()
    }

    pub async fn logout(&self) -> Result<()> {
        self.session().await?.delete()?;
        self.access_tokens().clear()?;
        let mut config = self.clone();
        config.profiles.remove(&self.active_profile);
        if config.selected_profile.as_ref() == Some(&self.active_profile) {
            config.selected_profile = None;
        }
        config.save()
    }

    pub async fn session(&self) -> Result<LockedSession<'_>> {
        Ok(LockedSession {
            config: self,
            _lock: lock(self.session_lock_file()).await?,
        })
    }

    pub fn access_tokens(&self) -> AccessTokens {
        AccessTokens {
            dir: self.tenant_dir().join("projects"),
        }
    }

    pub fn dir() -> Result<PathBuf> {
        std::env::var_os("TOPK_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs::config_dir().map(|d| d.join("topk")))
            .context("no config directory")
    }

    pub fn import_dir(&self) -> PathBuf {
        self.profile_dir().join("import")
    }

    pub fn host(&self) -> &str {
        &self.profile.host.host
    }

    pub fn port(&self) -> Option<u16> {
        self.host()
            .rsplit_once(':')
            .and_then(|(_, port)| port.parse().ok())
    }

    pub fn https(&self) -> bool {
        self.profile.host.https
    }

    pub fn api_url(&self) -> String {
        self.profile.host.api_url()
    }

    pub fn code_login_url(&self) -> String {
        self.api_url() + "/auth/code"
    }

    pub fn sql_host(&self, region: &str) -> String {
        let name = self
            .host()
            .rsplit_once(':')
            .map_or(self.host(), |(name, _)| name);
        format!("{region}.sql.{name}")
    }

    pub fn oauth(&self) -> &OAuthConfig {
        &self.profile.oauth
    }

    pub fn active_profile(&self) -> &ProfileName {
        &self.active_profile
    }

    pub fn profiles(&self) -> impl Iterator<Item = (&ProfileName, &Profile)> {
        self.profiles.iter()
    }

    fn profile_dir(&self) -> PathBuf {
        self.dir
            .join("profiles")
            .join(self.active_profile.to_string())
    }

    pub fn defaults(&self) -> Result<Defaults> {
        Ok(read_toml(&self.defaults_file())
            .context("invalid saved defaults")?
            .unwrap_or_default())
    }

    pub fn set_project_id(&self, project_id: Option<ProjectId>) -> Result<()> {
        write_toml(
            &self.defaults_file(),
            &Defaults {
                project_id,
                ..self.defaults()?
            },
        )
    }

    pub fn set_region(&self, region: Option<String>) -> Result<()> {
        write_toml(
            &self.defaults_file(),
            &Defaults {
                region,
                ..self.defaults()?
            },
        )
    }

    fn config_file(&self) -> PathBuf {
        self.dir.join(CONFIG_FILE)
    }

    fn defaults_file(&self) -> PathBuf {
        self.tenant_dir()
            .join("defaults")
            .join(format!("{}.toml", self.profile.host.key()))
    }

    /// Everything scoped to this issuer's session lives here.
    fn tenant_dir(&self) -> PathBuf {
        self.profile_dir()
            .join("tenants")
            .join(self.profile.oauth.issuer_key())
    }

    fn credentials_file(&self) -> PathBuf {
        self.tenant_dir().join("credentials.toml")
    }

    fn session_lock_file(&self) -> PathBuf {
        self.tenant_dir().join("session.lock")
    }
}

pub struct LockedSession<'a> {
    config: &'a Config,
    _lock: File,
}

impl LockedSession<'_> {
    pub fn load(&self) -> Result<Option<Session>> {
        let credentials: Option<Credentials> =
            read_toml(&self.config.credentials_file()).context("stored credentials are corrupt")?;
        credentials
            .map(|credentials| credentials.session(&self.config.profile.oauth))
            .transpose()
    }

    pub fn save(&self, session: Session) -> Result<()> {
        write_toml(
            &self.config.credentials_file(),
            &Credentials::new(&self.config.profile.oauth, session),
        )
    }

    pub fn delete(&self) -> Result<()> {
        remove(&self.config.credentials_file())
    }
}

/// The access tokens minted with this session, cached per project.
pub struct AccessTokens {
    dir: PathBuf,
}

impl AccessTokens {
    /// The project's cached token; a missing or corrupt file reads as `None`.
    pub fn load(&self, project_id: &str) -> Result<Option<AccessToken>> {
        Ok(read(&self.token_file(project_id))?.and_then(|raw| toml::from_str(&raw).ok()))
    }

    /// Wait for the project's token lock.
    pub async fn lock(&self, project_id: &str) -> Result<File> {
        lock(self.lock_file(project_id)).await
    }

    pub fn save(&self, project_id: &str, token: &AccessToken) -> Result<()> {
        write_toml(&self.token_file(project_id), token)
    }

    pub fn clear(&self) -> Result<()> {
        match std::fs::remove_dir_all(self.tokens_dir()) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(error).context("clearing access token cache")
            }
            _ => Ok(()),
        }
    }

    fn tokens_dir(&self) -> PathBuf {
        self.dir.join("tokens")
    }

    fn token_file(&self, project_id: &str) -> PathBuf {
        self.tokens_dir().join(format!("{project_id}.toml"))
    }

    fn lock_file(&self, project_id: &str) -> PathBuf {
        self.dir.join("locks").join(format!("{project_id}.lock"))
    }
}

#[derive(Serialize, Deserialize)]
struct Credentials {
    client_id: String,
    audience: String,
    #[serde(flatten)]
    session: Session,
}

impl Credentials {
    fn new(oauth: &OAuthConfig, session: Session) -> Self {
        Self {
            client_id: oauth.client_id.clone(),
            audience: oauth.audience.clone(),
            session,
        }
    }

    fn session(self, oauth: &OAuthConfig) -> Result<Session> {
        ensure!(
            self.client_id == oauth.client_id && self.audience == oauth.audience,
            "authentication configuration mismatch"
        );
        Ok(self.session)
    }
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}
