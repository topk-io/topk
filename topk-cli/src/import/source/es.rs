use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;

use elasticsearch::auth::Credentials;
use elasticsearch::http::response::Response;
use elasticsearch::http::transport::{SingleNodeConnectionPool, TransportBuilder};
use elasticsearch::indices::IndicesGetMappingParts;
use elasticsearch::{Elasticsearch, OpenPointInTimeParts, SearchParts};
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{json, Map, Value as JsonValue};
use tracing::warn;

use topk_es::api::FieldMapping;
use topk_rs::proto::v1::control::FieldSpec;

use super::scan::{Cursor, PartId, ReadEvent, Reader, Resume, Scan, SourceLocation, Table};
use crate::import::error::Error;
use crate::import::value::ID;

// Renewed per page; also how long a stopped run's cursor stays resumable (ES's ceiling).
const KEEP_ALIVE: &str = "24h";

// The date formats whose values the timestamp coercion reads.
const READABLE_DATES: [&str; 3] = [
    "strict_date_optional_time",
    "date_optional_time",
    "epoch_millis",
];

pub struct Es {
    client: Elasticsearch,
    index: String,
}

/// A query DSL object; the default matches everything.
pub struct Filter(Map<String, JsonValue>);

impl Default for Filter {
    fn default() -> Filter {
        Filter(Map::from_iter([("match_all".to_string(), json!({}))]))
    }
}

impl FromStr for Filter {
    type Err = Error;

    fn from_str(filter: &str) -> Result<Filter, Error> {
        serde_json::from_str(filter).map(Filter).map_err(|e| {
            Error::InvalidArgument(format!(
                "filter {filter:?} is not a JSON object — elasticsearch filters are query DSL \
                 objects, e.g. '{{\"range\": {{\"year\": {{\"gt\": 2000}}}}}}' ({e})"
            ))
        })
    }
}

impl Es {
    pub fn new(mut endpoint: url::Url, index: String) -> Result<Es, Error> {
        let user = percent_decode_str(endpoint.username())
            .decode_utf8()
            .map_err(anyhow::Error::from)?
            .into_owned();
        let pass = percent_decode_str(endpoint.password().unwrap_or_default())
            .decode_utf8()
            .map_err(anyhow::Error::from)?
            .into_owned();
        let _ = endpoint.set_username("");
        let _ = endpoint.set_password(None);

        let credentials = if !user.is_empty() {
            Some(Credentials::Basic(user, pass))
        } else if let Ok(key) = std::env::var("ELASTIC_API_KEY") {
            Some(Credentials::EncodedApiKey(key))
        } else {
            std::env::var("ELASTIC_PASSWORD")
                .ok()
                .map(|password| Credentials::Basic("elastic".to_string(), password))
        };

        let mut transport = TransportBuilder::new(SingleNodeConnectionPool::new(endpoint));
        if let Some(credentials) = credentials {
            transport = transport.auth(credentials);
        }
        let transport = transport
            .build()
            .map_err(|e| Error::InvalidArgument(e.to_string()))?;

        Ok(Es {
            client: Elasticsearch::new(transport),
            index,
        })
    }

    pub async fn discover(&self) -> Result<Table, Error> {
        let mappings: HashMap<String, topk_es::api::IndexMapping> = self
            .client
            .indices()
            .get_mapping(IndicesGetMappingParts::Index(&[self.index.as_str()]))
            .send()
            .await?
            .error_for_status_code()?
            .json()
            .await?;
        if mappings.len() != 1 {
            return Err(Error::InvalidArgument(format!(
                "index {:?} resolves to {} indices; select exactly one",
                self.index,
                mappings.len()
            )));
        }
        let (from, mapping) = mappings
            .into_iter()
            .next()
            .ok_or_else(|| Error::InvalidArgument("index has no mapping".into()))?;
        let fields = mapping
            .into_iter()
            .map(|(name, field)| {
                let field = match field {
                    // A date in another format is imported as written, not read as milliseconds.
                    FieldMapping::Date {
                        format: Some(format),
                        ..
                    } if !format
                        .split("||")
                        .all(|part| READABLE_DATES.contains(&part)) =>
                    {
                        FieldSpec::text(false)
                    }
                    field => field.try_into()?,
                };
                Ok((name, field))
            })
            .collect::<Result<BTreeMap<_, _>, topk_es::Error>>()
            .map_err(|error| {
                Error::InvalidArgument(format!("index {from:?}: unreadable mapping: {error}"))
            })?;
        Ok(Table {
            file_schema: Vec::new(),
            from: SourceLocation::Object(from),
            columns: std::iter::once((ID.to_string(), FieldSpec::text(false)))
                .chain(fields)
                .collect(),
            key: Some(ID.to_string()),
            complete: false,
        })
    }

    /// Reads through the selector the user gave, so an alias keeps its filter and routing.
    /// `exclude` names fields dropped before conversion.
    pub async fn scan(
        &self,
        scan: &Scan,
        filter: Option<Filter>,
        exclude: Vec<String>,
        after: Option<&Resume>,
    ) -> Result<Reader, Error> {
        let unfiltered = filter.is_none();
        let Filter(query) = filter.unwrap_or_default();
        let mut start = after.cloned();
        let mut remaining = scan
            .limit
            .map(|limit| limit - after.map_or(0, |resume| resume.consumed));
        let cursor = start
            .as_mut()
            .and_then(|resume| resume.open.first_mut())
            .map(|(_, cursor)| cursor);
        let first = match cursor {
            None => None,
            Some(Cursor::Page { pit, sort }) => {
                let mut current = pit.clone();
                let page = match Self::fetch_page(
                    &self.client,
                    &mut current,
                    &query,
                    Some(sort),
                    remaining.unwrap_or(1000).min(1000),
                )
                .await
                {
                    Ok(page) => {
                        pit.clone_from(&current);
                        page
                    }
                    // A 400 with a filter present may be the filter's error.
                    Err(Error::EsStatus { status, .. })
                        if status == 404 || (status == 400 && unfiltered) =>
                    {
                        current = Self::open_pit(&self.client, &self.index).await?;
                        let page = Self::fetch_page(
                            &self.client,
                            &mut current,
                            &query,
                            None,
                            scan.limit.unwrap_or(1000).min(1000),
                        )
                        .await?;
                        start = None;
                        remaining = scan.limit;
                        warn!("resume cursor expired, restarting from the beginning");
                        page
                    }
                    Err(error) => return Err(error),
                };
                Some((current, page))
            }
            Some(other) => {
                return Err(Error::InvalidArgument(format!(
                    "resume cursor {other} does not fit {}",
                    scan.from
                )))
            }
        };
        let open = start
            .as_ref()
            .and_then(|resume| resume.open.first())
            .map(|(_, cursor)| cursor.clone());
        let client = self.client.clone();
        let index = self.index.clone();
        let mut read = start.as_ref().map_or(0, |resume| resume.consumed);
        let events = Box::pin(async_stream::try_stream! {
            yield ReadEvent::Open { part: PartId::Scan, after: open };
            let (mut pit, mut pending) = match first {
                Some((pit, page)) => (pit, Some(page)),
                None => (Self::open_pit(&client, &index).await?, None),
            };
            let mut cursor = None;

            loop {
                let size = remaining.unwrap_or(1000).min(1000);
                let page = match pending.take() {
                    Some(page) => page,
                    None => Self::fetch_page(&client, &mut pit, &query, cursor.as_deref(), size).await?,
                };
                let hits = page.hits.hits;
                let count = hits.len() as u64;
                let eof = count < size;
                if let Some(remaining) = &mut remaining {
                    *remaining -= count;
                }
                if eof || remaining == Some(0) {
                    Self::close_pit(&client, &pit).await;
                }
                if let Some(last) = hits.last() {
                    cursor = Some(last.sort.clone());
                    let after = Cursor::Page { pit: pit.clone(), sort: last.sort.clone() };
                    let rows = hits.into_iter().map(|hit| {
                        hit.source.into_iter().filter(|(key, _)| !exclude.contains(key)).try_fold(
                            vec![(
                                ID.to_string(),
                                topk_rs::proto::v1::data::Value::string(hit.id),
                            )],
                            |mut row, (key, value)| {
                                row.push((key, topk_rs::proto::v1::data::Value::try_from(value)?));
                                Ok::<_, topk_rs::Error>(row)
                            },
                        ).map_err(Error::from)
                    }).collect();
                    yield ReadEvent::Rows { part: PartId::Scan, after, first: read, rows };
                    read += count;
                }
                if eof {
                    yield ReadEvent::Eof { part: PartId::Scan };
                    break;
                }
                if remaining == Some(0) {
                    break;
                }
            }
        });
        Ok(Reader { start, events })
    }

    async fn close_pit(client: &Elasticsearch, pit: &str) {
        let _ = client
            .close_point_in_time()
            .body(json!({ "id": pit }))
            .send()
            .await;
    }

    async fn open_pit(client: &Elasticsearch, index: &str) -> Result<String, Error> {
        let opened: Pit = read(
            client
                .open_point_in_time(OpenPointInTimeParts::Index(&[index]))
                .keep_alive(KEEP_ALIVE)
                .send()
                .await?,
        )
        .await?;
        Ok(opened.id)
    }

    async fn fetch_page(
        client: &Elasticsearch,
        pit: &mut String,
        query: &Map<String, JsonValue>,
        after: Option<&[i64]>,
        size: u64,
    ) -> Result<Page, Error> {
        let mut body = json!({
            "size": size,
            "query": query,
            "pit": { "id": pit.as_str(), "keep_alive": KEEP_ALIVE },
            "sort": [{ "_shard_doc": "asc" }],
        });
        if let Some(after) = after {
            body["search_after"] = json!(after);
        }
        let result = async {
            let mut page: Page =
                read(client.search(SearchParts::None).body(body).send().await?).await?;
            if let Some(id) = page.pit_id.take() {
                *pit = id;
            }
            // A 200 can hold hits from only some shards.
            if page.timed_out || page.shards.failed > 0 {
                return Err(Error::EsPartial {
                    timed_out: page.timed_out,
                    failed: page.shards.failed,
                    reason: page
                        .shards
                        .failures
                        .first()
                        .map(|failure| failure["reason"].to_string())
                        .unwrap_or_default(),
                });
            }
            if page.hits.hits.last().is_some_and(|hit| hit.sort.is_empty()) {
                return Err(Error::InvalidArgument(
                    "Elasticsearch page has no continuation sort key".into(),
                ));
            }
            Ok(page)
        }
        .await;
        if result.is_err() {
            Self::close_pit(client, pit).await;
        }
        result
    }
}

/// `error_for_status_code` drops the body, which is where elasticsearch says
/// what it disliked.
async fn read<T: for<'de> Deserialize<'de>>(response: Response) -> Result<T, Error> {
    let status = response.status_code().as_u16();
    if status >= 400 {
        let body: JsonValue = response.json().await?;
        let reason = match body["error"]["reason"].as_str() {
            Some(reason) => reason.to_string(),
            None => body.to_string(),
        };
        return Err(Error::EsStatus { status, reason });
    }
    Ok(response.json().await?)
}

#[derive(Deserialize)]
struct Pit {
    id: String,
}

#[derive(Deserialize)]
struct Page {
    pit_id: Option<String>,
    timed_out: bool,
    #[serde(rename = "_shards")]
    shards: Shards,
    hits: Hits,
}

#[derive(Deserialize)]
struct Shards {
    failed: u32,
    /// Absent when no shard failed.
    #[serde(default)]
    failures: Vec<JsonValue>,
}

#[derive(Deserialize)]
struct Hits {
    hits: Vec<Hit>,
}

#[derive(Deserialize)]
struct Hit {
    #[serde(rename = "_id", default)]
    id: String,
    #[serde(rename = "_source", default)]
    source: Map<String, JsonValue>,
    sort: Vec<i64>,
}
