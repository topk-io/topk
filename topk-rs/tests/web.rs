//! Runs against the emulator seeded by `cargo run --release -p ddb-ctl -- cps dev seed-web`.
//! `TOPK_WEB_OWNER_API_KEY` comes from `ddb-ctl cps auth create-api-key` for `[web.source]`.
//! The emulator uses `rank_weight = 2.0` and `rank_scale = 10_000_000.0`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use assert_approx_eq::assert_approx_eq;
use futures::TryStreamExt;
use rstest::rstest;
use tokio::time::sleep;
use uuid::Uuid;

use topk_rs::proto::v1::data::{Document, LogicalExpr, Query, Value};
use topk_rs::query::{field, filter, fns, select, SortOrder};
use topk_rs::{Client, Error};

mod common;
use common::{client, owner, COLLECTION};

/// Results per query.
const K: u32 = 3;
const TEXTS: [&str; 6] = [
    "tokio is an asynchronous runtime for the rust programming language",
    "bake a moist chocolate cake with cocoa butter and sugar",
    "ocean tides are caused by the gravitational pull of the moon",
    "the sicilian defense is a popular chess opening for black",
    "fix a flat bicycle tire with a patch kit and a pump",
    "bebop jazz emerged in new york in the 1940s",
];

/// Variants of each of `TEXTS`, so each query has several close matches.
const VARIANTS: usize = 5;

/// Documents for `TEXTS`, tagged with `run` in `title` so queries can filter to them.
fn docs(run: &str) -> Vec<Document> {
    (0..TEXTS.len() * VARIANTS)
        .map(|i| {
            Document::from([
                ("_id", Value::string(format!("{run}-{i}"))),
                (
                    "text",
                    Value::string(format!("{} {}", TEXTS[i % TEXTS.len()], i / TEXTS.len())),
                ),
                ("title", Value::string(run)),
                (
                    "url",
                    Value::string(format!("https://example.com/{run}/{i}")),
                ),
                ("date", Value::i64(20260101 + i as i64)),
            ])
        })
        .collect()
}

/// Runs `query` on every partition of the web collection at default consistency.
async fn in_partitions(owner: &Client, query: Query) -> Vec<Vec<Document>> {
    let partitions: Vec<_> = owner
        .collection(COLLECTION)
        .list_partitions(None)
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();

    let mut results = vec![];
    for p in partitions {
        let docs = owner
            .collection(COLLECTION)
            .partition(&p.name)
            .query(query.clone(), None, None)
            .await
            .unwrap_or_else(|e| panic!("query {}: {e:?}", p.name));
        results.push(docs);
    }

    results
}

#[rstest]
#[case::without_ranks(false)]
#[case::mixed_ranks(true)]
#[tokio::test]
async fn ingest_and_search(#[case] with_ranks: bool) {
    let owner = owner();

    let run = Uuid::new_v4().simple().to_string();
    let mut docs = docs(&run);
    let bonuses: HashMap<_, _> = docs
        .iter_mut()
        .enumerate()
        .map(|(i, doc)| {
            let (rank, bonus) = if with_ranks {
                match i / TEXTS.len() {
                    0 => (None, 0.0),
                    1 => (Some(Value::null()), 0.0),
                    2 => (Some(Value::f32(0.0)), 0.0),
                    3 => (Some(Value::f32(10_000_000.0)), 1.0),
                    _ => (Some(Value::f64(20_000_000.0)), 4.0 / 3.0),
                }
            } else {
                (None, 0.0)
            };

            if let Some(rank) = rank {
                doc.fields.insert("domain_rank".into(), rank);
            }

            (doc.id().unwrap().to_string(), bonus)
        })
        .collect();
    let in_run = || field("title").eq(Value::string(&run));
    owner.web(None).ingest(docs.clone()).await.unwrap();

    // Search reads at default consistency, so wait until the router's WAL tail has every run
    // document.
    let deadline = Instant::now() + Duration::from_secs(120);
    let placed = loop {
        let query = filter(in_run())
            .select([("title", field("title"))])
            .limit(100);
        let partitions = in_partitions(&owner, query).await;
        let occupied = partitions.iter().filter(|docs| !docs.is_empty()).count();
        let placed = partitions.concat();

        if placed.len() == docs.len() {
            assert!(occupied > 1, "fixture must exercise multiple partitions");
            break placed;
        }

        assert!(
            Instant::now() < deadline,
            "{} of {} placed",
            placed.len(),
            docs.len()
        );
        sleep(Duration::from_secs(1)).await;
    };

    // One partition per document, its `_id` prefixed with a sort key.
    let mut ids = vec![];
    for doc in &placed {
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
        let results = owner.web(None).search(queries, K).await.unwrap();
        assert_eq!(results.len(), TEXTS.len());

        for (text, got) in TEXTS.iter().zip(&results) {
            // Reference: every matching run document scored through the ordinary SDK.
            let query = select([("score", fns::semantic_similarity("text", *text))])
                .filter(filter.clone())
                .sort((field("score"), SortOrder::Desc))
                .limit(100);
            let want: HashMap<String, f64> = in_partitions(&owner, query)
                .await
                .concat()
                .iter()
                .map(|d| {
                    let id = d.id().unwrap();
                    let (_, original) = id.split_once('#').unwrap();
                    (
                        id.to_string(),
                        f64::from(d.fields["score"].as_f32().unwrap()) + bonuses[original],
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
    let results = owner
        .web(None)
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

#[tokio::test]
async fn ingest_rejects_oversized_partition() {
    let owner = owner();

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

    let err = owner.web(None).ingest(docs).await.unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
}

#[rstest]
#[case::one_query(1, 1, true)]
#[case::ten_queries_k10(10, 10, true)]
#[case::no_queries(0, 1, false)]
#[case::eleven_queries(11, 1, false)]
#[case::k_zero(1, 0, false)]
#[case::k_eleven(1, 11, false)]
#[tokio::test]
async fn search_bounds(#[case] queries: usize, #[case] k: u32, #[case] ok: bool) {
    let owner = owner();

    let result = owner.web(None).search(vec!["llm".into(); queries], k).await;
    match (ok, result) {
        (true, Ok(results)) => assert_eq!(results.len(), queries),
        (false, Err(Error::InvalidArgument(_))) => {}
        (_, result) => panic!("expected ok={ok}, got {result:?}"),
    }
}

#[rstest]
#[case::at_limit(4096, true)]
#[case::over_limit(4097, false)]
#[tokio::test]
async fn search_text_length(#[case] len: usize, #[case] ok: bool) {
    let owner = owner();

    let result = owner.web(None).search(vec!["a".repeat(len)], 1).await;
    match (ok, result) {
        (true, Ok(_)) | (false, Err(Error::InvalidArgument(_))) => {}
        (_, result) => panic!("expected ok={ok}, got {result:?}"),
    }
}

#[tokio::test]
async fn search_rejects_invalid_query() {
    let owner = owner();

    let err = owner
        .web(None)
        .search(vec!["llm".into(), "llm nope:x".into()], 1)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::InvalidArgument(m) if m.starts_with("queries[1]: ")),
        "{err:?}"
    );
}

#[rstest]
#[case::default_collection(None)]
#[case::pinned_collection(Some(COLLECTION))]
#[tokio::test]
async fn customer_searches_but_cannot_ingest(#[case] collection: Option<&str>) {
    let customer = client("TOPK_API_KEY", &[]);

    customer
        .web(collection)
        .search(vec!["llm".into()], 1)
        .await
        .unwrap();

    let run = Uuid::new_v4().simple().to_string();
    let err = customer
        .web(collection)
        .ingest(docs(&run))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::Unexpected(s) if s.code() == tonic::Code::Unimplemented),
        "{err:?}"
    );
}

#[tokio::test]
async fn forged_web_origin_is_rejected() {
    let owner = client(
        "TOPK_WEB_OWNER_API_KEY",
        &[("x-topk-request-origin", "web")],
    );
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

#[rstest]
#[case::ingest_missing(false)]
#[case::search_missing(true)]
#[tokio::test]
async fn missing_web_collection_is_not_default(#[case] search: bool) {
    let owner = owner();
    let collection = format!("missing-{}", Uuid::new_v4().simple());
    let web = owner.web(Some(&collection));

    let error = if search {
        web.search(vec!["llm".into()], 1).await.map(|_| ())
    } else {
        web.ingest(vec![]).await
    }
    .unwrap_err();

    assert!(matches!(error, Error::NotFound), "{error:?}");
}

#[tokio::test]
async fn ingest_rejects_explicit_partition() {
    let owner = client("TOPK_WEB_OWNER_API_KEY", &[("x-topk-partition", "manual")]);

    let error = owner
        .web(Some(COLLECTION))
        .ingest(vec![])
        .await
        .unwrap_err();

    assert!(matches!(error, Error::InvalidArgument(_)), "{error:?}");
}
