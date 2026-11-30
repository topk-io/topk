use axum::http::{header::AUTHORIZATION, HeaderMap, Uri as HttpUri};
use axum::{routing::get, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use futures::TryStreamExt;
use reqwest::Method;
use rstest::rstest;
use serde_json::json;
use test_macros::rstest_ctx;
use topk::import::source::{
    Cursor, PartId, Projection, ReadEvent, Readers, Scan, Source, SourceLocation, Uri,
};
use topk::import::Error;
use topk_rs::doc;
use topk_rs::proto::v1::control::FieldSpec;

use crate::import::common::seed::Backend::Elasticsearch;
use crate::import::common::seed::{es, object};
use crate::import::common::{after, books, refused, Ctx};

#[rstest_ctx(Ctx)]
#[case::plain_credentials("reader:password", "reader:password")]
#[case::encoded_credentials("read%2Ber:p%40ss%3Aword%25", "read+er:p@ss:word%")]
#[case::unicode_credentials("r%C3%A9ader:p%C3%A4ss", "réader:päss")]
async fn basic_credentials_reach_server(
    ctx: &Ctx,
    #[case] userinfo: &str,
    #[case] credentials: &str,
) -> anyhow::Result<()> {
    let (sent, mut received) = tokio::sync::mpsc::channel(1);
    let proxy = Router::new().route(
        "/{*path}",
        get(move |headers: HeaderMap, uri: HttpUri| {
            let sent = sent.clone();
            async move {
                sent.send(headers[AUTHORIZATION].clone()).await.unwrap();
                let response = reqwest::get(format!("{}{}", es::HTTP, uri)).await.unwrap();
                (
                    response.status(),
                    response.headers().clone(),
                    response.bytes().await.unwrap(),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let source = ctx
        .connect(
            format!(
                "es://{userinfo}@{}/{}",
                listener.local_addr()?,
                ctx.src().name()
            )
            .parse()?,
        )
        .await;
    let server = tokio::spawn(async move { axum::serve(listener, proxy).await });

    let result = source.discover(1).await;
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());

    assert_eq!(
        received.try_recv()?.to_str()?,
        format!("Basic {}", STANDARD.encode(credentials))
    );
    assert!(refused(result).contains("404"));
    Ok(())
}

/// A query elasticsearch rejects comes back with elasticsearch's reason, not
/// just the status line — `error_for_status_code` throws that body away.
#[rstest_ctx(Ctx)]
async fn es_rejected_query_carries_the_reason(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().seed(Elasticsearch, books()).await;
    let source = ctx.connect(src).await;
    let plan = ctx
        .plan(
            &source,
            spec!("--filter {:?}", r#"{"bogus_query": {}}"#),
            None,
        )
        .await?;

    let docs = ctx.src().read(&source, &plan).await;

    let error = refused(docs);
    // The status line does not name the query; only the body does.
    assert!(error.contains("400"), "{error}");
    assert!(error.contains("bogus_query"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn elasticsearch_url_index_is_a_selector(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().seed(Elasticsearch, books()).await;
    let source = ctx.connect(src.clone()).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(plan.scan.from, SourceLocation::Object(object(&src).into()));
    assert_eq!(docs.len(), 3);
    Ok(())
}

#[rstest]
#[case::array_filter("[]")]
#[case::null_filter("null")]
#[case::scalar_filter("42")]
#[case::malformed_filter("{")]
#[tokio::test]
async fn es_filter_requires_object(#[case] filter: &str) -> Result<(), Error> {
    let source = Source::connect("es+http://127.0.0.1:1/books".parse::<Uri>()?).await?;
    let scan = Scan {
        from: SourceLocation::Object("books".into()),
        filter: Some(filter.into()),
        limit: None,
        file_schema: Vec::new(),
        shard: None,
    };

    let events = source
        .scan(
            &scan,
            Projection {
                required: ["_id", "title"].into_iter().collect(),
                exclude: &[],
            },
            None,
            Readers::one(),
        )
        .await;

    let error = refused(events);
    assert!(error.contains("is not a JSON object"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::valid_cursor(true, 2, 1)]
#[case::expired_cursor(false, 2, 2)]
#[case::saved_limit_met(false, 1, 0)]
async fn resume_uses_effective_start(
    ctx: &Ctx,
    #[case] valid: bool,
    #[case] limit: u64,
    #[case] rows: usize,
) -> Result<(), Error> {
    let src = ctx.src().seed(Elasticsearch, books()).await;
    let index = object(&src).to_string();
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("--limit {limit}"), None).await?;
    let cursor = if valid {
        let opened = ctx
            .src()
            .es(
                Method::POST,
                &format!("{index}/_pit?keep_alive=1m"),
                json!(null),
            )
            .await;
        let first = ctx
            .src()
            .es(
                Method::POST,
                "_search",
                json!({
                    "size": 1,
                    "pit": {"id": opened["id"], "keep_alive": "1m"},
                    "sort": [{"_shard_doc": "asc"}],
                }),
            )
            .await;
        Cursor::Page {
            pit: first["pit_id"].as_str().unwrap().into(),
            sort: serde_json::from_value(first["hits"]["hits"][0]["sort"].clone())?,
        }
    } else {
        Cursor::Page {
            pit: "expired".into(),
            sort: vec![1],
        }
    };
    let resume = after(cursor.clone(), 1);
    let reader = source
        .scan(
            &plan.scan,
            plan.projection(),
            Some(&resume),
            opts!(ctx).1.readers,
        )
        .await?;

    let open = if valid {
        let start = reader.start.as_ref().unwrap();
        assert_eq!(start.consumed, resume.consumed);
        assert!(start.done.is_empty());
        match (&cursor, start.open.as_slice()) {
            (
                Cursor::Page { sort, .. },
                [(
                    PartId::Scan,
                    actual @ Cursor::Page {
                        pit,
                        sort: actual_sort,
                    },
                )],
            ) => {
                assert!(!pit.is_empty());
                assert_eq!(actual_sort, sort);
                Some(actual.clone())
            }
            _ => panic!("expected a starting PIT cursor"),
        }
    } else {
        assert_eq!(reader.start, (rows == 0).then_some(resume));
        None
    };
    let events: Vec<_> = reader.events.try_collect().await?;
    if rows == 0 {
        assert!(events.is_empty());
    } else {
        assert!(matches!(events.as_slice(), [
            ReadEvent::Open { part: PartId::Scan, after },
            ReadEvent::Rows { part: PartId::Scan, after: Cursor::Page { .. }, rows: records, .. },
        ] if *after == open && records.len() == rows && records.iter().all(Result::is_ok)));
    }
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn empty_scan_reaches_eof(ctx: &Ctx) -> Result<(), Error> {
    let src = ctx.src().seed(Elasticsearch, books()).await;
    let source = ctx.connect(src).await;
    let filter = r#"{"match_none":{}}"#;
    let plan = ctx
        .plan(&source, spec!("--filter {filter:?}"), None)
        .await?;

    let reader = source
        .scan(&plan.scan, plan.projection(), None, opts!(ctx).1.readers)
        .await?;
    assert_eq!(reader.start, None);
    let events: Vec<_> = reader.events.try_collect().await?;

    assert!(matches!(
        events.as_slice(),
        [
            ReadEvent::Open {
                part: PartId::Scan,
                after: None
            },
            ReadEvent::Eof { part: PartId::Scan },
        ]
    ));
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::limited_page(3, "--limit 1", 1, 404)]
#[case::last_page(3, "", 3, 404)]
#[case::interrupted_page(1001, "", 1000, 200)]
async fn pit_lifetime(
    ctx: &Ctx,
    #[case] count: u64,
    #[case] flags: &str,
    #[case] rows: usize,
    #[case] status: u16,
) -> Result<(), Error> {
    let src = ctx
        .src()
        .seed(
            Elasticsearch,
            (1..=count).map(|i| doc!("_id" => i.to_string(), "name" => format!("r{i}"))),
        )
        .await;
    let source = ctx.connect(src).await;
    let plan = ctx.plan(&source, spec!("{flags}"), None).await?;

    let mut events = source
        .scan(&plan.scan, plan.projection(), None, opts!(ctx).1.readers)
        .await?
        .events;
    assert!(matches!(
        events.try_next().await?,
        Some(ReadEvent::Open {
            part: PartId::Scan,
            after: None
        })
    ));
    let (pit, first) = match events.try_next().await? {
        Some(ReadEvent::Rows {
            part: PartId::Scan,
            after: Cursor::Page { pit, .. },
            rows,
            ..
        }) => (pit, rows),
        _ => panic!("no first page"),
    };
    drop(events);
    let client = reqwest::Client::new();
    let search = client
        .post(format!("{}/_search", es::HTTP))
        .json(&json!({"size": 0, "pit": {"id": pit, "keep_alive": "1m"}}))
        .send()
        .await
        .unwrap();
    client
        .delete(format!("{}/_pit", es::HTTP))
        .json(&json!({"id": pit}))
        .send()
        .await
        .unwrap();
    assert_eq!(first.len(), rows);
    assert_eq!(search.status().as_u16(), status);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn alias_resolves_one_index(ctx: &Ctx) -> Result<(), Error> {
    let alias = ctx.src().name();
    let index = ctx.src().seed(Elasticsearch, books()).await;
    ctx.src()
        .es(
            Method::POST,
            "_aliases",
            json!({"actions": [{"add": {"index": object(&index), "alias": alias}}]}),
        )
        .await;

    let source = ctx.connect(es::source(&alias)?).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    assert_eq!(plan.scan.from.value(), object(&index));
    assert_eq!(ctx.src().read(&source, &plan).await?.len(), 3);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn alias_filter_selects_documents(ctx: &Ctx) -> Result<(), Error> {
    let alias = ctx.src().name();
    let index = ctx.src().seed(Elasticsearch, books()).await;
    ctx.src()
        .es(
            Method::POST,
            "_aliases",
            json!({"actions": [{"add": {
                "index": object(&index),
                "alias": alias,
                "filter": {"ids": {"values": ["pride"]}},
            }}]}),
        )
        .await;
    let source = ctx.connect(es::source(&alias)?).await;
    let plan = ctx.plan(&source, spec!(), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(
        docs.iter().map(|doc| doc.id().unwrap()).collect::<Vec<_>>(),
        ["pride"]
    );
    Ok(())
}

#[rstest_ctx(Ctx)]
#[case::missing_index(0, "404 Not Found")]
#[case::two_indices(2, "resolves to 2 indices")]
async fn alias_needs_one_index(
    ctx: &Ctx,
    #[case] count: usize,
    #[case] message: &str,
) -> Result<(), Error> {
    let alias = ctx.src().name();
    for _ in 0..count {
        let index = ctx.src().seed(Elasticsearch, books()).await;
        ctx.src()
            .es(
                Method::POST,
                "_aliases",
                json!({"actions": [{"add": {"index": object(&index), "alias": alias}}]}),
            )
            .await;
    }

    let source = ctx.connect(es::source(&alias)?).await;
    let plan = ctx.plan(&source, spec!(), None).await;

    let error = refused(plan);
    assert!(error.contains(message), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn unreadable_selected_mapping_fails(ctx: &Ctx) -> Result<(), Error> {
    let index = ctx.src().name();
    ctx.src()
        .es(
            Method::PUT,
            &index,
            json!({"mappings": {"properties": {"rank": {"type": "rank_features"}}}}),
        )
        .await;

    let source = ctx.connect(es::source(&index)?).await;
    let plan = ctx.plan(&source, spec!(), None).await;

    let error = refused(plan);
    assert!(error.contains("rank_features"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn failed_shard_fails_the_read(ctx: &Ctx) -> Result<(), Error> {
    let index = ctx.src().name();
    ctx.src()
        .es(
            Method::PUT,
            &index,
            json!({
                "settings": {"number_of_shards": 2},
                "mappings": {"properties": {"group": {"type": "keyword"}}},
            }),
        )
        .await;
    for (id, group) in (0..20)
        .map(|id| (id.to_string(), "good"))
        .chain([("bad".into(), "bad")])
    {
        ctx.src()
            .es(
                Method::PUT,
                &format!("{index}/_doc/{id}?refresh=true"),
                json!({"group": group}),
            )
            .await;
    }
    let filter = json!({"script": {"script":
        "if (doc['group'].value == 'bad') { throw new IllegalArgumentException('forced'); } return true;"
    }});
    // The shard holding `bad` fails; the other one answers.
    let native = ctx
        .src()
        .es(
            Method::POST,
            &format!("{index}/_search"),
            json!({"query": filter}),
        )
        .await;
    let source = ctx.connect(es::source(&index)?).await;
    let plan = ctx
        .plan(&source, spec!("--filter {:?}", filter.to_string()), None)
        .await?;

    let docs = ctx.src().read(&source, &plan).await;

    assert_eq!(native["_shards"]["failed"], 1, "{native}");
    assert!(
        !native["hits"]["hits"].as_array().unwrap().is_empty(),
        "{native}"
    );
    let error = refused(docs);
    assert!(error.contains("partial results"), "{error}");
    assert!(error.contains("forced"), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn excluded_field_is_not_converted(ctx: &Ctx) -> Result<(), Error> {
    let index = ctx.src().name();
    ctx.src()
        .es(
            Method::PUT,
            &format!("{index}/_doc/a?refresh=true"),
            json!({"title": "x", "flags": [true, false]}),
        )
        .await;
    let source = ctx.connect(es::source(&index)?).await;
    let plan = ctx.plan(&source, spec!("--exclude flags"), None).await?;

    let docs = ctx.src().read(&source, &plan).await?;

    assert_eq!(docs, [doc!("_id" => "a", "title" => "x")]);
    Ok(())
}

#[rstest_ctx(Ctx)]
async fn unreadable_date_format_imports_as_text(ctx: &Ctx) -> Result<(), Error> {
    let index = ctx.src().name();
    ctx.src()
        .es(
            Method::PUT,
            &index,
            json!({"mappings": {"properties": {
                "seconds": {"type": "date", "format": "epoch_second"},
                "millis": {"type": "date", "format": "strict_date_optional_time||epoch_millis"},
                "plain": {"type": "date"}
            }}}),
        )
        .await;
    ctx.src()
        .es(
            Method::PUT,
            &format!("{index}/_doc/a?refresh=true"),
            json!({"seconds": 1704067200}),
        )
        .await;
    let source = ctx.connect(es::source(&index)?).await;
    let plan = ctx.plan(&source, spec!(), None).await?;
    assert_eq!(plan.fields["seconds"].schema, FieldSpec::text(false));
    assert_eq!(plan.fields["millis"].schema, FieldSpec::timestamp(false));
    assert_eq!(plan.fields["plain"].schema, FieldSpec::timestamp(false));
    assert_eq!(
        ctx.src().read(&source, &plan).await?,
        [doc!("_id" => "a", "seconds" => "1704067200")]
    );
    Ok(())
}
