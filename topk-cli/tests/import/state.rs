use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::TryStreamExt;
use test_macros::rstest_ctx;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep, timeout, Instant};
use topk::import::source::{Cursor, PartId, Resume, Uri};
use topk::import::{
    Error, Event, ExecuteOpts, ImportStream, Outcome, Run, RunId, RunOptions, Sink,
};
use topk_rs::error::{DocumentValidationError, ValidationErrorBag};
use topk_rs::proto::v1::data::Document;

use crate::import::common::{books, refused, Ctx, Refused};

#[derive(Default)]
struct Collected(Arc<Mutex<BTreeMap<String, (Option<String>, Document)>>>);

impl Sink for Collected {
    async fn write(&self, partition: Option<&str>, docs: Vec<Document>) -> Result<(), Error> {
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

type Ack = oneshot::Sender<Result<(), topk_rs::Error>>;

struct PendingWrites(mpsc::UnboundedSender<Ack>);

impl PendingWrites {
    async fn start(
        ctx: &Ctx,
        (options, execute): (RunOptions, ExecuteOpts),
    ) -> anyhow::Result<(RunId, ImportStream, mpsc::UnboundedReceiver<Ack>)> {
        let source = ctx.connect(ctx.src().docs(books())).await;
        let plan = ctx.plan(&source, spec!(), None).await?;
        let run = ctx.offline(plan, options).await?;
        let (sent, writes) = mpsc::unbounded_channel();
        Ok((run.id, run.execute(source, Self(sent), execute), writes))
    }
}

impl Sink for PendingWrites {
    async fn write(&self, _partition: Option<&str>, _docs: Vec<Document>) -> Result<(), Error> {
        let (ack, done) = oneshot::channel();
        self.0.send(ack).unwrap();
        Ok(done.await.unwrap()?)
    }
}

#[rstest_ctx(Ctx)]
async fn progress_during_individual_writes(ctx: &Ctx) -> anyhow::Result<()> {
    let (_, mut import, mut writes) =
        PendingWrites::start(ctx, opts!(ctx, "--continue-on-error")).await?;
    let started = import.try_next().await?;
    assert!(matches!(started, Some(Event::Started { .. })));

    let missing = DocumentValidationError::MissingId { doc_offset: 0 };
    let error = topk_rs::Error::DocumentValidationError(ValidationErrorBag::from([missing]));
    for (written, result) in [(0, Err(error)), (0, Ok(())), (1, Ok(())), (2, Ok(()))] {
        let ack = tokio::select! {
            ack = writes.recv() => ack.unwrap(),
            _ = import.try_next() => panic!("batch resolved before all acknowledgements"),
        };
        let progress = import.write_progress();
        assert_eq!(progress.written, written);
        assert_eq!(progress.last_write.is_some(), written > 0);
        assert_eq!(progress.retries, 0);
        assert!(progress.pending);
        ack.send(result).unwrap();
    }
    assert_eq!(import.drain().await?, Outcome::default().success(3));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn individual_writes_reset_retries(ctx: &Ctx) -> anyhow::Result<()> {
    let (options, mut execute) = opts!(ctx, "--continue-on-error");
    execute.retry.initial_backoff = Duration::from_millis(1);
    execute.retry.max_backoff = Duration::from_millis(1);
    let (_, mut import, mut writes) = PendingWrites::start(ctx, (options, execute)).await?;
    let started = import.try_next().await?;
    assert!(matches!(started, Some(Event::Started { .. })));

    let missing = DocumentValidationError::MissingId { doc_offset: 0 };
    let rejected = topk_rs::Error::DocumentValidationError(ValidationErrorBag::from([missing]));
    for result in [
        Err(rejected),
        Err(topk_rs::Error::SlowDown("first row".into())),
        Ok(()),
        Err(topk_rs::Error::RetryTimeout),
    ] {
        tokio::select! {
            ack = writes.recv() => ack.unwrap().send(result).unwrap(),
            _ = import.try_next() => panic!("batch resolved before all acknowledgements"),
        }
    }
    writes.close();

    assert!(matches!(
        import.try_next().await?,
        Some(Event::Progress { written: 1, .. })
    ));
    assert_eq!(import.write_progress().retries, 1);
    assert!(matches!(
        import.drain().await,
        Err(Error::WriteTimeout {
            attempts: 1,
            last: None,
            ..
        })
    ));
    assert_eq!(ctx.saved_run().await?.resumed_after(), None);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::byte_ceiling("--write-buffer 1B", 1, Ok(()))]
#[case::request_ceiling("--concurrency 1", 1, Ok(()))]
#[case::two_batches("--write-buffer 2B", 2, Ok(()))]
#[case::unavailable_cuts_window(
    "--concurrency 3",
    3,
    Err(topk_rs::Error::Unavailable(tonic::Status::unavailable("server timeout")))
)]
async fn run_owns_write_capacity(
    ctx: &Ctx,
    #[case] flags: &str,
    #[case] capacity: usize,
    #[case] response: Result<(), topk_rs::Error>,
) -> anyhow::Result<()> {
    let (options, mut execute) = opts!(ctx, "--batch-bytes 1B --window-start 8 {flags}");
    execute.retry.initial_backoff = Duration::from_millis(1);
    execute.retry.max_backoff = Duration::from_millis(1);
    let (_, import, mut writes) = PendingWrites::start(ctx, (options, execute)).await?;
    let mut import = std::pin::pin!(import.drain());

    let first = tokio::select! {
        first = writes.recv() => first.unwrap(),
        result = &mut import => panic!("completed before a write: {result:?}"),
    };
    assert!(futures::poll!(&mut import).is_pending());
    assert_eq!(writes.len() + 1, capacity);
    let retry = response.is_err();
    first.send(response).unwrap();

    if retry {
        // The window of 3 is cut to 2, which the two held writes fill, so the retry waits.
        assert!(timeout(Duration::from_millis(200), &mut import)
            .await
            .is_err());
        assert_eq!(writes.len(), 2, "retried into a full window");
    }

    let outcome = loop {
        tokio::select! {
            result = &mut import => break result?,
            Some(ack) = writes.recv() => ack.send(Ok(())).unwrap(),
        }
    };
    assert_eq!(outcome, Outcome::default().success(3));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn sdk_write_timeout_counts_started_attempts(ctx: &Ctx) -> anyhow::Result<()> {
    let (options, mut execute) = opts!(ctx, "--concurrency 1");
    execute.retry.timeout = Duration::from_secs(60);
    let (_, import, mut writes) = PendingWrites::start(ctx, (options, execute)).await?;
    let (result, ()) = futures::join!(import.drain(), async {
        let ack = writes.recv().await.unwrap();
        ack.send(Err(topk_rs::Error::RetryTimeout)).unwrap();
        writes.close();
    });
    assert_eq!(
        result.unwrap_err().to_string(),
        "write timed out after 60s (attempts=1, retries=0)"
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::active_attempt(0, 1, Duration::from_secs(10), 1)]
#[case::retry_backoff(1, 1, Duration::from_secs(10), 1)]
#[case::retry_chain(2, 1, Duration::from_millis(600), 2)]
#[case::active_retry(3, 1, Duration::from_millis(1), 4)]
#[case::full_window(1, 2, Duration::from_millis(1), 1)]
async fn write_deadline_keeps_checkpoint(
    ctx: &Ctx,
    #[case] failures: usize,
    #[case] capacity: usize,
    #[case] delay: Duration,
    #[case] attempts: usize,
) -> anyhow::Result<()> {
    let (options, mut execute) = opts!(
        ctx,
        "--batch-bytes 1B --chunk-bytes 1B --readers 1 --concurrency {capacity} --window-start {capacity}"
    );
    execute.retry.timeout = Duration::from_secs(1);
    execute.retry.initial_backoff = delay;
    execute.retry.max_backoff = delay;
    let (id, import, mut writes) = PendingWrites::start(ctx, (options, execute)).await?;

    let before = Instant::now();
    let (result, (held, started)) = timeout(Duration::from_secs(5), async {
        futures::join!(import.drain(), async {
            let first = writes.recv().await.unwrap();
            let (mut second, held, started) = if capacity == 2 {
                let second = writes.recv().await.unwrap();
                // Give the third write a later deadline. It fills the window after the cut.
                sleep(Duration::from_millis(100)).await;
                first.send(Ok(())).unwrap();
                (second, Some(writes.recv().await.unwrap()), before)
            } else {
                first.send(Ok(())).unwrap();
                let started = Instant::now();
                (writes.recv().await.unwrap(), None, started)
            };
            for attempt in 1..=failures {
                let message = if attempt == failures { "held" } else { "first" };
                second
                    .send(Err(topk_rs::Error::SlowDown(message.into())))
                    .unwrap();
                if attempt == attempts {
                    return (held, started);
                }
                second = writes.recv().await.unwrap();
            }
            (Some(second), started)
        })
    })
    .await?;

    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "ended before the deadline"
    );
    let error = result.unwrap_err();
    let retries = attempts - 1;
    assert_eq!(
        error.to_string(),
        format!("write timed out after 1s (attempts={attempts}, retries={retries})")
    );
    let last = std::error::Error::source(&error).map(ToString::to_string);
    assert_eq!(last.as_deref(), (failures > 0).then_some("slow down: held"));
    assert!(held.is_none_or(|ack| ack.is_closed()));
    assert!(writes.try_recv().is_err(), "dispatched after the deadline");
    assert_eq!(
        Run::load(&ctx.path("state"), id).await?.resumed_after(),
        Some(1)
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn resume_does_not_recreate_destination(ctx: &Ctx) -> anyhow::Result<()> {
    let source = ctx.connect(ctx.src().docs(books())).await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    let options = opts!(
        ctx,
        "--batch-bytes 1B --chunk-bytes 1B --readers 1 --concurrency 1"
    );
    let run = ctx.start(plan, options.0).await?;
    let id = run.id;
    let mut events = run.execute(source, Collected::default(), options.1);
    while !matches!(
        events
            .try_next()
            .await?
            .expect("progress before completion"),
        Event::Progress { written: 2, .. }
    ) {}
    drop(events);

    let run = Run::load(&ctx.path("state"), id).await?;
    assert_eq!(run.resumed_after(), Some(1));
    let source = ctx.connect(run.source(None, None)?).await;
    let error = refused(
        run.execute(source, ctx.dest().sink().await?, opts!(ctx).1)
            .drain()
            .await,
    );

    assert!(
        error.contains("does not exist, but the saved run is 1 rows in"),
        "{error}"
    );
    assert_eq!(
        Run::load(&ctx.path("state"), id).await?.resumed_after(),
        Some(1)
    );
    Ok(())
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
        .finished_run("topk://p2/books".into(), ctx.src().docs(books()))
        .await?;

    let source = run.source(None, None)?;

    assert_eq!(source.to_string(), "topk://p2/books");
    assert!(refused(run.source(Some("topk://other"), None)).contains("saved run reads"));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn resume_rejects_state_without_project(ctx: &Ctx) -> anyhow::Result<()> {
    std::fs::create_dir_all(ctx.path("state"))?;
    std::fs::write(
        ctx.path("state/12345678-1234-4234-8234-123456789abc.toml"),
        r#"
[to.collection]
name = "c"
[to.collection.scope]
region = "dev"
[plan]
source = "a.parquet"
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
    let src = run.source(None, None)?;
    let id = ctx.save(run).await?;
    ctx.checkpoint(
        id,
        Resume {
            open: vec![(PartId::File(src.to_string().into()), Cursor::Offset(6))],
            done: Vec::new(),
            consumed: 6,
        },
    )?;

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
    let source = ctx.connect(run.source(None, None)?).await;
    std::fs::create_dir(ctx.path(&format!("state/{}.{}", run.id, extension)))?;
    let mut events = run.execute(source, Refused, opts!(ctx).1);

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
    let uri = run.source(None, None)?;
    let plan = toml::to_string(run.plan())?;
    let options = run.options();
    let id = ctx.save(run).await?;
    let path = ctx.path(&format!("state/{id}.toml"));
    if let Some(consumed) = consumed {
        ctx.checkpoint(
            id,
            Resume {
                open: vec![(
                    PartId::File(uri.to_string().into()),
                    Cursor::Offset(consumed),
                )],
                done: Vec::new(),
                consumed,
            },
        )?;
    }

    let run = Run::load(&ctx.path("state"), id).await?;

    assert_eq!(toml::to_string(run.plan())?, plan);
    let scope = run.to().scope().unwrap();
    assert_eq!(scope.project_id.as_str(), "p1");
    assert_eq!(scope.region, "unused");
    assert_eq!(run.options(), options);
    assert_eq!(run.source(None, None)?.to_string(), uri.to_string());
    assert_eq!(run.resumed_after(), consumed);
    assert_eq!(run.remove_if_done()?, done);
    assert_eq!(path.exists(), !done);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::single_reader(1, "", [None; 3])]
#[case::parallel_readers(4, "", [None; 3])]
#[case::single_reader_partitioned(1, "--partition author", [Some("Lee"), Some("Orwell"), Some("Austen")])]
#[case::parallel_readers_partitioned(4, "--partition author", [Some("Lee"), Some("Orwell"), Some("Austen")])]
async fn sink_receives_documents(
    ctx: &Ctx,
    #[case] readers: usize,
    #[case] flags: &str,
    #[case] partitions: [Option<&str>; 3],
) -> anyhow::Result<()> {
    for (file, doc) in books().into_iter().enumerate() {
        ctx.src().file(&format!("part-{file}.parquet"), [doc]);
    }
    let source = ctx.connect(ctx.src().glob("part-*.parquet")).await;
    let plan = ctx.plan(&source, spec!("{flags}"), None).await?;
    let options = opts!(ctx, "--readers {readers} --batch-bytes 1B --concurrency 1");
    let run = ctx.offline(plan, options.0).await?;
    let id = run.id;
    let sink = Collected::default();
    let docs = Arc::clone(&sink.0);

    let outcome = run.execute(source, sink, options.1).drain().await?;

    assert_eq!(outcome, Outcome::default().success(3));
    let expected = books()
        .into_iter()
        .zip(partitions)
        .map(|(doc, partition)| {
            (
                doc.id().unwrap().to_string(),
                (partition.map(str::to_string), doc),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(*docs.lock().unwrap(), expected);
    assert!(!ctx.path(&format!("state/{id}.toml")).exists());
    assert!(!ctx.path(&format!("state/{id}.lock")).exists());
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::stop_on_error("")]
#[case::continue_on_error("--continue-on-error")]
async fn sink_failure_keeps_checkpoint(ctx: &Ctx, #[case] flags: &str) -> anyhow::Result<()> {
    let mut run = ctx.local_run(spec!()).await?;
    let id = run.id;
    let options = opts!(ctx, "--batch-bytes 1B --concurrency 1 {flags}");
    run.set_options(options.0);
    let source = ctx.connect(run.source(None, None)?).await;

    let result = run.execute(source, Refused, options.1).drain().await;

    assert!(matches!(
        result,
        Err(Error::Topk(topk_rs::Error::PermissionDenied))
    ));
    let run = Run::load(&ctx.path("state"), id).await?;
    assert_eq!(run.resumed_after().unwrap_or(0), 0);
    let source = ctx.connect(run.source(None, None)?).await;
    let outcome = run
        .execute(source, Collected::default(), opts!(ctx).1)
        .drain()
        .await?;
    assert_eq!(outcome, Outcome::default().success(3));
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
    let source = ctx
        .connect(Uri::parse(
            args.source.as_ref().unwrap().as_ref(),
            args.format,
        )?)
        .await;
    let plan = ctx.plan(&source, args.plan.clone(), None).await?;
    let options = args.opts(None)?;
    let run = ctx.offline(plan, options.0).await?;
    let id = run.id;
    let mut events = run.execute(source, Collected::default(), options.1);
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
    assert!(
        refused(run.source(changed.source.as_ref().map(AsRef::as_ref), changed.format))
            .contains("cannot change the saved input format")
    );
    let args = args!("{source_arg} --resume {id}")?;
    let source = ctx
        .connect(run.source(args.source.as_ref().map(AsRef::as_ref), args.format)?)
        .await;
    let consumed = run.resumed_after().unwrap_or(0);
    let sink = Collected::default();
    let docs = Arc::clone(&sink.0);

    let (_, execute) = args.opts(Some(run.options()))?;
    let outcome = run.execute(source, sink, execute).drain().await?;

    assert_eq!(outcome.rows as u64 + consumed, 3);
    assert_eq!(docs.lock().unwrap().len(), outcome.rows);
    assert!(!state_path.exists());
    Ok(())
}
