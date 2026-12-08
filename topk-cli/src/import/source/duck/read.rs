use duckdb::arrow::record_batch::RecordBatch;
use duckdb::Connection;

use crate::import::error::Error;
use crate::import::source::file::File;
use crate::import::source::scan::{Cursor, PartId, ReadEvent, Record, Scan, SourceLocation};
use crate::import::value::text;

use super::arrow;
use super::conn::{read_error, Sender};
use super::sql::{self, lit, quoted};

/// A rendered query and what the reader needs alongside it: the source to name
/// in an error, its filter for context, and how the cursor advances.
pub struct Query {
    sql: String,
    from: SourceLocation,
    filter: Option<String>,
    key: Option<String>,
}

impl Query {
    /// An attached table ordered by the id column, so a batch's last id is a
    /// resume point.
    pub fn table<'a>(
        scan: &Scan,
        columns: impl IntoIterator<Item = &'a str>,
        key: &str,
        after: Option<&str>,
        pushdown: bool,
    ) -> Query {
        let columns = columns
            .into_iter()
            .map(quoted)
            .collect::<Vec<_>>()
            .join(", ");
        let mut sql = format!("SELECT {columns} FROM {}", sql::table(&scan.from.value()));
        let mut filters = Vec::new();
        if let Some(filter) = &scan.filter {
            filters.push(format!("({filter})"));
        }
        if let Some(value) = after {
            filters.push(format!("{} > '{}'", quoted(key), lit(value)));
        }
        if !filters.is_empty() {
            sql.push_str(&format!(" WHERE {}", filters.join(" AND ")));
        }
        sql.push_str(&format!(" ORDER BY {}", quoted(key)));
        if let Some(limit) = scan.limit {
            sql.push_str(&format!(" LIMIT {limit}"));
        }
        if pushdown {
            sql = format!("SELECT * FROM postgres_query('src', '{}')", lit(&sql));
        }
        Query {
            sql,
            from: scan.from.clone(),
            filter: scan.filter.clone(),
            key: Some(key.to_string()),
        }
    }

    /// One file of a glob, resumed at `offset`. Filters see planned columns the file lacks as
    /// typed NULLs; the file's own columns keep the file's types.
    pub fn file(
        conn: &Connection,
        file: &File,
        path: &str,
        scan: &Scan,
        exclude: &[String],
        offset: u64,
        limit: Option<u64>,
    ) -> Result<Query, Error> {
        let from = file.location(path);
        let mut relation = sql::files(file, [path]);
        for (name, value) in file.path_values(path)? {
            relation = format!(
                "(SELECT *, '{}' AS {} FROM {relation})",
                lit(value),
                quoted(name)
            );
        }
        if scan.filter.is_some() && !scan.file_schema.is_empty() {
            let sql = format!("SELECT * FROM {relation}");
            let present: Vec<String> = conn
                .prepare(&format!("DESCRIBE {sql}"))
                .and_then(|mut stmt| stmt.query_map([], |row| row.get(0))?.collect())
                .map_err(|e| read_error(&from, None, e))?;
            let missing: String = scan
                .file_schema
                .iter()
                .filter(|(name, _)| {
                    !present
                        .iter()
                        .any(|column| column.eq_ignore_ascii_case(name))
                })
                .map(|(name, ty)| format!(", NULL::{ty} AS {}", quoted(name)))
                .collect();
            relation = format!("(SELECT *{missing} FROM ({sql}))");
        }
        let projection = match exclude.is_empty() {
            true => "*".to_string(),
            false => {
                let names = exclude
                    .iter()
                    .map(|name| format!("'{}'", lit(name)))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("COLUMNS(lambda c: c NOT IN [{names}])")
            }
        };
        let mut sql = format!("SELECT {projection} FROM {relation}");
        if let Some(filter) = &scan.filter {
            sql.push_str(&format!(" WHERE ({filter})"));
        }
        if let Some(limit) = limit {
            sql.push_str(&format!(" LIMIT {limit}"));
        }
        if offset > 0 {
            sql.push_str(&format!(" OFFSET {offset}"));
        }
        Ok(Query {
            sql,
            from,
            filter: scan.filter.clone(),
            key: None,
        })
    }

    /// Returns the rows read; stops without error if the receiver goes away. A batch is cut
    /// into chunks of about `chunk_bytes`, its rows taken to be equally large.
    pub fn read(
        &self,
        conn: &Connection,
        tx: &Sender,
        part: &PartId,
        chunk_bytes: u64,
        first: u64,
    ) -> Result<u64, Error> {
        let error = |error| read_error(&self.from, self.filter.as_deref(), error);
        let mut stmt = conn.prepare(&self.sql).map_err(error)?;
        // `query_arrow` materializes the whole result; `stream_arrow` streams.
        // Stepped by hand: the iterator panics on a mid-stream failure, `step`
        // returns it.
        let _ = stmt.stream_arrow([]).map_err(error)?;
        let mut read = 0;
        while let Some(array) = stmt.step().map_err(error)? {
            let batch = RecordBatch::from(&array);
            let schema = batch.schema();
            let total = batch.num_rows();
            let step = (chunk_bytes.saturating_mul(total as u64)
                / (batch.get_array_memory_size() as u64).max(1))
            .clamp(1, total.max(1) as u64) as usize;
            for start in (0..total).step_by(step) {
                let end = total.min(start + step);
                read += (end - start) as u64;
                let mark = match &self.key {
                    Some(column) => {
                        let from = self.from.value();
                        let array = batch
                            .column_by_name(column)
                            .ok_or_else(|| invalid!("{from}: missing SQL resume key {column:?}"))?;
                        Cursor::Sql {
                            column: column.clone(),
                            value: arrow::value(array, end - 1).and_then(text).map_err(
                                |error| {
                                    invalid!(
                                        "{from}: cannot encode SQL resume key {column:?}: {error}"
                                    )
                                },
                            )?,
                        }
                    }
                    None => Cursor::Offset(first + read),
                };
                let rows: Vec<Result<Record, Error>> = (start..end)
                    .map(|row| {
                        schema
                            .fields()
                            .iter()
                            .zip(batch.columns())
                            .map(|(field, array)| {
                                let value = arrow::value(array, row)
                                    .map_err(|e| e.at(None, field.name()))?;
                                Ok((field.name().clone(), value))
                            })
                            .collect::<Result<Record, Error>>()
                    })
                    .collect();
                let event = ReadEvent::Rows {
                    part: part.clone(),
                    after: mark,
                    first: first + read - rows.len() as u64,
                    rows,
                };
                if tx.blocking_send(event).is_err() {
                    return Ok(read);
                }
            }
        }
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use tokio::sync::mpsc;

    use super::*;

    #[rstest]
    #[case::invalid_text("from_hex('FF')")]
    #[case::invalid_value("[NULL::INTEGER]")]
    fn invalid_resume_key_fails_read(#[case] key: &str) {
        let conn = Connection::open_in_memory().unwrap();
        let query = Query {
            sql: format!("SELECT {key} AS id"),
            from: SourceLocation::Object("records".into()),
            filter: None,
            key: Some("id".into()),
        };
        let (tx, mut rx) = mpsc::channel(1);
        let error = query
            .read(&conn, &tx, &PartId::Scan, u64::MAX, 0)
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidArgument(message) if message.contains("cannot encode SQL resume key"))
        );
        assert!(rx.try_recv().is_err());
    }
}
