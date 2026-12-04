//! Runs against the emulator seeded by `cargo run --release -p ddb-ctl -- cps dev seed-web`.
//! `TOPK_WEB_OWNER_API_KEY` comes from `ddb-ctl cps auth create-api-key` for `[web.source]`.

use std::collections::{HashMap, HashSet};

use assert_approx_eq::assert_approx_eq;
use futures::TryStreamExt;
use test_context::AsyncTestContext;
use test_macros::rstest_ctx;
use uuid::Uuid;

use topk_rs::proto::v1::data::{ConsistencyLevel, Document, LogicalExpr, Query, Value};
use topk_rs::query::{field, filter, fns, select, SortOrder};
use topk_rs::{Client, ClientConfig, Error};

mod utils;
use utils::dataset::web_pages::{self, TEXTS};

/// Results per query.
const K: u32 = 3;

/// The default web collection.
const COLLECTION: &str = "web";

/// `owner` owns the web collection and has ingested `web_pages::docs(run)`; `customer` is
/// another project.
struct Ctx {
    owner: Client,
    customer: Client,
    run: String,
}

impl Ctx {
    /// `owner` sending `headers`.
    fn owner_with(&self, headers: &[(&'static str, &str)]) -> Client {
        Client::new(
            self.owner
                .config()
                .clone()
                .with_headers(headers.iter().map(|(k, v)| (*k, v.to_string()))),
        )
    }

    /// Runs `query` on every partition of the web collection.
    async fn in_partitions(&self, query: Query) -> Vec<Vec<Document>> {
        let partitions: Vec<_> = self
            .owner
            .collection(COLLECTION)
            .list_partitions(None)
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();

        let mut results = vec![];
        for p in partitions {
            let docs = self
                .owner
                .collection(COLLECTION)
                .partition(&p.name)
                .query(query.clone(), None, Some(ConsistencyLevel::Strong))
                .await
                .unwrap_or_else(|e| panic!("query {}: {e:?}", p.name));
            results.push(docs);
        }

        results
    }
}

impl AsyncTestContext for Ctx {
    async fn setup() -> Self {
        let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} not set"));
        let client = |key_var: &str| {
            Client::new(
                ClientConfig::new(env(key_var), env("TOPK_REGION"))
                    .with_host(env("TOPK_HOST"))
                    .with_https(env("TOPK_HTTPS") == "true"),
            )
        };

        let owner = client("TOPK_WEB_OWNER_API_KEY");
        let run = Uuid::new_v4().simple().to_string();
        owner.web().ingest(web_pages::docs(&run)).await.unwrap();

        Self {
            owner,
            customer: client("TOPK_API_KEY"),
            run,
        }
    }
}

#[rstest_ctx(Ctx)]
#[ignore = "needs the seeded web collection"]
async fn search(ctx: &Ctx) {
    let run = &ctx.run;
    let docs = web_pages::docs(run);
    let in_run = || field("title").eq(Value::string(run));

    let partitions = ctx
        .in_partitions(
            filter(in_run())
                .select([("title", field("title"))])
                .limit(100),
        )
        .await;
    assert!(
        partitions.iter().filter(|docs| !docs.is_empty()).count() > 1,
        "fixture must exercise multiple partitions"
    );

    // One partition per document, its `_id` prefixed with a sort key.
    let mut ids = vec![];
    for doc in partitions.concat() {
        let (sort_key, id) = doc.id().unwrap().split_once('#').unwrap();
        assert!(!sort_key.is_empty(), "{doc:?}");
        ids.push(id.to_string());
    }
    ids.sort();

    let mut want: Vec<_> = docs.iter().map(|d| d.id().unwrap().to_string()).collect();
    want.sort();

    assert_eq!(ids, want);

    // Each query is checked against the same filter through the ordinary SDK; the second set
    // adds an integer range and a negation.
    let mid = 20260101 + docs.len() as i64 / 2;
    let excluded = format!("https://example.com/{run}/{}", docs.len() / 2);
    for (suffix, filter) in [
        (String::new(), in_run()),
        (
            format!(" date:>={mid} -url:\"{excluded}\""),
            in_run()
                .and(field("date").gte(Value::i64(mid)))
                .and(LogicalExpr::not(field("url").eq(Value::string(&excluded)))),
        ),
    ] {
        let queries: Vec<String> = TEXTS
            .iter()
            .map(|t| format!("{t} title:{run}{suffix}"))
            .collect();
        let results = ctx.owner.web().search(queries, K).await.unwrap();
        assert_eq!(results.len(), TEXTS.len());

        for (text, got) in TEXTS.iter().zip(&results) {
            // Reference: every matching run document scored through the ordinary SDK.
            let query = select([("score", fns::semantic_similarity("text", *text))])
                .filter(filter.clone())
                .sort((field("score"), SortOrder::Desc))
                .limit(100);
            let want: HashMap<String, f64> = ctx
                .in_partitions(query)
                .await
                .concat()
                .iter()
                .map(|d| {
                    (
                        d.id().unwrap().to_string(),
                        f64::from(d.fields["score"].as_f32().unwrap()),
                    )
                })
                .collect();

            let top: Vec<f64> = {
                let mut scores: Vec<f64> = want.values().copied().collect();
                scores.sort_by(|a, b| b.total_cmp(a));
                scores.truncate(K as usize);
                scores
            };
            assert_eq!(top.len(), K as usize, "query `{text}{suffix}`: {want:?}");

            let scores: Vec<_> = got
                .iter()
                .map(|d| {
                    d.fields["_score"]
                        .as_f64()
                        .or_else(|| d.fields["_score"].as_f32().map(f64::from))
                        .unwrap()
                })
                .collect();
            assert_eq!(scores.len(), top.len(), "query `{text}{suffix}`: {got:?}");
            for (score, expected) in scores.iter().zip(top) {
                assert_approx_eq!(*score, expected, 1e-5);
            }

            let ids: HashSet<_> = got.iter().map(|d| d.id().unwrap()).collect();
            assert_eq!(ids.len(), got.len(), "query `{text}{suffix}`: duplicates");

            for (doc, score) in got.iter().zip(scores) {
                let names: HashSet<_> = doc.fields.keys().map(String::as_str).collect();

                assert_eq!(
                    names,
                    HashSet::from(["_id", "text", "url", "title", "date", "_score"]),
                    "{doc:?}"
                );
                assert_approx_eq!(want[doc.id().unwrap()], score, 1e-5);
            }
        }
    }

    // Results follow query order, duplicates included; a query matching nothing is empty.
    let none = Uuid::new_v4().simple().to_string();
    let query = format!("{} title:{run}", TEXTS[0]);
    let results = ctx
        .owner
        .web()
        .search(
            vec![query.clone(), format!("{} title:{none}", TEXTS[1]), query],
            K,
        )
        .await
        .unwrap();

    assert_eq!(results.len(), 3);
    assert!(results[1].is_empty());
    assert_eq!(results[0], results[2]);
}

#[rstest_ctx(Ctx)]
#[ignore = "needs the seeded web collection"]
async fn ingest_rejects_oversized_partition(ctx: &Ctx) {
    // Identical texts get one assignment, so every document lands in one partition: ~36 MB of
    // text embeds to ~200 MB with the fake model, above a writer's request limit (buffer × 1.1).
    let text = "lorem ipsum ".repeat(333);
    let run = Uuid::new_v4().simple().to_string();
    let docs = (0..9000)
        .map(|i| {
            Document::from([
                ("_id", Value::string(format!("{run}-{i}"))),
                ("text", Value::string(&text)),
            ])
        })
        .collect();

    let err = ctx.owner.web().ingest(docs).await.unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
}

#[rstest_ctx(Ctx)]
#[case::one_query(1, 1, true)]
#[case::ten_queries_k10(10, 10, true)]
#[case::no_queries(0, 1, false)]
#[case::eleven_queries(11, 1, false)]
#[case::k_zero(1, 0, false)]
#[case::k_eleven(1, 11, false)]
#[ignore = "needs the seeded web collection"]
async fn search_bounds(ctx: &Ctx, #[case] queries: usize, #[case] k: u32, #[case] ok: bool) {
    let result = ctx.owner.web().search(vec!["llm".into(); queries], k).await;
    match (ok, result) {
        (true, Ok(results)) => assert_eq!(results.len(), queries),
        (false, Err(Error::InvalidArgument(_))) => {}
        (_, result) => panic!("expected ok={ok}, got {result:?}"),
    }
}

#[rstest_ctx(Ctx)]
#[case::at_limit(4096, true)]
#[case::over_limit(4097, false)]
#[ignore = "needs the seeded web collection"]
async fn search_text_length(ctx: &Ctx, #[case] len: usize, #[case] ok: bool) {
    let result = ctx.owner.web().search(vec!["a".repeat(len)], 1).await;
    match (ok, result) {
        (true, Ok(_)) | (false, Err(Error::InvalidArgument(_))) => {}
        (_, result) => panic!("expected ok={ok}, got {result:?}"),
    }
}

#[rstest_ctx(Ctx)]
#[ignore = "needs the seeded web collection"]
async fn search_rejects_invalid_query(ctx: &Ctx) {
    let err = ctx
        .owner
        .web()
        .search(vec!["llm".into(), "llm nope:x".into()], 1)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::InvalidArgument(m) if m.starts_with("queries[1]: ")),
        "{err:?}"
    );
}

#[rstest_ctx(Ctx)]
#[ignore = "needs the seeded web collection"]
async fn customer_searches_but_cannot_ingest(ctx: &Ctx) {
    ctx.customer
        .web()
        .search(vec!["llm".into()], 1)
        .await
        .unwrap();

    let err = ctx
        .customer
        .web()
        .ingest(web_pages::docs(&ctx.run))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::Unexpected(s) if s.code() == tonic::Code::Unimplemented),
        "{err:?}"
    );
}

#[rstest_ctx(Ctx)]
#[ignore = "needs the seeded web collection"]
async fn forged_web_origin_is_rejected(ctx: &Ctx) {
    let owner = ctx.owner_with(&[("x-topk-request-origin", "web")]);
    let doc = Document::from([
        ("_id", Value::string(Uuid::new_v4().simple().to_string())),
        ("text", Value::string(TEXTS[0])),
        ("_embedding.text", Value::string("forged")),
    ]);

    let err = owner
        .collection(COLLECTION)
        .partition("p0")
        .upsert(vec![doc])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::DocumentValidationError(_)), "{err:?}");
}

#[rstest_ctx(Ctx)]
#[case::ingest_missing(false)]
#[case::search_missing(true)]
#[ignore = "needs the seeded web collection"]
async fn missing_web_collection_is_not_default(ctx: &Ctx, #[case] search: bool) {
    let collection = format!("missing-{}", Uuid::new_v4().simple());
    let web = ctx.owner_with(&[("x-topk-collection", &collection)]).web();

    let error = if search {
        web.search(vec!["llm".into()], 1).await.map(|_| ())
    } else {
        web.ingest(vec![]).await
    }
    .unwrap_err();

    assert!(matches!(error, Error::NotFound), "{error:?}");
}

#[rstest_ctx(Ctx)]
#[ignore = "needs the seeded web collection"]
async fn ingest_rejects_explicit_partition(ctx: &Ctx) {
    let owner = ctx.owner_with(&[("x-topk-partition", "manual")]);

    let error = owner.web().ingest(vec![]).await.unwrap_err();

    assert!(matches!(error, Error::InvalidArgument(_)), "{error:?}");
}
