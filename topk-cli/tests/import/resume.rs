use std::time::Duration;

use futures::TryStreamExt;
use test_macros::rstest_ctx;
use tokio::time::timeout;
use topk::import::source::{Cursor, PartId, Resume};
use topk::import::{Error, Event, Outcome};
use topk_rs::client::retry::RetryConfig;
use topk_rs::proto::v1::control::{FieldIndex, FieldSpec, VectorDistanceMetric};
use topk_rs::{doc, schema};

use super::state::Refused;

use crate::import::common::seed::Backend::Elasticsearch;
use crate::import::common::{after, refused, Ctx};

#[rstest_ctx(Ctx)]
async fn finished_run_resumes_without_importing(ctx: &Ctx) -> anyhow::Result<()> {
    let src = ctx.src().docs([doc!("id" => 1, "title" => "dune")]);
    let run = ctx.finished_run(src.to_string(), src.clone()).await?;
    let saved = ctx.path(&format!("state/{}.toml", run.id));
    let source = ctx.connect(src).await;

    let outcome = timeout(
        Duration::from_secs(5),
        run.execute(source, Refused, RetryConfig::default(), opts!(ctx).1)
            .drain(),
    )
    .await;

    assert_eq!(
        outcome.expect("finished without importing")?,
        Outcome::default()
    );
    assert!(!saved.exists());
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn started_saves_before_creating_collection(ctx: &Ctx) -> Result<(), Error> {
    let source = ctx.connect(ctx.src().docs([doc!("id" => "one")])).await;
    let mut events = ctx.import(source, spec!(), opts!(ctx)).await?;
    assert!(ctx.runs().is_empty());
    assert_eq!(ctx.dest().schema().await, None);

    let id = match events.try_next().await? {
        Some(Event::Started { run, .. }) => run,
        _ => panic!("the import did not start"),
    };

    assert_eq!(ctx.runs(), [id]);
    assert_eq!(ctx.dest().schema().await, None);
    drop(events);
    let run = ctx.saved_run().await?;
    assert_eq!(run.id, id);
    let source = ctx.connect(run.source(None, None)?).await;
    let outcome = ctx.resume(run, source, "").await?.drain().await?;

    assert_eq!(outcome, Outcome::default().success(1));
    assert_eq!(ctx.dest().docs().await, [doc!("_id" => "one")]);
    assert!(ctx.runs().is_empty());
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn expired_checkpoint_is_replaced_before_started(ctx: &Ctx) -> anyhow::Result<()> {
    let src = ctx
        .src()
        .seed(
            Elasticsearch,
            (0..3).map(|id| doc!("_id" => id.to_string())),
        )
        .await;
    let source = ctx.connect(src.clone()).await;
    let mut first = ctx.import(source, spec!("--limit 2"), opts!(ctx)).await?;
    let id = match first.try_next().await? {
        Some(Event::Started { run, .. }) => run,
        _ => panic!("the import did not start"),
    };
    drop(first);
    ctx.dest().create(schema!()).await;
    let path = ctx.path(&format!("state/{id}.toml"));
    let mut state: toml::Table = toml::from_str(&std::fs::read_to_string(&path)?)?;
    let stale = after(
        Cursor::Page {
            pit: "expired".into(),
            sort: vec![1],
        },
        1,
    );
    state.insert(
        "progress".into(),
        toml::Value::Table(toml::Table::from_iter([(
            "After".into(),
            toml::Value::try_from(stale)?,
        )])),
    );
    std::fs::write(&path, toml::to_string(&state)?)?;
    let run = ctx.saved_run().await?;
    assert_eq!(run.resumed_after(), Some(1));
    let source = ctx.connect(src).await;
    let mut resumed = ctx.resume(run, source, "").await?;

    assert!(matches!(resumed.try_next().await?, Some(Event::Started {
        run, resumed_after: None, ..
    }) if run == id));
    let state: toml::Table = toml::from_str(&std::fs::read_to_string(path)?)?;
    assert!(!state.contains_key("progress"));
    assert!(ctx.dest().docs().await.is_empty());
    assert_eq!(resumed.drain().await?, Outcome::default().success(2));
    assert_eq!(ctx.dest().ids().await.len(), 2);
    assert!(ctx.runs().is_empty());
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn planned_source_schema_filters_resume(ctx: &Ctx) -> Result<(), Error> {
    ctx.src()
        .file("schema/a.parquet", [doc!("id" => 1, "score" => 5)]);
    let part = ctx
        .src()
        .file("schema/b.parquet", [doc!("id" => 2), doc!("id" => 3)])
        .to_string();
    let source = ctx.connect(ctx.src().glob("schema/*.parquet")).await;
    let plan = ctx
        .plan(
            &source,
            spec!(r#"--exclude score --filter "score IS NULL AND typeof(score) = 'BIGINT'""#),
            None,
        )
        .await?;
    ctx.src()
        .raw("schema/a.parquet", "already consumed; must not rediscover");
    let resume = Resume {
        open: vec![(PartId::File(part.into()), Cursor::Offset(1))],
        done: Vec::new(),
        consumed: 1,
    };

    let chunks = ctx
        .src()
        .chunks(
            &source,
            &plan,
            opts!(ctx, "--readers 1").1.readers,
            Some(resume),
        )
        .await?;

    assert_eq!(
        chunks
            .into_iter()
            .flat_map(|chunk| chunk.docs)
            .collect::<Vec<_>>(),
        [doc!("_id" => "3")]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn corrected_source_resumes_into_declared_vector(ctx: &Ctx) -> Result<(), Error> {
    ctx.dest()
        .create(schema!(
            "embedding" => FieldSpec::f32_vector(3, true).with_index(FieldIndex::vector(VectorDistanceMetric::Cosine))
        ))
        .await;
    let src = ctx.src().file(
        "vectors.parquet",
        [doc!("id" => "one", "embedding" => vec![1.0_f32, 0.0])],
    );
    let source = ctx.connect(src.clone()).await;
    let error = refused(ctx.import(source, spec!(), opts!(ctx)).await?.drain().await);
    ctx.src().file(
        "vectors.parquet",
        [doc!("id" => "one", "embedding" => vec![1.0_f32, 0.0, 0.0])],
    );
    let run = ctx.saved_run().await?;
    let source = ctx.connect(run.source(Some(&src.to_string()), None)?).await;
    let saved = run.plan().fields["embedding"].schema.clone();

    let outcome = ctx.resume(run, source, "").await?.drain().await?;

    assert!(error.contains("embedding"), "{error}");
    assert_eq!(
        Some(saved),
        ctx.dest()
            .schema()
            .await
            .map(|schema| schema["embedding"].clone())
    );
    assert_eq!(outcome, Outcome::default().success(1));
    assert_eq!(
        ctx.dest().docs().await,
        [doc!("_id" => "one", "embedding" => vec![1.0_f32, 0.0, 0.0])]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn stopped_files_resume_every_row(ctx: &Ctx) -> Result<(), Error> {
    for file in 0..4 {
        ctx.src().duck(&format!("SELECT CASE WHEN {file} = 3 AND i = 180 THEN NULL ELSE ({file} * 1000 + i)::VARCHAR END AS id, repeat('x', 400) AS pad FROM range(200) t(i)"));
    }
    let mut ids: Vec<String> = (0..4)
        .flat_map(|file| (0..200).map(move |i| file * 1000 + i))
        .filter(|id| *id != 3180)
        .map(|id| id.to_string())
        .collect();
    ids.sort();
    let src = ctx.src().glob("*.parquet");
    let sizes = "--readers 3 --chunk-bytes 8KiB --batch-bytes 16KiB -c 1";
    let source = ctx.connect(src.clone()).await;
    let error = refused(
        ctx.import(source, spec!(), opts!(ctx, "{sizes}"))
            .await?
            .drain()
            .await,
    );
    let run = ctx.saved_run().await?;
    let source = ctx.connect(run.source(Some(&src.to_string()), None)?).await;

    let outcome = ctx
        .resume(run, source, &format!("{sizes} --continue-on-error"))
        .await?
        .drain()
        .await?;

    assert!(error.contains("id is null"), "{error}");
    assert!(
        outcome.resumed_after > 0,
        "nothing was saved before the stop"
    );
    assert_eq!(
        (
            outcome.failed,
            outcome.resumed_after + outcome.rows as u64 + 1
        ),
        (1, 800)
    );
    assert_eq!(ctx.dest().ids().await, ids);
    assert!(ctx.runs().is_empty());
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::all_rows(
    "",
    15,
    &["0", "10", "12", "14", "16", "18", "2", "20", "22", "24", "26", "4", "6", "8"],
    &["1", "11", "13", "15", "17", "19", "21", "25", "3", "5", "7", "9"]
)]
#[case::limited_rows(
    "--limit 24",
    12,
    &["0", "10", "12", "14", "16", "18", "2", "20", "22", "4", "6", "8"],
    &["1", "11", "13", "15", "17", "19", "21", "3", "5", "7", "9"]
)]
async fn stopped_import_resumes_after_its_checkpoint(
    ctx: &Ctx,
    #[case] flags: &str,
    #[case] written: usize,
    #[case] tenant_0: &[&str],
    #[case] tenant_1: &[&str],
) -> Result<(), Error> {
    let row = |i: i64| doc!("id" => (i != 23).then_some(i), "tenant" => format!("tenant_{}", i % 2), "pad" => "x".repeat(400));
    ctx.src().file("rows/0.parquet", (0..11).map(row));
    ctx.src().file("rows/1.parquet", (11..27).map(row));
    let src = ctx.src().glob("rows/*.parquet");
    let source = ctx.connect(src.clone()).await;
    let error = refused(
        ctx.import(
            source,
            spec!("--partition tenant {flags}"),
            opts!(ctx, "-b 1B -c 1 --readers 1"),
        )
        .await?
        .drain()
        .await,
    );
    let run = ctx.saved_run().await?;
    let source = ctx.connect(run.source(Some(&src.to_string()), None)?).await;

    let outcome = ctx
        .resume(run, source, "-b 1B -c 2 --readers 1 --continue-on-error")
        .await?
        .drain()
        .await?;

    assert!(error.contains("id is null"), "{error}");
    assert_eq!(
        outcome,
        Outcome::default()
            .success(written)
            .failed(1)
            .resumed_after(11)
    );
    assert_eq!(ctx.dest().partition("tenant_0").ids().await, tenant_0);
    assert_eq!(ctx.dest().partition("tenant_1").ids().await, tenant_1);
    assert!(ctx.runs().is_empty());
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn resume_needs_its_collection(ctx: &Ctx) -> Result<(), Error> {
    let row = |i: i64| doc!("id" => (i != 12).then_some(i), "text" => "t");
    ctx.src().file("rows/0.parquet", (0..11).map(row));
    ctx.src().file("rows/1.parquet", (11..14).map(row));
    let src = ctx.src().glob("rows/*.parquet");
    let source = ctx.connect(src.clone()).await;
    ctx.import(source, spec!(), opts!(ctx, "-b 1B -c 1 --readers 1"))
        .await?
        .drain()
        .await
        .unwrap_err();
    ctx.dest().delete().await;
    let run = ctx.saved_run().await?;
    let source = ctx.connect(run.source(Some(&src.to_string()), None)?).await;

    let outcome = ctx
        .resume(run, source, "--continue-on-error")
        .await?
        .drain()
        .await;

    let error = refused(outcome);
    assert!(
        error.contains("does not exist, but the saved run is 11 rows in"),
        "{error}"
    );
    assert_eq!(ctx.dest().schema().await, None);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn rejected_rows_listed_once_after_resume(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([
        doc!("id" => "bad-one", "n" => "bad"),
        doc!("id" => "bad-two", "n" => "bad"),
        doc!("id" => "good", "n" => "42"),
    ]);
    let source = ctx.connect(src.clone()).await;
    let mut events = ctx
        .import(source, spec!("-f n=int"), opts!(ctx, "--continue-on-error"))
        .await?;
    while let Some(event) = events.try_next().await? {
        if matches!(event, Event::Skipped { .. }) {
            break;
        }
    }
    assert_eq!(ctx.rejected().len(), 1);
    drop(events);
    let run = ctx.saved_run().await?;
    assert_eq!(run.resumed_after(), None);
    let source = ctx.connect(src).await;

    let outcome = ctx
        .resume(run, source, "--continue-on-error")
        .await?
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::default().success(1).failed(2));
    assert_eq!(
        ctx.rejected()
            .iter()
            .map(|row| row["row"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(
        ctx.dest().docs().await,
        [doc!("_id" => "good", "n" => 42_i64)]
    );
    Ok(())
}
