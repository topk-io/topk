use elasticsearch::http::request::JsonBody;
use elasticsearch::http::transport::Transport;
use elasticsearch::indices::IndicesDeleteParts;
use elasticsearch::params::Refresh;
use elasticsearch::{BulkParts, Elasticsearch};
use reqwest::Method;
use serde_json::{json, Value};
use topk::import::source::Uri;
use topk::import::Error;
use topk_rs::proto::v1::data::Document;

use super::json_object;

pub const URL: &str = "es://localhost:19200";
pub const HTTP: &str = "http://localhost:19200";

pub fn source(index: &str) -> Result<Uri, Error> {
    format!("{URL}/{index}").parse()
}

pub async fn seed(name: &str, docs: Vec<Document>) -> anyhow::Result<String> {
    let client = Elasticsearch::new(Transport::single_node(HTTP)?);
    let _ = client
        .indices()
        .delete(IndicesDeleteParts::Index(&[name]))
        .send()
        .await;

    let mut body: Vec<JsonBody<serde_json::Value>> = Vec::new();
    for doc in &docs {
        // `_id` is ES metadata, not a source field.
        let mut fields = json_object(doc);
        let id = fields.remove("_id").expect("_id");
        body.push(json!({ "index": { "_id": id } }).into());
        body.push(serde_json::Value::Object(fields).into());
    }

    client
        .bulk(BulkParts::Index(name))
        .body(body)
        .refresh(Refresh::True)
        .send()
        .await?
        .error_for_status_code()?;

    Ok(name.to_string())
}

/// Elasticsearch's answer to `body` at `path`; `Value::Null` sends no body.
pub async fn request(method: Method, path: &str, body: Value) -> Value {
    let request = reqwest::Client::new().request(method, format!("{HTTP}/{path}"));
    match body {
        Value::Null => request,
        body => request.json(&body),
    }
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap()
}

/// Deletes every index named `{prefix}_…`. The test cluster refuses wildcard deletes, so they
/// are listed first.
pub async fn delete(prefix: &str) -> anyhow::Result<()> {
    let client = reqwest::Client::new();
    let indices: Vec<Value> = client
        .get(format!(
            "{HTTP}/_cat/indices/{prefix}_*?h=index&format=json"
        ))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let names: Vec<&str> = indices
        .iter()
        .filter_map(|index| index["index"].as_str())
        .collect();
    if !names.is_empty() {
        client
            .delete(format!("{HTTP}/{}", names.join(",")))
            .send()
            .await?
            .error_for_status()?;
    }
    Ok(())
}
