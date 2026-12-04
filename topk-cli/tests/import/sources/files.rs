use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::time::Duration;

use futures::TryStreamExt;
use serde_json::json;
use test_macros::rstest_ctx;
use topk::import::source::{Cursor, PartId, ReadEvent, Readers, Resume, SourceLocation, Uri};
use topk::import::{Error, Schema, Spec};
use topk_rs::proto::v1::control::field_type_list::ListValueType;
use topk_rs::proto::v1::control::FieldSpec;
use topk_rs::proto::v1::data::{Document, Value};
use topk_rs::{doc, schema};

use crate::import::common::seed::{json_object, rustfs, Backend::S3};
use crate::import::common::{after, books, refused, Ctx};

#[rstest_ctx(Ctx)]
#[case::float32_vector(
    "SELECT 1 AS id, [0.5, 1.5, 2.5]::FLOAT[3] AS v",
    "-f v=vector:3",
    doc!("_id" => "1", "v" => Value::list(vec![0.5_f32, 1.5, 2.5]))
)]
#[case::float32_list(
    "SELECT 1 AS id, [0.5, 1.5, 2.5]::FLOAT[] AS v",
    "",
    doc!("_id" => "1", "v" => Value::list(vec![0.5_f32, 1.5, 2.5]))
)]
#[case::decimal_list(
    "SELECT 1 AS id, [1.50, 2.25, 3.00]::DECIMAL(10,2)[] AS prices",
    "-f prices=float_list",
    doc!("_id" => "1", "prices" => Value::list(vec![1.5_f32, 2.25, 3.0]))
)]
#[case::bytes_as_text(
    "SELECT 1 AS id, 'hello'::BLOB AS a, '42'::BLOB AS b",
    "-f a=text,b=text",
    doc!("_id" => "1", "a" => "hello", "b" => "42")
)]
#[case::empty_lists(
    "SELECT 1 AS id, []::VARCHAR[] AS names, []::INTEGER[] AS numbers",
    "-f names=text_list,numbers=int_list",
    doc!("_id" => "1", "names" => Value::list(Vec::<String>::new()), "numbers" => Value::list(Vec::<i64>::new()))
)]
#[case::huggingface_image(
    "SELECT 1 AS id, {'bytes': from_hex('89504e470d0a1a0a'), 'path': 'page.png'} AS image",
    "",
    doc!("_id" => "1", "image" => Value::png(b"\x89PNG\r\n\x1A\n".as_slice()))
)]
#[case::fixed_matrix(
    "SELECT 1 AS id, [[1.0, 2.0]::FLOAT[2]] AS v",
    "",
    doc!("_id" => "1", "v" => Value::matrix(2, vec![1_f32, 2.]))
)]
#[case::integer_matrix(
    "SELECT 1 AS id, [[1, 2]]::INTEGER[2][] AS v",
    "",
    doc!("_id" => "1", "v" => Value::matrix(2, vec![1_f32, 2.]))
)]
#[case::decimal_matrix(
    "SELECT 1 AS id, [[1, 2]]::DECIMAL(15,2)[2][] AS v",
    "",
    doc!("_id" => "1", "v" => Value::matrix(2, vec![1_f32, 2.]))
)]
async fn decodes(
    ctx: &Ctx,
    #[case] sql: &str,
    #[case] flags: &str,
    #[case] expected: Document,
) -> Result<(), Error> {
    let src = ctx.src().arrow(sql);
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("{flags}"), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs, [expected]);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn avro_reads(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx
        .src()
        .raw("books.avro", include_bytes!("../../data/books.avro"));
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    assert_eq!(ctx.src().read(&source, &plan).await?, books());
    assert_eq!(
        plan.fields
            .into_iter()
            .map(|(name, field)| (name, field.schema))
            .collect::<Schema>(),
        schema!(
            "title" => FieldSpec::text(false),
            "author" => FieldSpec::text(false),
            "published_year" => FieldSpec::integer(false),
            "rating" => FieldSpec::float(false),
            "in_print" => FieldSpec::boolean(false)
        )
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn bad_filter_names_the_filter(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs(books());
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("--filter 'bogus('"), None).await?;

    let docs = ctx.src().read(&source, &plan).await;

    let error = refused(docs);
    assert!(error.contains("bogus("), "{error}");
    assert!(!error.contains("SELECT"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::int_list(
    "SELECT 1 AS id, [1, 2] AS v",
    FieldSpec::list(false, ListValueType::Integer)
)]
#[case::uint_list(
    "SELECT 1 AS id, [1::UBIGINT] AS v",
    FieldSpec::list(false, ListValueType::Integer)
)]
#[case::decimal_list(
    "SELECT 1 AS id, [1.5, 2.5] AS v",
    FieldSpec::list(false, ListValueType::Float)
)]
#[case::float_list(
    "SELECT 1 AS id, [0.1,0.2,0.3,0.4,0.5,0.6,0.7,0.8]::FLOAT[] AS v",
    FieldSpec::list(false, ListValueType::Float)
)]
#[case::ragged_float_lists(
    "SELECT i AS id, CASE WHEN i = 0 THEN [0.1,0.2] ELSE [0.3] END::FLOAT[] AS v FROM range(3) t(i)",
    FieldSpec::list(false, ListValueType::Float)
)]
#[case::text_list(
    "SELECT 1 AS id, ['a', 'b'] AS v",
    FieldSpec::list(false, ListValueType::String)
)]
#[case::wide_decimal_list(
    "SELECT 1 AS id, [1.5::DECIMAL(20, 2)] AS v",
    FieldSpec::list(false, ListValueType::String)
)]
#[case::scalar_struct(
    "SELECT 1 AS id, {'a': 1, 'b': 'x'} AS v",
    FieldSpec::r#struct(false, Vec::<(String, FieldSpec)>::new())
)]
#[case::nested_struct(
    "SELECT 1 AS id, {'a': {'b': [1, 2]}} AS v",
    FieldSpec::r#struct(false, Vec::<(String, FieldSpec)>::new())
)]
#[case::decimal_sparse(
    "SELECT 1 AS id, {'indices': [1], 'values': [1.5]} AS v",
    FieldSpec::f32_sparse_vector(false)
)]
#[case::sparse_struct(
    "SELECT 1 AS id, {'indices': [3,1]::UINTEGER[], 'values': [1.5,0.5]::FLOAT[]} AS v",
    FieldSpec::f32_sparse_vector(false)
)]
#[case::map("SELECT 1 AS id, MAP {'a': 1} AS v", FieldSpec::text(false))]
#[case::interval("SELECT 1 AS id, INTERVAL 1 DAY AS v", FieldSpec::text(false))]
#[case::time("SELECT 1 AS id, TIME '10:00:00' AS v", FieldSpec::text(false))]
#[case::timestamp(
    "SELECT 1 AS id, TIMESTAMP '2024-06-30 12:00:00' AS v",
    FieldSpec::timestamp(false)
)]
#[case::date("SELECT 1 AS id, DATE '2024-01-15' AS v", FieldSpec::timestamp(false))]
#[case::huggingface_image(
    "SELECT 1 AS id, {'bytes': from_hex('89504e470d0a1a0a'), 'path': 'page.png'} AS v",
    FieldSpec::image(false)
)]
async fn inferred_types(
    ctx: &Ctx,
    #[case] sql: &str,
    #[case] planned: FieldSpec,
) -> Result<(), Error> {
    let src = ctx.src().duck(sql);

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    assert_eq!(plan.fields["v"].schema, planned);
    assert_eq!(
        plan.sample(&source, 1).try_collect::<Vec<_>>().await?.len(),
        1
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn read_errors_name_the_source(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().glob("missing-*.parquet");

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await;

    let error = refused(plan);
    assert_eq!(error.matches("missing-*.parquet").count(), 1, "{error}");
    assert!(
        error.contains("No files found") && !error.contains("LINE "),
        "{error}"
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::named_segment("{lang}/*.parquet", "{lang}")]
#[case::hive_folder("*/*.parquet", "lang={lang}")]
async fn partition_from_path(
    ctx: &Ctx,
    #[case] pattern: &str,
    #[case] folder: &str,
) -> Result<(), Error> {
    for (lang, id) in [("sw", 1), ("yo", 2)] {
        ctx.src().file(
            &format!("{}/part-0.parquet", folder.replace("{lang}", lang)),
            [doc!("id" => id.to_string(), "text" => format!("t{id}"))],
        );
    }
    let src = ctx.src().glob(pattern);
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("--partition lang"), None).await?;

    let docs: Vec<_> = plan.sample(&source, 10).try_collect().await?;

    assert_eq!(plan.scan.from, SourceLocation::Local(ctx.path(pattern)));
    assert_eq!(
        docs,
        [
            (
                Some("sw".into()),
                doc!("_id" => "1", "lang" => "sw", "text" => "t1")
            ),
            (
                Some("yo".into()),
                doc!("_id" => "2", "lang" => "yo", "text" => "t2")
            ),
        ]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn partition_exclusion_routes(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([
        doc!("id" => "1", "lang" => "sw", "text" => "t1"),
        doc!("id" => "2", "lang" => "yo", "text" => "t2"),
    ]);
    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(&source, spec!("--partition lang --exclude lang"), None)
        .await?;

    let docs: Vec<_> = plan.sample(&source, 10).try_collect().await?;

    assert_eq!(
        docs,
        [
            (Some("sw".into()), doc!("_id" => "1", "text" => "t1")),
            (Some("yo".into()), doc!("_id" => "2", "text" => "t2")),
        ]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::matched_folder("*/p.parquet", &["1", "2", "6"])]
#[case::matched_file("d/*.parquet", &["3", "4"])]
#[case::literal_file("d/x{1}.parquet", &["3"])]
#[case::beside_path_column("{lang}/x{1}.parquet", &["3", "5"])]
#[case::escaped_folder("[{]e}/p.parquet", &["6"])]
async fn braces_are_literal(
    ctx: &Ctx,
    #[case] pattern: &str,
    #[case] ids: &[&str],
) -> Result<(), Error> {
    for (id, file) in [
        ("1", "a{1}/p.parquet"),
        ("2", "b/p.parquet"),
        ("3", "d/x{1}.parquet"),
        ("4", "d/y.parquet"),
        ("5", "sw/x{1}.parquet"),
        ("6", "{e}/p.parquet"),
    ] {
        ctx.src().file(file, [doc!("id" => id, "text" => "t")]);
    }
    let source = ctx.connect(ctx.src().glob(pattern)).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    let mut read: Vec<_> = docs
        .iter()
        .map(|doc| doc.id().expect("document id"))
        .collect();
    read.sort();
    assert_eq!(read, ids);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::file_column("sw", doc!("id" => "1", "lang" => "x"), "{lang}")]
#[case::hive_folder("lang=sw", doc!("id" => "1"), "{lang}")]
#[case::other_case("sw", doc!("id" => "1", "lang" => "x"), "{Lang}")]
async fn path_column_clash(
    ctx: &Ctx,
    #[case] folder: &str,
    #[case] row: Document,
    #[case] segment: &str,
) -> Result<(), Error> {
    ctx.src().file(&format!("{folder}/p.parquet"), [row]);
    let src = ctx.src().glob(&format!("{segment}/*.parquet"));

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await;

    let error = refused(plan);
    assert!(error.contains("already have a"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::whole_batch("", 64, 1..=1)]
#[case::cut_by_bytes("--chunk-bytes 64KiB", 8, 8..=64)]
async fn batches_travel_in_chunks(
    ctx: &Ctx,
    #[case] flags: &str,
    #[case] largest: usize,
    #[case] count: RangeInclusive<usize>,
) -> Result<(), Error> {
    let path = ctx
        .src()
        .duck("SELECT range::VARCHAR AS id, repeat('x', 16384) AS text FROM range(64)")
        .to_string();
    let source = ctx.connect(format!("file://{path}").parse()?).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let mut events = source
        .scan(
            &plan.scan,
            plan.projection(),
            None,
            opts!(ctx, "{flags}").1.readers,
        )
        .await?
        .events;
    let part = PartId::File(path.into());
    assert!(matches!(events.try_next().await?, Some(ReadEvent::Open {
        part: opened, after: Some(Cursor::Offset(0)),
    }) if opened == part));
    let mut chunks = 0;
    let mut read = 0;
    while let Some(event) = events.try_next().await? {
        match event {
            ReadEvent::Rows {
                part: reading,
                after: Cursor::Offset(end),
                first,
                rows,
            } => {
                chunks += 1;
                assert_eq!(first, read);
                read += rows.len() as u64;
                assert_eq!(reading, part);
                assert!(
                    !rows.is_empty() && rows.len() <= largest,
                    "{} rows in one chunk",
                    rows.len()
                );
                assert_eq!(end, read);
            }
            ReadEvent::Eof { part: ended } => {
                assert_eq!(ended, part);
                assert_eq!(read, 64);
                assert!(count.contains(&chunks), "{chunks} chunks");
                assert!(events.try_next().await?.is_none());
                return Ok(());
            }
            _ => panic!("unexpected file event"),
        }
    }
    panic!("file did not reach EOF")
}

#[rstest_ctx(Ctx)]
#[case::one_reader(1, false)]
#[case::refill_readers(2, false)]
#[case::three_readers(3, false)]
#[case::resumed_files(3, true)]
async fn files_read_side_by_side(
    ctx: &Ctx,
    #[case] count: usize,
    #[case] resume: bool,
) -> Result<(), Error> {
    let parts: Vec<_> = (0..3)
        .map(|n| {
            let path = ctx
                .src()
                .duck(&format!(
                    "SELECT ({n} * 100 + range)::VARCHAR AS id, 't' AS text FROM range(100)"
                ))
                .to_string();
            PartId::File(path.into())
        })
        .collect();
    let source = ctx.connect(ctx.src().glob("*.parquet")).await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    assert_eq!(plan.scan.from, SourceLocation::Local(ctx.path("*.parquet")));
    let saved = resume.then(|| Resume {
        open: vec![
            (parts[0].clone(), Cursor::Offset(72)),
            (parts[2].clone(), Cursor::Offset(5)),
        ],
        done: vec![parts[1].clone()],
        consumed: 177,
    });
    let planned = parts
        .iter()
        .enumerate()
        .filter_map(|(i, part)| match (resume, i) {
            (true, 0) => Some((part.clone(), 72)),
            (true, 1) => None,
            (true, 2) => Some((part.clone(), 5)),
            _ => Some((part.clone(), 0)),
        })
        .collect::<Vec<_>>();

    let reader = source
        .scan(
            &plan.scan,
            plan.projection(),
            saved.as_ref(),
            opts!(ctx, "--readers {count}").1.readers,
        )
        .await?;
    assert_eq!(reader.start, saved);
    let mut events = reader.events;
    let mut opened = Vec::new();
    let mut read = BTreeMap::new();
    let mut peak = 0;
    while let Some(event) = events.try_next().await? {
        match event {
            ReadEvent::Open {
                part,
                after: Some(Cursor::Offset(start)),
            } => {
                assert!(read.insert(part.clone(), (start, false)).is_none());
                opened.push((part, start));
                peak = peak.max(read.values().filter(|(_, eof)| !eof).count());
            }
            ReadEvent::Rows {
                part,
                after: Cursor::Offset(end),
                first,
                rows,
            } => {
                let (so_far, eof) = read.get_mut(&part).expect("open before rows");
                assert!(!*eof, "{part:?} read after EOF");
                assert!(!rows.is_empty());
                assert_eq!(first, *so_far);
                *so_far += rows.len() as u64;
                assert_eq!(*so_far, end);
            }
            ReadEvent::Eof { part } => {
                let (_, eof) = read.get_mut(&part).expect("open before EOF");
                assert!(!*eof);
                *eof = true;
            }
            _ => panic!("expected file cursor"),
        }
    }
    assert_eq!(peak, count.min(planned.len()));
    assert_eq!(opened, planned);
    assert!(read.values().all(|&(rows, eof)| rows == 100 && eof));
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::two_shares(2)]
#[case::three_shares(3)]
async fn shards_agree_across_roots(ctx: &Ctx, #[case] shares: u64) -> Result<(), Error> {
    for share in 1..=shares {
        for n in 0..24 {
            ctx.src().file(
                &format!("root-{share}/part-{n}.parquet"),
                [doc!("id" => n.to_string(), "text" => "t")],
            );
        }
    }

    let mut ids = Vec::new();
    for share in 1..=shares {
        let src = ctx.src().glob(&format!("root-{share}/*.parquet"));
        let source = ctx.connect(src).await;
        let plan = ctx
            .plan(&source, spec!("--id id --shard {share}/{shares}"), None)
            .await?;
        let chunks = ctx
            .src()
            .chunks(&source, &plan, opts!(ctx).1.readers, None)
            .await?;
        ids.extend(
            chunks
                .into_iter()
                .flat_map(|chunk| chunk.docs)
                .map(|doc| doc.id().expect("document id").parse::<u32>().unwrap()),
        );
    }

    ids.sort();
    assert_eq!(ids, (0..24).collect::<Vec<_>>());
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::bracket_folder("root[1]", "root[[]1]")]
#[case::brace_folder("{root}", "[{]root}")]
async fn escaped_roots_keep_shards(
    ctx: &Ctx,
    #[case] folder: &str,
    #[case] pattern: &str,
) -> Result<(), Error> {
    for root in ["plain", folder] {
        for n in 0..100 {
            ctx.src()
                .file(&format!("{root}/part-{n}.parquet"), [doc!("id" => n)]);
        }
    }

    let mut ids = Vec::new();
    for (share, root) in [(1, "plain"), (2, pattern)] {
        let src = ctx.src().glob(&format!("{root}/*.parquet"));
        let source = ctx.connect(src).await;
        let plan = ctx
            .plan(&source, spec!("--id id --shard {share}/2"), None)
            .await?;
        let chunks = ctx
            .src()
            .chunks(&source, &plan, opts!(ctx).1.readers, None)
            .await?;
        ids.extend(
            chunks
                .into_iter()
                .flat_map(|chunk| chunk.docs)
                .map(|doc| doc.id().expect("document id").parse::<u32>().unwrap()),
        );
    }

    ids.sort();
    assert_eq!(ids, (0..100).collect::<Vec<_>>());
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::every_file(spec!("--id id"))]
#[case::sampled_ends(spec!("--id id --sample-files 2"))]
async fn glob_characters_in_names(ctx: &Ctx, #[case] spec: Spec) -> Result<(), Error> {
    let mut names = ["a1", "a[1]", "b*", "bc", "c?", "cd", "d[x]/e"];
    for name in names {
        ctx.src().file(
            &format!("odd/{name}.parquet"),
            [doc!("id" => name, "text" => "t")],
        );
    }
    let source = ctx.connect(ctx.src().glob("odd/**/*.parquet")).await;
    let plan = ctx.plan(&source, spec, None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    let mut ids: Vec<_> = docs
        .iter()
        .map(|doc| doc.id().expect("document id"))
        .collect();
    ids.sort();
    names.sort();
    assert_eq!(ids, names);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn parallel_reader_errors(ctx: &Ctx) -> Result<(), Error> {
    let rows = || (0..100).map(|i| doc!("id" => i.to_string(), "text" => "t"));
    ctx.src().file("broken/a.parquet", rows());
    let bad = ctx
        .src()
        .raw("broken/b.parquet", "invalid parquet")
        .to_string();
    ctx.src().file("broken/c.parquet", rows());
    let source = ctx.connect(ctx.src().glob("broken/*.parquet")).await;
    let plan = ctx.plan(&source, spec!("--sample-files 2"), None).await?;

    let chunks = tokio::time::timeout(
        Duration::from_secs(10),
        ctx.src()
            .chunks(&source, &plan, opts!(ctx, "--readers 3").1.readers, None),
    )
    .await
    .expect("the read stops within 10s");

    let error = refused(chunks);
    assert!(error.contains(&bad), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::every_file(spec!(), &["text", "extra"], doc!("_id" => "b", "text" => "t", "extra" => 7_i64))]
#[case::sampled_ends(spec!("--sample-files 2"), &["text"], doc!("_id" => "b", "text" => "t", "extra" => 7_i64))]
#[case::explicit_type(spec!("--id id --sample-files 2 -f extra=text"), &["text", "extra"], doc!("_id" => "b", "text" => "t", "extra" => "7"))]
#[case::renamed_field(spec!("--id id --sample-files 2 -f more=int --rename extra=more"), &["text", "more"], doc!("_id" => "b", "text" => "t", "more" => 7_i64))]
#[case::excluded_field(spec!("--id id --sample-files 2 --exclude extra"), &["text"], doc!("_id" => "b", "text" => "t"))]
async fn sampled_field_options(
    ctx: &Ctx,
    #[case] spec: Spec,
    #[case] fields: &[&str],
    #[case] middle: Document,
) -> Result<(), Error> {
    for (file, extra) in [("a", ""), ("b", ", 7 AS extra"), ("c", "")] {
        ctx.src()
            .duck(&format!("SELECT '{file}' AS id, 't' AS text{extra}"));
    }
    let source = ctx.connect(ctx.src().glob("*.parquet")).await;
    let plan = ctx.plan(&source, spec, None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(
        plan.fields
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        fields.iter().copied().collect(),
    );
    assert_eq!(
        docs,
        [
            doc!("_id" => "a", "text" => "t"),
            middle,
            doc!("_id" => "c", "text" => "t"),
        ]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn file_scheme_resumes(ctx: &Ctx) -> Result<(), Error> {
    let path = ctx
        .src()
        .duck("SELECT range::VARCHAR AS id, 't' AS text FROM range(3)")
        .to_string();
    let source = ctx.connect(format!("file://{path}").parse()?).await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    let resume = Resume {
        open: vec![(PartId::File(path.into()), Cursor::Offset(2))],
        done: Vec::new(),
        consumed: 2,
    };

    let chunks = ctx
        .src()
        .chunks(&source, &plan, opts!(ctx).1.readers, Some(resume))
        .await?;

    assert_eq!(
        chunks
            .into_iter()
            .flat_map(|chunk| chunk.docs)
            .collect::<Vec<_>>(),
        [doc!("_id" => "2", "text" => "t")]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn key_cursor_does_not_fit_files(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([doc!("id" => 1)]);
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    let resume = after(Cursor::Key("42".into()), 0);

    let chunks = ctx
        .src()
        .chunks(&source, &plan, opts!(ctx).1.readers, Some(resume))
        .await;

    let error = refused(chunks);
    assert!(error.contains("does not fit"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn anonymous_http_reads(ctx: &Ctx) -> Result<(), Error> {
    let object = ctx.src().seed(S3, books()).await;
    let src: Uri = object
        .to_string()
        .replace("s3:/", rustfs::ENDPOINT)
        .parse()?;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs.len(), 3);
    for book in books() {
        assert!(docs.contains(&book), "{docs:?}");
    }
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::nan_value("SELECT 1 AS id, 'nan'::DOUBLE AS value", "", "non-finite")]
#[case::float32_nan("SELECT 1 AS id, ['nan'::FLOAT] AS v", "-f v=vector:1", "non-finite")]
#[case::float32_infinity("SELECT 1 AS id, ['inf'::FLOAT] AS v", "-f v=vector:1", "non-finite")]
#[case::float32_dimension(
    "SELECT 1 AS id, [1, 2]::FLOAT[] AS v",
    "-f v=vector:3",
    "vector has 2 values, declared dim=3"
)]
#[case::float32_null(
    "SELECT 1 AS id, [1, NULL]::FLOAT[] AS v",
    "-f v=vector:2",
    "list contains a null"
)]
#[case::empty_unsupported_list(
    "SELECT 1 AS id, []::BOOLEAN[] AS flags",
    "-f flags=float_list",
    "list of Boolean has no equivalent"
)]
async fn refused_reads(
    ctx: &Ctx,
    #[case] sql: &str,
    #[case] flags: &str,
    #[case] message: &str,
) -> Result<(), Error> {
    let src = ctx.src().duck(sql);
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("{flags}"), None).await?;

    let docs = ctx.src().read(&source, &plan).await;

    let error = refused(docs);
    assert!(error.contains(message), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn nested_list_decoding(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx
        .src()
        .raw("matrix.jsonl", r#"{"id":"one","v":[[1,2],[3,4]]}"#);
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("-f v=matrix:2"), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(
        docs,
        [doc!("_id" => "one", "v" => Value::matrix(2, vec![1_f32, 2., 3., 4.]))]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::whole_file("", None)]
#[case::limited_rows("--limit 25001", None)]
#[case::resumed_rows("", Some(25_000))]
async fn reader_errors_stop_stream(
    ctx: &Ctx,
    #[case] flags: &str,
    #[case] offset: Option<u64>,
) -> Result<(), Error> {
    let src = ctx.src().duck("SELECT i AS id, CASE WHEN i = 25000 THEN 'bad' ELSE i::VARCHAR END AS a FROM range(25002) t(i)");
    let path = src.to_string();
    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(&source, spec!("--filter 'a::BIGINT >= 0' {flags}"), None)
        .await?;
    let resume = offset.map(|rows| Resume {
        open: vec![(PartId::File(path.as_str().into()), Cursor::Offset(rows))],
        done: Vec::new(),
        consumed: rows,
    });

    let mut events = source
        .scan(
            &plan.scan,
            plan.projection(),
            resume.as_ref(),
            opts!(ctx).1.readers,
        )
        .await?
        .events;
    let error = loop {
        match events.try_next().await {
            Ok(Some(_)) => {}
            Ok(None) => panic!("reader ended without reporting its error"),
            Err(error) => break error,
        }
    };
    assert!(
        matches!(&error, Error::InvalidArgument(message) if message.contains(&path)),
        "{error:?}"
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(5), events.try_next())
            .await
            .unwrap()?
            .is_none()
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn path_columns_filter_together(ctx: &Ctx) -> Result<(), Error> {
    ctx.src().file("a'b/en/row.parquet", [doc!("id" => 1)]);
    let source = ctx
        .connect(ctx.src().glob("{group}/{lang}/row.parquet"))
        .await;
    let plan = ctx
        .plan(
            &source,
            spec!(r#"--filter "\"group\" = 'a''b' AND lang = 'en'""#),
            None,
        )
        .await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs, [doc!("_id" => "1", "group" => "a'b", "lang" => "en")]);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::one_reader(1, "5", "score > 0", json!(5))]
#[case::three_readers(3, "5", "score > 0", json!(5))]
#[case::text_filter(3, "'five'", "regexp_matches(score, '^five$')", json!("five"))]
#[case::list_filter(3, "[5]", "list_contains(score, 5)", json!([5]))]
#[case::nested_filter(3, "{'value': 5}", "score.value > 0", json!({"value": 5}))]
async fn filters_allow_absent_columns(
    ctx: &Ctx,
    #[case] readers: usize,
    #[case] value: &str,
    #[case] filter: &str,
    #[case] expected: serde_json::Value,
) -> Result<(), Error> {
    ctx.src().duck(&format!("SELECT 1 AS id, {value} AS score"));
    ctx.src().duck("SELECT 2 AS id");
    let source = ctx.connect(ctx.src().glob("*.parquet")).await;
    let plan = ctx
        .plan(&source, spec!("--id id --filter {filter:?}"), None)
        .await?;

    let chunks = ctx
        .src()
        .chunks(
            &source,
            &plan,
            opts!(ctx, "--readers {readers}").1.readers,
            None,
        )
        .await?;

    assert_eq!(
        chunks
            .into_iter()
            .flat_map(|chunk| chunk.docs)
            .map(|doc| serde_json::Value::Object(json_object(&doc)))
            .collect::<Vec<_>>(),
        [json!({"_id": "1", "score": expected})]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::excluded_column("5::BIGINT", "BIGINT", "--exclude score")]
#[case::integer_type("5::BIGINT", "BIGINT", "--rename score=renamed -f renamed=text")]
#[case::decimal_type(
    "5::DECIMAL(10,2)",
    "DECIMAL(10,2)",
    "--rename score=renamed -f renamed=text"
)]
#[case::nested_type(
    "{'value': 5::BIGINT}",
    "STRUCT(\"value\" BIGINT)",
    "--rename score=renamed -f renamed=text"
)]
async fn filters_use_source_schema(
    ctx: &Ctx,
    #[case] value: &str,
    #[case] ty: &str,
    #[case] flags: &str,
) -> Result<(), Error> {
    ctx.src().duck(&format!("SELECT 1 AS id, {value} AS score"));
    ctx.src().duck("SELECT 2 AS id, 'kept' AS extra");
    let source = ctx.connect(ctx.src().glob("*.parquet")).await;
    let plan = ctx
        .plan(
            &source,
            spec!(
                "--id id --filter {:?} {flags}",
                format!("score IS NULL AND typeof(score) = '{ty}'")
            ),
            None,
        )
        .await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs.len(), 1, "{docs:?}");
    assert_eq!(docs[0].id().ok(), Some("2"));
    assert_eq!(docs[0].fields["extra"], Value::string("kept"));
    assert!(!docs[0].fields.contains_key("score"));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn true_filter_keeps_parquet_values(ctx: &Ctx) -> Result<(), Error> {
    ctx.src()
        .duck("SELECT 'number' AS id, 1e20::DOUBLE AS value");
    ctx.src().duck("SELECT 'word' AS id, 'soon' AS value");
    let source = ctx.connect(ctx.src().glob("*.parquet")).await;
    let unfiltered = ctx
        .src()
        .read(&source, &ctx.plan(&source, spec!(), None).await?)
        .await?;
    let plan = ctx.plan(&source, spec!("--filter true"), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs, unfiltered);
    assert_eq!(
        docs,
        [
            doc!("_id" => "number", "value" => "100000000000000000000"),
            doc!("_id" => "word", "value" => "soon"),
        ]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::numeric_filter("1e+20", "100000000000000000000")]
#[case::timestamp_filter("\"2024-01-01 10:00:00\"", "2024-01-01T10:00:00+00:00")]
async fn true_filter_keeps_json_values(
    ctx: &Ctx,
    #[case] value: &str,
    #[case] stored: &str,
) -> Result<(), Error> {
    ctx.src()
        .raw("a.jsonl", format!(r#"{{"id":"special","value":{value}}}"#));
    ctx.src().raw("b.jsonl", r#"{"id":"word","value":"soon"}"#);
    let source = ctx.connect(ctx.src().glob("*.jsonl")).await;
    let unfiltered = ctx
        .src()
        .read(&source, &ctx.plan(&source, spec!(), None).await?)
        .await?;
    let plan = ctx.plan(&source, spec!("--filter true"), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs, unfiltered);
    assert_eq!(
        docs,
        [
            doc!("_id" => "special", "value" => stored),
            doc!("_id" => "word", "value" => "soon"),
        ]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn true_filter_keeps_id_checks(ctx: &Ctx) -> Result<(), Error> {
    ctx.src()
        .duck("SELECT 9007199254740992.0::DOUBLE AS id, 'numeric' AS title");
    ctx.src().duck("SELECT 'word' AS id, 'text' AS title");
    let source = ctx.connect(ctx.src().glob("*.parquet")).await;
    let unfiltered = ctx
        .src()
        .read(&source, &ctx.plan(&source, spec!(), None).await?)
        .await;
    let plan = ctx.plan(&source, spec!("--filter true"), None).await?;

    let docs = ctx.src().read(&source, &plan).await;

    for read in [unfiltered, docs] {
        let error = refused(read);
        assert!(error.contains("lost integer precision"), "{error}");
    }
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::timestamp_list("[TIMESTAMP '2024-01-01 10:00:00']")]
#[case::date_list("[DATE '2024-01-01']")]
#[case::blob_list("['a'::BLOB]")]
#[case::bool_list("[true]")]
#[case::struct_list("[{'k': 'v'}]")]
#[case::ragged_matrix("[[1.0, 2.0]]")]
#[case::struct_with_struct_list("{'tags': [{'k': 'v'}]}")]
#[case::struct_with_bool_list("{'flags': [true]}")]
#[case::wide_decimal_matrix("[[1, 2]]::DECIMAL(16,2)[2][]")]
#[case::text_matrix("[['1', '2']]::VARCHAR[2][]")]
#[case::boolean_matrix("[[true, false]]::BOOLEAN[2][]")]
async fn untyped_values_refused(ctx: &Ctx, #[case] value: &str) {
    let src = ctx.src().arrow(&format!("SELECT 1 AS id, {value} AS v"));

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await;

    let error = refused(plan);
    assert!(error.contains("v has no TopK type"), "{value}: {error}");
}

#[rstest_ctx(Ctx)]
async fn zero_readers_are_refused(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([doc!("id" => "one")]);
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    let result = source
        .scan(
            &plan.scan,
            plan.projection(),
            None,
            Readers {
                count: 0,
                ..Readers::one()
            },
        )
        .await;
    assert!(refused(result).contains("reader count must be at least 1"));
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::extensionless_parquet("parquet", "data", false)]
#[case::misleading_extension("parquet", "data.jsonl", false)]
#[case::extensionless_glob("parquet", "data-*", true)]
#[case::extension_detection("", "data.parquet", false)]
#[case::extensionless_json("json", "data", false)]
#[case::extensionless_arrow("arrow", "data", false)]
#[case::extensionless_avro("avro", "data", false)]
async fn input_format_reads(
    ctx: &Ctx,
    #[case] format: &str,
    #[case] name: &str,
    #[case] glob: bool,
) -> anyhow::Result<()> {
    let original = match format {
        "json" => ctx.src().file("input.jsonl", books()),
        "arrow" => {
            let parquet = ctx.src().docs(books());
            ctx.src()
                .arrow(&format!("SELECT * FROM read_parquet('{parquet}')"))
        }
        "avro" => ctx
            .src()
            .raw("input.avro", include_bytes!("../../data/books.avro")),
        _ => ctx.src().docs(books()),
    };
    std::fs::rename(original.to_string(), ctx.path(&name.replace('*', "0")))?;
    if glob {
        std::fs::copy(
            ctx.path(&name.replace('*', "0")),
            ctx.path(&name.replace('*', "1")),
        )?;
    }
    let flags = if format.is_empty() {
        String::new()
    } else {
        format!("--format {format}")
    };
    let args = args!("{:?} --to books {flags}", ctx.path(name))?;
    let source = ctx
        .connect(Uri::parse(
            args.source.as_ref().unwrap().as_ref(),
            args.format,
        )?)
        .await;
    let plan = ctx.plan(&source, args.plan, None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs.len(), if glob { 6 } else { 3 });
    for book in books() {
        assert_eq!(
            docs.iter().filter(|doc| **doc == book).count(),
            if glob { 2 } else { 1 }
        );
    }
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::extensionless_object("part", "part")]
#[case::misleading_extension("part.json", "part.json")]
#[case::extensionless_glob("part-0", "part-*")]
async fn s3_input_format_reads(
    ctx: &Ctx,
    #[case] key: &str,
    #[case] pattern: &str,
) -> anyhow::Result<()> {
    let original = ctx.src().docs(books());
    let prefix = ctx.src().name();
    rustfs::connect()?.execute_batch(&format!(
        "COPY (SELECT * FROM read_parquet('{original}')) TO 's3://topk-it/{prefix}/{key}' (FORMAT parquet)"
    ))?;
    let args = args!("s3://topk-it/{prefix}/{pattern} --to books --format parquet")?;
    let source = ctx
        .connect(Uri::parse(
            args.source.as_ref().unwrap().as_ref(),
            args.format,
        )?)
        .await;
    let plan = ctx.plan(&source, args.plan, None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs.len(), 3);
    for book in books() {
        assert!(docs.contains(&book), "{docs:?}");
    }
    Ok(())
}
