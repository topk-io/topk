use test_macros::rstest_ctx;
use topk::import::source::{Cursor, Readers, Scan, SourceLocation, Uri};
use topk::import::Error;
use topk_rs::doc;

use crate::import::common::seed::object;
use crate::import::common::seed::Backend::Sqlite;
use crate::import::common::{after, books, refused, Ctx};

#[rstest_ctx(Ctx)]
async fn unqualified_table(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().seed(Sqlite, books()).await;
    let unqualified: Uri = src.to_string().replace("#main.", "#").parse()?;
    let source = ctx.connect(unqualified).await;
    let plan = ctx
        .plan(
            &source,
            spec!("--exclude author,published_year,rating,in_print"),
            None,
        )
        .await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(plan.scan.from.value(), object(&src));
    assert_eq!(docs.len(), 3);
    assert!(
        docs.contains(&doc!("_id" => "mockingbird", "title" => "To Kill a Mockingbird")),
        "{docs:?}"
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::dotted_column("user.id")]
#[case::quoted_column("user\"id")]
async fn quoted_columns(ctx: &Ctx, #[case] column: &str) -> Result<(), Error> {
    let src = ctx.src().sqlite(&format!("CREATE TABLE records (\"{}\" TEXT NOT NULL PRIMARY KEY, title TEXT); INSERT INTO records VALUES ('one', 'book')", column.replace('"', "\"\"")), "records").await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(plan.id, column);
    assert_eq!(docs, [doc!("_id" => "one", "title" => "book")]);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn dotted_table_rejected(ctx: &Ctx) {
    let src = ctx
        .src()
        .sqlite(
            "CREATE TABLE \"a.b\" (id TEXT NOT NULL PRIMARY KEY, title TEXT)",
            "a.b",
        )
        .await;

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await;

    let error = refused(plan);
    assert!(
        error.contains("dots inside schema or table names"),
        "{error}"
    );
}

#[rstest_ctx(Ctx)]
#[case::primary_key("id INTEGER PRIMARY KEY")]
#[case::unique_key("id TEXT NOT NULL UNIQUE")]
async fn unique_key_reads(ctx: &Ctx, #[case] columns: &str) -> Result<(), Error> {
    let src = ctx
        .src()
        .sqlite(
            &format!("CREATE TABLE records (title TEXT, {columns}); INSERT INTO records VALUES ('t', '1')"),
            "records",
        )
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("--id id"), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs, [doc!("_id" => "1", "title" => "t")]);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::nullable_unique("id TEXT UNIQUE")]
#[case::nullable_primary("id TEXT PRIMARY KEY")]
#[case::no_key("id INTEGER")]
#[case::nullable_integer_primary("id INTEGER PRIMARY KEY DESC")]
#[case::composite_key("id INTEGER, other INTEGER, PRIMARY KEY (id, other)")]
async fn requires_unique_key(ctx: &Ctx, #[case] columns: &str) -> Result<(), Error> {
    let src = ctx
        .src()
        .sqlite(
            &format!("CREATE TABLE records (title TEXT, {columns})"),
            "records",
        )
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("--id id"), None).await?;

    let docs = ctx.src().read(&source, &plan).await;

    let error = refused(docs);
    assert!(
        error.contains("single-column non-null primary or unique key"),
        "{error}"
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn resume_uses_source_key(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().sqlite("CREATE TABLE records (seq INTEGER PRIMARY KEY, external_id TEXT, title TEXT); INSERT INTO records VALUES (1, 'same', 'a'), (2, 'same', 'b'), (3, 'same', 'c')", "records").await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("--id external_id"), None).await?;
    let seq = |value: &str| Cursor::Sql {
        column: "seq".into(),
        value: value.into(),
    };

    let chunks = ctx
        .src()
        .chunks(
            &source,
            &plan,
            opts!(ctx).1.readers,
            Some(after(seq("1"), 1)),
        )
        .await?;

    assert_eq!(
        chunks.last().map(|chunk| chunk.after.clone()),
        Some(seq("3"))
    );
    assert_eq!(
        chunks
            .into_iter()
            .flat_map(|chunk| chunk.docs)
            .collect::<Vec<_>>(),
        [
            doc!("_id" => "same", "seq" => 2_i64, "title" => "b"),
            doc!("_id" => "same", "seq" => 3_i64, "title" => "c")
        ]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn selected_table_controls_resume(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().sqlite("CREATE TABLE orders (id INTEGER PRIMARY KEY, title TEXT); CREATE TABLE other (id INTEGER PRIMARY KEY, title TEXT); INSERT INTO orders VALUES (1, 'chosen'); INSERT INTO other VALUES (2, 'wrong')", "orders").await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    let docs = ctx.src().read(&source, &plan).await?;
    let other = Scan {
        from: SourceLocation::Object("main.other".into()),
        ..plan.scan.clone()
    };

    let scan = source
        .scan(&other, plan.projection(), None, Readers::one())
        .await;

    assert_eq!(plan.scan.from.value(), "main.orders");
    assert_eq!(docs, [doc!("_id" => "1", "title" => "chosen")]);
    let error = refused(scan);
    assert!(error.contains("saved plan reads"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::wrong_column(Cursor::Sql { column: "other".into(), value: "1".into() })]
#[case::file_offset(Cursor::Offset(1))]
async fn resume_cursor_boundary(ctx: &Ctx, #[case] cursor: Cursor) -> Result<(), Error> {
    let src = ctx
        .src()
        .sqlite(
            "CREATE TABLE records (id INTEGER PRIMARY KEY); INSERT INTO records VALUES (1), (2)",
            "records",
        )
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let chunks = ctx
        .src()
        .chunks(&source, &plan, opts!(ctx).1.readers, Some(after(cursor, 1)))
        .await;

    let error = refused(chunks);
    assert!(error.contains("does not match source key"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::text_key("'a'", "a")]
#[case::empty_key("''", "")]
async fn resume_key_is_not_document_id(
    ctx: &Ctx,
    #[case] value: &str,
    #[case] key: &str,
) -> Result<(), Error> {
    let src = ctx.src().sqlite(&format!("CREATE TABLE records (resume_key TEXT NOT NULL UNIQUE, id TEXT); INSERT INTO records VALUES ({value}, 'doc')"), "records").await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("--id id"), None).await?;
    let chunks = ctx
        .src()
        .chunks(&source, &plan, opts!(ctx).1.readers, None)
        .await?;
    let cursor = chunks.last().map(|chunk| chunk.after.clone());

    let rest = ctx
        .src()
        .chunks(
            &source,
            &plan,
            opts!(ctx).1.readers,
            Some(after(cursor.clone().expect("a resume cursor"), 1)),
        )
        .await?;

    assert_eq!(
        cursor,
        Some(Cursor::Sql {
            column: "resume_key".into(),
            value: key.into()
        })
    );
    assert_eq!(
        chunks
            .into_iter()
            .flat_map(|chunk| chunk.docs)
            .collect::<Vec<_>>(),
        [doc!("_id" => "doc", "resume_key" => key)]
    );
    assert!(rest.is_empty());
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn binary_resume_key_is_refused(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().sqlite("CREATE TABLE records (resume_key BLOB NOT NULL UNIQUE, id TEXT); INSERT INTO records VALUES (X'FF', 'doc')", "records").await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("--id id"), None).await?;

    let chunks = ctx
        .src()
        .chunks(&source, &plan, opts!(ctx).1.readers, None)
        .await;

    let error = refused(chunks);
    assert!(error.contains("cannot encode SQL resume key"), "{error}");
    Ok(())
}
