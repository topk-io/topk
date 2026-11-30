use std::str::FromStr;

use futures::TryStreamExt;
use indexmap::IndexMap;
use mongodb::bson::{self, doc, Bson as Wire, Document as BsonDoc};
use mongodb::options::{ClientOptions, ConnectionString};
use mongodb::{Client, Database};
use topk_rs::proto::v1::control::{field_type_list::ListValueType, FieldSpec};
use topk_rs::proto::v1::data::Value;

use super::scan::{Cursor, PartId, ReadEvent, ReadStream, Record, Scan, SourceLocation, Table};
use crate::import::error::Error;
use crate::import::value::ID;

pub struct Mongo {
    db: Database,
    pub object: String,
}

/// A query document; the default matches everything.
#[derive(Default)]
pub struct Filter(BsonDoc);

impl FromStr for Filter {
    type Err = Error;

    fn from_str(filter: &str) -> Result<Filter, Error> {
        serde_json::from_str::<serde_json::Value>(filter)
            .map_err(|e| e.to_string())
            .and_then(|json| mongodb::bson::to_document(&json).map_err(|e| e.to_string()))
            .map(Filter)
            .map_err(|e| {
                Error::InvalidArgument(format!(
                    "filter {filter:?} is not a mongodb query document, \
                     e.g. '{{\"year\": {{\"$gt\": 2000}}}}' ({e})"
                ))
            })
    }
}

impl Mongo {
    pub async fn connect(connection: ConnectionString, object: String) -> Result<Mongo, Error> {
        let client = Client::with_options(ClientOptions::parse(connection).await?)?;
        let db = client
            .default_database()
            .ok_or_else(|| Error::InvalidArgument("mongodb source names no database".into()))?;
        Ok(Mongo { db, object })
    }

    pub async fn discover(&self) -> Result<Table, Error> {
        let mut cursor = self
            .db
            .collection::<BsonDoc>(&self.object)
            .aggregate([doc! { "$sample": { "size": 1000 } }])
            .await?;

        // Type on first sight; array length agreed across samples, or 0 on
        // disagreement.
        let mut fields: IndexMap<String, (FieldSpec, Option<u32>)> = IndexMap::new();
        while let Some(document) = cursor.try_next().await? {
            for (key, value) in &document {
                if matches!(value, Wire::Null | Wire::Undefined) {
                    continue;
                }
                let (kind, len) = fields
                    .entry(key.clone())
                    .or_insert_with(|| (ty(value), None));
                // CONVENTION: Decimal128 in any sample → text; f64 can't hold its precision
                if matches!(value, Wire::Decimal128(_)) {
                    *kind = FieldSpec::text(false);
                }
                if let Wire::Array(items) = value {
                    let seen = items.len() as u32;
                    *len = Some(match *len {
                        None => seen,
                        Some(agreed) if agreed == seen => seen,
                        Some(_) => 0,
                    });
                }
            }
        }
        let columns = fields
            .into_iter()
            .map(|(name, (kind, len))| {
                let field = match len.filter(|dim| *dim > 0) {
                    // CONVENTION: float array, same length n in every sample → vector:<n>
                    Some(dim) if kind == FieldSpec::list(false, ListValueType::Float) => {
                        FieldSpec::f32_vector(dim, false)
                    }
                    _ => kind,
                };
                (name, field)
            })
            .collect();
        Ok(Table {
            file_schema: Vec::new(),
            from: SourceLocation::Object(self.object.clone()),
            columns,
            key: Some(ID.to_string()),
            complete: false,
        })
    }

    /// Ordered by the id (`_id` is always indexed); the cursor is the last id as
    /// canonical extended JSON, which keeps its BSON type. `exclude` names fields dropped
    /// before conversion.
    pub fn scan(
        &self,
        scan: &Scan,
        exclude: Vec<String>,
        after: Option<Cursor>,
        mut first: u64,
    ) -> Result<ReadStream, Error> {
        let mut remaining = scan.limit;
        let Filter(mut filter) = scan
            .filter
            .as_deref()
            .map(str::parse)
            .transpose()?
            .unwrap_or_default();
        if let Some(cursor) = &after {
            let key = match cursor {
                Cursor::Mongo(key) => key,
                other => {
                    return Err(Error::InvalidArgument(format!(
                        "resume cursor {other} does not fit {}",
                        scan.from
                    )))
                }
            };
            let value = Wire::try_from(serde_json::from_str::<serde_json::Value>(key)?).map_err(
                |error| Error::InvalidArgument(format!("bad resume cursor {key:?}: {error}")),
            )?;
            filter =
                doc! { "$and": [filter, { "$expr": { "$gt": ["$_id", { "$literal": value }] } }] };
        }
        let collection = self.db.collection::<BsonDoc>(&scan.from.value());

        let stream = async_stream::try_stream! {
            yield ReadEvent::Open { part: PartId::Scan, after };
            // No 10m idle timeout under sink backpressure.
            let mut find = collection
                .find(filter)
                .sort(doc! { ID: 1 })
                .no_cursor_timeout(true);
            if let Some(n) = remaining.and_then(|n| i64::try_from(n).ok()) {
                find = find.limit(n);
            }
            let mut cursor = find.await?;
            while remaining != Some(0) {
                let mut rows = Vec::new();
                let mut after = None;
                let end = loop {
                    if rows.len() == 1000 || remaining == Some(0) {
                        break Ok(false);
                    }
                    let document = match cursor.try_next().await {
                        Ok(Some(document)) => document,
                        Ok(None) => break Ok(true),
                        Err(error) => break Err(Error::from(error)),
                    };
                    let key = match document.get(ID) {
                        Some(value) => value.clone().into_canonical_extjson().to_string(),
                        None => break Err(Error::InvalidArgument("MongoDB document has no continuation _id".into())),
                    };
                    after = Some(Cursor::Mongo(key));
                    rows.push(document
                        .into_iter()
                        .filter(|(key, _)| !exclude.contains(key))
                        .map(|(key, value)| Ok((key, self::value(value)?)))
                        .collect::<Result<Record, Error>>());
                    if let Some(remaining) = &mut remaining {
                        *remaining -= 1;
                    }
                };
                if let Some(after) = after {
                    let count = rows.len() as u64;
                    yield ReadEvent::Rows { part: PartId::Scan, after, first, rows };
                    first += count;
                }
                if end? {
                    yield ReadEvent::Eof { part: PartId::Scan };
                    break;
                }
            }
        };
        Ok(Box::pin(stream))
    }
}

fn ty(input: &Wire) -> FieldSpec {
    match input {
        Wire::Boolean(_) => FieldSpec::boolean(false),
        Wire::Int32(_) | Wire::Int64(_) => FieldSpec::integer(false),
        Wire::Double(_) => FieldSpec::float(false),
        Wire::Decimal128(_) => FieldSpec::text(false),
        Wire::DateTime(_) => FieldSpec::timestamp(false),
        Wire::Binary(_) => FieldSpec::bytes(false),
        Wire::Document(_) => FieldSpec::r#struct(false, Vec::<(String, FieldSpec)>::new()),
        Wire::Array(items) => list_type(items)
            .map(|kind| FieldSpec::list(false, kind))
            .unwrap_or_else(|| FieldSpec::text(false)),
        _ => FieldSpec::text(false),
    }
}

fn list_type(items: &[Wire]) -> Option<ListValueType> {
    if items.is_empty() {
        return Some(ListValueType::Float);
    }
    if items
        .iter()
        .all(|b| matches!(b, Wire::Int32(_) | Wire::Int64(_)))
    {
        return Some(ListValueType::Integer);
    }
    if items
        .iter()
        .all(|b| matches!(b, Wire::Int32(_) | Wire::Int64(_) | Wire::Double(_)))
    {
        return Some(ListValueType::Float);
    }
    // CONVENTION: a Decimal128 among numbers → text_list; f64 can't hold its precision
    if items.iter().all(|b| matches!(b, Wire::String(_)))
        || items.iter().all(|b| {
            matches!(
                b,
                Wire::Int32(_) | Wire::Int64(_) | Wire::Double(_) | Wire::Decimal128(_)
            )
        })
    {
        return Some(ListValueType::String);
    }
    None
}

fn value(input: Wire) -> Result<Value, Error> {
    Ok(match input {
        Wire::Null | Wire::Undefined => Value::null(),
        Wire::Boolean(b) => Value::bool(b),
        Wire::Int32(i) => Value::i64(i as i64),
        Wire::Int64(i) => Value::i64(i),
        Wire::Double(f) => Value::f64(f),
        Wire::String(s) => Value::string(s),
        Wire::ObjectId(oid) => Value::string(oid.to_hex()),
        Wire::Binary(bin) => Value::binary(bin.bytes),
        Wire::DateTime(dt) => Value::string(
            dt.try_to_rfc3339_string()
                .unwrap_or_else(|_| dt.to_string()),
        ),
        Wire::Decimal128(d) => Value::string(d.to_string()),
        Wire::Document(document) => {
            let mut out = Vec::with_capacity(document.len());
            for (key, v) in document {
                out.push((key, value(v)?));
            }
            Value::r#struct(out)
        }
        // Empty lists default to float, same as the Arrow path.
        Wire::Array(items) if items.is_empty() => Value::list(Vec::<f32>::new()),
        Wire::Array(items) => match list_type(&items) {
            Some(ListValueType::Integer) => Value::list(
                bson::from_bson::<Vec<i64>>(Wire::Array(items))
                    .map_err(|error| Error::InvalidArgument(error.to_string()))?,
            ),
            Some(ListValueType::Float) => Value::list(
                bson::from_bson::<Vec<f64>>(Wire::Array(items))
                    .map_err(|error| Error::InvalidArgument(error.to_string()))?,
            ),
            Some(ListValueType::String) => Value::list(
                items
                    .into_iter()
                    .map(|b| match b {
                        Wire::String(s) => s,
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>(),
            ),
            _ => {
                return Err(Error::InvalidArgument(
                    "list mixes types; TopK lists hold numbers or strings, not both".to_string(),
                ))
            }
        },
        other => Value::string(other.to_string()),
    })
}
