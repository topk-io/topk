use std::time::Duration;

use futures::TryStreamExt;
use prost::Message;
use test_macros::rstest_ctx;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep, timeout, Instant};
use topk::import::{
    Error, Event, ExecuteOpts, ImportStream, Outcome, Run, RunId, RunOptions, Sink,
};
use topk_rs::doc;
use topk_rs::error::{DocumentValidationError, ValidationErrorBag};
use topk_rs::proto::v1::data::Document;

use crate::import::common::{books, Ctx};

type Ack = oneshot::Sender<Result<(), topk_rs::Error>>;

struct PendingWrites(mpsc::UnboundedSender<Ack>);

impl PendingWrites {
    async fn start(
        ctx: &Ctx,
        docs: Vec<Document>,
        (options, execute): (RunOptions, ExecuteOpts),
    ) -> anyhow::Result<(RunId, ImportStream, mpsc::UnboundedReceiver<Ack>)> {
        let source = ctx.connect(ctx.src().docs(docs)).await;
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
        PendingWrites::start(ctx, books(), opts!(ctx, "--continue-on-error")).await?;
    let started = import.try_next().await?;
    assert!(matches!(started, Some(Event::Started { .. })));

    let docs = books();
    let mut bytes = 0;
    for (written, result) in [(0, Err(rejected())), (0, Ok(())), (1, Ok(())), (2, Ok(()))] {
        let ack = tokio::select! {
            ack = writes.recv() => ack.unwrap(),
            _ = import.try_next() => panic!("batch resolved before all acknowledgements"),
        };
        let progress = import.write_progress();
        assert_eq!((progress.written, progress.bytes), (written, bytes));
        assert_eq!(progress.last_write.is_some(), written > 0);
        assert_eq!(progress.retries, 0);
        if result.is_ok() {
            bytes += docs[written].encoded_len() as u64;
        }
        ack.send(result).unwrap();
    }
    assert!(matches!(
        import.try_next().await?,
        Some(Event::Progress { written: 3, bytes: total }) if total == bytes
    ));
    assert_eq!(import.drain().await?, Outcome::default().success(3));
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::retry_succeeds(Ok(()))]
#[case::retry_rejected(Err(rejected()))]
async fn individual_writes_reset_retries(
    ctx: &Ctx,
    #[case] retry: Result<(), topk_rs::Error>,
) -> anyhow::Result<()> {
    let (options, mut execute) = opts!(ctx, "--continue-on-error");
    execute.retry.initial_backoff = Duration::from_millis(1);
    execute.retry.max_backoff = Duration::from_millis(1);
    let (_, mut import, mut writes) =
        PendingWrites::start(ctx, books(), (options, execute)).await?;
    let started = import.try_next().await?;
    assert!(matches!(started, Some(Event::Started { .. })));

    let skipped = retry.is_err();
    for result in [
        Err(rejected()),
        Ok(()),
        Err(topk_rs::Error::SlowDown("second row".into())),
        retry,
        Err(topk_rs::Error::RetryTimeout),
    ] {
        tokio::select! {
            ack = writes.recv() => ack.unwrap().send(result).unwrap(),
            _ = import.try_next() => panic!("batch resolved before all acknowledgements"),
        }
    }
    writes.close();

    if skipped {
        assert!(matches!(
            import.try_next().await?,
            Some(Event::Skipped { .. })
        ));
        assert_eq!(ctx.rejected().len(), 1);
    }
    let expected = if skipped { 1 } else { 2 };
    assert!(matches!(
        import.try_next().await?,
        Some(Event::Progress { written, .. }) if written == expected
    ));
    assert_eq!(import.write_progress().retries, 1);
    assert!(matches!(
        import.drain().await,
        Err(Error::WriteTimeout { last: None, .. })
    ));
    assert_eq!(ctx.saved_run().await?.resumed_after(), None);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::singleton_batches(1, 2)]
#[case::isolated_rows(2, 1)]
async fn only_batches_grow_the_window(
    ctx: &Ctx,
    #[case] batch_rows: usize,
    #[case] expected: usize,
) -> anyhow::Result<()> {
    let docs = ["a", "b", "c", "d"].map(|id| doc!("_id" => id, "tag" => "x"));
    let bytes = docs[0].encoded_len() * batch_rows;
    let options = opts!(
        ctx,
        "--batch-bytes {bytes}B --concurrency 2 --window-rounds 1 --continue-on-error"
    );
    let (_, import, mut writes) = PendingWrites::start(ctx, docs.into(), options).await?;

    let (result, ()) = futures::join!(import.drain(), async {
        if batch_rows == 2 {
            for _ in 0..2 {
                writes.recv().await.unwrap().send(Err(rejected())).unwrap();
            }
        }
        for written in 0..4 {
            let ack = writes.recv().await.unwrap();
            if written == 2 {
                // Both paths acknowledged two single documents with more work waiting.
                assert_eq!(1 + writes.len(), expected);
            }
            ack.send(Ok(())).unwrap();
        }
    });
    assert_eq!(result?, Outcome::default().success(4));
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::ready(Duration::ZERO, [1, 3])]
#[case::backoff(Duration::from_secs(10), [2, 4])]
#[case::ready_while_busy(Duration::from_millis(100), [2, 3])]
async fn ready_retry_precedes_buffered_batch(
    ctx: &Ctx,
    #[case] delay: Duration,
    #[case] expected: [usize; 2],
) -> anyhow::Result<()> {
    // The retry has one row. Each fresh batch has two.
    let docs = ["first", "b", "c", "d", "e"].map(|id| doc!("_id" => id, "tag" => "x"));
    let bytes = docs[0].encoded_len();
    let (options, mut execute) = opts!(
        ctx,
        "--batch-bytes {bytes}B --concurrency 3 --window-start 1"
    );
    execute.retry.initial_backoff = delay;
    execute.retry.max_backoff = delay;
    let (_, mut import, mut writes) =
        PendingWrites::start(ctx, docs.into(), (options, execute)).await?;
    assert!(matches!(
        import.try_next().await?,
        Some(Event::Started { .. })
    ));

    let first = tokio::select! {
        ack = writes.recv() => ack.unwrap(),
        _ = import.try_next() => panic!("batch resolved before acknowledgement"),
    };
    first
        .send(Err(topk_rs::Error::SlowDown("busy".into())))
        .unwrap();
    for (i, written) in expected.into_iter().enumerate() {
        let (progress, ()) = futures::join!(import.try_next(), async {
            let ack = writes.recv().await.unwrap();
            if i == 0 {
                // Hold the only slot until the short backoff expires.
                sleep(Duration::from_millis(100)).await;
                assert!(writes.is_empty());
            }
            ack.send(Ok(())).unwrap();
        });
        assert!(matches!(progress?, Some(Event::Progress { .. })));
        assert_eq!(import.write_progress().written, written);
    }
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
    let (_, import, mut writes) = PendingWrites::start(ctx, books(), (options, execute)).await?;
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
async fn expired_before_dispatch(ctx: &Ctx) -> anyhow::Result<()> {
    let (options, mut execute) = opts!(ctx);
    execute.retry.timeout = Duration::from_nanos(1);
    let (_, import, writes) = PendingWrites::start(ctx, books(), (options, execute)).await?;

    let error = import.drain().await.unwrap_err();

    assert!(writes.is_empty(), "sent a request after its deadline");
    assert!(matches!(error, Error::WriteTimeout { last: None, .. }));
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
    let (id, import, mut writes) = PendingWrites::start(ctx, books(), (options, execute)).await?;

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
    let last = (failures > 0)
        .then_some(": slow down: held")
        .unwrap_or_default();
    assert_eq!(
        result.unwrap_err().to_string(),
        format!("write timed out after 1s{last}")
    );
    assert!(held.is_none_or(|ack| ack.is_closed()));
    assert!(writes.try_recv().is_err(), "dispatched after the deadline");
    assert_eq!(
        Run::load(&ctx.path("state"), id).await?.resumed_after(),
        Some(1)
    );
    Ok(())
}

fn rejected() -> topk_rs::Error {
    let missing = DocumentValidationError::MissingId { doc_offset: 0 };
    topk_rs::Error::DocumentValidationError(ValidationErrorBag::from([missing]))
}
