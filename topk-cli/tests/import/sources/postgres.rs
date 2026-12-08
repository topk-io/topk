use futures::TryStreamExt;
use sqlx::{Executor, PgPool};
use test_macros::rstest_ctx;
use topk::import::source::{Cursor, PartId, Projection, ReadEvent, Readers, Scan, Source, Uri};
use topk::import::{Error, Plan, To};
use topk_rs::doc;
use topk_rs::proto::v1::data::Value;

use crate::import::common::seed::pg::{self, Pg, Temp};
use crate::import::common::{after, refused, Ctx};

/// Tables named after `base`: every key shape, and one name in two schemas.
fn catalog(base: &str) -> anyhow::Result<Temp> {
    Pg::new()?
        .conn
        .execute_batch("CREATE SCHEMA IF NOT EXISTS p.other;")?;
    let columns = "(id INTEGER PRIMARY KEY, title TEXT)";
    Ok(Pg::temp(&[
        (
            format!("public.{base}_keyed"),
            "(sku TEXT PRIMARY KEY, title TEXT)",
        ),
        (
            format!("public.{base}_composite"),
            "(a TEXT, b INTEGER, title TEXT, PRIMARY KEY (a, b))",
        ),
        (
            format!("public.{base}_unique"),
            "(sku TEXT NOT NULL UNIQUE, title TEXT)",
        ),
        (
            format!("public.{base}_nullable"),
            "(sku TEXT UNIQUE, title TEXT)",
        ),
        (format!("public.{base}"), columns),
        (format!("other.{base}"), columns),
        (format!("public.\"{base} x\""), columns),
        (format!("public.{base}_x"), columns),
    ]))
}

#[rstest_ctx(Ctx)]
#[case::primary_key("public.{base}_keyed", Some("sku"), &["sku", "title"])]
#[case::unique_key("public.{base}_unique", Some("sku"), &["sku", "title"])]
#[case::nullable_unique("public.{base}_nullable", None, &["sku", "title"])]
#[case::composite_key("public.{base}_composite", None, &["a", "b", "title"])]
#[case::public_schema("public.{base}", Some("id"), &["id", "title"])]
#[case::other_schema("other.{base}", Some("id"), &["id", "title"])]
#[case::space_in_name("public.{base} x", Some("id"), &["id", "title"])]
#[case::underscore_in_name("public.{base}_x", Some("id"), &["id", "title"])]
async fn catalog_metadata(
    ctx: &Ctx,
    #[case] selector: &str,
    #[case] key: Option<&str>,
    #[case] columns: &[&str],
) -> anyhow::Result<()> {
    let base = ctx.src().name();
    let _tables = catalog(&base)?;
    let source = ctx
        .connect(pg::source(&selector.replace("{base}", &base))?)
        .await;

    let table = source.discover(usize::MAX).await?;

    assert_eq!(table.key.as_deref(), key);
    assert_eq!(
        table
            .columns
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        columns
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::unqualified_ambiguous("{base}", "ambiguous; qualify")]
#[case::missing("{base}_missing", "was not found — available: ")]
async fn catalog_refusals(
    ctx: &Ctx,
    #[case] selector: &str,
    #[case] message: &str,
) -> anyhow::Result<()> {
    let base = ctx.src().name();
    let _tables = catalog(&base)?;
    let src = pg::source(&selector.replace("{base}", &base))?;

    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await;

    let error = refused(plan);
    assert!(error.contains(message), "{error}");
    Ok(())
}

#[tokio::test]
async fn connect_errors_redact_the_password() -> Result<(), Error> {
    let src: Uri = "postgres://u:hunter2@127.0.0.1:1/db#orders".parse()?;

    let plan = Plan::build(
        &Source::connect(src).await?,
        To::Collection("c".into()),
        &spec!(),
        None,
    )
    .await;

    let error = refused(plan);
    assert!(!error.contains("hunter2"), "{error}");
    assert!(error.contains("***"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn selected_table_only_permissions(ctx: &Ctx) -> Result<(), Error> {
    let (name, other, role) = (ctx.src().name(), ctx.src().name(), ctx.src().name());
    let _tables = Pg::temp(&[
        (
            format!("public.{name}"),
            "(id INTEGER PRIMARY KEY, title TEXT)",
        ),
        (
            format!("public.{other}"),
            "(id INTEGER PRIMARY KEY, title TEXT)",
        ),
    ]);
    let admin = PgPool::connect(Pg::URL).await.unwrap();
    admin.execute(format!("CREATE ROLE {role} LOGIN PASSWORD 'reader'; GRANT USAGE ON SCHEMA public TO {role}; GRANT SELECT ON public.{name} TO {role}; INSERT INTO public.{name} VALUES (1, 'selected')").as_str()).await.unwrap();
    let restricted = format!("postgres://{role}:reader@localhost:5433/demo?sslmode=disable");
    let conn = PgPool::connect(&restricted).await.unwrap();
    let denied = conn
        .execute(format!("SELECT * FROM public.{other}").as_str())
        .await;
    let source = ctx.connect(format!("{restricted}#{name}").parse()?).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert!(denied.is_err());
    assert_eq!(plan.scan.from.value(), format!("public.{name}"));
    assert_eq!(docs, [doc!("_id" => "1", "title" => "selected")]);
    conn.close().await;
    admin
        .execute(format!("DROP OWNED BY {role}; DROP ROLE {role}").as_str())
        .await
        .unwrap();
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::single_row(1, &["1", "2"])]
#[case::whole_batch(u64::MAX, &["2"])]
async fn payload_error_keeps_resume_key(
    ctx: &Ctx,
    #[case] chunk_bytes: u64,
    #[case] keys: &[&str],
) -> anyhow::Result<()> {
    let name = format!("public.{}", ctx.src().name());
    let _table = Pg::temp(&[(name.clone(), "(id INTEGER PRIMARY KEY, payload INTEGER[])")]);
    let pool = PgPool::connect(Pg::URL).await?;
    pool.execute(
        format!(
            "INSERT INTO {name} VALUES (1, ARRAY[1]), (2, ARRAY[NULL]::INTEGER[]), (3, ARRAY[3])"
        )
        .as_str(),
    )
    .await?;
    pool.close().await;

    let source = ctx.connect(pg::source(&name)?).await;
    let table = source.discover(usize::MAX).await?;
    let mut scan = Scan {
        from: table.from.clone(),
        filter: None,
        limit: Some(2),
        file_schema: Vec::new(),
        shard: None,
    };
    let projection = || Projection {
        required: ["payload", "id"].into_iter().collect(),
        exclude: &[],
    };
    let readers = Readers {
        count: 1,
        chunk_bytes,
    };
    let cursor = |value: &str| Cursor::Sql {
        column: "id".into(),
        value: value.into(),
    };

    let events: Vec<_> = source
        .scan(&scan, projection(), None, readers)
        .await?
        .events
        .try_collect()
        .await?;

    let (open, chunks) = events.split_first().expect("open event");
    assert!(matches!(
        open,
        ReadEvent::Open {
            part: PartId::Scan,
            after: None
        }
    ));
    let chunks = chunks
        .iter()
        .map(|event| match event {
            ReadEvent::Rows {
                part: PartId::Scan,
                rows,
                after,
                ..
            } => (rows, after),
            _ => panic!("expected rows through limit"),
        })
        .collect::<Vec<_>>();
    let rows: Vec<_> = chunks.iter().flat_map(|(rows, _)| rows.iter()).collect();
    assert!(matches!(rows.as_slice(), [Ok(_), Err(_)]), "{rows:?}");
    let cursors: Vec<_> = chunks
        .into_iter()
        .map(|(_, cursor)| cursor.clone())
        .collect();
    assert_eq!(
        cursors,
        keys.iter().map(|key| cursor(key)).collect::<Vec<_>>()
    );

    scan.limit = None;
    let resume = after(cursors.last().unwrap().clone(), 2);
    let reader = source
        .scan(&scan, projection(), Some(&resume), readers)
        .await?;
    assert_eq!(reader.start.as_ref(), Some(&resume));
    let mut events = reader.events;
    assert!(matches!(events.try_next().await?, Some(ReadEvent::Open {
        part: PartId::Scan,
        after: Some(after),
    }) if &after == cursors.last().unwrap()));
    let (rows, after) = match events.try_next().await? {
        Some(ReadEvent::Rows {
            part: PartId::Scan,
            rows,
            after,
            first: 2,
        }) => (rows, after),
        _ => panic!("expected resumed rows"),
    };
    let rows = rows.into_iter().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        rows,
        [vec![
            ("payload".into(), Value::list(vec![3_i64])),
            ("id".into(), Value::i64(3))
        ]]
    );
    assert_eq!(after, cursor("3"));
    assert!(matches!(
        events.try_next().await?,
        Some(ReadEvent::Eof { part: PartId::Scan })
    ));
    assert!(events.try_next().await?.is_none());
    Ok(())
}
