use futures::TryStreamExt;
use test_context::AsyncTestContext;
use test_macros::rstest_ctx;
use uuid::Uuid;

use topk_rs::proto::v1::data::{ConsistencyLevel, Document, Value};
use topk_rs::query::{field, filter};
use topk_rs::{Client, ClientConfig, Error};

mod utils;
use utils::dataset::web_pages::{self, TEXTS};

/// Results per query.
const K: u32 = 3;

/// `client`'s project has `latest` with `partition_by` set and indexed documents to search.
/// Teardown deletes the documents of `web_pages::docs(run)`.
struct Ctx {
    client: Client,
    run: String,
}

impl Ctx {
    /// `client` sending `headers`.
    fn client_with(&self, headers: &[(&'static str, &str)]) -> Client {
        Client::new(
            self.client
                .config()
                .clone()
                .with_headers(headers.iter().map(|(k, v)| (*k, v.to_string()))),
        )
    }

    /// Ingests `web_pages::docs(run)` and returns them.
    async fn ingest(&self) -> Vec<Document> {
        let docs = web_pages::docs(&self.run);
        self.client
            .web("latest")
            .ingest(docs.clone())
            .await
            .unwrap();
        docs
    }

    /// This run's documents in each partition of the web collection.
    async fn run_docs(&self) -> Vec<(String, Vec<Document>)> {
        let partitions: Vec<_> = self
            .client
            .collection("latest")
            .list_partitions(None)
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();

        let query = filter(field("title").eq(Value::string(&self.run)))
            .select([("title", field("title"))])
            .limit(100);

        let mut results = vec![];
        for p in partitions {
            let docs = self
                .client
                .collection("latest")
                .partition(&p.name)
                .query(query.clone(), None, Some(ConsistencyLevel::Strong))
                .await
                .unwrap();
            results.push((p.name, docs));
        }

        results
    }
}

impl AsyncTestContext for Ctx {
    async fn setup() -> Self {
        let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} not set"));

        let client = Client::new(
            ClientConfig::new(env("TOPK_API_KEY"), env("TOPK_REGION"))
                .with_host(env("TOPK_HOST"))
                .with_https(env("TOPK_HTTPS") == "true"),
        );

        let partitions: Vec<_> = client
            .collection("latest")
            .list_partitions(None)
            .await
            .unwrap_or_else(|e| panic!("expected `latest` to exist: {e:?}"))
            .try_collect()
            .await
            .unwrap();

        let mut indexed = false;
        for p in partitions {
            let count = client
                .collection("latest")
                .partition(&p.name)
                .count(None, Some(ConsistencyLevel::Indexed))
                .await
                .unwrap();
            indexed = count > 0;
            if indexed {
                break;
            }
        }
        assert!(indexed, "expected `latest` to have indexed documents");

        Self {
            client,
            run: Uuid::new_v4().simple().to_string(),
        }
    }

    async fn teardown(self) {
        for (partition, docs) in self.run_docs().await {
            if docs.is_empty() {
                continue;
            }

            let ids: Vec<String> = docs.iter().map(|d| d.id().unwrap().to_string()).collect();
            self.client
                .collection("latest")
                .partition(&partition)
                .delete(ids)
                .await
                .unwrap();
        }
    }
}

#[rstest_ctx(Ctx)]
#[ignore = "needs the seeded web collection"]
async fn ingest_assigns_partitions(ctx: &Ctx) {
    let docs = ctx.ingest().await;

    let partitions = ctx.run_docs().await;
    assert!(
        partitions
            .iter()
            .filter(|(_, docs)| !docs.is_empty())
            .count()
            > 1,
        "fixture must exercise multiple partitions"
    );

    // Each document lands once, its `_id` prefixed with a sort key: `s3#{run}-0`.
    let ids: Vec<String> = partitions
        .iter()
        .flat_map(|(_, docs)| docs)
        .map(|doc| doc.id().unwrap().split_once('#').unwrap().1.to_string())
        .collect();
    assert_eq!(ids.len(), docs.len());
    assert_doc_ids!(docs, ids);
}

#[rstest_ctx(Ctx)]
#[case::text_only("", |_| true)]
#[case::date_filters(" date:>=20260107 -date:20260113", |date| date >= 20260107 && date != 20260113)]
#[ignore = "needs the seeded web collection"]
async fn search(ctx: &Ctx, #[case] filters: &str, #[case] matches: fn(i64) -> bool) {
    let queries = TEXTS
        .iter()
        .map(|text| format!("{text}{filters}"))
        .collect();
    let results = ctx.client.web("latest").search(queries, K).await.unwrap();

    // Each query returns K documents that pass its filters.
    assert_eq!(results.len(), TEXTS.len());
    for docs in &results {
        assert_eq!(docs.len(), K as usize, "{docs:?}");
        assert_fields!(docs, ["_id", "score", "text", "url", "title", "date"]);
        for doc in docs {
            assert!(matches(doc.fields["date"].as_i64().unwrap()), "{doc:?}");
        }
    }
}

#[rstest_ctx(Ctx)]
#[ignore = "needs the seeded web collection"]
async fn search_keeps_query_order(ctx: &Ctx) {
    let query = TEXTS[0].to_string();
    let missing = format!("{} title:{}", TEXTS[1], Uuid::new_v4().simple());
    let results = ctx
        .client
        .web("latest")
        .search(vec![query.clone(), missing, query], K)
        .await
        .unwrap();

    assert_eq!(results.len(), 3);
    assert!(!results[0].is_empty());
    assert!(results[1].is_empty());
    assert_eq!(results[0], results[2]);
}

#[rstest_ctx(Ctx)]
#[case::one_query(vec!["llm".into()], 1, None)]
#[case::ten_queries_k10(vec!["llm".into(); 10], 10, None)]
#[case::max_length(vec!["a".repeat(4096)], 1, None)]
#[case::no_queries(vec![], 1, Some("queries: "))]
#[case::eleven_queries(vec!["llm".into(); 11], 1, Some("queries: "))]
#[case::k_zero(vec!["llm".into()], 0, Some("k: "))]
#[case::k_eleven(vec!["llm".into()], 11, Some("k: "))]
#[case::over_length(vec!["a".repeat(4097)], 1, Some("queries[0]: query exceeds"))]
#[case::invalid_query(vec!["llm".into(), "llm nope:x".into()], 1, Some("queries[1]: "))]
#[ignore = "needs the seeded web collection"]
async fn search_validates(
    ctx: &Ctx,
    #[case] queries: Vec<String>,
    #[case] k: u32,
    #[case] error: Option<&str>,
) {
    let n = queries.len();
    match (ctx.client.web("latest").search(queries, k).await, error) {
        (Ok(results), None) => assert_eq!(results.len(), n),
        (Err(Error::InvalidArgument(m)), Some(prefix)) => assert!(m.starts_with(prefix), "{m}"),
        (result, _) => panic!("expected {error:?}, got {result:?}"),
    }
}

#[rstest_ctx(Ctx)]
#[case::explicit_partition(&[("x-topk-partition", "manual")], vec![])]
// Identical texts get one assignment, so every document lands in one partition: ~36 MB of text
// embeds to ~200 MB with the fake model, above a writer's request limit (buffer × 1.1).
#[case::oversized_partition(&[], (0..9000).map(|i| Document::from([("_id", Value::string(format!("big-{i}"))), ("text", Value::string("lorem ipsum ".repeat(333)))])).collect())]
#[ignore = "needs the seeded web collection"]
async fn ingest_rejects(
    ctx: &Ctx,
    #[case] headers: &[(&'static str, &str)],
    #[case] docs: Vec<Document>,
) {
    let err = ctx
        .client_with(headers)
        .web("latest")
        .ingest(docs)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
}

#[rstest_ctx(Ctx)]
#[ignore = "needs the seeded web collection"]
async fn forged_web_origin_is_rejected(ctx: &Ctx) {
    let doc = Document::from([
        ("_id", Value::string(&ctx.run)),
        ("text", Value::string(TEXTS[0])),
        ("_embedding.text", Value::string("forged")),
    ]);

    let err = ctx
        .client_with(&[("x-topk-request-origin", "web")])
        .collection("latest")
        .partition("p0")
        .upsert(vec![doc])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
}

#[rstest_ctx(Ctx)]
#[case::missing_ingest(false)]
#[case::missing_search(true)]
#[ignore = "needs the seeded web collection"]
async fn unknown_collection_is_not_found(ctx: &Ctx, #[case] search: bool) {
    let web = ctx.client.web(format!("missing-{}", ctx.run));

    let err = match search {
        true => web.search(vec!["llm".into()], 1).await.map(|_| ()),
        false => web.ingest(vec![]).await,
    }
    .unwrap_err();
    assert!(matches!(err, Error::NotFound), "{err:?}");
}
