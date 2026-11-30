//! Offline import benchmarks over deterministic fixtures; no TopK service, credentials or
//! simulator. Every document is compared with its expected value before timing.
//!
//! ```bash
//! cargo bench --bench import
//! cargo bench --bench import -- pipeline
//! cargo bench --bench import -- parquet_files
//! ```
//!
//! - `source`: read files, decode rows, discard them.
//! - `transform`: convert 1,024 preloaded rows into documents.
//! - `pipeline`: the import with default options (mapping workers, partition batches, write
//!   scheduling, checkpoint file IO) into a sink that accepts each batch at once.
//!
//! Cases: JSONL text, Parquet text (1 KiB over one or 64 fields), Parquet vectors, and many
//! Parquet files. Single-file cases run one or four mapping tasks over a serial reader; the
//! many-file case runs one or four readers. Fixture generation, planning and input cloning are
//! not timed, and nothing covers request encoding, the network, server writes or memory use.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::hint::black_box;
use std::io::{BufWriter, Write};
use std::time::Duration;

use clap::{Args as _, FromArgMatches};
use criterion::{criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion, Throughput};
use futures::TryStreamExt;
use rand::distributions::{Alphanumeric, DistString};
use rand::{rngs::StdRng, Rng, SeedableRng};
use topk::commands::import::ImportArgs;
use topk::import::source::{ReadEvent, Readers, Source, Uri};
use topk::import::{ExecuteOpts, Outcome, Plan, Run, Sink, Spec};
use topk::Scope;
use topk_rs::client::retry::RetryConfig;
use topk_rs::doc;
use topk_rs::proto::v1::control::FieldSpec;
use topk_rs::proto::v1::data::{Document, Value};

struct Case {
    name: &'static str,
    format: Format,
    rows: usize,
    files: usize,
    readers: &'static [usize],
    payload: Payload,
}

impl Case {
    fn document(&self, id: usize) -> Document {
        let mut rng = StdRng::seed_from_u64(42 + id as u64);
        let mut doc = doc!(
            "_id" => format!("row-{id}"),
            "score" => (id % 1000) as i64,
            "active" => id % 2 == 0
        );
        match self.payload {
            Payload::Text { bytes, columns } => {
                for column in 0..columns {
                    let name = match column {
                        0 => "body".to_string(),
                        _ => format!("body_{column}"),
                    };
                    doc.fields.insert(
                        name,
                        Value::string(Alphanumeric.sample_string(&mut rng, bytes / columns)),
                    );
                }
            }
            Payload::Vector(dimensions) => {
                doc.fields.insert(
                    "embedding".into(),
                    Value::list(
                        (0..dimensions)
                            .map(|_| rng.gen::<f32>())
                            .collect::<Vec<_>>(),
                    ),
                );
            }
        }
        doc
    }
}

enum Payload {
    Text { bytes: usize, columns: usize },
    Vector(usize),
}

enum Format {
    Jsonl,
    Parquet,
}

impl Format {
    fn extension(&self) -> &str {
        match self {
            Self::Jsonl => "jsonl",
            Self::Parquet => "parquet",
        }
    }
}

struct Discard;

impl Sink for Discard {
    async fn write(
        &self,
        _partition: Option<&str>,
        docs: Vec<Document>,
    ) -> Result<(), topk_rs::Error> {
        black_box(docs);
        Ok(())
    }
}

fn import(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();

    for case in [
        Case {
            name: "jsonl_text",
            format: Format::Jsonl,
            rows: 100_000,
            files: 1,
            readers: &[1],
            payload: Payload::Text {
                bytes: 1024,
                columns: 1,
            },
        },
        Case {
            name: "parquet_text",
            format: Format::Parquet,
            rows: 100_000,
            files: 1,
            readers: &[1, 4],
            payload: Payload::Text {
                bytes: 1024,
                columns: 1,
            },
        },
        Case {
            name: "parquet_vectors",
            format: Format::Parquet,
            rows: 25_000,
            files: 1,
            readers: &[1, 4],
            payload: Payload::Vector(768),
        },
        Case {
            name: "parquet_files",
            format: Format::Parquet,
            rows: 100_000,
            files: 64,
            readers: &[1, 4],
            payload: Payload::Text {
                bytes: 1024,
                columns: 1,
            },
        },
        Case {
            name: "parquet_wide",
            format: Format::Parquet,
            rows: 100_000,
            files: 1,
            readers: &[1],
            payload: Payload::Text {
                bytes: 1024,
                columns: 64,
            },
        },
    ] {
        let directory = tempfile::tempdir().unwrap();
        {
            let conn = duckdb::Connection::open_in_memory().unwrap();
            for file in 0..case.files {
                let jsonl = directory.path().join(format!("{file:04}.jsonl"));
                let mut out = BufWriter::new(File::create_new(&jsonl).unwrap());
                for id in (case.rows * file / case.files)..(case.rows * (file + 1) / case.files) {
                    let mut doc = case.document(id);
                    let id = doc.fields.remove("_id").unwrap();
                    doc.fields.insert("id".into(), id);
                    let row = doc
                        .fields
                        .into_iter()
                        .map(|(key, value)| (key, serde_json::Value::try_from(value).unwrap()))
                        .collect::<BTreeMap<_, _>>();
                    serde_json::to_writer(&mut out, &row).unwrap();
                    writeln!(out).unwrap();
                }
                out.flush().unwrap();
                drop(out);

                if let Format::Parquet = case.format {
                    let columns = match case.payload {
                        Payload::Text { .. } => "*".to_string(),
                        Payload::Vector(dimensions) => {
                            format!(
                                "id, score, active, embedding::FLOAT[{dimensions}] AS embedding"
                            )
                        }
                    };
                    let parquet = directory.path().join(format!("{file:04}.parquet"));
                    conn.execute_batch(&format!(
                        "COPY (SELECT {columns} FROM read_json_auto('{}')) TO '{}' (FORMAT PARQUET)",
                        jsonl.display().to_string().replace('\'', "''"),
                        parquet.display().to_string().replace('\'', "''")
                    ))
                    .unwrap();
                    fs::remove_file(jsonl).unwrap();
                }
            }
        }

        let field = match case.payload {
            Payload::Text { columns, .. } => (0..columns)
                .map(|column| match column {
                    0 => "body=text".to_string(),
                    _ => format!("body_{column}=text"),
                })
                .collect::<Vec<_>>()
                .join(","),
            Payload::Vector(dimensions) => format!("embedding=vector:{dimensions}"),
        };
        let spec = Spec::from_arg_matches(
            &Spec::augment_args(clap::Command::new("import-bench"))
                .try_get_matches_from([
                    "import-bench",
                    "--field",
                    &field,
                    "--field",
                    "score=int,active=bool",
                ])
                .unwrap(),
        )
        .unwrap();
        let uri = directory
            .path()
            .join(format!("*.{}", case.format.extension()))
            .to_str()
            .unwrap()
            .parse::<Uri>()
            .unwrap();
        let source = runtime.block_on(Source::connect(uri.clone())).unwrap();
        let plan = runtime
            .block_on(Plan::build(&source, "bench", &spec, None))
            .unwrap();

        let mut expected = HashMap::from([
            ("score".to_string(), FieldSpec::integer(false)),
            ("active".to_string(), FieldSpec::boolean(false)),
        ]);
        match case.payload {
            Payload::Text { columns, .. } => {
                for column in 0..columns {
                    let name = match column {
                        0 => "body".to_string(),
                        _ => format!("body_{column}"),
                    };
                    expected.insert(name, FieldSpec::text(false));
                }
            }
            Payload::Vector(dimensions) => {
                expected.insert(
                    "embedding".into(),
                    FieldSpec::f32_vector(dimensions as u32, false),
                );
            }
        }
        assert_eq!(
            plan.fields
                .iter()
                .map(|(name, field)| (name.clone(), field.schema.clone()))
                .collect::<HashMap<_, _>>(),
            expected,
            "{}: schema mismatch",
            case.name
        );

        let mut records = Vec::new();
        for &readers in case.readers {
            runtime.block_on(async {
                let mut events = source
                    .scan(
                        &plan.scan,
                        plan.projection(),
                        None,
                        Readers {
                            count: readers,
                            chunk_bytes: 32 << 20,
                        },
                    )
                    .await
                    .unwrap()
                    .events;
                let mut seen = vec![false; case.rows];
                let mut count = 0;
                while let Some(event) = events.try_next().await.unwrap() {
                    if let ReadEvent::Rows { rows, .. } = event {
                        for row in rows {
                            let row = row.unwrap();
                            if records.len() < 1024 {
                                records.push(row.clone());
                            }
                            let (partition, doc) = plan.document(row).unwrap();
                            let id: usize = doc
                                .id()
                                .unwrap()
                                .strip_prefix("row-")
                                .unwrap()
                                .parse()
                                .unwrap();
                            assert!(
                                id < case.rows && !seen[id],
                                "duplicate or unexpected row {id}"
                            );
                            assert!(partition.is_none());
                            assert_eq!(doc, case.document(id), "row {id}: content mismatch");
                            seen[id] = true;
                            count += 1;
                        }
                    }
                }
                assert_eq!(count, case.rows, "{}: row count mismatch", case.name);
            });
        }

        let mut group = c.benchmark_group(format!("import/{}", case.name));
        group.throughput(Throughput::Elements(records.len() as u64));
        group.bench_function("transform", |b| {
            b.iter_batched(
                || records.clone(),
                |rows| {
                    for row in rows {
                        black_box(plan.document(row).unwrap());
                    }
                },
                BatchSize::PerIteration,
            );
        });
        group.throughput(Throughput::Elements(case.rows as u64));
        for &readers in case.readers {
            group.bench_with_input(
                BenchmarkId::new("source", readers),
                &readers,
                |b, &readers| {
                    b.to_async(&runtime).iter(|| async {
                        let mut events = source
                            .scan(
                                &plan.scan,
                                plan.projection(),
                                None,
                                Readers {
                                    count: readers,
                                    chunk_bytes: 32 << 20,
                                },
                            )
                            .await
                            .unwrap()
                            .events;
                        let mut count = 0;
                        while let Some(event) = events.try_next().await.unwrap() {
                            if let ReadEvent::Rows { rows, .. } = event {
                                for row in rows {
                                    black_box(row.unwrap());
                                    count += 1;
                                }
                            }
                        }
                        assert_eq!(count, case.rows, "{}: row count mismatch", case.name);
                    });
                },
            );
        }
        let args = ImportArgs::from_arg_matches(
            &ImportArgs::augment_args(clap::Command::new("import-bench"))
                .try_get_matches_from(["import-bench", "unused.parquet", "--to", "bench"])
                .unwrap(),
        )
        .unwrap();
        let (options, execute) = args.opts(None).unwrap();
        for &readers in case.readers {
            group.bench_with_input(
                BenchmarkId::new("pipeline", readers),
                &readers,
                |b, &readers| {
                    b.to_async(&runtime).iter_batched(
                        || plan.clone(),
                        |plan| async {
                            let source = Source::connect(uri.clone()).await.unwrap();
                            let run = Run::start(
                                &directory.path().join("state"),
                                Scope {
                                    project_id: "bench".parse().unwrap(),
                                    region: "offline".into(),
                                },
                                plan,
                                options,
                            )
                            .await
                            .unwrap();
                            let outcome = run
                                .execute_into(
                                    source,
                                    Discard,
                                    RetryConfig::default(),
                                    ExecuteOpts {
                                        window: execute.window,
                                        readers: Readers {
                                            count: readers,
                                            chunk_bytes: execute.readers.chunk_bytes,
                                        },
                                    },
                                )
                                .drain()
                                .await
                                .unwrap();
                            assert_eq!(outcome, Outcome::new().success(case.rows));
                        },
                        BatchSize::PerIteration,
                    );
                },
            );
        }
        group.finish();
    }
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(10)
        .warm_up_time(Duration::from_millis(250))
        .measurement_time(Duration::from_secs(3));
    targets = import
}
criterion_main!(benches);
