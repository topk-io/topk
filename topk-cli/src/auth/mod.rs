use anyhow::{bail, Context, Result};
use tracing::{debug, warn};

use crate::auth::oauth::{Authorization, OAuthClient};
use crate::config::Config;

mod callback;
mod login;
mod oauth;
mod session;

pub use crate::auth::login::{BrowserLogin, CodeLogin};
pub use crate::auth::oauth::{AccessTokenClaims, OAuthArgs, OAuthConfig};
pub use crate::auth::session::Session;

const SESSION_EXPIRED_MSG: &str = "session expired. Run `topk login`.";

pub struct Auth {
    client: OAuthClient,
    config: Config,
}

impl Auth {
    pub fn new(config: Config) -> Result<Self> {
        Ok(Self {
            client: OAuthClient::new(config.oauth().clone())?,
            config,
        })
    }

    pub async fn browser_login(&self, ports: &[u16]) -> Result<BrowserLogin<'_>> {
        BrowserLogin::new(self, ports).await
    }

    pub fn browserless_login(&self) -> Result<CodeLogin<'_>> {
        CodeLogin::new(self)
    }

    async fn exchange_code(
        &self,
        authorization: Authorization,
        code: String,
    ) -> Result<AccessTokenClaims> {
        debug!("exchanging login code");
        let (session, claims) = self.client.exchange_code(authorization, code).await?;
        self.config.login(session).await?;
        Ok(claims)
    }

    pub async fn logout(&self) -> Result<()> {
        // Corrupt credentials have no token to revoke and are still removed
        let refresh_token = self
            .config
            .session()
            .await?
            .load()
            .ok()
            .flatten()
            .and_then(|session| session.refresh_token);
        if let Some(refresh_token) = refresh_token {
            debug!("revoking session");
            if let Err(e) = self.client.revoke(&refresh_token).await {
                warn!(
                    "cannot end the session on the server, it stays valid until it expires: {e:#}"
                );
            }
        }
        self.config.logout().await
    }

    pub async fn access_token(&self) -> Result<String> {
        let store = self.config.session().await?;
        let session = store.load()?.context("not logged in. Run `topk login`.")?;
        if !session.needs_refresh() {
            return Ok(session.access_token);
        }
        let refresh_token = session.refresh_token.context(SESSION_EXPIRED_MSG)?;
        debug!("refreshing access token");
        let Some(session) = self.client.refresh(refresh_token).await? else {
            store.delete()?;
            bail!(SESSION_EXPIRED_MSG);
        };
        let access_token = session.access_token.clone();
        store.save(session)?;
        debug!("access token refreshed");
        Ok(access_token)
    }
}
