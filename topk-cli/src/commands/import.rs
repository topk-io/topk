mod args;
mod output;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use futures::future::{ready, Either};
use futures::{TryFutureExt, TryStreamExt};
use tracing::info;

use crate::client::ManagementClient;
use crate::config::Config;
use crate::import::source::{Source, Uri};
use crate::import::{Event, Run, RunId, Topk};
use crate::output::Output;
use crate::util::Interrupted;

pub use args::ImportArgs;
use output::ImportOutput;

pub async fn run(config: Config, args: &ImportArgs, output: Output) -> anyhow::Result<ExitCode> {
    info!(?args, "import");
    let mut ui = ImportOutput::new(output);
    let directory = match std::env::var_os("TOPK_IMPORT_STATE_DIR") {
        Some(path) => PathBuf::from(path),
        None => config.import_dir(),
    };

    let needs_credentials;
    let start = match args.resume {
        Some(id) => {
            let mut run = Run::load(&directory, id).await?;
            if run.remove_if_done()? {
                ui.message(format_args!(
                    "run {id}: {} already imported",
                    run.plan().collection
                ))?;
                return Ok(ExitCode::SUCCESS);
            }

            let (options, execute) = args.opts(Some(run.options()))?;
            run.set_options(options);
            let uri = run.source(args.source.as_ref().map(AsRef::as_ref), args.format)?;
            needs_credentials = uri.password().is_some();
            let source = connect_source(&config, uri).await?;
            let client = config.data_client(run.scope().project_id.clone(), &run.scope().region)?;
            if !ui.confirm(run.plan(), run.scope(), true)? {
                return Ok(ExitCode::SUCCESS);
            }
            Either::Left(async move {
                let retry = client.config().retry_config().clone();
                let sink =
                    Topk::open(client, &run.plan().collection, run.options().destination).await?;
                Ok(run.execute(source, sink, retry, execute))
            })
        }
        None => {
            let mut uri = Uri::parse(
                args.source.as_ref().context("SOURCE is required")?.as_ref(),
                args.format,
            )?;
            anyhow::ensure!(
                args.plan.shard.is_none() || matches!(uri, Uri::Files(_)),
                "--shard splits a glob's files; {uri} is not a file source"
            );
            // A topk:// source without a project reads from the destination's project.
            let scope = match &mut uri {
                Uri::Topk { project, .. } if project.is_none() => {
                    let scope = args.scope.resolve(&config).await?;
                    uri = uri.with_project(&scope.project_id);
                    Some(scope)
                }
                _ => None,
            };

            let (options, execute) = args.opts(None)?;
            let requested = uri.clone();
            needs_credentials = uri.password().is_some();
            let source = connect_source(&config, uri).await?;
            source.discover(args.plan.sample_files).await?;
            let scope = match scope {
                Some(scope) => scope,
                None => args.scope.resolve(&config).await?,
            };
            if let Uri::Topk {
                project,
                collection,
            } = &requested
            {
                anyhow::ensure!(
                    Some(collection) != args.to.as_ref()
                        || project.as_ref().is_some_and(|p| *p != scope.project_id),
                    "topk://{collection} is the destination; import into another collection"
                );
            }

            let client = config.data_client(scope.project_id.clone(), &scope.region)?;
            let collection = args
                .to
                .as_deref()
                .context("--to <collection> is required")?;
            let retry = client.config().retry_config().clone();
            let sink = Topk::open(client, collection, options.destination).await?;
            let plan = sink.plan(&source, &args.plan).await?;
            if args.dry_run {
                ui.plan(&plan, &scope)?;
                plan.sample(&source, 5)
                    .try_for_each(|_| ready(Ok(())))
                    .await?;
                return Ok(ExitCode::SUCCESS);
            }

            if !ui.confirm(&plan, &scope, args.yes)? {
                return Ok(ExitCode::SUCCESS);
            }
            Either::Right(async move {
                let run = Run::start(&directory, scope, plan, options).await?;
                Ok(run.execute(source, sink, retry, execute))
            })
        }
    };

    let mut refresh = tokio::time::interval(Duration::from_millis(250));
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let command = |run: RunId| {
        format!(
            "topk import {}--resume {run}",
            if needs_credentials { "SOURCE " } else { "" }
        )
    };
    let mut resume = None;
    let mut events = std::pin::pin!(start.try_flatten_stream());
    let mut interrupt = std::pin::pin!(tokio::signal::ctrl_c());

    loop {
        let event = tokio::select! {
            event = events.try_next() => event,
            _ = refresh.tick() => {
                ui.tick();
                continue;
            }
            _ = &mut interrupt => {
                // A resumed run is saved before its first event.
                match resume.or_else(|| args.resume.map(command)) {
                    Some(resume) => ui.message(format_args!("Stopped. Rows already written are kept.\nResume with:\n  {resume}"))?,
                    None => ui.message("Stopped. Nothing was imported")?,
                }
                return Err(Interrupted.into());
            }
        };

        match event {
            Ok(Some(event)) => {
                if let Event::Started { run, .. } = &event {
                    resume = Some(command(*run));
                }
                ui.event(event)?
            }
            Ok(None) => break,
            Err(error) => {
                ui.error(&error)?;
                if let Some(resume) = &resume {
                    match error.skippable() {
                        true => ui.message(format_args!(
                            "Skip invalid rows and resume with:\n  {resume} --continue-on-error"
                        )),
                        false => ui.message(format_args!("Resume with:\n  {resume}")),
                    }?;
                }
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn connect_source(config: &Config, uri: Uri) -> anyhow::Result<Source> {
    match uri {
        Uri::Topk {
            project,
            collection,
        } => {
            let project = project.context("topk:// source has no project")?;
            let collection = ManagementClient::new(config.clone())?
                .collections()
                .get(&project, &collection)
                .await?;
            anyhow::ensure!(
                !collection.region.is_empty(),
                "source collection has no region"
            );
            let client = config.data_client(project, &collection.region)?;
            Ok(Source::topk(client, collection)?)
        }
        uri => Ok(Source::connect(uri).await?),
    }
}
