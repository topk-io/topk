use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use futures::TryStreamExt;
use prost::Message;
use serde_json::json;
use test_macros::rstest_ctx;
use topk::import::{Error, Event, Field, Outcome, Spec};
use topk_rs::error::{DocumentValidationError, ValidationErrorBag};
use topk_rs::proto::v1::control::{FieldIndex, FieldSpec, KeywordIndexType, VectorDistanceMetric};
use topk_rs::proto::v1::data::Value;
use topk_rs::{doc, schema};

use crate::import::common::{books, refused, Ctx};

#[rstest_ctx(Ctx)]
async fn imports_every_row(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([
        doc!("id" => 1, "title" => "one"),
        doc!("id" => 2, "title" => "two"),
        doc!("id" => 3, "title" => "three"),
    ]);
    let source = ctx.connect(src).await;
    let existing = ctx.dest().schema().await;
    let plan = ctx.plan(&source, spec!(), existing.as_ref()).await?;
    assert_eq!(existing, None);

    let outcome = ctx
        .execute(plan, source, existing, opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::new().success(3));
    assert_eq!(
        ctx.dest().docs().await,
        [
            doc!("_id" => "1", "title" => "one"),
            doc!("_id" => "2", "title" => "two"),
            doc!("_id" => "3", "title" => "three"),
        ]
    );
    assert!(ctx.runs().is_empty());
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn sparse_partition_flushes_before_input_ends(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().duck(
        "SELECT i AS id, CASE WHEN i = 0 THEN 'rare' ELSE 'hot' END AS part, repeat('x', 100) AS title FROM range(51) t(i)",
    );
    let source = ctx.connect(src).await;
    let mut import = ctx
        .import(
            source,
            spec!("--partition part"),
            opts!(ctx, "-b 1KiB -c 1 --readers 1"),
        )
        .await?;
    let mut completed = 0;
    while let Some(event) = import.try_next().await? {
        if matches!(event, Event::Progress { .. }) {
            completed += 1;
            if completed == 2 {
                break;
            }
        }
    }

    assert_eq!(ctx.dest().partition("rare").ids().await, ["0"]);
    assert_eq!(import.drain().await?, Outcome::new().success(51));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn oversized_document_is_skipped(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([
        doc!("id" => "good1", "body" => "ok"),
        doc!("id" => "bad", "body" => "x".repeat(2_000_000)),
        doc!("id" => "good2", "body" => "ok"),
    ]);
    let source = ctx.connect(src).await;

    let outcome = ctx
        .import(source, spec!("--id id"), opts!(ctx, "--continue-on-error"))
        .await?
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::new().success(2).failed(1));
    assert_eq!(
        ctx.dest().docs().await,
        [
            doc!("_id" => "good1", "body" => "ok"),
            doc!("_id" => "good2", "body" => "ok"),
        ]
    );
    assert_eq!(
        ctx.rejected()
            .iter()
            .map(|row| (row["id"].as_str(), row["field"].as_str()))
            .collect::<Vec<_>>(),
        [(Some("bad"), Some("body"))]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn skipped_rows_are_reported(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([
        doc!("id" => 1, "n" => "5"),
        doc!("id" => 2, "n" => "no"),
        doc!("id" => 3, "n" => "7"),
        doc!("id" => 4, "n" => "no"),
        doc!("id" => 5, "n" => "no"),
        doc!("id" => 6, "n" => "no"),
        doc!("id" => 7, "n" => "no"),
    ]);
    let source = ctx.connect(src).await;

    let outcome = ctx
        .import(source, spec!("-f n=int"), opts!(ctx, "--continue-on-error"))
        .await?
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::new().success(2).failed(5));
    assert_eq!(
        ctx.rejected(),
        [2, 4, 5, 6, 7].map(|row| json!({"file": null, "row": row, "id": row.to_string(), "field": "n", "error": format!("doc \"{row}\" field \"n\": cannot coerce \"no\" to int")}))
    );
    assert_eq!(
        ctx.dest().docs().await,
        [
            doc!("_id" => "1", "n" => 5_i64),
            doc!("_id" => "3", "n" => 7_i64),
        ]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn row_breaking_two_fields_is_reported_once(ctx: &Ctx) -> Result<(), Error> {
    ctx.dest()
        .create(schema!(
            "a" => FieldSpec::text(false).with_index(FieldIndex::keyword(KeywordIndexType::Exact)),
            "b" => FieldSpec::text(false).with_index(FieldIndex::keyword(KeywordIndexType::Exact))
        ))
        .await;
    let src = ctx.src().docs([
        doc!("id" => "good", "a" => "ok", "b" => "ok"),
        doc!("id" => "bad", "a" => "x".repeat(65), "b" => "x".repeat(65)),
    ]);
    let source = ctx.connect(src).await;

    let outcome = ctx
        .import(source, spec!(), opts!(ctx, "--continue-on-error"))
        .await?
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::new().success(1).failed(1));
    let rejected = ctx.rejected();
    assert!(
        matches!(&rejected[..], [row] if row["id"] == "bad" && (row["field"] == "a" || row["field"] == "b")),
        "{rejected:?}"
    );
    assert!(
        rejected[0]["error"]
            .as_str()
            .is_some_and(|error| error.contains("field: \"a\"") && error.contains("field: \"b\"")),
        "{rejected:?}"
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn existing_collection_keeps_its_schema(ctx: &Ctx) -> Result<(), Error> {
    ctx.dest().create(schema!(
        "embedding" => FieldSpec::f32_vector(3, false).with_index(FieldIndex::vector(VectorDistanceMetric::Cosine))
    ))
    .await;
    let src = ctx.src().duck(
        "SELECT 'one' AS id, 'Dune' AS title, 1965 AS year, [1.0, 0.0, 0.0]::FLOAT[] AS embedding",
    );
    let source = ctx.connect(src).await;

    ctx.import(source, spec!(), opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(
        ctx.dest()
            .schema()
            .await
            .expect("collection")
            .into_keys()
            .collect::<Vec<_>>(),
        ["embedding"]
    );
    assert_eq!(
        ctx.dest().docs().await,
        [
            doc!("_id" => "one", "title" => "Dune", "year" => 1965_i64, "embedding" => vec![1.0_f32, 0.0, 0.0])
        ]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::recover_batch(2, 1, "1MB")]
#[case::all_rejected(0, 3, "1MB")]
#[case::rejected_singleton(0, 1, "1B")]
async fn backend_rejections(
    ctx: &Ctx,
    #[case] valid: usize,
    #[case] invalid: usize,
    #[case] batch: &str,
) -> Result<(), Error> {
    ctx.dest()
        .create(schema!(
            "tag" => FieldSpec::text(false).with_index(FieldIndex::keyword(KeywordIndexType::Exact))
        ))
        .await;
    let docs: Vec<_> = (0..invalid + valid)
        .map(|i| doc!("_id" => i.to_string(), "tag" => if i < invalid { "x".repeat(10_000) } else { "ok".into() }))
        .collect();
    let bytes: u64 = docs[invalid..]
        .iter()
        .map(|doc| doc.encoded_len() as u64)
        .sum();
    let src = ctx.src().docs(docs);
    let source = ctx.connect(src).await;

    let events: Vec<Event> = ctx
        .import(
            source,
            spec!(),
            opts!(ctx, "-b {batch} --continue-on-error"),
        )
        .await?
        .try_collect()
        .await?;

    assert_eq!(
        events.iter().find_map(|event| match event {
            Event::Completed { outcome, bytes, .. } => Some((outcome.clone(), *bytes)),
            _ => None,
        }),
        Some((Outcome::new().success(valid).failed(invalid), bytes))
    );
    let progress: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Progress { written, bytes } => Some((*written, *bytes)),
            _ => None,
        })
        .collect();
    assert_eq!(progress.last(), Some(&(valid, bytes)));
    assert!(progress
        .windows(2)
        .all(|pair| pair[0].0 <= pair[1].0 && pair[0].1 <= pair[1].1));
    let mut rejected: Vec<_> = ctx
        .rejected()
        .iter()
        .map(|row| (row["id"].clone(), row["field"].clone()))
        .collect();
    rejected.sort_by_key(|(id, _)| id.to_string());
    assert_eq!(
        rejected,
        (0..invalid)
            .map(|i| (json!(i.to_string()), json!("tag")))
            .collect::<Vec<_>>()
    );
    assert!(ctx.runs().is_empty());
    assert_eq!(
        ctx.dest().docs().await,
        (invalid..invalid + valid)
            .map(|i| doc!("_id" => i.to_string(), "tag" => "ok"))
            .collect::<Vec<_>>()
    );
    Ok(())
}

#[test]
fn first_validation_error_names_the_row() {
    let error = Error::Topk(topk_rs::Error::DocumentValidationError(
        ValidationErrorBag::new(vec![
            DocumentValidationError::TextTooLong {
                doc_id: "bad".into(),
                field: "body".into(),
                max_length: 64,
                got_length: 65,
            },
            DocumentValidationError::MissingField {
                doc_id: "bad".into(),
                field: "title".into(),
            },
        ]),
    ));

    assert_eq!(error.identity(), (Some("bad"), Some("body")));
}

#[rstest_ctx(Ctx)]
async fn rejected_batch_stops_the_import(ctx: &Ctx) -> Result<(), Error> {
    ctx.dest()
        .create(schema!(
            "tag" => FieldSpec::text(false).with_index(FieldIndex::keyword(KeywordIndexType::Exact))
        ))
        .await;
    let src = ctx.src().docs([
        doc!("_id" => "0", "tag" => "x".repeat(10_000)),
        doc!("_id" => "1", "tag" => "ok"),
        doc!("_id" => "2", "tag" => "ok"),
    ]);
    let source = ctx.connect(src).await;

    let error = ctx
        .import(source, spec!(), opts!(ctx, "-b 1MB"))
        .await?
        .drain()
        .await
        .unwrap_err();

    assert!(
        matches!(
            error,
            Error::Topk(topk_rs::Error::DocumentValidationError(_))
        ),
        "{error}"
    );
    assert_eq!(ctx.saved_run().await?.resumed_after(), None);
    assert_eq!(ctx.dest().docs().await, []);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn matching_collection_created_after_plan(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([doc!("id" => 1, "title" => "one")]);
    let source = ctx.connect(src).await;
    let existing = ctx.dest().schema().await;
    let plan = ctx.plan(&source, spec!(), existing.as_ref()).await?;
    ctx.dest()
        .create(schema!("title" => FieldSpec::text(false)))
        .await;

    let outcome = ctx
        .execute(plan, source, existing, opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::new().success(1));
    assert_eq!(
        ctx.dest().docs().await,
        [doc!("_id" => "1", "title" => "one")]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn conflicting_collection_created_after_plan(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([doc!("id" => 1, "title" => "one")]);
    let source = ctx.connect(src).await;
    let existing = ctx.dest().schema().await;
    let plan = ctx.plan(&source, spec!(), existing.as_ref()).await?;
    ctx.dest()
        .create(schema!("title" => FieldSpec::integer(false)))
        .await;

    let error = ctx
        .execute(plan, source, existing, opts!(ctx))
        .await?
        .drain()
        .await
        .unwrap_err();

    assert!(matches!(error, Error::SchemaMismatch(_)), "{error}");
    assert_eq!(ctx.dest().docs().await, []);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn chosen_fields_reimport(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().duck("SELECT 'two' AS id, 'Other' AS raw_title, [1::FLOAT, 2::FLOAT, 3::FLOAT] AS embedding, 'unused' AS extra UNION ALL SELECT 'one', 'Dune', [1::FLOAT, 2::FLOAT], 'unused'");
    let spec = r#"--rename raw_title=title --filter "id = 'one'" --exclude extra -f title=keyword,embedding=vector:cosine"#;
    let source = ctx.connect(src.clone()).await;
    let first = ctx
        .import(source, spec!("{spec}"), opts!(ctx))
        .await?
        .drain()
        .await?;
    let source = ctx.connect(src).await;

    let again = ctx
        .import(source, spec!("{spec}"), opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(vec![first, again], vec![Outcome::new().success(1); 2]);
    assert!(Field::new(
        FieldSpec::text(false).with_index(FieldIndex::keyword(KeywordIndexType::Text))
    )
    .matches(&ctx.dest().schema().await.expect("collection")["title"]));
    assert_eq!(
        ctx.dest().docs().await,
        [doc!("_id" => "one", "title" => "Dune", "embedding" => vec![1.0_f32, 2.0])]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn field_choices_import(ctx: &Ctx) -> Result<(), Error> {
    let choices = [
        ("text", "'hello'", "text"),
        ("int", "'42'", "int"),
        ("float", "'1.5'", "float"),
        ("bool", "'true'", "bool"),
        ("bytes", "CAST('abc' AS BLOB)", "bytes"),
        ("image", "'data:image/png;base64,iVBORw0KGgo='", "image"),
        ("timestamp", "'2020-01-01'", "timestamp"),
        ("text_list", "['a','b']", "text_list"),
        ("int_list", "[1,2]", "int_list"),
        ("float_list", "[1.5,2.5]", "float_list"),
        ("vector", "[1,2]", "vector:2"),
        ("matrix", "'[1,2,3,4]'", "matrix:2"),
        ("sparse", "'{\"1\":1.5}'", "sparse"),
        ("keyword", "'hello'", "keyword"),
        ("text_list_keyword", "['a','b']", "text_list:keyword"),
        ("typed_semantic", "'hello'", "text:semantic"),
        ("semantic", "'hello'", "semantic"),
        ("ngram", "'hello'", "ngram"),
        ("vector_cosine", "[1.0,2.0]", "vector:cosine"),
        ("vector_euclidean", "[1.0,2.0]", "vector:2:euclidean"),
        ("vector_dot_product", "[1.0,2.0]", "vector:2:dot_product"),
        ("vector_hamming", "[1.0,2.0]", "vector:2:hamming"),
        ("matrix_maxsim", "'[1,2,3,4]'", "matrix:2:maxsim"),
        ("sparse_dot_product", "'{\"1\":1.5}'", "sparse:dot_product"),
    ];
    let src = ctx.src().duck(&format!(
        "SELECT 'one' AS id, {}",
        choices
            .map(|(name, expression, _)| format!("{expression} AS {name}"))
            .join(", ")
    ));
    let source = ctx.connect(src).await;
    let existing = ctx.dest().schema().await;
    let plan = ctx
        .plan(
            &source,
            spec!(
                "-f {}",
                choices
                    .map(|(name, _, choice)| format!("{name}={choice}"))
                    .join(",")
            ),
            existing.as_ref(),
        )
        .await?;
    let planned = plan.fields.clone();
    let sampled = ctx.src().read(&source, &plan).await?;

    let outcome = ctx
        .execute(plan, source, existing, opts!(ctx))
        .await?
        .drain()
        .await?;

    let schema = ctx.dest().schema().await.expect("collection");
    assert_eq!(outcome, Outcome::new().success(1));
    for (name, _, choice) in choices {
        assert!(
            planned[name].matches(&schema[name]),
            "{choice}: {:?}",
            schema[name]
        );
    }
    assert_eq!(ctx.dest().docs().await, sampled);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn keyword_list_reimports(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().duck("SELECT 'one' AS id, ['a', 'b'] AS tags");
    let source = ctx.connect(src.clone()).await;
    let first = ctx
        .import(source, spec!("-f tags=keyword"), opts!(ctx))
        .await?
        .drain()
        .await?;
    let source = ctx.connect(src).await;

    let again = ctx
        .import(source, spec!(), opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(vec![first, again], vec![Outcome::new().success(1); 2]);
    assert_eq!(
        ctx.dest().docs().await,
        [doc!("_id" => "one", "tags" => vec!["a", "b"])]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn semantic_image_import(ctx: &Ctx) -> Result<(), Error> {
    let png = include_bytes!("../../assets/favicon.png");
    let image = format!("data:image/png;base64,{}", STANDARD.encode(png));
    let src = ctx
        .src()
        .file("image.jsonl", [doc!("id" => "one", "value" => image)]);
    let source = ctx.connect(src).await;

    let outcome = ctx
        .import(source, spec!("-f value=image:semantic"), opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::new().success(1));
    assert!(
        Field::new(FieldSpec::image(false).with_index(FieldIndex::semantic()))
            .matches(&ctx.dest().schema().await.expect("collection")["value"])
    );
    assert_eq!(
        ctx.dest().docs().await,
        [doc!("_id" => "one", "value" => Value::png(png.to_vec()))]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn reimport_replaces_fields(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs(books());
    let source = ctx.connect(src.clone()).await;
    let first = ctx
        .import(source, spec!(), opts!(ctx))
        .await?
        .drain()
        .await?;
    let source = ctx.connect(src.clone()).await;
    let narrowed = ctx
        .import(
            source,
            spec!("--exclude author,published_year,rating,in_print"),
            opts!(ctx),
        )
        .await?
        .drain()
        .await?;
    let titles = ctx.dest().docs().await;
    let source = ctx.connect(src).await;

    let full = ctx
        .import(source, spec!(), opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(
        vec![first, narrowed, full],
        vec![Outcome::new().success(3); 3]
    );
    assert_eq!(
        titles,
        [
            doc!("_id" => "mockingbird", "title" => "To Kill a Mockingbird"),
            doc!("_id" => "nineteen_eighty_four", "title" => "1984"),
            doc!("_id" => "pride", "title" => "Pride and Prejudice"),
        ]
    );
    assert_eq!(ctx.dest().docs().await, books());
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn failed_first_write_keeps_collection(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([doc!("id" => "one", "title" => "hello")]);
    let source = ctx.connect(src).await;
    let error = refused(
        ctx.import(source, spec!("-f title=vector:3:cosine"), opts!(ctx))
            .await?
            .drain()
            .await,
    );
    let schema = ctx.dest().schema().await;
    let docs = ctx.dest().docs().await;
    let corrected = ctx
        .src()
        .duck("SELECT 'one' AS id, [1,0,0]::FLOAT[] AS title");
    let source = ctx.connect(corrected).await;

    let outcome = ctx
        .import(source, spec!(), opts!(ctx))
        .await?
        .drain()
        .await?;

    assert!(error.contains("title"), "{error}");
    assert!(schema.is_some());
    assert_eq!(docs, []);
    assert_eq!(outcome, Outcome::new().success(1));
    assert_eq!(
        ctx.dest().docs().await,
        [doc!("_id" => "one", "title" => vec![1.0_f32, 0.0, 0.0])]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn skipped_rows_create_collection(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx
        .src()
        .duck("SELECT NULL::BIGINT AS id, 't' AS text FROM range(3)");
    let source = ctx.connect(src).await;

    let outcome = ctx
        .import(source, spec!(), opts!(ctx, "--continue-on-error"))
        .await?
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::new().failed(3));
    assert!(ctx.dest().schema().await.is_some());
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn reader_failure_cannot_be_skipped(ctx: &Ctx) -> Result<(), Error> {
    ctx.src()
        .file("rows/a.parquet", [doc!("id" => 1, "n" => "no")]);
    let unreadable = ctx.src().raw("rows/b.parquet", "not parquet").to_string();
    ctx.src()
        .file("rows/c.parquet", [doc!("id" => 3, "n" => "3")]);
    let src = ctx.src().glob("rows/*.parquet");
    let source = ctx.connect(src).await;

    let outcome = ctx
        .import(
            source,
            spec!("-f n=int --sample-files 2"),
            opts!(ctx, "--continue-on-error --readers 1"),
        )
        .await?
        .drain()
        .await;

    let error = refused(outcome);
    assert!(error.contains(&unreadable), "{error}");
    assert_eq!(
        ctx.rejected()
            .iter()
            .map(|row| (row["row"].clone(), row["field"].clone()))
            .collect::<Vec<_>>(),
        [(json!(1), json!("n"))]
    );
    assert_eq!(ctx.saved_run().await?.resumed_after(), Some(1));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn unwritable_report_stops_the_import(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([doc!("id" => 1, "n" => "no")]);
    let source = ctx.connect(src).await;
    let mut events = ctx
        .import(source, spec!("-f n=int"), opts!(ctx, "--continue-on-error"))
        .await?;
    let report = match events.try_next().await? {
        Some(Event::Started { rejected_path, .. }) => rejected_path,
        _ => panic!("the import did not start"),
    };
    std::fs::create_dir(report)?;

    let outcome = events.drain().await;

    assert!(
        matches!(&outcome, Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::IsADirectory),
        "{outcome:?}"
    );
    assert_eq!(ctx.saved_run().await?.resumed_after(), None);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn excluding_every_field_imports_ids(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().docs([doc!("id" => "one", "title" => "x")]);
    let source = ctx.connect(src).await;

    ctx.import(source, spec!("--exclude title"), opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(ctx.dest().docs().await, [doc!("_id" => "one")]);
    assert_eq!(ctx.dest().schema().await, Some(schema!()));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn many_files_import_every_row(ctx: &Ctx) -> Result<(), Error> {
    for file in 0..6 {
        ctx.src().duck(&format!(
            "SELECT ({file} * 1000 + i)::VARCHAR AS id, repeat('x', 400) AS pad FROM range(300) t(i)"
        ));
    }
    let mut ids: Vec<String> = (0..6)
        .flat_map(|file| (0..300).map(move |i| (file * 1000 + i).to_string()))
        .collect();
    ids.sort();
    let src = ctx.src().glob("*.parquet");
    let source = ctx.connect(src).await;

    let outcome = ctx
        .import(
            source,
            spec!(),
            opts!(ctx, "--readers 3 --chunk-bytes 8KiB --batch-bytes 16KiB"),
        )
        .await?
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::new().success(1800));
    assert_eq!(ctx.dest().ids().await, ids);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::every_row(spec!("--id id"), &["a0", "a1", "b0", "b1", "c0", "c1"])]
#[case::across_files(spec!("--id id --limit 3"), &["a0", "a1", "b0"])]
#[case::exact_file(spec!("--id id --limit 2"), &["a0", "a1"])]
async fn parallel_readers_honour_the_limit(
    ctx: &Ctx,
    #[case] spec: Spec,
    #[case] ids: &[&str],
) -> Result<(), Error> {
    ctx.src().file(
        "parts/0.parquet",
        [
            doc!("id" => "a0", "text" => "t"),
            doc!("id" => "a1", "text" => "t"),
        ],
    );
    ctx.src().file(
        "parts/1.parquet",
        [
            doc!("id" => "b0", "text" => "t"),
            doc!("id" => "b1", "text" => "t"),
        ],
    );
    ctx.src().file(
        "parts/2.parquet",
        [
            doc!("id" => "c0", "text" => "t"),
            doc!("id" => "c1", "text" => "t"),
        ],
    );
    let src = ctx.src().glob("parts/*.parquet");
    let source = ctx.connect(src).await;

    ctx.import(source, spec, opts!(ctx, "--readers 3"))
        .await?
        .drain()
        .await?;

    assert_eq!(ctx.dest().ids().await, ids);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::one_folder(["a", "a"])]
#[case::copied_folder(["a", "b"])]
async fn shards_import_every_file_once(ctx: &Ctx, #[case] folders: [&str; 2]) -> Result<(), Error> {
    for folder in folders {
        for file in 0..9 {
            ctx.src().file(
                &format!("{folder}/part-{file}.parquet"),
                (0..100).map(|i| doc!("id" => (file * 1000 + i).to_string(), "text" => "t")),
            );
        }
    }
    let source = ctx
        .connect(ctx.src().glob(&format!("{}/*.parquet", folders[0])))
        .await;
    let first = ctx
        .import(source, spec!("--shard 1/2"), opts!(ctx))
        .await?
        .drain()
        .await?;
    let source = ctx
        .connect(ctx.src().glob(&format!("{}/*.parquet", folders[1])))
        .await;

    let second = ctx
        .import(source, spec!("--shard 2/2"), opts!(ctx))
        .await?
        .drain()
        .await?;

    for outcome in [&first, &second] {
        assert_eq!(outcome.failed, 0);
        assert_eq!(outcome.rows % 100, 0, "a shard reads whole files");
        assert!(outcome.rows > 0, "{first:?} {second:?}");
    }
    assert_eq!(first.rows + second.rows, 900);
    assert_eq!(ctx.dest().ids().await.len(), 900);
    Ok(())
}
