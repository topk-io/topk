use futures::TryStreamExt;
use test_macros::rstest_ctx;
use topk::import::{Error, Field, Outcome, Schema, Spec};
use topk_rs::proto::v1::control::field_index::Index;
use topk_rs::proto::v1::control::field_type_list::ListValueType;
use topk_rs::proto::v1::control::field_type_matrix::MatrixValueType;
use topk_rs::proto::v1::control::{
    FieldIndex, FieldSpec, InvertedIndexType, KeywordIndexType, MultiVectorDistanceMetric,
    MultiVectorIndex, MultiVectorQuantization, SemanticIndex, VectorDistanceMetric, VectorIndex,
};
use topk_rs::proto::v1::data::{Document, Value};
use topk_rs::{doc, schema};

use crate::import::common::{refused, Ctx};

/// Field names may not start with `_`, but sources use that for their own
/// bookkeeping columns — so a discovered plan renames them and runs as written.
#[rstest_ctx(Ctx)]
async fn underscore_columns_are_renamed(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx
        .src()
        .duck("SELECT 'a' AS _id, 'sw' AS _lang, 3 AS _n_chars, 't' AS text");

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let target = &plan;
    assert_eq!(target.id, "_id");
    assert_eq!(target.fields["lang"].from.as_deref(), Some("_lang"));
    assert_eq!(target.fields["n_chars"].from.as_deref(), Some("_n_chars"));
    // A column that never needed renaming keeps its name and carries no `from`.
    assert_eq!(target.fields["text"].from.as_deref(), None);
    assert!(!target.fields.contains_key("_lang"));
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::key("sku TEXT NOT NULL UNIQUE, title TEXT", "", "sku")]
#[case::explicit_id("sku TEXT, title TEXT", "--id title", "title")]
#[case::override_key("sku TEXT NOT NULL UNIQUE, title TEXT", "--id title", "title")]
async fn catalog_id(
    ctx: &Ctx,
    #[case] columns: &str,
    #[case] flags: &str,
    #[case] id: &str,
) -> Result<(), Error> {
    let src = ctx
        .src()
        .sqlite(
            &format!("CREATE TABLE books ({columns}); INSERT INTO books VALUES ('s1', 'dune')"),
            "books",
        )
        .await;

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("{flags}"), None).await?;

    assert_eq!(plan.id, id);
    assert!(!plan.fields.contains_key(id));
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::one_candidate("SELECT 'e' AS event_id, 't' AS tenant", &["event_id", "tenant"], "pass --id event_id")]
#[case::two_candidates("SELECT 'e' AS event_id, 'u' AS user_id", &["event_id", "user_id"], "pass --id <column>")]
#[case::no_candidate("SELECT 's' AS sku, 't' AS title", &["sku", "title"], "pass --id <column>")]
async fn missing_id_names_a_candidate(
    ctx: &Ctx,
    #[case] sql: &str,
    #[case] columns: &[&str],
    #[case] hint: &str,
) {
    let src = ctx.src().duck(sql);

    let source = ctx.connect(src.clone()).await;
    let plan = ctx.plan(&source, spec!(), None).await;

    let error = plan.unwrap_err();
    assert!(error.to_string().contains(hint), "{error}");
    assert!(
        matches!(&error, Error::MissingId { from, columns: found } if *from == src.to_string() && found == columns),
        "{error:?}"
    );
}

#[rstest_ctx(Ctx)]
#[case::missing_field(spec!("-f ghost=keyword"), None, "field \"ghost\" was not found")]
#[case::duplicate_field(spec!("-f value=int,value=int"), None, "field \"value\" selected twice")]
#[case::missing_rename_source(spec!("--rename nonexistent_col=ghost"), None, "source field \"nonexistent_col\" was not found")]
#[case::rename_collision(spec!("--rename title=value"), None, "field \"value\" already exists")]
#[case::inferred_index_mismatch(spec!("-f value=semantic"), None, "incompatible index for field type")]
#[case::id_as_field(spec!("-f id=text"), None, "\"id\" is the document id")]
#[case::rename_twice(spec!("--rename title=a --rename title=b"), None, "column \"title\" is renamed twice")]
#[case::excluded_and_set(spec!("--exclude title -f title=keyword"), None, "both excluded and set with -f")]
#[case::renamed_and_excluded(spec!("--rename title=body --exclude body -f body=text"), None, "both excluded and set with -f")]
#[case::missing_exclude(spec!("--exclude ghost"), None, "excluded field \"ghost\" was not found")]
#[case::missing_id(spec!("--id nope"), None, "id column \"nope\" is not in")]
#[case::missing_partition(spec!("--partition nope"), None, "partition column \"nope\" is not in")]
#[case::index_on_undeclared_field(spec!("-f title=keyword"), Some(schema!("year" => FieldSpec::integer(false))), "title: an index needs the field declared")]
#[case::required_field_left_out(spec!(), Some(schema!("title" => FieldSpec::text(false), "body" => FieldSpec::text(true))), "body: the collection requires it, and this import leaves it out")]
async fn refused_plans(
    ctx: &Ctx,
    #[case] spec: Spec,
    #[case] existing: Option<Schema>,
    #[case] message: &str,
) {
    let src = ctx
        .src()
        .docs([doc!("id" => 1, "title" => "dune", "value" => 42)]);

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec, existing.as_ref()).await;

    let error = refused(plan);
    assert!(error.contains(message), "{error}");
}

#[rstest_ctx(Ctx)]
// A stripped name that collides is left alone, so validation rejects it: a
// clear error beats silently folding two columns onto one field.
#[case::underscore_collision(
    "SELECT 'a' AS _id, 'sw' AS _lang, 'en' AS lang",
    spec!(),
    "\"_lang\": field names cannot be empty or start with `_` — rename the column with `--rename _lang=<name>`"
)]
#[case::dotted_under_struct(
    r#"SELECT 1 AS id, {'x': 1} AS meta, 'sw' AS "meta.lang""#,
    spec!(),
    "\"meta.lang\" conflicts with struct field \"meta\""
)]
#[case::untyped_columns(
    "SELECT 'one' AS id, 'book' AS title, [true] AS flags, [{'role': 'user'}] AS messages, [TIMESTAMP '2024-01-01 00:00:00'] AS ts",
    spec!("--id id"),
    "flags, messages, ts have no TopK type: leave them out with `--exclude flags,messages,ts`"
)]
async fn refused_sources(ctx: &Ctx, #[case] sql: &str, #[case] spec: Spec, #[case] message: &str) {
    let src = ctx.src().duck(sql);

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec, None).await;

    let error = refused(plan);
    assert!(error.contains(message), "{error}");
}

#[rstest_ctx(Ctx)]
#[allow(deprecated)]
#[case::semantic_model_filled("'dune'", spec!("-f v=semantic"), FieldSpec::text(false).with_index(FieldIndex { index: Some(Index::SemanticIndex(SemanticIndex { model: Some("model-a".into()), embedding_type: Some(1), ..Default::default() })) }), FieldSpec::text(false).with_index(FieldIndex::semantic()))]
#[case::semantic_inverted_filled("'dune'", spec!("-f v=semantic"), FieldSpec::text(false).with_index(FieldIndex::semantic().inverted_index(InvertedIndexType::Ngram)), FieldSpec::text(false).with_index(FieldIndex::semantic()))]
#[case::vector_exact_filled("[1.0, 0.0, 0.0]::FLOAT[]", spec!("-f v=vector:3:cosine"), FieldSpec::f32_vector(3, false).with_index(FieldIndex { index: Some(Index::VectorIndex(VectorIndex { metric: VectorDistanceMetric::Cosine.into(), exact: Some(true) })) }), FieldSpec::f32_vector(3, false).with_index(FieldIndex::vector(VectorDistanceMetric::Cosine)))]
#[case::maxsim_defaults_filled("[[1.0, 2.0]]", spec!("-f v=matrix:2:maxsim"), FieldSpec::matrix(false, 2, MatrixValueType::F32).with_index(FieldIndex { index: Some(Index::MultiVectorIndex(MultiVectorIndex { metric: MultiVectorDistanceMetric::Maxsim.into(), quantization: Some(MultiVectorQuantization::Scalar.into()), width: Some(32768), top_k: Some(32), encoding_version: 2, ..Default::default() })) }), FieldSpec::matrix(false, 2, MatrixValueType::F32).with_index(FieldIndex::multi_vector(MultiVectorDistanceMetric::Maxsim, None, None, None)))]
#[case::declared_vector_bare("[1.0, 0.0, 0.0]::FLOAT[]", spec!(), FieldSpec::f32_vector(3, true).with_index(FieldIndex::vector(VectorDistanceMetric::Cosine)), FieldSpec::f32_vector(3, true).with_index(FieldIndex::vector(VectorDistanceMetric::Cosine)))]
#[case::declared_vector_chosen("[1.0, 0.0, 0.0]::FLOAT[]", spec!("-f v=vector:cosine"), FieldSpec::f32_vector(3, true).with_index(FieldIndex::vector(VectorDistanceMetric::Cosine)), FieldSpec::f32_vector(3, true).with_index(FieldIndex::vector(VectorDistanceMetric::Cosine)))]
async fn declared_schema_binds(
    ctx: &Ctx,
    #[case] value: &str,
    #[case] spec: Spec,
    #[case] declared: FieldSpec,
    #[case] expected: FieldSpec,
) -> Result<(), Error> {
    let src = ctx.src().duck(&format!("SELECT 1 AS id, {value} AS v"));

    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(&source, spec, Some(&schema!("v" => declared)))
        .await?;

    assert_eq!(plan.fields["v"].schema, expected);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::image_onto_bytes("{'bytes': 'a'::BLOB, 'path': 'a.png'}", spec!("-f v=image"), FieldSpec::bytes(false))]
#[case::vector_metric_differs("[1.0, 0.0, 0.0]::FLOAT[]", spec!("-f v=vector:3:cosine"), FieldSpec::f32_vector(3, false).with_index(FieldIndex::vector(VectorDistanceMetric::Euclidean)))]
#[case::chosen_metric_differs("[1.0, 2.0]::FLOAT[]", spec!("-f v=vector:2:euclidean"), FieldSpec::f32_vector(2, false).with_index(FieldIndex::vector(VectorDistanceMetric::Cosine)))]
#[case::maxsim_width_differs("[[1.0, 2.0]]", spec!("-f v=matrix:2:maxsim"), FieldSpec::matrix(false, 2, MatrixValueType::F32).with_index(FieldIndex { index: Some(Index::MultiVectorIndex(MultiVectorIndex { metric: MultiVectorDistanceMetric::Maxsim.into(), quantization: Some(MultiVectorQuantization::Scalar.into()), width: Some(4096), top_k: Some(32), encoding_version: 2, ..Default::default() })) }))]
#[case::semantic_inverted_differs("'dune'", spec!("-f v=semantic:none"), FieldSpec::text(false).with_index(FieldIndex::semantic().inverted_index(InvertedIndexType::Ngram)))]
async fn declared_schema_refused(
    ctx: &Ctx,
    #[case] value: &str,
    #[case] spec: Spec,
    #[case] declared: FieldSpec,
) {
    let src = ctx.src().duck(&format!("SELECT 1 AS id, {value} AS v"));

    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(&source, spec, Some(&schema!("v" => declared)))
        .await;

    let error = refused(plan);
    assert!(error.contains("v: want"), "{error}");
}

#[rstest_ctx(Ctx)]
#[case::float_list("FLOAT")]
#[case::integer_list("BIGINT")]
#[case::unsigned_list("UBIGINT")]
async fn renamed_fields_and_inferred_vector(ctx: &Ctx, #[case] ty: &str) -> Result<(), Error> {
    let src = ctx.src().duck(&format!("SELECT 'two' AS id, 'Other' AS raw_title, [1::{ty}, 2::{ty}, 3::{ty}] AS embedding, 'unused' AS extra UNION ALL SELECT 'one', 'Dune', [1::{ty}, 2::{ty}], 'unused'"));

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(r#"--rename raw_title=title --filter "id = 'one'" --exclude extra -f title=keyword,embedding=vector:cosine"#), None)
        .await?;

    let fields = &plan.fields;
    assert_eq!(fields.keys().collect::<Vec<_>>(), ["embedding", "title"]);
    assert_eq!(fields["title"].from.as_deref(), Some("raw_title"));
    assert_eq!(
        fields["embedding"].schema,
        FieldSpec::f32_vector(2, false)
            .with_index(FieldIndex::vector(VectorDistanceMetric::Cosine))
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::text(
    "'hello'",
    "value=text",
    FieldSpec::text(false),
    Value::string("hello")
)]
#[case::int("'42'", "value=int", FieldSpec::integer(false), Value::i64(42))]
#[case::float("'1.5'", "value=float", FieldSpec::float(false), Value::f64(1.5))]
#[case::bool("'true'", "value=bool", FieldSpec::boolean(false), Value::bool(true))]
#[case::bytes("CAST('abc' AS BLOB)", "value=bytes", FieldSpec::bytes(false), Value::bytes(b"abc".as_slice()))]
#[case::image("'data:image/png;base64,iVBORw0KGgo='", "value=image", FieldSpec::image(false), Value::png(b"\x89PNG\r\n\x1a\n".as_slice()))]
#[case::timestamp(
    "'2020-01-01'",
    "value=timestamp",
    FieldSpec::timestamp(false),
    Value::i64(1577836800000)
)]
#[case::text_list("['a','b']", "value=text_list", FieldSpec::list(false, ListValueType::String), Value::list(vec!["a", "b"]))]
#[case::int_list("[1,2]", "value=int_list", FieldSpec::list(false, ListValueType::Integer), Value::list(vec![1_i64, 2]))]
#[case::float_list("[1.5,2.5]", "value=float_list", FieldSpec::list(false, ListValueType::Float), Value::list(vec![1.5_f32, 2.5]))]
#[case::vector("[1,2]", "value=vector:2", FieldSpec::f32_vector(2, false), Value::list(vec![1.0_f32, 2.0]))]
#[case::matrix("'[1,2,3,4]'", "value=matrix:2", FieldSpec::matrix(false, 2, MatrixValueType::F32), Value::matrix(2, vec![1.0_f32, 2.0, 3.0, 4.0]))]
#[case::sparse("'{\"1\":1.5}'", "value=sparse", FieldSpec::f32_sparse_vector(false), Value::sparse_vector(vec![1], vec![1.5_f32]))]
#[case::keyword("'hello'", "value=keyword", FieldSpec::text(false).with_index(FieldIndex::keyword(KeywordIndexType::Text)), Value::string("hello"))]
#[case::text_list_keyword("['a','b']", "value=text_list:keyword", FieldSpec::list(false, ListValueType::String).with_index(FieldIndex::keyword(KeywordIndexType::Text)), Value::list(vec!["a", "b"]))]
#[case::typed_semantic("'hello'", "value=text:semantic", FieldSpec::text(false).with_index(FieldIndex::semantic()), Value::string("hello"))]
#[case::semantic("'hello'", "value=semantic", FieldSpec::text(false).with_index(FieldIndex::semantic()), Value::string("hello"))]
#[case::semantic_keyword("'hello'", "value=semantic:keyword", FieldSpec::text(false).with_index(FieldIndex::semantic()), Value::string("hello"))]
#[case::semantic_ngram("'hello'", "value=semantic:ngram", FieldSpec::text(false).with_index(FieldIndex::semantic().inverted_index(InvertedIndexType::Ngram)), Value::string("hello"))]
#[case::typed_semantic_none("'hello'", "value=text:semantic:none", FieldSpec::text(false).with_index(FieldIndex::semantic().inverted_index(InvertedIndexType::None)), Value::string("hello"))]
#[case::ngram("'hello'", "value=ngram", FieldSpec::text(false).with_index(FieldIndex::ngram()), Value::string("hello"))]
#[case::vector_cosine("[1.0,2.0]", "value=vector:cosine", FieldSpec::f32_vector(2, false).with_index(FieldIndex::vector(VectorDistanceMetric::Cosine)), Value::list(vec![1.0_f32, 2.0]))]
#[case::vector_euclidean("[1.0,2.0]", "value=vector:2:euclidean", FieldSpec::f32_vector(2, false).with_index(FieldIndex::vector(VectorDistanceMetric::Euclidean)), Value::list(vec![1.0_f32, 2.0]))]
#[case::vector_dot_product("[1.0,2.0]", "value=vector:2:dot_product", FieldSpec::f32_vector(2, false).with_index(FieldIndex::vector(VectorDistanceMetric::DotProduct)), Value::list(vec![1.0_f32, 2.0]))]
#[case::vector_hamming("[1.0,2.0]", "value=vector:2:hamming", FieldSpec::f32_vector(2, false).with_index(FieldIndex::vector(VectorDistanceMetric::Hamming)), Value::list(vec![1.0_f32, 2.0]))]
#[case::matrix_maxsim("'[1,2,3,4]'", "value=matrix:2:maxsim", FieldSpec::matrix(false, 2, MatrixValueType::F32).with_index(FieldIndex::multi_vector(MultiVectorDistanceMetric::Maxsim, None, None, None)), Value::matrix(2, vec![1.0_f32, 2.0, 3.0, 4.0]))]
#[case::sparse_dot_product("'{\"1\":1.5}'", "value=sparse:dot_product", FieldSpec::f32_sparse_vector(false).with_index(FieldIndex::vector(VectorDistanceMetric::DotProduct)), Value::sparse_vector(vec![1], vec![1.5_f32]))]
async fn field_choices(
    ctx: &Ctx,
    #[case] expression: &str,
    #[case] choice: &str,
    #[case] expected: FieldSpec,
    #[case] value: Value,
) -> Result<(), Error> {
    let src = ctx
        .src()
        .duck(&format!("SELECT 'one' AS id, {expression} AS value"));

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("-f {choice}"), None).await?;
    let sampled = ctx.src().read(&source, &plan).await?;
    let fields = &plan.fields;
    assert_eq!(fields.keys().collect::<Vec<_>>(), ["value"]);
    assert_eq!(fields["value"].schema, expected);
    assert_eq!(sampled[0].fields["value"], value);

    let outcome = ctx.execute(plan, source, opts!(ctx)).await?.drain().await?;

    assert_eq!(outcome, Outcome::default().success(1));
    assert!(Field::new(expected).matches(&ctx.dest().schema().await.expect("collection")["value"]));
    assert_eq!(ctx.dest().docs().await, sampled);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::default_cap(None, 5)]
#[case::zero_limit(Some(0), 0)]
#[case::lower_limit(Some(2), 2)]
#[case::higher_limit(Some(10), 5)]
async fn preview_limits(
    ctx: &Ctx,
    #[case] limit: Option<u64>,
    #[case] rows: usize,
) -> Result<(), Error> {
    let src = ctx
        .src()
        .docs((1..=20).map(|i| doc!("_id" => i.to_string(), "name" => format!("r{i}"))));
    let flags = limit.map(|limit| format!("--limit {limit}"));

    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(&source, spec!("{}", flags.unwrap_or_default()), None)
        .await?;

    assert_eq!(plan.id, "_id");
    assert_eq!(plan.scan.limit, limit);
    assert_eq!(
        plan.sample(&source, 5).try_collect::<Vec<_>>().await?.len(),
        rows
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn untyped_columns_can_be_excluded(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().raw(
        "lists.jsonl",
        r#"{"id":"one","title":"book","flags":[true],"messages":[{"role":"user"}],"ts":["2024-01-01T00:00:00Z"]}"#,
    );

    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(&source, spec!("--id id --exclude flags,messages,ts"), None)
        .await?;

    assert_eq!(plan.fields["title"].schema, FieldSpec::text(false));
    assert_eq!(
        ctx.src().read(&source, &plan).await?,
        [doc!("_id" => "one", "title" => "book")]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::complete_source(false)]
#[case::sampled_source(true)]
async fn renamed_exclusion_conflicts(ctx: &Ctx, #[case] sampled: bool) {
    for _ in 0..3 {
        ctx.src().duck("SELECT 'doc' AS id, 'text' AS raw");
    }
    if sampled {
        ctx.src()
            .sampled("", 3, "SELECT 'doc' AS id, 'text' AS raw");
    }
    let src = ctx.src().glob("*.parquet");

    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(
            &source,
            spec!("--rename raw=body --exclude raw -f body=text"),
            None,
        )
        .await;

    let error = refused(plan);
    assert!(error.contains("both excluded and set with -f"), "{error}");
}

#[rstest_ctx(Ctx)]
#[case::integer_id("SELECT 42::BIGINT AS _id, 'Dune' AS title", "", doc!("_id" => "42", "title" => "Dune"))]
#[case::quoted_exclusions(r#"SELECT 1 AS id, 'dune' AS title, 'x' AS "author's note", 'y' AS raw"#, r#"--exclude "author's note" --exclude raw"#, doc!("_id" => "1", "title" => "dune"))]
#[case::output_matches_id("SELECT 'doc' AS source_id, 42 AS value", "--id source_id --rename value=source_id -f source_id=int", doc!("_id" => "doc", "source_id" => 42_i64))]
#[case::renamed_vector("SELECT '1' AS _id, [1.0, 2.0]::FLOAT[] AS embedding", "--rename embedding=vec -f vec=vector:2", doc!("_id" => "1", "vec" => Value::list(vec![1.0_f32, 2.0])))]
#[case::custom_id("SELECT 'A-1' AS sku", "--id sku", doc!("_id" => "A-1"))]
#[case::large_digits_id("SELECT '999999999999999999999999' AS _id, 1::BIGINT AS v", "", doc!("_id" => "999999999999999999999999", "v" => 1_i64))]
#[case::scientific_looking_id("SELECT '1e999' AS _id, 1::BIGINT AS v", "", doc!("_id" => "1e999", "v" => 1_i64))]
async fn mapped_rows(
    ctx: &Ctx,
    #[case] sql: &str,
    #[case] flags: &str,
    #[case] expected: Document,
) -> Result<(), Error> {
    let source = ctx.connect(ctx.src().duck(sql)).await;
    let plan = ctx.plan(&source, spec!("{flags}"), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs, [expected]);
    Ok(())
}
