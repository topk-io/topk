use std::io;
use std::time::Duration;

use test_macros::rstest_ctx;
use tokio::time::{sleep, timeout};
use topk::import::source::Uri;
use topk::import::{Error, Plan};
use topk_rs::proto::v1::control::FieldSpec;
use topk_rs::{doc, schema};

use crate::import::common::books;
use crate::import::common::seed::pg::Pg;
use crate::import::common::seed::Backend;
use crate::import::common::{Ctx, Output};

#[rstest_ctx(Ctx)]
#[case::plain_query("postgres://localhost:1/db?password=hunter2#orders", "write-buffer")]
#[case::encoded_query("postgres://localhost:1/db?%70assword=hunter2#orders", "write-buffer")]
#[case::encoded_ssl_query(
    "postgres://localhost:1/db?ssl%70assword=hunter2#orders",
    "write-buffer"
)]
#[case::malformed_query("postgres://[oops/db?%70assword=hunter2#orders", "bad source uri")]
#[case::malformed_userinfo("postgres://user:hunter2@[oops/db#orders", "bad source uri")]
#[case::malformed_mongo("mongodb://user:hunter2@[oops/db#orders", "source")]
fn source_errors_hide_credentials(ctx: &Ctx, #[case] source: &str, #[case] reason: &str) {
    let run = ctx.anon(format!(
        "-v import {source:?} --to books --write-buffer 1B --batch-bytes 8MiB"
    ));

    assert_ne!(run.code, 0, "{run:?}");
    assert!(run.stderr.contains(reason), "{run:?}");
    assert!(!format!("{run:?}").contains("hunter2"), "{run:?}");
}

#[rstest_ctx(Ctx)]
#[case::list_types_source_columns(
    "SELECT 'a' AS _id, 'sw' AS _lang, ['x'] AS tags",
    "",
    &["lang ← _lang text", "tags text_list"]
)]
#[case::partition_filter_and_limit(
    "SELECT 'a' AS _id, 'sw' AS lang, 2001 AS year",
    "--partition lang --filter 'year > 2000' --limit 10",
    &["ID _id", "Partition lang", "Filter year > 2000", "Limit 10"]
)]
#[case::shard_and_exclusion(
    "SELECT 'a' AS _id, 'sw' AS lang, 'private' AS secret",
    "--shard 1/1 --exclude secret",
    &["Shard 1/1", "Exclude secret"]
)]
async fn plan_names(ctx: &Ctx, #[case] sql: &str, #[case] flags: &str, #[case] shown: &[&str]) {
    let src = ctx.src().duck(sql);

    let dst = ctx.dest();

    let run = topk!(ctx, "import {src} --to {dst} {flags} --dry-run");

    assert_eq!(run.code, 0, "{run:?}");
    for expected in shown {
        assert!(
            run.stdout
                .lines()
                .any(|line| line.split_whitespace().eq(expected.split_whitespace())),
            "missing {expected:?}: {run:?}"
        );
    }
}

#[rstest_ctx(Ctx)]
#[case::json("json", "skipped_rows_are_listed")]
#[case::text("text", "skipped_rows_are_listed_text")]
async fn skipped_rows_are_listed(ctx: &Ctx, #[case] format: &str, #[case] snapshot: &str) {
    let src = ctx.src().docs(
        (1..=7).map(|id| doc!("id" => id, "n" => if id == 1 || id == 3 { "5" } else { "no" })),
    );
    let dst = ctx.dest();

    let run = topk!(
        ctx,
        "import {src} --to {dst} -f n=int --yes --continue-on-error -o {format}"
    );

    snap!(ctx, snapshot, run);
}

#[rstest_ctx(Ctx)]
async fn import_prints_a_summary(ctx: &Ctx) {
    let src = ctx.src().docs(books());
    let dst = ctx.dest();

    let run = topk!(ctx, "import {src} --to {dst} --yes");

    snap!(ctx, "import_prints_a_summary", run);
    assert!(!run.stderr.contains("mockingbird"), "{run:?}");
    assert!(!run.stderr.contains("Average:"), "{run:?}");
    assert!(!run.stderr.contains("sample, up to"), "{run:?}");
}

#[rstest_ctx(Ctx)]
#[case::plan_only("", "--partition author --dry-run", "dry_run_prints_the_plan")]
#[case::api_key_dry_run("TOPK_API_KEY=unused -o json", "--dry-run", "dry_run_with_an_api_key")]
#[case::dry_run_write_options(
    "",
    "--dry-run --yes --continue-on-error --concurrency 2 --batch-bytes 1MiB",
    "dry_run_ignores_write_options"
)]
#[case::yes_without_tty("-o json", "", "yes_required_without_tty")]
async fn book_commands_write_nothing(
    ctx: &Ctx,
    #[case] globals: &str,
    #[case] flags: &str,
    #[case] snapshot: &str,
) {
    let src = ctx.src().docs(books());
    let dst = ctx.dest();

    let run = topk!(ctx, "{globals} import {src} --to {dst} {flags}");

    snap!(ctx, snapshot, run);
    assert!(!run.stderr.contains("mockingbird"), "{run:?}");
    assert!(!run.stderr.contains("Average:"), "{run:?}");
    assert!(!run.stderr.contains("sample, up to"), "{run:?}");
    assert!(!ctx.path("state").exists());
    assert_eq!(ctx.dest().schema().await, None);
}

#[rstest_ctx(Ctx)]
#[case::empty_region(
    "TOPK_REGION= -o json import x.parquet --to c --yes",
    "empty_region_is_rejected"
)]
#[case::shard_needs_files(
    "import postgres://u:p@localhost:1/db#t --to c --shard 1/2 --yes",
    "shard_needs_a_file_source"
)]
#[case::help_examples("import --help", "import_help_shows_examples")]
fn bare_commands(ctx: &Ctx, #[case] line: &str, #[case] snapshot: &str) {
    let run = anon!(ctx, "{line}");

    snap!(ctx, snapshot, run);
}

#[rstest_ctx(Ctx)]
async fn resume_from_another_directory(ctx: &Ctx) {
    ctx.src().file(
        "data/0.parquet",
        [
            doc!("id" => 1, "n" => "1"),
            doc!("id" => 2, "n" => "not-a-number"),
            doc!("id" => 3, "n" => "3"),
        ],
    );
    let dst = ctx.dest();
    let stopped = topk!(ctx, in ctx.path("data"), "import 0.parquet --to {dst} -f n=int --yes");

    let resumed = topk!(ctx, in ctx.path(""), "{}", stopped.resume());

    snap!(ctx, "resume_from_another_directory_stopped", stopped);
    snap!(ctx, "resume_from_another_directory_resumed", resumed);
}

#[rstest_ctx(Ctx)]
async fn interrupted_import_resumes(ctx: &Ctx) {
    for file in 0..4 {
        ctx.src().duck(&format!(
            "SELECT ({file} * 1000 + i)::VARCHAR AS id, repeat('x', 1000) AS pad FROM range(1000) t(i)"
        ));
    }
    let mut ids: Vec<String> = (0..4)
        .flat_map(|file| (0..1000).map(move |i| (file * 1000 + i).to_string()))
        .collect();
    ids.sort();
    let src = ctx.src().glob("*.parquet");
    let dst = ctx.dest();
    let mut child = spawn!(ctx, "import {src} --to {dst} --yes -c 1 -b 512KiB");
    let stopped = timeout(Duration::from_secs(60), async {
        while !std::fs::read_dir(ctx.path("state"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                std::fs::read_to_string(entry.path()).is_ok_and(|state| state.contains("consumed"))
            })
        {
            sleep(Duration::from_millis(10)).await;
        }
        if unsafe { libc::kill(child.id() as i32, libc::SIGINT) } != 0 {
            return Err(io::Error::last_os_error());
        }
        while child.try_wait()?.is_none() {
            sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, io::Error>(())
    })
    .await;
    if !matches!(stopped, Ok(Ok(()))) {
        let killed = child.kill();
        let reaped = child.wait();
        panic!("import did not checkpoint and stop within 60s: {stopped:?}; kill: {killed:?}; wait: {reaped:?}");
    }
    let stopped = Output::from(child.wait_with_output().unwrap());
    let saved = ctx.runs();

    let resumed = topk!(ctx, "{}", stopped.resume());

    assert_eq!(stopped.code, 130, "{stopped:?}");
    assert!(
        stopped.stderr.contains(
            "Stopped. Rows already written are kept.\nResume with:\n  topk import --resume "
        ),
        "{stopped:?}"
    );
    assert_eq!(
        saved
            .iter()
            .map(|id| format!("import --resume {id}"))
            .collect::<Vec<_>>(),
        [stopped.resume()]
    );
    assert_eq!(resumed.code, 0, "{resumed:?}");
    assert_eq!(ctx.dest().ids().await, ids);
    assert!(ctx.runs().is_empty());
}

/// A bare scheme takes its connection from the source's usual environment.
#[rstest_ctx(Ctx)]
#[case::postgres_env(
    Backend::Postgres,
    "PGHOST=localhost PGPORT=5433 PGUSER=postgres PGPASSWORD=postgres PGDATABASE=demo",
    "postgres://"
)]
#[case::mongo_env(
    Backend::Mongo,
    "MONGODB_URI=mongodb://localhost:27017/demo",
    "mongodb://"
)]
async fn bare_scheme_connects_from_environment(
    ctx: &Ctx,
    #[case] backend: Backend,
    #[case] env: &str,
    #[case] scheme: &str,
) {
    let object = match ctx.src().seed(backend, books()).await {
        Uri::Postgres { object, .. } | Uri::Mongo { object, .. } => object,
        uri => panic!("{uri}"),
    };
    let dst = ctx.dest();

    let run = topk!(
        ctx,
        "{env} -o json import {scheme}#{object} --to {dst} --dry-run"
    );

    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(
        serde_json::from_str::<Plan>(&run.stdout)
            .unwrap()
            .scan
            .from
            .value(),
        object
    );
}

#[rstest_ctx(Ctx)]
async fn previews_carry_no_credentials(ctx: &Ctx) {
    let object = match ctx.src().seed(Backend::Postgres, books()).await {
        Uri::Postgres { object, .. } => object,
        uri => panic!("{uri}"),
    };
    let dst = ctx.dest();

    let run = topk!(ctx, "import {}#{object} --to {dst} --dry-run", Pg::URL);

    snap!(ctx, "previews_carry_no_credentials", run);

    let json = topk!(
        ctx,
        "-o json import {}#{object} --to {dst} --dry-run",
        Pg::URL
    );
    assert_eq!(json.code, 0, "{json:?}");
    let plan: Plan = serde_json::from_str(&json.stdout).unwrap();
    assert_eq!(
        plan.source,
        format!("postgres://postgres:***@localhost:5433/demo?sslmode=disable#{object}")
    );
}

#[rstest_ctx(Ctx)]
async fn failed_import_requests_source_credentials(ctx: &Ctx) {
    let src = ctx.src().seed(Backend::Postgres, books()).await;
    let dst = ctx.dest();

    let run = topk!(ctx, "import {src} --to {dst} -f author=int --yes");

    assert_ne!(run.code, 0, "{run:?}");
    assert!(run.stderr.contains("cannot coerce"), "{run:?}");
    assert!(
        run.stderr.contains("topk import SOURCE --resume "),
        "{run:?}"
    );
    assert!(!format!("{run:?}").contains("postgres:postgres"), "{run:?}");
}

#[rstest_ctx(Ctx)]
#[case::semantic_json(
    "SELECT 'one' AS id, repeat('a', 32769) AS body",
    "-o json",
    "-f body=semantic",
    "semantic_plan_in_json"
)]
#[case::semantic_text(
    "SELECT 'one' AS id, repeat('a', 32769) AS body",
    "",
    "-f body=semantic",
    "semantic_plan_in_text"
)]
#[case::semantic_ngram(
    "SELECT 'one' AS id, 'a' AS body",
    "",
    "-f body=semantic:ngram",
    "semantic_ngram_plan"
)]
#[case::missing_id("SELECT 'x' AS a, 'y' AS b", "", "", "missing_id_rejected_dry_run")]
async fn previews(
    ctx: &Ctx,
    #[case] sql: &str,
    #[case] globals: &str,
    #[case] flags: &str,
    #[case] snapshot: &str,
) {
    let src = ctx.src().duck(sql);
    let dst = ctx.dest();

    let run = topk!(ctx, "{globals} import {src} --to {dst} {flags} --dry-run");

    assert!(
        !run.stderr.contains("shortened in the stored document"),
        "{run:?}"
    );
    snap!(ctx, snapshot, run);
}

#[rstest_ctx(Ctx)]
#[case::invalid_value("-f n=int", "cannot coerce")]
#[case::invalid_filter("--filter '('", "syntax error")]
async fn dry_run_still_validates(ctx: &Ctx, #[case] flags: &str, #[case] error: &str) {
    let src = ctx
        .src()
        .docs([doc!("_id" => "one", "n" => "not-a-number")]);
    let dst = ctx.dest();

    let run = topk!(ctx, "import {src} --to {dst} {flags} --dry-run");

    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.stderr.contains(error), "{run:?}");
    assert_eq!(dst.schema().await, None);
}

#[rstest_ctx(Ctx)]
async fn dry_run_without_credentials(ctx: &Ctx) {
    let src = ctx.src().docs(books());

    let run = anon!(ctx, "import {src} --to c --dry-run");

    snap!(ctx, "dry_run_without_credentials", run);
}

#[rstest_ctx(Ctx)]
async fn finished_run_is_removed(ctx: &Ctx) -> anyhow::Result<()> {
    let src = ctx.src().docs([doc!("id" => 1, "title" => "dune")]);
    let run = ctx
        .finished_run(
            "postgres://u:secret@localhost:1/db#t"
                .parse::<Uri>()?
                .to_string(),
            src,
        )
        .await?;
    let (id, saved) = (run.id, ctx.path(&format!("state/{}.toml", run.id)));
    drop(run);

    let resumed = anon!(ctx, "import --resume {id}");

    snap!(ctx, "finished_run_is_removed", resumed);
    assert!(!saved.exists());
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::inherited_project(false)]
#[case::explicit_project(true)]
async fn copies_another_collection(ctx: &Ctx, #[case] explicit: bool) -> Result<(), Error> {
    let schema = schema!("title" => FieldSpec::text(false));
    let docs = [
        doc!("_id" => "one", "title" => "Dune", "year" => 1965_i64),
        doc!("_id" => "two", "title" => "1984", "year" => 1949_i64),
    ];
    let src = ctx.src().topk(schema.clone(), docs.clone()).await;
    let source = ctx.connect(src.clone()).await;
    let src = if explicit {
        source.locator().to_string()
    } else {
        src.to_string()
    };
    let dst = ctx.dest();

    let run = topk!(ctx, "import {src} --to {dst} --yes");

    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(dst.docs().await, docs);
    assert_eq!(dst.schema().await, Some(schema));
    let plan = ctx.plan(&source, spec!(), None).await?;
    assert_eq!(ctx.src().read(&source, &plan).await?, docs);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn copy_onto_itself_is_refused(ctx: &Ctx) {
    ctx.dest().create(schema!()).await;
    let dst = ctx.dest();

    let run = topk!(ctx, "import topk://{dst} --to {dst} --yes");

    snap!(ctx, "copy_onto_itself_is_refused", run);
}

#[rstest_ctx(Ctx)]
async fn folder_source_names_the_glob(ctx: &Ctx) {
    ctx.src()
        .file("events/a.parquet", [doc!("id" => 1, "title" => "x")]);
    ctx.src()
        .file("events/b.jsonl", [doc!("id" => 2, "title" => "y")]);

    let run = anon!(
        ctx,
        "import {} --to c --dry-run",
        ctx.path("events").display()
    );

    snap!(ctx, "folder_source_names_the_glob", run);
}

#[rstest_ctx(Ctx)]
#[case::working_directory("data/books.parquet")]
#[case::home("~/data/books.parquet")]
async fn braced_folder_above_source_is_literal(ctx: &Ctx, #[case] from: &str) {
    ctx.src()
        .file("{me}/data/books.parquet", [doc!("a" => "x", "b" => "y")]);
    let dst = ctx.dest();

    let run = topk!(
        ctx,
        in ctx.path("{me}"),
        "HOME={} import {from} --to {dst} --dry-run",
        ctx.path("{me}").display()
    );

    snap!(ctx, "braced_folder_working_directory", run);
}

#[rstest_ctx(Ctx)]
async fn empty_database_names_source(ctx: &Ctx) {
    std::fs::write(ctx.path("empty.db"), "").unwrap();
    let dst = ctx.dest();

    let run = topk!(
        ctx,
        "import sqlite:{}#missing --to {dst} --dry-run",
        ctx.path("empty.db").display()
    );

    snap!(ctx, "empty_database_names_source", run);
}

#[rstest_ctx(Ctx)]
async fn missing_file_is_readable(ctx: &Ctx) {
    let dst = ctx.dest();

    let run = topk!(
        ctx,
        "import {} --to {dst} --dry-run",
        ctx.path("missing.parquet").display()
    );

    snap!(ctx, "missing_file_without_credentials", run);
}

#[rstest_ctx(Ctx)]
fn missing_file_without_credentials(ctx: &Ctx) {
    let run = anon!(
        ctx,
        "import {} --to c --dry-run",
        ctx.path("missing.parquet").display()
    );

    snap!(ctx, "missing_file_without_credentials", run);
}
