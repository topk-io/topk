mod elasticsearch;
mod files;
mod mongo;
mod postgres;
mod sql;

use std::collections::BTreeMap;

use ::topk::import::source::Cursor;
use ::topk::import::Error;
use test_macros::rstest_ctx;
use topk_rs::doc;
use topk_rs::proto::v1::control::{FieldIndex, FieldSpec, KeywordIndexType};
use topk_rs::proto::v1::data::Value;

use crate::import::common::seed::{object, Backend};
use crate::import::common::{after, books, refused, Ctx};

#[rstest_ctx(Ctx)]
#[case::sqlite(Backend::Sqlite, FieldSpec::text(false), FieldSpec::integer(false))]
#[case::postgres(Backend::Postgres, FieldSpec::text(false), FieldSpec::boolean(false))]
#[case::mysql(Backend::Mysql, FieldSpec::text(false), FieldSpec::boolean(false))]
#[case::mongo(Backend::Mongo, FieldSpec::text(false), FieldSpec::boolean(false))]
#[case::elasticsearch(
    Backend::Elasticsearch,
    FieldSpec::text(false).with_index(FieldIndex::keyword(KeywordIndexType::Text)),
    FieldSpec::boolean(false)
)]
#[case::parquet(Backend::Parquet, FieldSpec::text(false), FieldSpec::boolean(false))]
#[case::s3(Backend::S3, FieldSpec::text(false), FieldSpec::boolean(false))]
async fn catalog_types(
    ctx: &Ctx,
    #[case] backend: Backend,
    #[case] text: FieldSpec,
    #[case] in_print: FieldSpec,
) -> Result<(), Error> {
    let src = ctx.src().seed(backend, books()).await;
    let source = ctx.connect(src.clone()).await;

    let table = source.discover(usize::MAX).await?;

    assert_eq!(table.from.value(), object(&src));
    assert_eq!(
        table
            .columns
            .iter()
            .map(|(name, field)| (name.as_str(), field.clone()))
            .collect::<BTreeMap<_, _>>(),
        BTreeMap::from([
            ("_id", FieldSpec::text(false)),
            ("author", text.clone()),
            ("in_print", in_print),
            ("published_year", FieldSpec::integer(false)),
            ("rating", FieldSpec::float(false)),
            ("title", text),
        ])
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::sqlite(Backend::Sqlite, Value::from(1_i64))]
#[case::postgres(Backend::Postgres, Value::from(true))]
#[case::mysql(Backend::Mysql, Value::from(true))]
#[case::mongo(Backend::Mongo, Value::from(true))]
#[case::elasticsearch(Backend::Elasticsearch, Value::from(true))]
#[case::parquet(Backend::Parquet, Value::from(true))]
#[case::s3(Backend::S3, Value::from(true))]
async fn filter_selects_documents(
    ctx: &Ctx,
    #[case] backend: Backend,
    #[case] in_print: Value,
) -> Result<(), Error> {
    let src = ctx.src().seed(backend, books()).await;
    let spec = spec!("--filter {:?}", backend.filter());
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec, None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(
        docs,
        [
            doc!("_id" => "mockingbird", "title" => "To Kill a Mockingbird", "author" => "Lee",
            "published_year" => 1960_i64, "rating" => 4.3, "in_print" => in_print)
        ]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::sqlite(Backend::Sqlite)]
#[case::postgres(Backend::Postgres)]
#[case::mysql(Backend::Mysql)]
#[case::mongo(Backend::Mongo)]
#[case::elasticsearch(Backend::Elasticsearch)]
#[case::parquet(Backend::Parquet)]
#[case::s3(Backend::S3)]
async fn limits_documents(ctx: &Ctx, #[case] backend: Backend) -> Result<(), Error> {
    let src = ctx.src().seed(backend, books()).await;
    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(&source, spec!("--limit 2 -f in_print=bool"), None)
        .await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs.len(), 2);
    assert_ne!(docs[0], docs[1]);
    assert!(docs.iter().all(|doc| books().contains(doc)), "{docs:?}");
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::parquet(Backend::Parquet, "bogus(", &["bogus("])]
#[case::elasticsearch(Backend::Elasticsearch, r#"{"bogus_query": {}}"#, &["400", "bogus_query"])]
async fn bad_filter_names_the_filter(
    ctx: &Ctx,
    #[case] backend: Backend,
    #[case] filter: &str,
    #[case] fragments: &[&str],
) -> Result<(), Error> {
    let src = ctx.src().seed(backend, books()).await;
    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(&source, spec!("--filter {filter:?}"), None)
        .await?;

    let docs = ctx.src().read(&source, &plan).await;

    let error = refused(docs);
    for fragment in fragments {
        assert!(error.contains(fragment), "{error}");
    }
    assert!(!error.contains("SELECT"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::file_key(Backend::Parquet, Cursor::Key("42".into()), 0, "does not fit")]
#[case::sql_wrong_column(Backend::Sqlite, Cursor::Sql { column: "other".into(), value: "1".into() }, 1, "does not match source key")]
#[case::sql_file_offset(Backend::Sqlite, Cursor::Offset(1), 1, "does not match source key")]
async fn resume_cursor_must_fit(
    ctx: &Ctx,
    #[case] backend: Backend,
    #[case] cursor: Cursor,
    #[case] consumed: u64,
    #[case] message: &str,
) -> Result<(), Error> {
    let src = ctx.src().seed(backend, books()).await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let chunks = ctx
        .src()
        .chunks(
            &source,
            &plan,
            opts!(ctx).1.readers,
            Some(after(cursor, consumed)),
        )
        .await;

    let error = refused(chunks);
    assert!(error.contains(message), "{error}");
    Ok(())
}
