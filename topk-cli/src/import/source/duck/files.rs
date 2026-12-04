use std::path::is_separator;

use duckdb::Connection;
use tokio::task::{spawn_blocking, JoinSet};
use topk_rs::proto::v1::control::FieldSpec;
use tracing::debug;

use crate::import::error::Error;
use crate::import::source::file::{local_path, File, Format};
use crate::import::source::scan::{
    Cursor, PartId, ReadEvent, ReadStream, Readers, Resume, Scan, Table,
};

use super::conn::{columns, extension_error, install, open, read_error, stream};
use super::creds::secret;
use super::read::Query;
use super::sql::{self, lit, quoted};

/// A glob over more than `sample` json or parquet files is described by `sample`
/// of them, evenly spread from the first to the last.
pub async fn discover(file: &File, sample: usize) -> Result<Table, Error> {
    let file = file.clone();
    spawn_blocking(move || -> Result<Table, Error> {
        file.validate()?;
        let from = file.location(&file.path);
        let conn = connect(&file)
            .map_err(|error| anyhow::Error::new(error).context(format!("reading {from}")))?;
        // A glob's schema is the union of its files' schemas, read one file per thread; order does not matter here.
        conn.execute_batch("SET threads = 16;")?;
        let mut complete = true;
        let mut relation = sql::read(file.format, format!("'{}'", lit(&file.glob())));
        if matches!(file.format, Format::Json | Format::Parquet) {
            let (all, sample) = (list(&conn, &file)?, sample.max(2));
            if all.is_empty() {
                return Err(Error::InvalidArgument(format!("reading {from}: No files found")));
            }
            if all.len() > sample {
                complete = false;
                relation = sql::files(&file, (0..sample).map(|i| all[i * (all.len() - 1) / (sample - 1)].as_str()));
            } else {
                relation = sql::files(&file, all.iter().map(String::as_str));
            }
        }
        let mut file_schema = conn.prepare(&format!("DESCRIBE SELECT * FROM {relation} LIMIT 0"))
            .and_then(|mut stmt| stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>())
            .map_err(|e| read_error(&from, None, e))?;
        let nulls = file_schema.iter().map(|(name, ty)| format!("NULL::{ty} AS {}", quoted(name))).collect::<Vec<_>>().join(", ");
        let mut columns = columns(&conn, &format!("SELECT {nulls} LIMIT 0"), &from)?;
        for (name, _) in &file.path_columns {
            if let Some((taken, _)) = columns.iter().find(|(column, _)| column.eq_ignore_ascii_case(name)) {
                return Err(Error::InvalidArgument(format!(
                    "{{{name}}} in {from}: the files already have a {taken:?} column; give the path column another name"
                )));
            }
            columns.push((name.clone(), FieldSpec::text(false)));
            file_schema.push((name.clone(), "VARCHAR".into()));
        }
        Ok(Table { from, columns, file_schema, key: None, complete })
    }).await?
}

/// Files in glob order, one query each, `settings.count` of them at once; their chunks are
/// forwarded as they come. A cursor is `<file>:<rows read>`. Resuming `OFFSET`s into the
/// open files, and skips the files before the first of them and the `done` ones.
pub fn scan(
    file: File,
    scan: Scan,
    exclude: Vec<String>,
    after: Option<Resume>,
    settings: Readers,
) -> Result<ReadStream, Error> {
    if after.as_ref().is_some_and(|resume| {
        resume
            .open
            .iter()
            .any(|entry| !matches!(entry, (PartId::File(_), Cursor::Offset(_))))
            || resume
                .done
                .iter()
                .any(|part| !matches!(part, PartId::File(_)))
    }) {
        return Err(Error::InvalidArgument(format!(
            "resume cursor does not fit {}",
            scan.from
        )));
    }
    Ok(stream(move |tx, interrupts| async move {
        let (file, files) = {
            let interrupts = interrupts.clone();
            spawn_blocking(move || {
                let registered = interrupts.register(connect(&file)?)?;
                let mut files = list(&registered.conn, &file)?;
                drop(registered);
                if let Some(shard) = scan.shard {
                    let depth = file.fixed_depth();
                    files.retain(|path| {
                        shard.takes(path.splitn(depth + 1, is_separator).last().unwrap_or(path))
                    });
                }
                Ok::<_, Error>((file, files))
            })
            .await??
        };
        // Globs list in byte order, which is how the cursor compares.
        let mut planned = files.into_iter();
        // A limit is a running budget: the next query depends on the previous count.
        let count = match scan.limit {
            Some(_) => 1,
            None => settings.count,
        };
        let mut remaining = scan.limit;
        let mut readers = JoinSet::new();
        loop {
            while readers.len() < count && remaining != Some(0) {
                tokio::task::consume_budget().await;
                let path = match planned.next() {
                    Some(next) => next,
                    None => break,
                };
                let offset = match after.as_ref() {
                    None => 0,
                    Some(resume) => match resume.open.iter().find(|(part, _)| matches!(part, PartId::File(file) if file.as_ref() == path)) {
                        Some((_, Cursor::Offset(rows))) => *rows,
                        _ if resume.open.first().is_some_and(|(first, _)| matches!(first, PartId::File(file) if path.as_str() < file.as_ref())) => continue,
                        _ if resume.done.iter().any(|part| matches!(part, PartId::File(file) if file.as_ref() == path)) => continue,
                        _ => 0,
                    },
                };
                // The consumer learns of the file before a later file's rows reach it.
                let part = PartId::File(path.as_str().into());
                let open = ReadEvent::Open {
                    part: part.clone(),
                    after: Some(Cursor::Offset(offset)),
                };
                if tx.send(open).await.is_err() {
                    return Ok(());
                }
                let (file, tx, scan, exclude) =
                    (file.clone(), tx.clone(), scan.clone(), exclude.clone());
                let interrupts = interrupts.clone();
                readers.spawn_blocking(move || {
                    let registered = interrupts.register(connect(&file)?)?;
                    let query = Query::file(
                        &registered.conn,
                        &file,
                        &path,
                        &scan,
                        &exclude,
                        offset,
                        remaining,
                    )?;
                    let read =
                        query.read(&registered.conn, &tx, &part, settings.chunk_bytes, offset)?;
                    Ok::<_, Error>((part, read))
                });
            }
            let (part, read) = match readers.join_next().await {
                Some(reader) => reader??,
                None => break,
            };
            if remaining.is_none_or(|n| read < n) && tx.send(ReadEvent::Eof { part }).await.is_err()
            {
                return Ok(());
            }
            if let Some(n) = remaining.as_mut() {
                *n = n.saturating_sub(read);
            }
        }
        Ok(())
    }))
}

/// A connection able to read the files.
fn connect(file: &File) -> Result<Connection, Error> {
    let conn = open()?;
    match file.format {
        Format::Avro => install(&conn, "avro")?,
        // Community extensions live in a separate repo; a duckdb bump can 404 one.
        Format::Arrow => {
            debug!(extension = "arrow", "loading DuckDB community extension");
            conn.execute_batch("INSTALL arrow FROM community; LOAD arrow;")
                .map_err(|e| extension_error("arrow", e))?
        }
        Format::Json | Format::Parquet => {}
    }
    if let Some(store) = &file.store {
        // Without an endpoint, duckdb resolves r2:// against
        // amazonaws.com — silently querying the wrong cloud.
        if file.path.starts_with("r2://") && std::env::var("AWS_ENDPOINT_URL").is_err() {
            return Err(Error::InvalidArgument(
                "r2:// needs AWS_ENDPOINT_URL=https://<account-id>.r2.cloudflarestorage.com \
                 and R2 keys in AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY"
                    .to_string(),
            ));
        }
        install(&conn, "httpfs")?;
        secret(&conn, store)?;
    }
    Ok(conn)
}

/// The files a glob matches, in byte order; a plain path is its own list.
fn list(conn: &Connection, file: &File) -> Result<Vec<String>, Error> {
    let path = file.glob();
    if local_path(&path).is_some() {
        return Ok(vec![path]);
    }
    let mut stmt = conn
        .prepare(&format!(
            "SELECT file FROM glob('{}') ORDER BY 1",
            lit(&path)
        ))
        .map_err(|e| read_error(&file.location(&file.path), None, e))?;
    let files = stmt
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()
        .map_err(|e| read_error(&file.location(&file.path), None, e))?;
    Ok(files)
}
