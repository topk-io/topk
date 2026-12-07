pub mod es;
pub mod mongo;
pub mod mysql;
pub mod pg;
pub mod rustfs;
pub mod sql;
pub mod sqlite;

use topk::import::source::Uri;
use topk_rs::proto::v1::data::Document;

/// `doc` as a JSON object.
pub fn json_object(doc: &Document) -> serde_json::Map<String, serde_json::Value> {
    doc.fields
        .iter()
        .map(|(key, value)| {
            (
                key.clone(),
                serde_json::Value::try_from(value.clone()).expect("json value"),
            )
        })
        .collect()
}

/// The table, collection, index or path `uri` reads.
pub fn object(uri: &Uri) -> &str {
    match uri {
        Uri::Postgres { object, .. }
        | Uri::Mysql { object, .. }
        | Uri::Sqlite { object, .. }
        | Uri::Mongo { object, .. } => object,
        Uri::Elasticsearch { index, .. } => index,
        Uri::Files(file) => &file.path,
        Uri::Topk { collection, .. } => collection,
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Backend {
    Sqlite,
    Postgres,
    Mysql,
    Mongo,
    Elasticsearch,
    Parquet,
    S3,
}

impl Backend {
    /// "published after 1950", in the language this source filters in.
    pub fn filter(self) -> &'static str {
        match self {
            Backend::Mongo => r#"{"published_year": {"$gt": 1950}}"#,
            Backend::Elasticsearch => r#"{"range": {"published_year": {"gt": 1950}}}"#,
            _ => "published_year > 1950",
        }
    }
}
