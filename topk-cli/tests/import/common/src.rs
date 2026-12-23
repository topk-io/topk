use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use arrow::ipc::writer::FileWriter;
use futures::TryStreamExt;
use mongodb::bson;
use reqwest::Method;
use serde_json::Value;
use sqlx::{Executor, SqlitePool};
use topk::import::source::{Cursor, ReadEvent, Readers, Resume, Source, Uri, SAMPLE_FILES};
use topk::import::{Error, Plan};
use topk_rs::proto::v1::control::FieldSpec;
use topk_rs::proto::v1::data::Document;
use uuid::Uuid;

use super::seed::{es, json_object, mongo, mysql, pg, rustfs, sqlite, Backend};
use super::Ctx;

pub struct Src<'a>(&'a Ctx);

/// One chunk of a read, its rows as the documents the plan writes.
pub struct Chunk {
    pub docs: Vec<Document>,
    pub after: Cursor,
}

impl Ctx {
    /// Fixtures an import reads from.
    pub fn src(&self) -> Src<'_> {
        Src(self)
    }
}

impl Src<'_> {
    /// A parquet file holding `docs`, as DuckDB types them from JSON.
    pub fn docs(&self, docs: impl IntoIterator<Item = Document>) -> Uri {
        self.file(&self.next(), docs)
    }

    /// A parquet file holding what the DuckDB query `sql` selects, with its exact types.
    pub fn duck(&self, sql: &str) -> Uri {
        let path = self.0.path(&self.next());
        Self::copy(sql, &path);
        path.to_str().unwrap().parse().unwrap()
    }

    /// An Arrow file that preserves the query's fixed-size arrays.
    pub fn arrow(&self, sql: &str) -> Uri {
        let path = self.0.path(&self.next()).with_extension("arrow");
        let conn = duckdb::Connection::open_in_memory().unwrap();
        let mut stmt = conn.prepare(sql).unwrap();
        let batches = stmt.query_arrow([]).unwrap();
        let mut writer =
            FileWriter::try_new(std::fs::File::create(&path).unwrap(), &batches.get_schema())
                .unwrap();
        for batch in batches {
            writer.write(&batch).unwrap();
        }
        writer.finish().unwrap();
        path.to_str().unwrap().parse().unwrap()
    }

    /// `docs` at `name` in this test's directory: `.parquet` as DuckDB types them from JSON,
    /// or `.jsonl` as JSON lines.
    pub fn file(&self, name: &str, docs: impl IntoIterator<Item = Document>) -> Uri {
        let path = self.0.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let jsonl = self.jsonl(docs);
        match path.extension().and_then(|ext| ext.to_str()) {
            Some("jsonl") => std::fs::rename(&jsonl, &path).unwrap(),
            Some("parquet") => {
                Self::copy(
                    &format!(
                        "SELECT * FROM read_json_auto('{}')",
                        jsonl.display().to_string().replace('\'', "''")
                    ),
                    &path,
                );
                std::fs::remove_file(&jsonl).unwrap();
            }
            _ => panic!("{name}: a fixture file is .parquet or .jsonl"),
        }
        path.to_str().unwrap().parse().unwrap()
    }

    /// Fills `dir`, which holds the test's own `files`, with parquet files that have the columns
    /// of `sql` and no rows, up to `2 * SAMPLE_FILES - 1` files. They sort after the test's files.
    /// Discovery describes a folder of that size by the files at even positions, so a test file
    /// at an odd position is read but not described.
    pub fn sampled(&self, dir: &str, files: usize, sql: &str) {
        let dir = self.0.path(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("~000.parquet");
        Self::copy(&format!("SELECT * FROM ({sql}) LIMIT 0"), &first);
        for i in 1..2 * SAMPLE_FILES - 1 - files {
            std::fs::copy(&first, dir.join(format!("~{i:03}.parquet"))).unwrap();
        }
    }

    /// `bytes` unchanged at `name` in this test's directory.
    pub fn raw(&self, name: &str, bytes: impl AsRef<[u8]>) -> Uri {
        let path = self.0.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().parse().unwrap()
    }

    /// `pattern` in this test's directory, over files the test wrote.
    pub fn glob(&self, pattern: &str) -> Uri {
        self.0.path(pattern).to_str().unwrap().parse().unwrap()
    }

    /// A fresh name for a table, collection, index or role this test creates.
    pub fn name(&self) -> String {
        format!(
            "{}_{}",
            self.0.collection,
            &Uuid::new_v4().simple().to_string()[..8]
        )
    }

    /// A SQLite database that `sql` builds, read at `#table`.
    pub async fn sqlite(&self, sql: &str, table: &str) -> Uri {
        let path = self.0.path(&format!("{}.db", self.name()));
        let pool = SqlitePool::connect(&format!("sqlite://{}?mode=rwc", path.display()))
            .await
            .unwrap();
        pool.execute(sql).await.unwrap();
        pool.close().await;
        sqlite::source(&path, table).unwrap()
    }

    /// `docs` inserted into a new MongoDB collection.
    pub async fn mongo(&self, docs: impl IntoIterator<Item = bson::Document>) -> Uri {
        mongo::source(
            &mongo::seed(&self.name(), docs.into_iter().collect())
                .await
                .unwrap(),
        )
        .unwrap()
    }

    /// `docs` seeded into `backend`.
    pub async fn seed(&self, backend: Backend, docs: impl IntoIterator<Item = Document>) -> Uri {
        let docs: Vec<Document> = docs.into_iter().collect();
        let name = self.name();
        match backend {
            Backend::Sqlite => {
                let path = self.0.path(&format!("{name}.db"));
                let url = format!("sqlite://{}", path.display());
                sqlite::source(&path, &sqlite::seed(&url, &name, docs).await.unwrap()).unwrap()
            }
            Backend::Postgres => pg::source(&pg::Pg::seed(&name, docs).await.unwrap()).unwrap(),
            Backend::Mysql => format!("{}#{}", mysql::URL, mysql::seed(&name, docs).await.unwrap())
                .parse()
                .unwrap(),
            Backend::Mongo => {
                let docs = docs
                    .iter()
                    .map(|doc| bson::to_document(&Value::Object(json_object(doc))).unwrap())
                    .collect();
                mongo::source(&mongo::seed(&name, docs).await.unwrap()).unwrap()
            }
            Backend::Elasticsearch => {
                self.0.elasticsearch.store(true, Ordering::Relaxed);
                es::source(&es::seed(&name, docs).await.unwrap()).unwrap()
            }
            Backend::Parquet => self.docs(docs),
            Backend::S3 => rustfs::seed(&name, self.jsonl(docs).to_str().unwrap())
                .unwrap()
                .parse()
                .unwrap(),
        }
    }

    /// Elasticsearch's answer to `body` at `path`. Indices the test creates under a
    /// [`Src::name`] are deleted with the test.
    pub async fn es(&self, method: Method, path: &str, body: Value) -> Value {
        self.0.elasticsearch.store(true, Ordering::Relaxed);
        es::request(method, path, body).await
    }

    /// A second TopK collection holding `docs`.
    pub async fn topk(
        &self,
        schema: HashMap<String, FieldSpec>,
        docs: impl IntoIterator<Item = Document>,
    ) -> Uri {
        let client = &self.0.remote().await.client;
        let name = format!("{}_source", self.0.collection);
        client
            .collections()
            .create(&name, schema, None)
            .await
            .unwrap();
        client
            .collection(&name)
            .upsert(docs.into_iter().collect())
            .await
            .unwrap();
        format!("topk://{name}").parse().unwrap()
    }

    /// Every document `plan` would write, read from its source.
    pub async fn read(&self, source: &Source, plan: &Plan) -> Result<Vec<Document>, Error> {
        plan.sample(source, i64::MAX as u64)
            .map_ok(|(_, document)| document)
            .try_collect()
            .await
    }

    /// What `plan` reads with `readers` after `after`, chunk by chunk.
    pub async fn chunks(
        &self,
        source: &Source,
        plan: &Plan,
        readers: Readers,
        after: Option<Resume>,
    ) -> Result<Vec<Chunk>, Error> {
        source
            .scan(&plan.scan, plan.projection(), after.as_ref(), readers)
            .await?
            .events
            .try_filter_map(|event| async move {
                match event {
                    ReadEvent::Rows { after, rows, .. } => Ok(Some(Chunk {
                        docs: rows
                            .into_iter()
                            .map(|row| Ok(plan.document(row?)?.1))
                            .collect::<Result<_, Error>>()?,
                        after,
                    })),
                    _ => Ok(None),
                }
            })
            .try_collect()
            .await
    }

    fn next(&self) -> String {
        format!("{}.parquet", self.0.sources.fetch_add(1, Ordering::Relaxed))
    }

    fn jsonl(&self, docs: impl IntoIterator<Item = Document>) -> PathBuf {
        let path = self.0.path(&format!("{}.jsonl", Uuid::new_v4().simple()));
        let lines: Vec<String> = docs
            .into_iter()
            .map(|doc| {
                let sorted: BTreeMap<String, Value> = json_object(&doc).into_iter().collect();
                serde_json::to_string(&sorted).unwrap()
            })
            .collect();
        std::fs::write(&path, lines.join("\n")).unwrap();
        path
    }

    fn copy(sql: &str, path: &Path) {
        duckdb::Connection::open_in_memory()
            .unwrap()
            .execute_batch(&format!(
                "COPY ({sql}) TO '{}' (FORMAT parquet);",
                path.display().to_string().replace('\'', "''")
            ))
            .unwrap();
    }
}
