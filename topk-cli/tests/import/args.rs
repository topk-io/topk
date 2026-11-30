use clap::{Args, Command};
use rstest::rstest;
use topk::commands::import::ImportArgs;
use topk::import::RunOptions;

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
#[case::zero_window_bytes("x.parquet --to c --write-buffer 0", "must be at least 1B")]
#[case::zero_batch_bytes("x.parquet --to c -b 0", "must be at least 1B")]
#[case::preview_flag("x.parquet --preview", "unexpected argument '--preview'")]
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
#[case::invalid_destination("x.parquet --to a/b", "collection names start with a letter or digit")]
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
fn write_options(
    #[case] line: &str,
    #[case] saved: Option<(bool, Option<usize>, u64)>,
    #[case] expected: (bool, Option<usize>, u64),
) -> anyhow::Result<()> {
    let saved = saved.map(|(continue_on_error, concurrency, batch_bytes)| RunOptions {
        write_buffer: args!("x.parquet --to c")
            .unwrap()
            .opts(None)
            .unwrap()
            .0
            .write_buffer,
        continue_on_error,
        concurrency,
        batch_bytes,
    });
    let args = args!("{line}")?;

    let (got, _) = args.opts(saved)?;

    assert_eq!(
        (got.continue_on_error, got.concurrency, got.batch_bytes),
        expected
    );
    Ok(())
}

#[rstest]
#[case::explicit_window("--write-buffer 16MiB", None, 4, 2)]
#[case::single_batch("--write-buffer 8MiB", None, 4, 1)]
#[case::smaller_batches("--write-buffer 16MiB -b 1MiB", None, 4, 16)]
#[case::request_ceiling("--write-buffer 16MiB -b 1MiB -c 2", None, 4, 2)]
#[case::byte_ceiling("--write-buffer 8MiB -c 8", None, 4, 1)]
#[case::named_readers("--write-buffer 16MiB --readers 3", None, 3, 2)]
#[case::resume_keeps_saved("", Some((8 << 20, 8 << 20)), 4, 1)]
#[case::resume_flag_replaces("--write-buffer 32MiB", Some((8 << 20, 32 << 20)), 4, 4)]
fn write_window(
    #[case] flags: &str,
    #[case] saved: Option<(u64, u64)>,
    #[case] readers: usize,
    #[case] window: usize,
) -> anyhow::Result<()> {
    let defaults = args!("x.parquet --to c")?.opts(None)?.0;
    let args = match saved {
        Some(_) => args!("--resume 12345678-1234-4234-8234-123456789abc {flags}"),
        None => args!("x.parquet --to c {flags}"),
    }?;
    let (options, execute) = args.opts(saved.map(|(write_buffer, _)| RunOptions {
        write_buffer,
        ..defaults
    }))?;

    if let Some((_, expected)) = saved {
        assert_eq!(options.write_buffer, expected);
    }

    assert_eq!(
        (
            execute.readers.count,
            execute.readers.chunk_bytes,
            execute.window.max
        ),
        (readers, 32 << 20, window)
    );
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
    ImportArgs::augment_args(Command::new("import")).debug_assert();
}
