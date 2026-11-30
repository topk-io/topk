use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use futures::TryStreamExt;
use test_macros::rstest_ctx;
use topk::import::source::{Cursor, PartId, Resume};
use topk::import::{Error, Event, Outcome, Run, Sink};
use topk::Scope;
use topk_rs::client::retry::RetryConfig;
use topk_rs::proto::v1::data::Document;
use topk_rs::{Client, ClientConfig};

use crate::import::common::{books, refused, Ctx};

#[derive(Default)]
struct Collected(Arc<Mutex<BTreeMap<String, (Option<String>, Document)>>>);

impl Sink for Collected {
    async fn write(
        &self,
        partition: Option<&str>,
        docs: Vec<Document>,
    ) -> Result<(), topk_rs::Error> {
        tokio::task::yield_now().await;
        let mut collected = self.0.lock().unwrap();
        for doc in docs {
            assert!(collected
                .insert(
                    doc.id().unwrap().to_string(),
                    (partition.map(str::to_string), doc)
                )
                .is_none());
        }
        Ok(())
    }
}

struct Refused;

impl Sink for Refused {
    async fn write(
        &self,
        _partition: Option<&str>,
        _docs: Vec<Document>,
    ) -> Result<(), topk_rs::Error> {
        Err(topk_rs::Error::PermissionDenied)
    }
}

#[rstest_ctx(Ctx)]
async fn dropped_run_releases_its_lock(ctx: &Ctx) -> Result<(), Error> {
    let run = ctx.local_run(spec!()).await?;
    let lock = ctx.path(&format!("state/{}.lock", run.id));
    let held = lock.exists();

    drop(run);

    assert!(held);
    assert!(!lock.exists());
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn missing_run_leaves_no_lock(ctx: &Ctx) -> anyhow::Result<()> {
    let id = "12345678-1234-4234-8234-123456789abc".parse()?;

    let run = Run::load(&ctx.path("state"), id).await;

    assert!(run.is_err());
    assert!(!ctx
        .path("state/12345678-1234-4234-8234-123456789abc.lock")
        .exists());
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn resume_uses_saved_project(ctx: &Ctx) -> anyhow::Result<()> {
    let run = ctx
        .finished_run("topk://books".into(), ctx.src().docs(books()))
        .await?;

    let source = run.source(None)?;

    assert_eq!(source.to_string(), "topk://p1/books");
    assert!(refused(run.source(Some(&"topk://other".parse()?))).contains("saved run reads"));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn resume_rejects_state_without_project(ctx: &Ctx) -> anyhow::Result<()> {
    std::fs::create_dir_all(ctx.path("state"))?;
    std::fs::write(
        ctx.path("state/12345678-1234-4234-8234-123456789abc.toml"),
        r#"
[scope]
region = "dev"
[plan]
source = "a.parquet"
collection = "c"
id = "_id"
exclude = []
[plan.scan]
from = { local = "a.parquet" }
file_schema = []
[plan.fields]
[options]
continue_on_error = false
concurrency = 16
batch_bytes = 1048576
"#,
    )?;

    let run = Run::load(
        &ctx.path("state"),
        "12345678-1234-4234-8234-123456789abc".parse()?,
    )
    .await;

    let error = refused(run);
    assert!(error.contains("missing field"), "{error}");
    assert!(error.contains("project_id"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn checkpoint_past_limit(ctx: &Ctx) -> anyhow::Result<()> {
    let run = ctx.local_run(spec!("--limit 5")).await?;
    let id = run.id;
    let src = run.source(None)?;
    let path = ctx.path(&format!("state/{id}.toml"));
    let source = ctx.connect(src.clone()).await;
    let mut events = run.execute(
        source,
        Client::new(ClientConfig::new("unused", "unused")),
        None,
        opts!(ctx).1,
    );
    assert!(matches!(
        events.try_next().await?,
        Some(Event::Started { .. })
    ));
    drop(events);
    let mut state: toml::Table = toml::from_str(&std::fs::read_to_string(&path)?)?;
    state.insert(
        "progress".into(),
        toml::Value::Table(toml::Table::from_iter([(
            "After".into(),
            toml::Value::try_from(Resume {
                open: vec![(PartId::File(src.to_string().into()), Cursor::Offset(6))],
                done: Vec::new(),
                consumed: 6,
            })?,
        )])),
    );
    std::fs::write(path, toml::to_string(&state)?)?;

    let error = refused(Run::load(&ctx.path("state"), id).await);

    assert!(
        error.contains("checkpoint consumed 6 rows, exceeding limit 5"),
        "{error}"
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::state_file("toml")]
#[case::rejected_rows("rejected.jsonl")]
async fn unwritable_run_files_fail(ctx: &Ctx, #[case] extension: &str) -> Result<(), Error> {
    let run = ctx.local_run(spec!()).await?;
    let source = ctx.connect(run.source(None)?).await;
    std::fs::create_dir(ctx.path(&format!("state/{}.{}", run.id, extension)))?;
    let mut events = run.execute(
        source,
        Client::new(ClientConfig::new("unused", "unused")),
        None,
        opts!(ctx).1,
    );

    assert!(events.try_next().await.is_err());
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::at_start(None, false)]
#[case::checkpoint_inside(Some(1), false)]
#[case::checkpoint_at_limit(Some(5), true)]
async fn saved_run_lifecycle(
    ctx: &Ctx,
    #[case] consumed: Option<u64>,
    #[case] done: bool,
) -> anyhow::Result<()> {
    let run = ctx.local_run(spec!("--limit 5 -f title=keyword")).await?;
    let id = run.id;
    let uri = run.source(None)?;
    let plan = toml::to_string(run.plan())?;
    let options = run.options();
    let path = ctx.path(&format!("state/{id}.toml"));
    let mut events = run.execute(
        ctx.connect(uri.clone()).await,
        Client::new(ClientConfig::new("unused", "unused")),
        None,
        opts!(ctx).1,
    );
    assert!(matches!(
        events.try_next().await?,
        Some(Event::Started { .. })
    ));
    drop(events);
    if let Some(consumed) = consumed {
        let mut saved: toml::Table = toml::from_str(&std::fs::read_to_string(&path)?)?;
        saved.insert(
            "progress".into(),
            toml::Value::Table(toml::Table::from_iter([(
                "After".into(),
                toml::Value::try_from(Resume {
                    open: vec![(
                        PartId::File(uri.to_string().into()),
                        Cursor::Offset(consumed),
                    )],
                    done: Vec::new(),
                    consumed,
                })?,
            )])),
        );
        std::fs::write(&path, toml::to_string(&saved)?)?;
    }

    let run = Run::load(&ctx.path("state"), id).await?;

    assert_eq!(toml::to_string(run.plan())?, plan);
    assert_eq!(run.scope().project_id.as_str(), "p1");
    assert_eq!(run.scope().region, "unused");
    assert_eq!(run.options(), options);
    assert_eq!(run.source(None)?.to_string(), uri.to_string());
    assert_eq!(run.resumed_after(), consumed);
    assert_eq!(run.remove_if_done()?, done);
    assert_eq!(path.exists(), !done);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::single_reader(1, false)]
#[case::parallel_readers(4, false)]
#[case::single_reader_partitioned(1, true)]
#[case::parallel_readers_partitioned(4, true)]
async fn sink_receives_documents(
    ctx: &Ctx,
    #[case] readers: usize,
    #[case] partitioned: bool,
) -> anyhow::Result<()> {
    for (file, doc) in books().into_iter().enumerate() {
        ctx.src().file(&format!("part-{file}.parquet"), [doc]);
    }
    let source = ctx.connect(ctx.src().glob("part-*.parquet")).await;
    let plan = ctx
        .plan(
            &source,
            spec!(
                "{}",
                if partitioned {
                    "--partition author"
                } else {
                    ""
                }
            ),
            None,
        )
        .await?;
    let options = opts!(ctx, "--readers {readers} --batch-bytes 1B --concurrency 1");
    let run = Run::start(
        &ctx.path("state"),
        Scope {
            project_id: "p1".parse()?,
            region: "offline".into(),
        },
        plan,
        options.0,
    )
    .await?;
    let id = run.id;
    let sink = Collected::default();
    let docs = Arc::clone(&sink.0);

    let outcome = run
        .execute_into(source, sink, RetryConfig::default(), options.1)
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::new().success(3));
    let expected = books()
        .into_iter()
        .zip(["Lee", "Orwell", "Austen"])
        .map(|(doc, author)| {
            (
                doc.id().unwrap().to_string(),
                (partitioned.then(|| author.to_string()), doc),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(*docs.lock().unwrap(), expected);
    assert!(!ctx.path(&format!("state/{id}.toml")).exists());
    assert!(!ctx.path(&format!("state/{id}.lock")).exists());
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::stop_on_error(false)]
#[case::continue_on_error(true)]
async fn sink_failure_keeps_checkpoint(
    ctx: &Ctx,
    #[case] continue_on_error: bool,
) -> anyhow::Result<()> {
    let mut run = ctx.local_run(spec!()).await?;
    let id = run.id;
    let options = opts!(
        ctx,
        "--batch-bytes 1B --concurrency 1 {}",
        if continue_on_error {
            "--continue-on-error"
        } else {
            ""
        }
    );
    run.set_options(options.0);
    let source = ctx.connect(run.source(None)?).await;

    let result = run
        .execute_into(source, Refused, RetryConfig::default(), options.1)
        .drain()
        .await;

    assert!(matches!(
        result,
        Err(Error::Topk(topk_rs::Error::PermissionDenied))
    ));
    let run = Run::load(&ctx.path("state"), id).await?;
    assert_eq!(run.resumed_after().unwrap_or(0), 0);
    let source = ctx.connect(run.source(None)?).await;
    let outcome = run
        .execute_into(
            source,
            Collected::default(),
            RetryConfig::default(),
            opts!(ctx).1,
        )
        .drain()
        .await?;
    assert_eq!(outcome, Outcome::new().success(3));
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::extensionless_saved("data", false, false)]
#[case::extensionless_supplied("data", true, false)]
#[case::misleading_extension("data.json", true, false)]
#[case::legacy_detection("data.parquet", false, true)]
#[case::legacy_supplied("data.parquet", true, true)]
async fn interrupted_input_format_resume(
    ctx: &Ctx,
    #[case] name: &str,
    #[case] supplied: bool,
    #[case] legacy: bool,
) -> anyhow::Result<()> {
    let original = ctx.src().docs(books());
    let path = ctx.path(name);
    std::fs::rename(original.to_string(), &path)?;
    let args = args!("{path:?} --to books --format parquet --batch-bytes 1B --concurrency 1")?;
    let source = ctx.connect(args.uri(None)?.unwrap()).await;
    let plan = ctx.plan(&source, args.plan.clone(), None).await?;
    let options = args.opts(None)?;
    let run = Run::start(
        &ctx.path("state"),
        Scope {
            project_id: "p1".parse()?,
            region: "offline".into(),
        },
        plan,
        options.0,
    )
    .await?;
    let id = run.id;
    let mut events = run.execute_into(
        source,
        Collected::default(),
        RetryConfig::default(),
        options.1,
    );
    while !matches!(
        events
            .try_next()
            .await?
            .expect("progress before completion"),
        Event::Progress { .. }
    ) {}
    drop(events);
    let state_path = ctx.path(&format!("state/{id}.toml"));
    if legacy {
        let mut state: toml::Table = toml::from_str(&std::fs::read_to_string(&state_path)?)?;
        state["plan"].as_table_mut().unwrap().remove("format");
        std::fs::write(&state_path, toml::to_string(&state)?)?;
    }
    let run = Run::load(&ctx.path("state"), id).await?;
    let source_arg = if supplied {
        format!("{path:?}")
    } else {
        String::new()
    };
    let changed = args!("{source_arg} --resume {id} --format json")?;
    assert!(refused(changed.uri(Some(run.plan()))).contains("cannot change the saved input format"));
    let args = args!("{source_arg} --resume {id}")?;
    let source = ctx
        .connect(run.source(args.uri(Some(run.plan()))?.as_ref())?)
        .await;
    let consumed = run.resumed_after().unwrap_or(0);
    let sink = Collected::default();
    let docs = Arc::clone(&sink.0);

    let outcome = run
        .execute_into(source, sink, RetryConfig::default(), args.opts(None)?.1)
        .drain()
        .await?;

    assert_eq!(outcome.rows as u64 + consumed, 3);
    assert_eq!(docs.lock().unwrap().len(), outcome.rows);
    assert!(!state_path.exists());
    Ok(())
}
