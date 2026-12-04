use std::fmt;
use std::str::FromStr;

use mongodb::options::ConnectionString;
use percent_encoding::{
    percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS, NON_ALPHANUMERIC,
};
use url::Url;

const ESCAPE: &AsciiSet = &CONTROLS.add(b' ').add(b'%').add(b'#');

use crate::import::error::Error;
use crate::ProjectId;

use super::file::{File, Format};

/// A source as named on the command line, parsed but not connected.
#[derive(Clone)]
pub enum Uri {
    Postgres {
        url: SourceUrl,
        object: String,
    },
    Mysql {
        url: SourceUrl,
        object: String,
    },
    Sqlite {
        path: String,
        object: String,
    },
    Files(File),
    Elasticsearch {
        url: SourceUrl,
        index: String,
    },
    Mongo {
        connection: ConnectionString,
        locator: String,
        object: String,
    },
    Topk {
        project: Option<ProjectId>,
        collection: String,
    },
}

impl Uri {
    pub fn resume(
        saved_source: &str,
        format: Option<Format>,
        supplied: Option<&str>,
        requested_format: Option<Format>,
    ) -> Result<Self, Error> {
        let saved = Self::parse(saved_source, format)
            .map_err(|error| Error::InvalidArgument(format!("{error}; start a new import")))?;
        if let Some(requested) = requested_format {
            if !matches!(&saved, Self::Files(file) if file.format == requested) {
                return Err(Error::InvalidArgument(
                    "cannot change the saved input format; start a new import".into(),
                ));
            }
        }
        let supplied = supplied
            .map(|source| Self::parse(source, format.or(requested_format)))
            .transpose()?;
        if let (Self::Files(saved), Some(Self::Files(supplied))) = (&saved, &supplied) {
            if saved.format != supplied.format {
                return Err(Error::InvalidArgument(
                    "cannot change the saved input format; start a new import".into(),
                ));
            }
        }
        let uri = match supplied {
            Some(uri) if uri.to_string() != saved_source => {
                if !matches!((&saved, &uri), (Uri::Files(a), Uri::Files(b))
                    if a == b || a.store.is_none() && b.store.is_none()
                        && matches!((std::fs::canonicalize(&a.path), std::fs::canonicalize(&b.path)),
                            (Ok(a), Ok(b)) if a == b))
                {
                    return Err(Error::InvalidArgument(format!(
                        "saved run reads {:?}, not {}",
                        saved_source, uri
                    )));
                }
                saved
            }
            Some(uri) => uri,
            None => saved,
        };
        if uri.password() == Some("***") {
            return Err(Error::InvalidArgument(
                "saved run needs source credentials again; its saved URL omits the password".into(),
            ));
        }
        Ok(uri)
    }

    pub fn with_project(mut self, default: &ProjectId) -> Self {
        if let Uri::Topk { project, .. } = &mut self {
            project.get_or_insert_with(|| default.clone());
        }
        self
    }

    pub fn password(&self) -> Option<&str> {
        match self {
            Uri::Postgres { url, .. } | Uri::Mysql { url, .. } | Uri::Elasticsearch { url, .. } => {
                url.password()
            }
            Uri::Mongo { connection, .. } => connection.credential.as_ref()?.password.as_deref(),
            _ => None,
        }
    }
}

impl FromStr for Uri {
    type Err = Error;

    fn from_str(s: &str) -> Result<Uri, Error> {
        Self::parse(s, None)
    }
}

impl Uri {
    pub fn parse(s: &str, format: Option<Format>) -> Result<Self, Error> {
        let s = s.trim();
        if s.is_empty() {
            return Err(Error::InvalidArgument("empty source uri".into()));
        }
        let non_file = |uri| match format {
            None => Ok(uri),
            Some(_) => Err(Error::InvalidArgument(
                "--format is only supported for file sources".into(),
            )),
        };
        let decode = |value: &str| -> Result<String, Error> {
            if value.as_bytes().iter().enumerate().any(|(i, b)| {
                *b == b'%'
                    && !value
                        .as_bytes()
                        .get(i + 1..i + 3)
                        .is_some_and(|bytes| bytes.iter().all(u8::is_ascii_hexdigit))
            }) {
                return Err(Error::InvalidArgument(
                    "invalid percent encoding in source path or object".into(),
                ));
            }
            percent_decode_str(value)
                .decode_utf8()
                .map(|value| value.into_owned())
                .map_err(|_| Error::InvalidArgument("source path or object is not UTF-8".into()))
        };
        if let Some(rest) = s.strip_prefix("topk://") {
            if rest.contains('@') {
                return Err(Error::InvalidArgument(
                    "topk:// does not take an API key; use --project-id".into(),
                ));
            }
            let (collection, project_id) = match rest.split_once('/') {
                Some((project, collection)) => (
                    collection,
                    Some(project.parse::<ProjectId>().map_err(|_| {
                        Error::InvalidArgument(format!("invalid project ID: {project:?}"))
                    })?),
                ),
                None => (rest, None),
            };
            if collection.contains('/') {
                return Err(Error::InvalidArgument(
                    "topk:// collection names cannot contain '/'".into(),
                ));
            }
            if collection.is_empty() || collection.contains(['*', '?']) {
                return Err(Error::InvalidArgument("topk:// needs an exact collection name, e.g. topk://books or topk://project/books".into()));
            }
            return non_file(Uri::Topk {
                collection: collection.to_string(),
                project: project_id,
            });
        }
        let elastic = [
            ("elasticsearch://", "http"),
            ("elasticsearch+http://", "http"),
            ("elasticsearch+https://", "https"),
            ("es://", "http"),
            ("es+http://", "http"),
            ("es+https://", "https"),
        ]
        .into_iter()
        .find_map(|(prefix, scheme)| {
            s.strip_prefix(prefix)
                .map(|rest| format!("{scheme}://{rest}"))
        });
        let endpoint = match elastic.as_deref() {
            Some(input) => Some(url(input)?),
            None if s.starts_with("http://") || s.starts_with("https://") => {
                let url = url(s)?;
                url.host_str()
                    .is_some_and(|host| {
                        host.ends_with(".cloud.es.io") || host.ends_with(".elastic.cloud")
                    })
                    .then_some(url)
            }
            None => None,
        };
        if let Some(mut url) = endpoint {
            let index = decode(url.path().trim_matches('/'))?;
            if index.is_empty()
                || index.contains(['*', '?', ',', '/'])
                || index == "_all"
                || url.fragment().is_some()
            {
                return Err(Error::InvalidArgument(
                    "elasticsearch source requires one index, e.g. es://host/orders".into(),
                ));
            }
            url.set_path("/");
            return non_file(Uri::Elasticsearch {
                url: SourceUrl(url),
                index,
            });
        }
        if let Some(path) = s
            .strip_prefix("sqlite://")
            .or_else(|| s.strip_prefix("sqlite:"))
        {
            let (path, object) = path
                .split_once('#')
                .filter(|(_, object)| !object.is_empty())
                .ok_or_else(|| {
                    Error::InvalidArgument(format!(
                        "sqlite source requires #<table>, e.g. sqlite:{path}#orders"
                    ))
                })?;
            return non_file(Uri::Sqlite {
                path: std::path::absolute(&*shellexpand::tilde(&decode(path)?))?
                    .display()
                    .to_string(),
                object: decode(object)?,
            });
        }
        if matches!(
            s.split_once("://").map(|(scheme, _)| scheme),
            Some("postgres" | "postgresql" | "mysql" | "mariadb" | "mongodb" | "mongodb+srv")
        ) {
            let input = if matches!(s.split('#').next(), Some("mongodb://" | "mongodb+srv://")) {
                let connection = std::env::var("MONGODB_URI").map_err(|_| {
                    Error::InvalidArgument(
                        "bare mongodb:// needs MONGODB_URI set, or pass the full URL".into(),
                    )
                })?;
                match s.split_once('#') {
                    Some((_, object)) => format!(
                        "{}#{object}",
                        connection.split('#').next().unwrap_or(&connection)
                    ),
                    None => connection,
                }
            } else {
                s.to_string()
            };
            if input.starts_with("mongodb://") || input.starts_with("mongodb+srv://") {
                let (address, object) = input.split_once('#').unwrap_or((&input, ""));
                let connection: ConnectionString = address.parse()?;
                if connection.default_database.is_none() {
                    return Err(Error::InvalidArgument(
                        "mongodb url must include a database, e.g. mongodb://host/dbname#collection"
                            .into(),
                    ));
                }
                if object.is_empty() {
                    return Err(Error::InvalidArgument(
                        "mongodb source requires #<collection>, e.g. mongodb://host/db#products"
                            .into(),
                    ));
                }
                let locator = match address.split_once('@') {
                    Some((userinfo, rest))
                        if connection
                            .credential
                            .as_ref()
                            .is_some_and(|c| c.password.is_some()) =>
                    {
                        let username = userinfo.rsplit_once(':').map_or(userinfo, |(user, _)| user);
                        format!("{username}:***@{rest}")
                    }
                    _ => address.to_string(),
                };
                return non_file(Uri::Mongo {
                    connection,
                    locator,
                    object: decode(object)?,
                });
            }
            let mut url = url(&input)?;
            let object = decode(
                url.fragment()
                    .filter(|object| !object.is_empty())
                    .ok_or_else(|| {
                        Error::InvalidArgument(format!(
                            "{scheme} source requires #<table>, e.g. {scheme}://host/db#orders",
                            scheme = url.scheme()
                        ))
                    })?,
            )?;
            url.set_fragment(None);
            return non_file(match url.scheme() {
                "postgres" | "postgresql" => Uri::Postgres {
                    url: SourceUrl(url),
                    object,
                },
                _ => Uri::Mysql {
                    url: SourceUrl(url),
                    object,
                },
            });
        }
        Ok(Uri::Files(File::parse(s, format)?))
    }
}

/// The uri without its password — what a state file or message may carry.
impl fmt::Display for Uri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Uri::Postgres { url, object } | Uri::Mysql { url, object } => {
                write!(f, "{url}#{}", utf8_percent_encode(object, ESCAPE))
            }
            Uri::Mongo {
                locator, object, ..
            } => {
                write!(f, "{locator}#{}", utf8_percent_encode(object, ESCAPE))
            }
            Uri::Sqlite { path, object } => write!(
                f,
                "sqlite:{}#{}",
                utf8_percent_encode(path, ESCAPE),
                utf8_percent_encode(object, ESCAPE)
            ),
            Uri::Files(file) => f.write_str(&file.path),
            Uri::Elasticsearch { url, index } => {
                let mut url = url.0.clone();
                url.set_path(&format!(
                    "/{}",
                    utf8_percent_encode(index, NON_ALPHANUMERIC)
                ));
                write!(f, "es+{}", SourceUrl(url))
            }
            Uri::Topk {
                project: Some(project),
                collection,
            } => write!(f, "topk://{project}/{collection}"),
            Uri::Topk {
                project: None,
                collection,
            } => write!(f, "topk://{collection}"),
        }
    }
}

impl fmt::Debug for Uri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

/// A source url whose password prints as `***`, in the userinfo or as a
/// `password` / `sslpassword` query parameter.
#[derive(Clone)]
pub struct SourceUrl(pub Url);

impl SourceUrl {
    pub fn password(&self) -> Option<&str> {
        self.0.password().or_else(|| {
            self.0
                .query()?
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find(|(key, _)| secret(key))
                .map(|(_, value)| value)
        })
    }
}

impl fmt::Display for SourceUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.password().is_none() {
            return write!(f, "{}", self.0);
        }
        let mut url = self.0.clone();
        if url.password().is_some() {
            let _ = url.set_password(Some("***"));
        }
        if let Some(query) = self.0.query() {
            let query: Vec<_> = query
                .split('&')
                .map(|pair| match pair.split_once('=') {
                    Some((key, _)) if secret(key) => format!("{key}=***"),
                    _ => pair.to_string(),
                })
                .collect();
            url.set_query(Some(&query.join("&")));
        }
        write!(f, "{url}")
    }
}

impl fmt::Debug for SourceUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

fn url(s: &str) -> Result<Url, Error> {
    Url::parse(s).map_err(|error| Error::Setup(anyhow::Error::new(error).context("bad source uri")))
}

fn secret(key: &str) -> bool {
    let key = percent_decode_str(key).decode_utf8_lossy();
    key.eq_ignore_ascii_case("password") || key.eq_ignore_ascii_case("sslpassword")
}
