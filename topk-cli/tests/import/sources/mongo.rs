use futures::TryStreamExt;
use mongodb::bson::{self, spec::BinarySubtype, Binary, Bson};
use rstest::rstest;
use test_macros::rstest_ctx;
use topk::import::source::{
    Cursor, PartId, Projection, ReadEvent, Readers, Scan, Source, SourceLocation, Uri,
};
use topk::import::Error;
use topk_rs::doc;
use topk_rs::proto::v1::control::field_type_list::ListValueType;
use topk_rs::proto::v1::control::FieldSpec;
use topk_rs::proto::v1::data::Value;

use crate::import::common::seed::mongo;
use crate::import::common::{after, refused, Ctx};

#[rstest]
#[case::two_hosts("localhost:27017,127.0.0.1:27017")]
#[case::ipv6_seed("[::1]:27017,127.0.0.1:27017")]
#[tokio::test]
async fn host_list_connects(#[case] hosts: &str) -> Result<(), Error> {
    let input = format!("mongodb://{hosts}/demo#orders");
    let source = Source::connect(input.parse()?).await?;

    assert_eq!(source.locator(), input);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn mongo_binary(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx
        .src()
        .mongo([bson::doc! {
            "_id": "b1",
            "bin": Binary { subtype: BinarySubtype::Generic, bytes: vec![0xde, 0xad, 0xbe, 0xef] },
        }])
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(
        docs,
        [doc!("_id" => "b1", "bin" => Value::bytes(vec![0xde, 0xad, 0xbe, 0xef]))]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn resume_uses_native_id(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx
        .src()
        .mongo((0..1001).map(|n| {
            bson::doc! {
                "_id": if n == 1000 { Bson::String("tail".into()) } else { Bson::Int32(n) },
                "external_id": "same",
                "n": n,
            }
        }))
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(&source, spec!("--id external_id -f id=text"), None)
        .await?;
    let first = ctx
        .src()
        .chunks(&source, &plan, opts!(ctx).1.readers, None)
        .await?
        .remove(0);
    let cursor = first.after;

    let chunks = ctx
        .src()
        .chunks(
            &source,
            &plan,
            opts!(ctx).1.readers,
            Some(after(cursor.clone(), 1000)),
        )
        .await?;

    assert_eq!(first.docs.len(), 1000);
    assert!(matches!(cursor, Cursor::Mongo(_)));
    assert_eq!(
        chunks
            .into_iter()
            .map(|chunk| chunk.docs)
            .collect::<Vec<_>>(),
        [[doc!("_id" => "same", "id" => "tail", "n" => 1000_i64)]]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::limited_resume(3, 2, false)]
#[case::source_exhausted(10, 4, true)]
async fn resumed_limit(
    ctx: &Ctx,
    #[case] limit: u64,
    #[case] count: usize,
    #[case] eof: bool,
) -> Result<(), Error> {
    let src = ctx
        .src()
        .mongo((0..5).map(|id| bson::doc! { "_id": id }))
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("--limit {limit}"), None).await?;
    let resume = after(
        Cursor::Mongo(Bson::Int32(0).into_canonical_extjson().to_string()),
        1,
    );
    let events = source
        .scan(&plan.scan, plan.projection(), Some(&resume), Readers::one())
        .await?
        .events
        .try_collect::<Vec<_>>()
        .await?;

    assert!(matches!(&events[0], ReadEvent::Open { after: Some(_), .. }));
    match &events[1] {
        ReadEvent::Rows { first, rows, .. } => {
            assert_eq!(*first, 1);
            assert_eq!(rows.len(), count);
            assert_eq!(rows[0].as_ref().unwrap()[0].1, Value::i64(1));
        }
        _ => panic!("expected rows"),
    }
    assert_eq!(
        events
            .iter()
            .any(|event| matches!(event, ReadEvent::Eof { .. })),
        eof
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn missing_continuation_id_fails_scan(ctx: &Ctx) -> Result<(), Error> {
    let name = ctx.src().name();
    let db = mongo::client().await.database(&name);
    let tag = "topk-import-missing-id";
    let scan = async {
        db.create_collection("rows").await?;
        db.run_command(bson::doc! {"profile": 2}).await?;
        let find = db
            .run_command(bson::doc! {"find": "rows", "comment": tag})
            .await;
        db.run_command(bson::doc! {"profile": 0}).await?;
        find?;

        let mut uri = url::Url::parse(mongo::URL).unwrap();
        uri.set_path(&name);
        uri.set_fragment(Some("system.profile"));
        let source = ctx.connect(uri.as_str().parse()?).await;
        let scan = Scan {
            from: SourceLocation::Object("system.profile".into()),
            filter: Some(serde_json::json!({"command.comment": tag}).to_string()),
            limit: None,
            file_schema: Vec::new(),
            shard: None,
        };
        let mut events = source
            .scan(
                &scan,
                Projection {
                    required: ["op"].into_iter().collect(),
                    exclude: &[],
                },
                None,
                Readers::one(),
            )
            .await?
            .events;
        let open = events.try_next().await?;
        Ok::<_, Error>((open, events.try_next().await))
    }
    .await;
    db.drop().await?;

    let (open, next) = scan?;
    assert!(matches!(
        open,
        Some(ReadEvent::Open {
            part: PartId::Scan,
            after: None
        })
    ));
    let error = refused(next);
    assert!(error.contains("no continuation _id"), "{error}");
    Ok(())
}

#[tokio::test]
async fn same_selector_scans_without_sampling() -> Result<(), Error> {
    let source = Source::connect(
        "mongodb://127.0.0.1:1/db?serverSelectionTimeoutMS=50#orders".parse::<Uri>()?,
    )
    .await?;
    let scan = Scan {
        from: SourceLocation::Object("orders".into()),
        filter: None,
        limit: None,
        file_schema: Vec::new(),
        shard: None,
    };
    let resume = after(Cursor::Mongo("\"42\"".into()), 10);

    let events = source
        .scan(
            &scan,
            Projection {
                required: ["_id", "title"].into_iter().collect(),
                exclude: &[],
            },
            Some(&resume),
            Readers::one(),
        )
        .await;

    let error = events.err();
    assert!(error.is_none(), "{error:?}");
    Ok(())
}

#[tokio::test]
async fn changed_selector_refused_without_sampling() -> Result<(), Error> {
    let source = Source::connect(
        "mongodb://127.0.0.1:1/db?serverSelectionTimeoutMS=50#orders".parse::<Uri>()?,
    )
    .await?;
    let scan = Scan {
        from: SourceLocation::Object("other".into()),
        filter: None,
        limit: None,
        file_schema: Vec::new(),
        shard: None,
    };
    let resume = after(Cursor::Mongo("\"42\"".into()), 10);

    let events = source
        .scan(
            &scan,
            Projection {
                required: ["_id", "title"].into_iter().collect(),
                exclude: &[],
            },
            Some(&resume),
            Readers::one(),
        )
        .await;

    let error = refused(events);
    assert!(error.contains("saved plan reads"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn undiscovered_field_is_selectable(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx
        .src()
        .mongo([bson::doc! {"_id": "a", "title": "x", "notes": Bson::Null, "draft": Bson::Null}])
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(&source, spec!("-f notes=text --exclude draft"), None)
        .await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(plan.fields["notes"].schema, FieldSpec::text(false));
    assert_eq!(
        docs,
        [doc!("_id" => "a", "title" => "x", "notes" => Value::null())]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn excluded_field_is_not_converted(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx
        .src()
        .mongo([bson::doc! {"_id": "a", "title": "x", "flags": [true, false]}])
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("--exclude flags"), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs, [doc!("_id" => "a", "title" => "x")]);
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::unlimited_rows("")]
#[case::unsigned_limit("--limit 18446744073709551615")]
async fn large_limit_reads_all(ctx: &Ctx, #[case] flags: &str) -> Result<(), Error> {
    let src = ctx
        .src()
        .mongo((0..3).map(|id| bson::doc! {"_id": id.to_string(), "title": "x"}))
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("{flags}"), None).await?;
    let chunks = ctx
        .src()
        .chunks(&source, &plan, opts!(ctx).1.readers, None)
        .await?;
    assert_eq!(
        chunks
            .into_iter()
            .flat_map(|chunk| chunk.docs)
            .collect::<Vec<_>>(),
        (0..3)
            .map(|id| doc!("_id" => id.to_string(), "title" => "x"))
            .collect::<Vec<_>>()
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::empty_list(Bson::Array(vec![]), FieldSpec::list(false, ListValueType::Float), Value::list(Vec::<f32>::new()))]
#[case::integer_list(Bson::Array(vec![Bson::Int32(-1), Bson::Int64(9007199254740993)]), FieldSpec::list(false, ListValueType::Integer), Value::list(vec![-1_i64, 9007199254740993]))]
#[case::float_vector(Bson::Array(vec![Bson::Int32(1), Bson::Int64(2), Bson::Double(3.5)]), FieldSpec::f32_vector(3, false), Value::list(vec![1.0_f32, 2.0, 3.5]))]
#[case::string_list(Bson::Array(vec![Bson::String("a".into()), Bson::String("2".into())]), FieldSpec::list(false, ListValueType::String), Value::list(vec!["a", "2"]))]
#[case::decimal_mixed_numbers(Bson::Array(vec![Bson::Int64(9007199254740993), Bson::Double(2.5), Bson::Decimal128("1.234567890123456789".parse().unwrap())]), FieldSpec::list(false, ListValueType::String), Value::list(vec!["9007199254740993", "2.5", "1.234567890123456789"]))]
#[case::decimal_list(
    Bson::Array(vec![Bson::Decimal128("9007199254740993".parse().unwrap()), Bson::Int32(2)]),
    FieldSpec::list(false, ListValueType::String),
    Value::list(vec!["9007199254740993", "2"])
)]
#[case::native_date(
    Bson::DateTime(bson::DateTime::from_millis(1_704_067_200_000)),
    FieldSpec::timestamp(false),
    Value::timestamp(1_704_067_200_000_i64)
)]
async fn native_types_keep_their_values(
    ctx: &Ctx,
    #[case] value: Bson,
    #[case] schema: FieldSpec,
    #[case] stored: Value,
) -> Result<(), Error> {
    let src = ctx
        .src()
        .mongo([bson::doc! {"_id": "a", "value": value}])
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    assert_eq!(plan.fields["value"].schema, schema);
    assert_eq!(
        ctx.src().read(&source, &plan).await?,
        [doc!("_id" => "a", "value" => stored)]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::mixed_strings(vec![Bson::Int32(1), Bson::String("2".into())])]
#[case::null_element(vec![Bson::Int32(1), Bson::Null])]
#[case::boolean_list(vec![Bson::Boolean(true)])]
async fn unsupported_lists_fail(ctx: &Ctx, #[case] items: Vec<Bson>) -> Result<(), Error> {
    let source = ctx
        .connect(
            ctx.src()
                .mongo([bson::doc! {"_id": "a", "value": items}])
                .await,
        )
        .await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    assert_eq!(plan.fields["value"].schema, FieldSpec::text(false));
    let error = ctx.src().read(&source, &plan).await.unwrap_err();
    assert!(error.skippable(), "{error}");
    assert!(
        error
            .to_string()
            .contains("field \"value\": list mixes types"),
        "{error}"
    );
    Ok(())
}
