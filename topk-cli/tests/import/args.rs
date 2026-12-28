use std::path::PathBuf;

use clap::{Args, Command, FromArgMatches};
use rstest::rstest;
use topk::commands::import::ImportArgs;
use topk::config::{Args as ConfigArgs, Config};
use topk::import::To;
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
#[case::concurrency_cap("missing.parquet -c 8193", "8193 is not in 1..=8192")]
#[case::zero_concurrency("x.parquet --to c -c 0", "0 is not in 1..=8192")]
#[case::zero_readers("x.parquet --to c --readers 0", "0 is not in 1..=256")]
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
fn rejected_arguments(#[case] line: &str, #[case] fragment: &str) {
    let error = refused(args!("{line}"));

    assert!(error.contains(fragment), "{error}");
}

#[rstest]
#[case::defaults("", (false, None, 1 << 20, 1024, 4))]
#[case::flags("-c 2 -b 32 --readers 3 --continue-on-error", (true, Some(2), 32, 2, 3))]
#[case::small_batches("-b 256KiB", (false, None, 256 << 10, 1024, 4))]
#[case::budget_caps_default("-b 64MiB", (false, None, 64 << 20, 16, 4))]
#[case::concurrency_over_budget("-c 8192", (false, Some(8192), 1 << 20, 8192, 4))]
#[case::batch_over_budget("-b 16GiB", (false, None, 16 << 30, 1, 4))]
fn write_options(
    #[case] flags: &str,
    #[case] expected: (bool, Option<usize>, u64, usize, usize),
) -> anyhow::Result<()> {
    let got = args!("x.parquet --to c {flags}")?.opts();

    assert_eq!(
        (
            got.continue_on_error,
            got.concurrency,
            got.batch_bytes,
            got.max_concurrency(),
            got.readers.count
        ),
        expected
    );
    Ok(())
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
