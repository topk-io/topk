use std::path::{is_separator, Path, PathBuf, MAIN_SEPARATOR};
use std::str::FromStr;

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::import::error::Error;

use super::SourceLocation;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectStore {
    S3,
    Gcs,
    Azure,
    HuggingFace,
    /// Plain http(s) — read through httpfs, no credentials.
    Http,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Json,
    Parquet,
    Arrow,
    Avro,
}

/// A file or glob, local or in a bucket, with its selected input format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub store: Option<ObjectStore>,
    pub format: Format,
    pub path_columns: Vec<(String, Segment)>,
}

impl File {
    /// Where one file of this source is: on disk, or in its store.
    pub fn location(&self, path: &str) -> SourceLocation {
        match self.store {
            None => SourceLocation::Local(path.into()),
            Some(_) => SourceLocation::Remote(path.to_string()),
        }
    }

    pub fn glob(&self) -> String {
        self.path
            .split('/')
            .map(|segment| column_name(segment).map_or(segment, |_| "*"))
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Number of fixed folders before the glob's first variable segment.
    pub fn fixed_depth(&self) -> usize {
        let glob = self.glob();
        glob.split('/')
            .take_while(|segment| {
                let mut chars = segment.chars();
                while let Some(c) = chars.next() {
                    match c {
                        '*' | '?' => return false,
                        '[' if chars.next().is_none() || chars.next() != Some(']') => return false,
                        _ => {}
                    }
                }
                true
            })
            .count()
            .min(glob.matches('/').count())
    }

    pub fn path_values<'a>(&'a self, path: &'a str) -> Result<Vec<(&'a str, &'a str)>, Error> {
        self.path_columns
            .iter()
            .map(|(name, segment)| {
                let value = match segment {
                    Segment::FromStart(n) => path.split(is_separator).nth(*n),
                    Segment::FromEnd(n) => path.rsplit(is_separator).nth(*n),
                };
                value.map(|value| (name.as_str(), value)).ok_or_else(|| {
                    Error::InvalidArgument(format!("{path:?} has no segment for {{{name}}}"))
                })
            })
            .collect()
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.store.is_some() {
            return Ok(());
        }
        let glob = self.glob();
        let path = match local_path(&glob) {
            Some(path) => path,
            None => return Ok(()),
        };
        let meta = std::fs::metadata(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => Error::InvalidArgument(format!(
                "file not found: {}",
                SourceLocation::Local(path.into())
            )),
            _ => error.into(),
        })?;
        // An empty json file reads as a synthetic `json` column.
        if meta.len() == 0 {
            return Err(Error::InvalidArgument(format!(
                "{} is empty — nothing to import",
                self.location(&self.path)
            )));
        }
        Ok(())
    }
}

impl FromStr for File {
    type Err = Error;

    fn from_str(s: &str) -> Result<File, Error> {
        Self::parse(s, None)
    }
}

impl File {
    pub fn parse(s: &str, format: Option<Format>) -> Result<Self, Error> {
        if matches!(s, "-" | "/dev/stdin" | "/dev/fd/0") {
            return Err(Error::InvalidArgument(
                "import does not read stdin: save the input to a file with an extension \
                 (e.g. data.jsonl) and import that file"
                    .into(),
            ));
        }
        let store = match s.split_once("://") {
            Some(("s3" | "r2", _)) => Some(ObjectStore::S3),
            Some(("gs" | "gcs", _)) => Some(ObjectStore::Gcs),
            Some(("az" | "azure", _)) => Some(ObjectStore::Azure),
            Some(("hf", _)) => Some(ObjectStore::HuggingFace),
            Some(("http" | "https", _)) => Some(ObjectStore::Http),
            _ => None,
        };

        // The part of a path that names the file: without an http query string (only
        // http, since `?` is a glob character elsewhere), and without a compression
        // suffix duckdb decodes transparently — data.jsonl.gz is a jsonl named data.
        let ext = {
            let path = Path::new(match store {
                Some(ObjectStore::Http) => s.split(['?', '#']).next().unwrap_or(s),
                _ => s,
            });
            let ext = extension(path);
            match ext.as_deref() {
                Some("gz" | "zst") => path.file_stem().and_then(|stem| extension(Path::new(stem))),
                _ => ext,
            }
        };
        let format = match (format, ext.as_deref()) {
            (Some(format), _) => format,
            (None, Some("json" | "jsonl" | "ndjson")) => Format::Json,
            (None, Some("parquet")) => Format::Parquet,
            (None, Some("arrow")) => Format::Arrow,
            (None, Some("avro")) => Format::Avro,
            (None, Some(ext @ ("csv" | "tsv"))) => {
                return Err(Error::InvalidArgument(format!(
                    "{s:?}: import does not read {ext} files"
                )))
            }
            (None, other) => {
                let dir = s.trim_end_matches('/');
                let hint = match store {
                    Some(ObjectStore::Http) => {
                        let es = s
                            .trim_end_matches('/')
                            .replacen("https://", "es+https://", 1)
                            .replacen("http://", "es://", 1);
                        match es.matches('/').count() {
                            2 => format!(". For an Elasticsearch index, use {es}/<index>"),
                            _ => format!(". For an Elasticsearch index, use {es}"),
                        }
                    }
                    // A dataset repo is a tree of files, not a file; name one.
                    Some(ObjectStore::HuggingFace) => {
                        ". A hugging face dataset holds <config>/<split>-*.parquet files, \
                         or read hugging face's converted copy at \
                         hf://datasets/<org>/<name>@~parquet/<config>/<split>/*.parquet"
                            .into()
                    }
                    _ if matches!(other, Some("db" | "sqlite" | "sqlite3")) => {
                        format!(". For SQLite, use sqlite:{s}#<table>")
                    }
                    Some(ObjectStore::S3 | ObjectStore::Gcs | ObjectStore::Azure)
                        if other.is_none() =>
                    {
                        format!(". A source is one file or one glob: for the parquet files in this folder, use '{dir}/*.parquet', or '{dir}/**/*.parquet' to include subfolders")
                    }
                    None if !s.contains("://") => {
                        format!(". A source is one file or one glob. Use '{dir}/*.parquet' for parquet files, or '{dir}/**/*.parquet' to include subfolders")
                    }
                    _ if s.contains("://") => ". To read from a database, pass it as the source, \
                         e.g. `topk import postgres://host/db#books --to books`"
                        .into(),
                    _ => String::new(),
                };
                return Err(Error::InvalidArgument(format!(
                    "cannot tell the file type of {s:?}: expected a json, jsonl, ndjson, \
                     parquet, arrow or avro extension{hint}"
                )));
            }
        };

        let path = match store {
            // Absolute, so a saved run resumes from any directory.
            None => {
                // `[{]name}` matches a folder literally named `{name}` in the working or home directory.
                let literal = |dir: PathBuf| {
                    dir.display()
                        .to_string()
                        .replace(MAIN_SEPARATOR, "/")
                        .split('/')
                        .map(|segment| match column_name(segment) {
                            Some(_) => format!("[{{]{}", &segment[1..]),
                            None => segment.to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join("/")
                };
                let typed =
                    shellexpand::tilde_with_context(s.strip_prefix("file://").unwrap_or(s), || {
                        dirs::home_dir().map(literal)
                    });
                std::path::absolute(Path::new(&literal(std::env::current_dir()?)).join(&*typed))?
                    .display()
                    .to_string()
                    .replace(MAIN_SEPARATOR, "/")
            }
            // `~` is meaningless in a bucket key.
            Some(_) => s.to_string(),
        };
        let path_columns = path_columns(&path)?;
        if let (Some(ObjectStore::Http), Some((name, _))) = (&store, path_columns.first()) {
            return Err(Error::InvalidArgument(format!(
                "{{{name}}} in {path:?}: http(s) cannot list folders; read from a bucket or a local path"
            )));
        }
        Ok(File {
            path,
            store,
            format,
            path_columns,
        })
    }
}

/// Where a `{name}` column's value sits in a matched file's path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Segment {
    FromStart(usize),
    FromEnd(usize),
}

fn column_name(segment: &str) -> Option<&str> {
    segment
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .filter(|name| {
            let mut ident = name.chars();
            ident
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && ident.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

fn path_columns(path: &str) -> Result<Vec<(String, Segment)>, Error> {
    let segments: Vec<&str> = path.split('/').collect();
    let mut columns: Vec<(String, Segment)> = Vec::new();
    for (i, segment) in segments.iter().enumerate() {
        let name = match column_name(segment) {
            Some(name) => name,
            None => continue,
        };
        if columns.iter().any(|(column, _)| column == name) {
            return Err(Error::InvalidArgument(format!(
                "{{{name}}} appears twice in {path:?}"
            )));
        }
        let at = match (
            segments[..i].iter().any(|s| s.contains("**")),
            segments[i + 1..].iter().any(|s| s.contains("**")),
        ) {
            (_, false) => Segment::FromEnd(segments.len() - 1 - i),
            (false, true) => Segment::FromStart(i),
            (true, true) => {
                return Err(Error::InvalidArgument(format!(
                    "{{{name}}} in {path:?} has `**` on both sides, so its segment is not fixed: \
                     drop one `**`"
                )))
            }
        };
        columns.push((name.to_string(), at));
    }
    Ok(columns)
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

/// A local, non-glob path — the only kind that can be stat'ed.
pub fn local_path(path: &str) -> Option<&str> {
    (!path.contains(['*', '?', '['])).then_some(path)
}
