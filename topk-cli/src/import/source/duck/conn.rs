use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use duckdb::{Config, Connection, InterruptHandle};
use tokio::sync::mpsc;
use topk_rs::proto::v1::control::FieldSpec;
use tracing::debug;

use crate::import::error::Error;
use crate::import::source::scan::{ReadEvent, ReadStream, SourceLocation};

use super::arrow;
use super::sql::lit;

pub type Sender = mpsc::Sender<ReadEvent>;

/// Per-reader duckdb budget. duckdb's default is 80% of RAM *per connection*,
/// which concurrent readers multiply into an OOM-kill; a 1.3 GiB single-row-group
/// parquet needs the whole column chunk resident.
const READER_MEMORY: u64 = 4 << 30;

/// Connections a stream's producer has open. Dropping the stream interrupts them, so a
/// producer stops in its running query rather than at its next send.
pub struct Interrupts(Mutex<Option<Vec<Arc<InterruptHandle>>>>);

impl Interrupts {
    /// Fails once the stream is gone, so the producer does not start another query.
    pub fn register(self: &Arc<Self>, conn: Connection) -> Result<Registered, Error> {
        match self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            Some(handles) => {
                handles.push(conn.interrupt_handle());
                Ok(Registered {
                    interrupts: self.clone(),
                    conn,
                })
            }
            None => Err(Error::InvalidArgument("the read was cancelled".into())),
        }
    }
}

/// Takes a connection out of its stream's interrupts when dropped. An interrupt that
/// reaches a connection while it closes is a use after free.
#[must_use = "dropping this takes the connection out of the stream's interrupts"]
pub struct Registered {
    interrupts: Arc<Interrupts>,
    pub conn: Connection,
}

impl Drop for Registered {
    fn drop(&mut self) {
        if let Some(handles) = self
            .interrupts
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            let handle = self.conn.interrupt_handle();
            handles.retain(|registered| !Arc::ptr_eq(registered, &handle));
        }
    }
}

/// Owned by the stream: interrupts every registered connection when the stream drops.
struct InterruptOnDrop(Arc<Interrupts>);

impl Drop for InterruptOnDrop {
    fn drop(&mut self) {
        // Interrupt under the lock. `Registered` takes the same lock before its connection
        // closes, so no handle here belongs to a closing connection.
        let mut handles = self.0 .0.lock().unwrap_or_else(PoisonError::into_inner);
        for handle in handles.take().into_iter().flatten() {
            handle.interrupt();
        }
    }
}

/// An in-memory connection with the reader's settings.
pub fn open() -> Result<Connection, Error> {
    let conn = Connection::open_in_memory_with_flags(Config::default().threads(1)?)?;
    // One thread, in order: rows arrive as stored, which makes a row offset
    // a resume point; more threads measured the same. A file is read once
    // per connection, so the remote file cache only keeps a copy of it.
    conn.execute_batch(&format!(
        "SET preserve_insertion_order = true; SET memory_limit = '{}MiB'; \
         SET enable_external_file_cache = false; SET temp_directory = '{}';",
        READER_MEMORY >> 20,
        lit(&std::env::temp_dir()
            .join("topk-import")
            .display()
            .to_string())
    ))?;
    Ok(conn)
}

pub fn install(conn: &Connection, ext: &str) -> Result<(), Error> {
    debug!(extension = ext, "loading DuckDB extension");
    conn.execute_batch(&format!("INSTALL {ext}; LOAD {ext};"))
        .map_err(|e| extension_error(ext, e))
}

/// The columns `sql` returns, as TopK fields.
pub fn columns(
    conn: &Connection,
    sql: &str,
    from: &SourceLocation,
) -> Result<Vec<(String, FieldSpec)>, Error> {
    let mut stmt = conn.prepare(sql).map_err(|e| read_error(from, None, e))?;
    let schema = stmt
        .query_arrow([])
        .map_err(|e| read_error(from, None, e))?
        .get_schema();
    let columns: Vec<_> = schema
        .fields()
        .iter()
        .map(|column| {
            (
                column.name().clone(),
                arrow::ty(column.data_type()).unwrap_or_default(),
            )
        })
        .collect();
    if columns.is_empty() {
        return Err(Error::InvalidArgument(format!(
            "no columns discovered for {from}"
        )));
    }
    Ok(columns)
}

pub fn stream<F>(produce: impl FnOnce(Sender, Arc<Interrupts>) -> F + Send + 'static) -> ReadStream
where
    F: Future<Output = Result<(), Error>> + Send + 'static,
{
    // One message per arrow batch; per-row sends make the channel the bottleneck.
    let (tx, mut rx) = mpsc::channel(2);
    let interrupts = Arc::new(Interrupts(Mutex::new(Some(Vec::new()))));
    Box::pin(async_stream::try_stream! {
        let _interrupt = InterruptOnDrop(interrupts.clone());
        let result = {
            let mut reader = std::pin::pin!(produce(tx, interrupts));
            loop {
                tokio::select! {
                    biased;
                    result = &mut reader => break result,
                    Some(chunk) = rx.recv() => yield chunk,
                }
            }
        };
        result?;
        while let Some(chunk) = rx.recv().await { yield chunk; }
    })
}

pub fn extension_error(ext: &str, e: duckdb::Error) -> Error {
    Error::InvalidArgument(format!(
        "cannot load the duckdb {ext} extension (downloaded on first use — are you offline?): {e}"
    ))
}

/// duckdb's message without the query it failed in, after the source it read.
pub fn read_error(from: &SourceLocation, filter: Option<&str>, e: duckdb::Error) -> Error {
    let e = e.to_string();
    let mut message = format!(
        "reading {from}: {}",
        e.split("\n\nLINE ").next().unwrap_or(&e).trim()
    );
    if let Some(filter) = filter {
        message.push_str(&format!(" (filter: {filter:?})"));
    }
    // A private or gated dataset answers 401 or 404 without a token.
    if from.value().starts_with("hf://")
        && std::env::var_os("HF_TOKEN").is_none()
        && !Path::new(&*shellexpand::tilde("~/.cache/huggingface/token")).exists()
    {
        message.push_str("; a private or gated dataset needs HF_TOKEN or `hf auth login`");
    }
    Error::InvalidArgument(message)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures::TryStreamExt;
    use rstest::rstest;
    use tokio::sync::oneshot;
    use tokio::task::spawn_blocking;

    use super::*;

    #[rstest]
    #[case::source_error(false)]
    #[case::reader_panic(true)]
    #[tokio::test]
    async fn reader_failure_releases_stream(#[case] panic: bool) {
        let (release, blocked) = oneshot::channel::<()>();
        let (ready, started) = std::sync::mpsc::channel();
        let mut stream = stream(move |tx, _| async move {
            spawn_blocking(move || {
                let mut readers = tokio::task::JoinSet::new();
                readers.spawn_blocking(move || {
                    ready.send(()).unwrap();
                    let _ = blocked.blocking_recv();
                    drop(tx);
                });
                started.recv().unwrap();
                if panic {
                    panic!("reader panicked");
                }
                Err::<(), _>(Error::InvalidArgument("reader failed".into()))
            })
            .await?
        });
        let result = tokio::time::timeout(Duration::from_secs(1), stream.try_next()).await;
        drop(release);
        drop(stream);
        match result.unwrap() {
            Err(Error::Join(error)) if panic => assert!(error.is_panic()),
            Err(Error::InvalidArgument(message)) if !panic => assert_eq!(message, "reader failed"),
            _ => panic!("reader failure was not propagated"),
        }
    }

    #[tokio::test]
    async fn dropped_stream_interrupts_its_query() {
        let (started, running) = std::sync::mpsc::channel();
        let (finished, done) = std::sync::mpsc::channel();
        let mut stream = stream(move |_, interrupts| async move {
            spawn_blocking(move || {
                let registered = interrupts.register(open()?)?;
                started.send(()).unwrap();
                let count = registered.conn.query_row(
                    "SELECT count(*) FROM range(10000000000) t(i) WHERE i % 7 = 3",
                    [],
                    |row| row.get::<_, i64>(0),
                );
                finished.send(count.is_err()).unwrap();
                Ok(())
            })
            .await?
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), stream.try_next())
                .await
                .is_err()
        );
        running.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(stream);
        assert!(done.recv_timeout(Duration::from_secs(5)).unwrap());
    }
}
