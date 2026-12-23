use std::collections::HashMap;

use rstest::rstest;
use test_context::test_context;
use tonic::{Code, Status};
use topk_rs::client::MAX_CONCURRENT_STREAMS;
use topk_rs::proto::v1::data::stage::sort_stage::SortOrder;
use topk_rs::query::{field, filter, r#match};
use topk_rs::{Client, ClientConfig, Error};

mod utils;
use utils::ProjectTestContext;

#[tokio::test]
async fn test_invalid_api_key() {
    let host = std::env::var("TOPK_HOST").unwrap_or("topk.io".to_string());
    let region = std::env::var("TOPK_REGION").unwrap_or("elastica".to_string());
    let https = std::env::var("TOPK_HTTPS").unwrap_or("true".to_string()) == "true";

    let client = Client::new(
        ClientConfig::new("INVALID_API_KEY", region)
            .with_host(host)
            .with_https(https),
    );

    let response = client
        .collections()
        .list(None)
        .await
        .err()
        .expect("should not be able to list collections");

    assert!(matches!(response, Error::Unauthenticated(_)));
}

#[rstest]
#[case::authority_end("127.0.0.1:18080/")]
#[case::port("evil.example:443")]
#[case::userinfo("user@evil.example")]
#[case::dot("evil.example")]
#[case::query("elastica?")]
#[case::fragment("elastica#")]
#[case::whitespace("elastica ")]
#[case::empty("")]
fn test_invalid_region_is_rejected(#[case] region: &str) {
    let err = ClientConfig::new("api-key", region)
        .endpoint()
        .expect_err("region should be rejected");

    assert!(matches!(err, Error::InvalidArgument(_)), "{err}");
}

#[tokio::test]
async fn test_zero_connections_is_rejected() {
    let client = Client::new(ClientConfig::new("api-key", "elastica").with_connections(0));

    let err = client
        .collections()
        .get("books")
        .await
        .expect_err("a client without connections should be rejected");

    assert!(matches!(err, Error::InvalidArgument(_)), "{err}");
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_requests_spread_over_connections(ctx: &mut ProjectTestContext) {
    let name = ctx.wrap("spread");
    ctx.client
        .collections()
        .create(&name, HashMap::default(), None)
        .await
        .expect("could not create collection");
    let client = Client::new(ctx.client.config().clone().with_connections(2));
    let collections = client.collections();

    // More requests than the connections carry, so some wait in the client.
    let gets = (0..2 * MAX_CONCURRENT_STREAMS + 1).map(|_| collections.get(&name));
    let gets = futures::future::try_join_all(gets).await.unwrap();

    assert!(gets.iter().all(|collection| collection.name == name));
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_protobuf_recursion_limit_returns_invalid_argument(ctx: &mut ProjectTestContext) {
    // Build a deeply nested OR expression that exceeds protobuf recursion limit (100)
    let mut deep_expr = r#match("test", Some("field"), None, false);
    for i in 0..200 {
        deep_expr = deep_expr.or(r#match(&format!("term{}", i), Some("field"), None, false));
    }

    let err = ctx
        .client
        .collection("test")
        .query(
            filter(deep_expr)
                .sort([(field("id"), SortOrder::Asc)])
                .limit(10),
            None,
            None,
        )
        .await
        .expect_err("Query should fail due to protobuf recursion limit");

    assert!(
        matches!(err, Error::InvalidArgument(_) if err.to_string().contains("failed to decode Protobuf message")),
        "Expected InvalidArgument error with 'failed to decode Protobuf message', but got: {}",
        err
    );
}

#[rstest]
#[case::aborted(Code::Aborted, true)]
#[case::unknown_without_transport(Code::Unknown, false)]
fn status_retry_class(#[case] code: Code, #[case] retryable: bool) {
    let error = Error::from(Status::new(code, "test"));
    assert_eq!(error.is_retryable(), retryable, "{error:?}");
}
