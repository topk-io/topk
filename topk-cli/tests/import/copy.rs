use std::collections::HashMap;

use test_macros::rstest_ctx;
use topk::import::source::{Cursor, Uri};
use topk::import::{Error, Field, Outcome};
use topk_rs::proto::v1::control::field_type_matrix::MatrixValueType;
use topk_rs::proto::v1::control::{
    FieldIndex, FieldSpec, KeywordIndexType, MultiVectorDistanceMetric, MultiVectorQuantization,
    VectorDistanceMetric,
};
use topk_rs::proto::v1::data::{Document, Value};
use topk_rs::{doc, schema};

use crate::import::common::{after, refused, Ctx};

#[rstest_ctx(Ctx)]
#[case::unlimited_resume(None)]
#[case::limited_resume(Some(10002))]
async fn limited_copy_resumes_at_last_row(
    ctx: &Ctx,
    #[case] limit: Option<u64>,
) -> Result<(), Error> {
    let src = ctx
        .src()
        .topk(
            schema!(),
            (0..10002).map(|id| doc!("_id" => format!("r{id:05}"))),
        )
        .await;
    let source = ctx.connect(src).await;
    let mut plan = ctx.plan(&source, spec!("--limit 10001"), None).await?;
    let readers = opts!(ctx).1.readers;

    let chunks = ctx.src().chunks(&source, &plan, readers, None).await?;
    let cursor = chunks.last().unwrap().after.clone();
    assert_eq!(
        chunks
            .iter()
            .map(|chunk| chunk.docs.len())
            .collect::<Vec<_>>(),
        [10000, 1]
    );
    assert_eq!(cursor, Cursor::Key("r10000".into()));

    plan.scan.limit = limit;
    let rest = ctx
        .src()
        .chunks(&source, &plan, readers, Some(after(cursor, 10001)))
        .await?;
    assert_eq!(
        rest.into_iter()
            .flat_map(|chunk| chunk.docs)
            .collect::<Vec<_>>(),
        [doc!("_id" => "r10001")],
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::no_declared_fields(
    schema!(),
    "",
    doc!("_id" => "one", "title" => "Dune", "year" => 1965_i64, "draft" => true),
    schema!()
)]
#[case::keeps(
    schema!("title" => FieldSpec::text(false)),
    "",
    doc!("_id" => "one", "title" => "Dune", "year" => 1965_i64, "draft" => true),
    schema!("title" => FieldSpec::text(false))
)]
#[case::selects(
    schema!("title" => FieldSpec::text(false)),
    "--exclude draft -f year=int",
    doc!("_id" => "one", "title" => "Dune", "year" => 1965_i64),
    schema!("title" => FieldSpec::text(false), "year" => FieldSpec::integer(false))
)]
#[case::renames_undeclared(
    schema!("title" => FieldSpec::text(false)),
    "--rename year=released -f released=int",
    doc!("_id" => "one", "title" => "Dune", "released" => 1965_i64, "draft" => true),
    schema!("title" => FieldSpec::text(false), "released" => FieldSpec::integer(false))
)]
#[case::index_on_undeclared(
    schema!(),
    "-f title=keyword",
    doc!("_id" => "one", "title" => "Dune", "year" => 1965_i64, "draft" => true),
    schema!("title" => FieldSpec::text(false).with_index(FieldIndex::keyword(KeywordIndexType::Text)))
)]
async fn copy_undeclared_fields(
    ctx: &Ctx,
    #[case] source: HashMap<String, FieldSpec>,
    #[case] flags: &str,
    #[case] expected: Document,
    #[case] expected_schema: HashMap<String, FieldSpec>,
) -> Result<(), Error> {
    let src = ctx
        .src()
        .topk(
            source,
            [doc!("_id" => "one", "title" => "Dune", "year" => 1965_i64, "draft" => true)],
        )
        .await;
    let source = ctx.connect(src).await;

    ctx.import(source, spec!("{flags}"), opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(ctx.dest().docs().await, [expected]);
    assert_eq!(ctx.dest().schema().await, Some(expected_schema));
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::required_destination(FieldSpec::integer(true), Value::from(1965_i64))]
#[case::declared_type_converts(FieldSpec::float(false), Value::from(1965.0))]
async fn copy_into_declared_fields(
    ctx: &Ctx,
    #[case] year: FieldSpec,
    #[case] copied: Value,
) -> Result<(), Error> {
    ctx.dest().create(schema!("year" => year.clone())).await;
    let src = ctx
        .src()
        .topk(
            schema!("title" => FieldSpec::text(false)),
            [doc!("_id" => "one", "title" => "Dune", "year" => 1965_i64, "draft" => true)],
        )
        .await;
    let source = ctx.connect(src).await;

    ctx.import(source, spec!(), opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(
        ctx.dest().docs().await,
        [doc!("_id" => "one", "title" => "Dune", "year" => copied, "draft" => true)]
    );
    assert_eq!(ctx.dest().schema().await, Some(schema!("year" => year)));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn copy_skips_rows_without_required_field(ctx: &Ctx) -> Result<(), Error> {
    ctx.dest()
        .create(schema!("year" => FieldSpec::integer(true)))
        .await;
    let src = ctx
        .src()
        .topk(
            schema!(),
            [
                doc!("_id" => "one", "year" => 1965_i64),
                doc!("_id" => "two", "title" => "Emma"),
            ],
        )
        .await;
    let source = ctx.connect(src).await;

    let outcome = ctx
        .import(source, spec!(), opts!(ctx, "--continue-on-error"))
        .await?
        .drain()
        .await?;

    assert_eq!(outcome, Outcome::default().success(1).failed(1));
    assert_eq!(
        ctx.dest().docs().await,
        [doc!("_id" => "one", "year" => 1965_i64)]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn copies_native_values(ctx: &Ctx) -> Result<(), Error> {
    let f16 = [1., 2.].map(half::f16::from_f64).to_vec();
    let f8 = [1., 2.].map(float8::F8E4M3::from_f64).to_vec();
    let mut schema = HashMap::new();
    let mut document = doc!("_id" => "one");
    for (name, ty, value) in [
        (
            "f32",
            FieldSpec::f32_vector(2, true)
                .with_index(FieldIndex::vector(VectorDistanceMetric::Euclidean)),
            Value::list(vec![0.125_f32, -2.75]),
        ),
        (
            "f16",
            FieldSpec::f16_vector(2, false),
            Value::list(f16.clone()),
        ),
        (
            "f8",
            FieldSpec::f8_vector(2, false),
            Value::list(f8.clone()),
        ),
        (
            "u8",
            FieldSpec::u8_vector(2, false),
            Value::list(vec![1_u8, 2]),
        ),
        (
            "i8",
            FieldSpec::i8_vector(2, false),
            Value::list(vec![-1_i8, 2]),
        ),
        (
            "s32",
            FieldSpec::f32_sparse_vector(false),
            Value::sparse_vector(vec![1, 3], vec![1_f32, 2.]),
        ),
        (
            "s16",
            FieldSpec::f16_sparse_vector(false),
            Value::sparse_vector(vec![1, 3], f16.clone()),
        ),
        (
            "s8",
            FieldSpec::f8_sparse_vector(false),
            Value::sparse_vector(vec![1, 3], f8.clone()),
        ),
        (
            "su8",
            FieldSpec::u8_sparse_vector(false),
            Value::sparse_vector(vec![1, 3], vec![1_u8, 2]),
        ),
        (
            "si8",
            FieldSpec::i8_sparse_vector(false),
            Value::sparse_vector(vec![1, 3], vec![-1_i8, 2]),
        ),
        (
            "quantized_matrix",
            FieldSpec::matrix(false, 7, MatrixValueType::F32).with_index(FieldIndex::multi_vector(
                MultiVectorDistanceMetric::Maxsim,
                Some(MultiVectorQuantization::Scalar),
                None,
                None,
            )),
            Value::matrix(
                7,
                vec![
                    0.125_f32, -0.37, 2.75, 0.91, -1.23, 0.04, 3.1, -2.6, 0.33, 1.07, -0.19, 0.73,
                    2.01, -0.81,
                ],
            ),
        ),
        (
            "m16",
            FieldSpec::matrix(false, 2, MatrixValueType::F16),
            Value::matrix(2, f16.repeat(2)),
        ),
        (
            "m8",
            FieldSpec::matrix(false, 2, MatrixValueType::F8),
            Value::matrix(2, f8.repeat(2)),
        ),
        (
            "mu8",
            FieldSpec::matrix(false, 2, MatrixValueType::U8),
            Value::matrix(2, vec![1_u8, 2, 3, 4]),
        ),
        (
            "mi8",
            FieldSpec::matrix(false, 2, MatrixValueType::I8),
            Value::matrix(2, vec![1_i8, 2, 3, 4]),
        ),
    ] {
        schema.insert(name.into(), ty);
        document.fields.insert(name.into(), value);
    }
    let src = ctx.src().topk(schema, [document.clone()]).await;
    let source = ctx.connect(src).await;
    let schema: HashMap<String, FieldSpec> = source
        .discover(usize::MAX)
        .await?
        .columns
        .iter()
        .filter(|(name, _)| name != "_id")
        .cloned()
        .collect();
    ctx.import(source, spec!(), opts!(ctx))
        .await?
        .drain()
        .await?;

    assert_eq!(ctx.dest().docs().await, [document]);
    assert_eq!(ctx.dest().schema().await, Some(schema));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn native_shapes_survive_index_choices(ctx: &Ctx) -> Result<(), Error> {
    let f16 = [1.0, 2.0].map(half::f16::from_f32);
    let doc = doc!(
        "_id" => "one",
        "v" => Value::list(f16.to_vec()),
        "b" => Value::list(vec![1_u8, 2]),
        "m" => Value::matrix(2, f16.repeat(2)),
        "s" => Value::sparse_vector(vec![1], vec![half::f16::from_f32(1.5)])
    );
    let src = ctx
        .src()
        .topk(
            schema!(
                "v" => FieldSpec::f16_vector(2, false),
                "b" => FieldSpec::binary_vector(2, false),
                "m" => FieldSpec::matrix(false, 2, MatrixValueType::F16),
                "s" => FieldSpec::f16_sparse_vector(false)
            ),
            [doc.clone()],
        )
        .await;
    let source = ctx.connect(src).await;

    ctx.import(
        source,
        spec!("-f v=vector:cosine,b=vector:hamming,m=matrix:maxsim,s=sparse:dot_product"),
        opts!(ctx),
    )
    .await?
    .drain()
    .await?;

    let schema = ctx.dest().schema().await.expect("collection");
    for (name, expected) in
        [
            (
                "v",
                FieldSpec::f16_vector(2, false)
                    .with_index(FieldIndex::vector(VectorDistanceMetric::Cosine)),
            ),
            (
                "b",
                FieldSpec::binary_vector(2, false)
                    .with_index(FieldIndex::vector(VectorDistanceMetric::Hamming)),
            ),
            (
                "m",
                FieldSpec::matrix(false, 2, MatrixValueType::F16).with_index(
                    FieldIndex::multi_vector(MultiVectorDistanceMetric::Maxsim, None, None, None),
                ),
            ),
            (
                "s",
                FieldSpec::f16_sparse_vector(false)
                    .with_index(FieldIndex::vector(VectorDistanceMetric::DotProduct)),
            ),
        ]
    {
        assert!(
            Field::new(expected).matches(&schema[name]),
            "{name}: {:?}",
            schema[name]
        );
    }
    assert_eq!(ctx.dest().docs().await, [doc]);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn explicit_type_clears_source_index(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx
        .src()
        .topk(
            schema!("title" => FieldSpec::text(true).with_index(FieldIndex::keyword(KeywordIndexType::Text))),
            [doc!("_id" => "one", "title" => "dune")],
        )
        .await;

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("-f title=text"), None).await?;

    assert_eq!(plan.fields["title"].schema, FieldSpec::text(true));
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn rejects_partitioned_copy(ctx: &Ctx) -> Result<(), Error> {
    let rows = ctx.src().docs([doc!("_id" => "one", "tenant" => "p1")]);
    let source = ctx.connect(rows).await;
    ctx.import(source, spec!("--partition tenant"), opts!(ctx))
        .await?
        .drain()
        .await?;
    let src: Uri = format!("topk://{}", ctx.dest()).parse()?;

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await;

    let error = refused(plan);
    assert!(error.contains("named partitions"), "{error}");
    Ok(())
}
