mod arrow;
mod conn;
mod creds;
pub mod files;
mod read;
mod sql;

use duckdb::{Connection, OptionalExt};
use tokio::task::spawn_blocking;

use crate::import::error::Error;
use crate::import::source::scan::{
    Cursor, PartId, ReadEvent, ReadStream, Scan, SourceLocation, Table,
};

use super::uri::SourceUrl;
use conn::{columns, install, open, stream};
pub use creds::aws_process_profile;
use read::Query;
use sql::lit;

/// A database DuckDB attaches and reads tables from.
#[derive(Clone, Debug)]
pub enum Duckdb {
    Postgres { url: SourceUrl, object: String },
    Mysql { url: SourceUrl, object: String },
    Sqlite { path: String, object: String },
}

impl Duckdb {
    /// A connection attached to the database.
    fn connect(&self) -> Result<Connection, Error> {
        let conn = open()?;
        let (ext, dsn) = match self {
            Duckdb::Postgres { url, .. } => ("postgres", url.0.as_str()),
            Duckdb::Mysql { url, .. } => ("mysql", url.0.as_str()),
            Duckdb::Sqlite { path, .. } => ("sqlite", path.as_str()),
        };
        install(&conn, ext)?;
        conn.execute_batch(&format!(
            "ATTACH '{}' AS src (TYPE {ext}, READ_ONLY); USE src;",
            lit(dsn),
        ))
        // Duckdb echoes the DSN verbatim, password included.
        .map_err(|e| {
            let redacted = match self {
                Duckdb::Postgres { url, .. } | Duckdb::Mysql { url, .. } => url.to_string(),
                _ => dsn.to_string(),
            };
            Error::InvalidArgument(e.to_string().replace(dsn, &redacted))
        })?;
        Ok(conn)
    }

    fn key(&self, conn: &Connection, schema: &str, table: &str) -> Result<Option<String>, Error> {
        let sql = match self {
            Duckdb::Sqlite { .. } => format!(
                "SELECT * FROM sqlite_query('src', '{}')",
                lit(&format!(r#"
                SELECT c.name AS column_name, 0 AS priority
                FROM sqlite_master t JOIN pragma_table_info(t.name) c
                WHERE t.type = 'table' AND t.name = '{}' AND c.pk > 0
                  AND (SELECT count(*) FROM pragma_table_info(t.name) WHERE pk > 0) = 1
                  AND (c."notnull" = 1 OR (upper(c.type) = 'INTEGER'
                       AND NOT EXISTS (SELECT 1 FROM pragma_index_list(t.name) WHERE origin = 'pk')))
                UNION ALL
                SELECT min(c.name), 1
                FROM sqlite_master t JOIN pragma_index_list(t.name) i
                JOIN pragma_index_info(i.name) k JOIN pragma_table_info(t.name) c ON c.cid = k.cid
                WHERE t.type = 'table' AND t.name = '{}' AND i."unique" = 1 AND i.partial = 0
                GROUP BY t.name, i.name
                HAVING count(*) = 1 AND min(c."notnull") = 1
                   AND (SELECT count(*) FROM pragma_index_info(i.name)) = 1
                ORDER BY priority, column_name
            "#, lit(table), lit(table)))
            ),
            Duckdb::Postgres { .. } => format!(
                "SELECT * FROM postgres_query('src', '{}')",
                lit(&format!("SELECT a.attname \
                 FROM pg_catalog.pg_index i \
                 JOIN pg_catalog.pg_class t ON t.oid = i.indrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace \
                 JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid AND a.attnum = i.indkey[0] \
                 WHERE n.nspname = '{}' AND t.relname = '{}' AND i.indisunique AND i.indisvalid AND i.indnkeyatts = 1 \
                   AND i.indpred IS NULL AND i.indexprs IS NULL AND a.attnotnull \
                 ORDER BY i.indisprimary DESC, a.attname", lit(schema), lit(table)))
            ),
            Duckdb::Mysql { .. } => format!(
                "SELECT min(s.column_name) AS column_name \
                 FROM src.information_schema.statistics s \
                 LEFT JOIN src.information_schema.columns c \
                   ON c.table_schema = s.table_schema AND c.table_name = s.table_name \
                  AND c.column_name = s.column_name \
                 WHERE s.table_schema = '{}' AND s.table_name = '{}' AND s.non_unique = 0 \
                 GROUP BY s.table_schema, s.table_name, s.index_name \
                 HAVING count(*) = 1 AND min(c.is_nullable) = 'NO' \
                 ORDER BY CASE WHEN s.index_name = 'PRIMARY' THEN 0 ELSE 1 END, column_name", lit(schema), lit(table),
            ),
        };
        let transaction = conn.unchecked_transaction()?;
        Ok(transaction
            .query_row(&sql, [], |row| row.get(0))
            .optional()?)
    }

    pub async fn discover(&self) -> Result<Table, Error> {
        let duck = self.clone();
        spawn_blocking(move || -> Result<Table, Error> {
            let conn = duck.connect()?;
            let (object, hidden): (&str, _) = match &duck {
                Duckdb::Postgres { object, .. } => (object, "'information_schema', 'pg_catalog'"),
                Duckdb::Mysql { object, .. } => (object, "'information_schema', 'mysql', 'sys', 'performance_schema'"),
                Duckdb::Sqlite { object, .. } => (object, "''"),
            };
            let mut stmt = conn.prepare(&format!(
                "SELECT schema_name, table_name FROM duckdb_tables() \
                 WHERE database_name = 'src' AND schema_name NOT IN ({hidden}) \
                 AND (schema_name || '.' || table_name = ? OR table_name = ?) ORDER BY 1, 2"
            ))?;
            let names = stmt.query_map([object, object], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            let (schema, table) = match names.as_slice() {
                [(schema, table)] => (schema, table),
                [] => {
                    let mut stmt = conn.prepare(&format!(
                        "SELECT schema_name || '.' || table_name FROM duckdb_tables() \
                         WHERE database_name = 'src' AND schema_name NOT IN ({hidden}) ORDER BY 1 LIMIT 21"
                    ))?;
                    let mut tables = stmt.query_map([], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
                    if tables.len() > 20 { tables[20] = "…".into(); }
                    return Err(Error::InvalidArgument(match tables.is_empty() {
                        true => format!("source object {object:?} was not found: the database has no tables"),
                        false => format!("source object {object:?} was not found — available: {}", tables.join(", ")),
                    }));
                }
                _ => return Err(Error::InvalidArgument(format!("source object {object:?} is ambiguous; qualify it with its schema"))),
            };
            if schema.contains('.') || table.contains('.') {
                return Err(Error::InvalidArgument(format!("schema {schema:?}, table {table:?}: dots inside schema or table names are not supported")));
            }
            let from = SourceLocation::Object(format!("{schema}.{table}"));
            let key = duck.key(&conn, schema, table)?;
            let columns = columns(&conn, &format!("SELECT * FROM {} LIMIT 0", sql::table(&from.value())), &from)?;
            Ok(Table { from, columns, file_schema: Vec::new(), key, complete: true })
        }).await?
    }

    pub fn table<'a>(
        &self,
        scan: &Scan,
        columns: impl IntoIterator<Item = &'a str>,
        key: &str,
        after: Option<&str>,
        chunk_bytes: u64,
        first: u64,
    ) -> ReadStream {
        // The resume key is fetched alongside the mapped source columns.
        // A table has one validated schema, and for postgres the list has to be
        // plain anyway: the query runs on the server. Postgres runs the query itself through
        // `postgres_query`; `mysql_query` breaks under a prepared statement ("Lost connection
        // to server during query"), so mysql reads through duckdb like sqlite.
        let query = Query::table(
            scan,
            columns,
            key,
            after,
            matches!(self, Duckdb::Postgres { .. }),
        );
        let duck = self.clone();
        let limit = scan.limit;
        let after = after.map(|value| Cursor::Sql {
            column: key.to_string(),
            value: value.to_string(),
        });
        stream(move |tx, interrupts| async move {
            spawn_blocking(move || {
                if tx
                    .blocking_send(ReadEvent::Open {
                        part: PartId::Scan,
                        after,
                    })
                    .is_err()
                {
                    return Ok(());
                }
                let registered = interrupts.register(duck.connect()?)?;
                let read = query.read(&registered.conn, &tx, &PartId::Scan, chunk_bytes, first)?;
                if limit.is_none_or(|limit| read < limit) {
                    let _ = tx.blocking_send(ReadEvent::Eof { part: PartId::Scan });
                }
                Ok(())
            })
            .await?
        })
    }
}
