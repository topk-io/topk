use std::path::PathBuf;

use clap::{Args, Command, FromArgMatches};
use rstest::rstest;
use topk::commands::import::ImportArgs;
use topk::config::{Args as ConfigArgs, Config};
use topk::import::{RunOptions, To};
use topk::Scope;

use crate::import::common::refused;

#[rstest]
#[case::invalid_format("x --to c --format csv", "invalid value 'csv'")]
#[case::postgres_format(
    "postgres://host/db#t --to c --format parquet",
    "only supported for file sources"
)]
#[case::mysql_format(
    "mysql://host/db#t --to c --format parquet",
    "only supported for file sources"
)]
#[case::sqlite_format(
    "sqlite:db#t --to c --format parquet",
    "only supported for file sources"
)]
#[case::mongo_format(
    "mongodb://host/db#t --to c --format parquet",
    "only supported for file sources"
)]
#[case::elastic_format(
    "es://host/t --to c --format parquet",
    "only supported for file sources"
)]
#[case::elastic_cloud_format(
    "https://demo.es.us-east-1.aws.cloud.es.io/orders --to c --format parquet",
    "only supported for file sources"
)]
#[case::topk_format(
    "topk://books --to c --format parquet",
    "only supported for file sources"
)]
#[case::concurrency_cap("missing.parquet -c 1025", "1025 is not in 1..=1024")]
#[case::zero_concurrency("x.parquet --to c -c 0", "0 is not in 1..=1024")]
#[case::zero_connections("x.parquet --to c --connections 0", "0 is not in 1..=1024")]
#[case::connections_cap("x.parquet --to c --connections 1025", "1025 is not in 1..=1024")]
#[case::zero_readers("x.parquet --to c --readers 0", "0 is not in 1..=256")]
#[case::zero_window_bytes("x.parquet --to c --write-buffer 0", "must be at least 1B")]
#[case::zero_batch_bytes("x.parquet --to c -b 0", "must be at least 1B")]
#[case::preview_flag("x.parquet --preview", "unexpected argument '--preview'")]
#[case::invalid_sink("x.parquet --to c --sink unknown", "invalid value 'unknown'")]
#[case::web_resume(
    "--resume 12345678-1234-4234-8234-123456789abc --sink web",
    "cannot be used with"
)]
#[case::resume_partition(
    "--resume 12345678-1234-4234-8234-123456789abc --partition tenant",
    "cannot be used with"
)]
#[case::resume_fields(
    "--resume 12345678-1234-4234-8234-123456789abc -f title=keyword",
    "cannot be used with"
)]
#[case::resume_dry_run(
    "--resume 12345678-1234-4234-8234-123456789abc --dry-run",
    "cannot be used with"
)]
#[case::resume_shard(
    "--resume 12345678-1234-4234-8234-123456789abc --shard 1/2",
    "cannot be used with"
)]
#[case::resume_path("--resume ../escape", "invalid character:")]
#[case::incompatible_index("x.parquet -f value=int:semantic", "incompatible index")]
#[case::unknown_field_choice("x.parquet -f title=unknown", "unknown field choice")]
#[case::unknown_inverted_index("x.parquet -f value=semantic:fts", "unknown field index")]
#[case::unknown_vector_metric("x.parquet -f value=vector:2:angular", "unknown vector metric")]
#[case::unknown_matrix_index("x.parquet -f value=matrix:2:cosine", "unknown matrix index")]
#[case::unknown_sparse_index("x.parquet -f value=sparse:cosine", "unknown field choice")]
#[case::zero_vector_dimension("x.parquet -f value=vector:0", "invalid field choice")]
#[case::zero_matrix_columns("x.parquet -f value=matrix:0", "invalid field choice")]
#[case::extra_vector_shape("x.parquet -f value=vector:2:cosine:other", "unknown vector metric")]
#[case::empty_vector_metric("x.parquet -f value=vector:2:", "invalid field choice")]
#[case::no_spec("x.parquet --spec a.toml", "unexpected argument '--spec'")]
#[case::stdin_source("- --to c --id id --dry-run", "import does not read stdin")]
#[case::stdin_device("/dev/stdin --to c --dry-run", "import does not read stdin")]
#[case::missing_destination("x.parquet --dry-run", "--to <COLLECTION>")]
#[case::object_argument(
    "postgres://host/db#orders orders --to orders",
    "put the table, collection or index in its URI"
)]
#[case::old_syntax(
    "postgres://host/db orders --to orders",
    "put the table, collection or index in its URI"
)]
#[case::bare_field("x.parquet --to c -f title", "-f takes <field>=<type or index>")]
#[case::bucket_prefix("s3://bucket/events/ --to c", "use 's3://bucket/events/*.parquet'")]
#[case::cut_one(
    "x.parquet --to c --window-cut 1",
    "must be between 0 and 1, exclusive"
)]
#[case::cut_nan(
    "x.parquet --to c --window-cut NaN",
    "must be between 0 and 1, exclusive"
)]
#[case::grow_zero("x.parquet --to c --window-grow 0", "must be positive")]
#[case::grow_infinite("x.parquet --to c --window-grow inf", "must be positive")]
fn rejected_arguments(#[case] line: &str, #[case] fragment: &str) {
    let error = refused(args!("{line}"));

    assert!(error.contains(fragment), "{error}");
}

#[rstest]
#[case::defaults("x.parquet --to c", None, (false, None, 8_388_608))]
#[case::flags("x.parquet --to c -c 2 -b 32", None, (false, Some(2), 32))]
#[case::resume_keeps_saved("--resume 12345678-1234-4234-8234-123456789abc", Some((true, Some(2), 32)), (true, Some(2), 32))]
#[case::resume_flag_replaces("--resume 12345678-1234-4234-8234-123456789abc -c 4", Some((true, Some(2), 32)), (true, Some(4), 32))]
#[case::resume_batch_default("--resume 12345678-1234-4234-8234-123456789abc -b 8MiB", Some((true, Some(2), 32)), (true, Some(2), 8 << 20))]
fn write_options(
    #[case] line: &str,
    #[case] saved: Option<(bool, Option<usize>, u64)>,
    #[case] expected: (bool, Option<usize>, u64),
) -> anyhow::Result<()> {
    let saved = saved.map(|(continue_on_error, concurrency, batch_bytes)| RunOptions {
        write_buffer: 16 << 20,
        continue_on_error,
        concurrency,
        batch_bytes,
    });
    let args = args!("{line}")?;

    let (got, _) = args.opts(saved)?;
    assert_eq!(got.write_buffer, saved.map_or(8 << 30, |s| s.write_buffer));

    assert_eq!(
        (got.continue_on_error, got.concurrency, got.batch_bytes),
        expected
    );
    Ok(())
}

#[rstest]
#[case::default("x.parquet --to c", 4)]
#[case::single("x.parquet --to c --connections 1", 1)]
#[case::resume("--resume 12345678-1234-4234-8234-123456789abc --connections 8", 8)]
fn connections(#[case] line: &str, #[case] expected: usize) -> anyhow::Result<()> {
    let args = args!("{line}")?;
    assert_eq!(args.connections, expected);
    Ok(())
}

#[rstest]
#[case::defaults("", None, 8 << 30, 4)]
#[case::explicit_buffer("--write-buffer 16MiB", None, 16 << 20, 4)]
#[case::named_readers("--readers 3", None, 8 << 30, 3)]
#[case::resume_keeps_saved("", Some(8 << 20), 8 << 20, 4)]
#[case::resume_flag_replaces("--write-buffer 32MiB", Some(8 << 20), 32 << 20, 4)]
#[case::resume_buffer_default("--write-buffer 8GiB", Some(8 << 20), 8 << 30, 4)]
fn buffer_and_readers(
    #[case] flags: &str,
    #[case] saved: Option<u64>,
    #[case] write_buffer: u64,
    #[case] readers: usize,
) -> anyhow::Result<()> {
    let args = match saved {
        Some(_) => args!("--resume 12345678-1234-4234-8234-123456789abc {flags}"),
        None => args!("x.parquet --to c {flags}"),
    }?;
    let (options, execute) = args.opts(saved.map(|write_buffer| RunOptions {
        write_buffer,
        concurrency: None,
        batch_bytes: 4096,
        continue_on_error: false,
    }))?;

    assert_eq!(options.write_buffer, write_buffer);
    assert_eq!(
        options.batch_bytes,
        if saved.is_some() { 4096 } else { 8 << 20 }
    );
    assert_eq!(options.concurrency, None);
    assert!(!options.continue_on_error);
    assert_eq!(execute.readers.count, readers);
    assert_eq!(execute.readers.chunk_bytes, 32 << 20);
    assert_eq!((execute.window.start, execute.window.rounds), (1, 3));
    Ok(())
}

#[test]
fn window_must_hold_a_batch() {
    let error = args!("x.parquet --to c --write-buffer 1MiB -b 8MiB")
        .unwrap()
        .opts(None)
        .err()
        .expect("window smaller than a batch");

    assert!(error
        .to_string()
        .contains("--write-buffer must be at least --batch-bytes"));
}

#[test]
fn import_argument_schema() {
    let mut command = ImportArgs::augment_args(Command::new("import"));
    assert!(!command.render_long_help().to_string().contains("--sink"));
    command.debug_assert();
}

#[rstest]
#[case::collection_sink("", true)]
#[case::parquet_sink("--sink parquet", false)]
#[tokio::test]
async fn path_destination(#[case] flags: &str, #[case] refused: bool) -> anyhow::Result<()> {
    let result = args!("x.parquet --to out/a.parquet --project-id p1 --region r {flags}")?
        .destination(&config().await)
        .await;

    assert_eq!(
        result.err().is_some_and(|error| error
            .to_string()
            .contains("collection names start with a letter or digit")),
        refused
    );
    Ok(())
}

#[rstest]
#[case::default_sink("", |scope, name| To::Collection { scope, name })]
#[case::collection_sink("--sink collection", |scope, name| To::Collection { scope, name })]
#[case::web_sink("--sink web", |scope, name| To::Web { scope, name })]
#[tokio::test]
async fn sink_selection(
    #[case] flags: &str,
    #[case] expected: fn(Scope, String) -> To,
) -> anyhow::Result<()> {
    let scope = Scope {
        project_id: "p1".parse()?,
        region: "r".into(),
    };
    let to = args!("x.parquet --to c --project-id p1 --region r {flags}")?
        .destination(&config().await)
        .await?;
    assert_eq!(to, expected(scope, "c".into()));
    Ok(())
}

/// A parquet destination is saved absolute, so `--resume` from another directory writes to it.
#[rstest]
#[case::relative("c", std::env::current_dir().unwrap().join("c"))]
#[case::home("~/c", dirs::home_dir().unwrap().join("c"))]
#[case::absolute(std::env::temp_dir().join("c").display().to_string(), std::env::temp_dir().join("c"))]
#[tokio::test]
async fn parquet_destination(#[case] to: String, #[case] expected: PathBuf) -> anyhow::Result<()> {
    assert_eq!(
        args!("x.parquet --sink parquet --to {to}")?
            .destination(&config().await)
            .await?,
        To::Parquet(expected)
    );
    Ok(())
}

/// A config for the default host, which loads without the network.
async fn config() -> Config {
    let matches = ConfigArgs::augment_args(Command::new("test"))
        .mut_args(|arg| arg.env(None::<&str>))
        .get_matches_from(["test"]);
    let dir = tempfile::tempdir().unwrap();
    Config::load(
        ConfigArgs::from_arg_matches(&matches).unwrap(),
        dir.path().to_owned(),
    )
    .await
    .unwrap()
}
