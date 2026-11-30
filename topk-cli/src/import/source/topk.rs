use std::collections::HashMap;

use futures::TryStreamExt;

use topk_rs::proto::v1::data::Value;
use topk_rs::query::{field, filter, SortOrder};

use super::scan::{Cursor, PartId, ReadEvent, ReadStream, Record, Scan, SourceLocation, Table};
use crate::import::error::Error;
use crate::import::value::ID;
use topk_rs::proto::v1::control::FieldSpec;
use topk_rs::Client;

pub struct Topk {
    client: Client,
    table: Table,
}

impl Topk {
    pub fn new(client: Client, name: String, schema: HashMap<String, FieldSpec>) -> Topk {
        let table = Table {
            columns: std::iter::once((ID.to_string(), FieldSpec::text(false)))
                .chain(schema)
                .collect(),
            file_schema: Vec::new(),
            from: SourceLocation::Object(name),
            key: Some(ID.to_string()),
            complete: false,
        };
        Topk { client, table }
    }

    pub async fn discover(&self) -> Result<Table, Error> {
        if self
            .client
            .collection(self.table.from.value())
            .list_partitions(None)
            .await?
            .try_next()
            .await?
            .is_some()
        {
            return Err(Error::InvalidArgument(format!(
                "collection {:?} has named partitions; copying partitioned collections is not supported",
                self.table.from
            )));
        }
        Ok(self.table.clone())
    }

    /// Keyset pages ordered by `_id`, so a page boundary is a resume point.
    /// `fetch` and not `select`: a select of an indexed vector is refused by the
    /// server, and returns the index's quantized copy where it is not.
    pub fn scan(
        &self,
        scan: &Scan,
        after: Option<Cursor>,
        mut first: u64,
    ) -> Result<ReadStream, Error> {
        if scan.filter.is_some() {
            return Err(Error::InvalidArgument(
                "--filter is not supported for topk:// sources".into(),
            ));
        }
        let mut cursor = match &after {
            None => String::new(),
            Some(Cursor::Key(key)) => key.clone(),
            Some(other) => {
                return Err(Error::InvalidArgument(format!(
                    "resume cursor {other} does not fit {}",
                    scan.from
                )))
            }
        };
        let collection = self.client.collection(scan.from.value());
        let mut remaining = scan.limit;

        let stream = async_stream::try_stream! {
            yield ReadEvent::Open { part: PartId::Scan, after };
            while remaining != Some(0) {
                // 10k is the server's cap on a sorted `limit`.
                let size = remaining.unwrap_or(10_000).min(10_000);
                let documents = collection
                    .query(
                        filter(field(ID).gt(cursor.clone()))
                            .sort((field(ID), SortOrder::Asc))
                            .limit(size)
                            .fetch(["*"]),
                        None,
                        None,
                    )
                    .await?;
                let count = documents.len() as u64;
                if let Some(remaining) = &mut remaining {
                    *remaining -= count;
                }
                if let Some(last) = documents.last() {
                    cursor = last.fields.get(ID).and_then(Value::as_string)
                        .ok_or_else(|| Error::InvalidArgument("TopK page has no valid continuation id".into()))?
                        .to_string();
                    yield ReadEvent::Rows {
                        part: PartId::Scan,
                        after: Cursor::Key(cursor.clone()),
                        first,
                        rows: documents
                            .into_iter()
                            .map(|document| Ok(document.fields.into_iter().collect::<Record>()))
                            .collect(),
                    };
                    first += count;
                }
                if count < size {
                    yield ReadEvent::Eof { part: PartId::Scan };
                    break;
                }
            }
        };
        Ok(Box::pin(stream))
    }
}
