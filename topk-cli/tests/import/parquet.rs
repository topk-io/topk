use std::collections::BTreeMap;

use futures::TryStreamExt;
use test_macros::rstest_ctx;
use topk::import::source::Source;
use topk::import::{Error, Event, Outcome, Parquet, Plan, Run, Sink, To};
use topk_rs::client::retry::RetryConfig;
use topk_rs::doc;
use topk_rs::proto::v1::data::{Document, Value};

use crate::import::common::{books, refused, Ctx};

/// Parts of one document each, with or without partition directories, import back as the
/// documents the run sent.
#[rstest_ctx(Ctx)]
#[case::one_directory("", "out/*.parquet")]
#[case::partition_directories("--partition author", "out/*/*.parquet")]
async fn reimports(ctx: &Ctx, #[case] flags: &str, #[case] parts: &str) -> anyhow::Result<()> {
    let mut docs = books();
    docs.push(doc!("_id" => "untitled", "author" => "Anon", "published_year" => 2001_i64));
    let source = ctx.connect(ctx.src().docs(docs)).await;
    let plan = ctx.plan(&source, spec!("{flags}"), None).await?;
    let sent = by_id(&plan, &source).await?;

    let options = opts!(ctx, "--batch-bytes 1B --concurrency 1");
    let sink = Parquet {
        dir: ctx.path("out"),
    };
    let outcome = ctx
        .offline(plan, options.0)
        .await?
        .execute(source, sink, RetryConfig::default(), options.1)
        .drain()
        .await?;

    let source = ctx.connect(ctx.src().glob(parts)).await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    assert_eq!(outcome, Outcome::default().success(4));
    assert_eq!(by_id(&plan, &source).await?, sent);
    Ok(())
}

/// Each value kind as DuckDB reads it back; a document without a field holds null.
#[rstest_ctx(Ctx)]
async fn value_types(ctx: &Ctx) -> anyhow::Result<()> {
    let sink = Parquet {
        dir: ctx.path("out"),
    };
    let docs = vec![
        doc!(
            "_id" => "a",
            "flag" => true,
            "n" => 7_i64,
            "x" => 0.5,
            "blob" => Value::binary(vec![1_u8, 2]),
            "emb" => Value::list(vec![1.0_f32, 2.0]),
            "tags" => Value::list(vec!["x".to_string()]),
            "sparse" => Value::sparse_vector(vec![1, 5], vec![0.5_f32, 1.5]),
            "mat" => Value::matrix(2, vec![1.0_f32, 2.0, 3.0, 4.0]),
            "img" => Value::png(vec![0x89_u8, b'P']),
            "meta" => Value::r#struct([("k", Value::i64(7))]),
            "nothing" => Value::null()
        ),
        doc!("_id" => "b"),
    ];

    sink.write(None, docs).await?;

    let conn = duckdb::Connection::open_in_memory()?;
    let parts = format!("read_parquet('{}/*.parquet')", ctx.path("out").display());
    let strings = |sql: String| {
        conn.prepare(&sql)?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()
    };
    assert_eq!(
        strings(format!(
            "SELECT column_name || ' ' || column_type FROM (DESCRIBE FROM {parts})"
        ))?,
        [
            "_id VARCHAR",
            "blob BLOB",
            "emb FLOAT[]",
            "flag BOOLEAN",
            "img STRUCT(bytes BLOB, path VARCHAR)",
            "mat FLOAT[][]",
            "meta STRUCT(k BIGINT)",
            "n BIGINT",
            "nothing INTEGER",
            r#"sparse STRUCT(indices UINTEGER[], "values" FLOAT[])"#,
            "tags VARCHAR[]",
            "x DOUBLE",
        ]
    );
    assert_eq!(
        strings(format!(
            "SELECT to_json(t)::VARCHAR FROM {parts} t ORDER BY _id"
        ))?,
        [
            r#"{"_id":"a","blob":"\\x01\\x02","emb":[1.0,2.0],"flag":true,"img":{"bytes":"\\x89P","path":null},"mat":[[1.0,2.0],[3.0,4.0]],"meta":{"k":7},"n":7,"nothing":null,"sparse":{"indices":[1,5],"values":[0.5,1.5]},"tags":["x"],"x":0.5}"#,
            r#"{"_id":"b","blob":null,"emb":null,"flag":null,"img":null,"mat":null,"meta":null,"n":null,"nothing":null,"sparse":null,"tags":null,"x":null}"#,
        ]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn refuses_mixed_types(ctx: &Ctx) {
    let sink = Parquet {
        dir: ctx.path("out"),
    };
    let docs = vec![
        doc!("_id" => "a", "x" => 1_i64),
        doc!("_id" => "b", "x" => "one"),
    ];

    let error = refused(sink.write(None, docs).await);

    assert!(
        error.contains("field \"x\" holds values of different types"),
        "{error}"
    );
}

#[rstest_ctx(Ctx)]
#[case::top_level(Value::r#struct(Vec::<(String, Value)>::new()), "meta")]
#[case::nested_field(Value::r#struct([("inner", Value::r#struct(Vec::<(String, Value)>::new()))]), "meta.inner")]
async fn refuses_empty_structs(ctx: &Ctx, #[case] value: Value, #[case] field: &str) {
    let sink = Parquet {
        dir: ctx.path("out"),
    };

    let error = refused(
        sink.write(None, vec![doc!("_id" => "a", "meta" => value)])
            .await,
    );

    assert!(
        error.contains(&format!(
            "field {field:?}: Parquet cannot store a struct with no fields"
        )),
        "{error}"
    );
    assert!(!ctx.path("out").exists());
}

#[rstest_ctx(Ctx)]
#[case::before_write(false)]
#[case::after_write(true)]
async fn refuses_resume(ctx: &Ctx, #[case] written: bool) -> anyhow::Result<()> {
    let source = ctx.connect(ctx.src().docs(books())).await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    let (options, execute) = opts!(ctx, "--batch-bytes 1B --concurrency 1 --readers 1");
    let run = Run::start(
        &ctx.path("state"),
        To::Parquet(ctx.path("out")),
        plan,
        options,
    )
    .await?;
    let id = run.id;
    let mut events = run.execute(
        source,
        Parquet {
            dir: ctx.path("out"),
        },
        RetryConfig::default(),
        execute,
    );
    while let Some(event) = events.try_next().await? {
        if matches!(event, Event::Started { .. }) && !written
            || matches!(event, Event::Progress { written: 1, .. }) && written
        {
            break;
        }
    }
    drop(events);

    let result = anon!(ctx, "import --resume {id}");

    assert_ne!(result.code, 0, "{result:?}");
    assert!(
        result.stderr.contains("Parquet imports cannot be resumed"),
        "{result:?}"
    );
    assert!(ctx.path(&format!("state/{id}.toml")).exists());
    if written {
        let conn = duckdb::Connection::open_in_memory()?;
        let count: u64 = conn.query_row(
            &format!(
                "SELECT count(*) FROM read_parquet('{}/*.parquet')",
                ctx.path("out").display()
            ),
            [],
            |row| row.get(0),
        )?;
        assert_eq!(count, 1);
    } else {
        assert!(!ctx.path("out").exists());
    }
    Ok(())
}

#[rstest_ctx(Ctx)]
fn failure_keeps_parts_without_resume_hint(ctx: &Ctx) -> anyhow::Result<()> {
    let src = ctx.src().raw(
        "input.jsonl",
        "{\"id\":\"a\",\"n\":\"1\"}\n{\"id\":\"b\",\"n\":\"no\"}\n",
    );
    let out = ctx.path("out");

    let result = anon!(
        ctx,
        "import {src} --to {} --sink parquet -f n=int --batch-bytes 1B --concurrency 1 --yes",
        out.display()
    );

    assert_ne!(result.code, 0, "{result:?}");
    assert!(result.stderr.contains("cannot coerce"), "{result:?}");
    assert!(
        result.stderr.contains("Parquet imports cannot be resumed"),
        "{result:?}"
    );
    assert!(!result.stderr.contains("--resume"), "{result:?}");
    let conn = duckdb::Connection::open_in_memory()?;
    let count: u64 = conn.query_row(
        &format!(
            "SELECT count(*) FROM read_parquet('{}/*.parquet')",
            out.display()
        ),
        [],
        |row| row.get(0),
    )?;
    assert_eq!(count, 1);
    Ok(())
}

/// The documents `plan` reads from `source`, by id and without their partition.
async fn by_id(plan: &Plan, source: &Source) -> Result<BTreeMap<String, Document>, Error> {
    plan.sample(source, 100)
        .map_ok(|(_, doc)| (doc.id().unwrap().to_string(), doc))
        .try_collect()
        .await
}
