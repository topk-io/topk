use test_context::test_context;
use topk_rs::{
    proto::v1::data::{stage::sort_stage::SortOrder, Value},
    query::{field, fns, r#match, select},
    Error,
};

mod utils;
use utils::dataset;
use utils::ProjectTestContext;

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_semantic_index_schema(ctx: &mut ProjectTestContext) {
    let collection = dataset::semantic::setup(ctx).await;

    for (field, _) in collection.schema.iter() {
        assert!(
            !field.starts_with("_"),
            "Schema contains reserved field: {}",
            field
        );
    }
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_semantic_index_write_docs(ctx: &mut ProjectTestContext) {
    let collection = dataset::semantic::setup(ctx).await;

    let result = ctx
        .client
        .collection(&collection.name)
        .count(None, None)
        .await
        .expect("could not query");

    assert_eq!(result, 10_u64);
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_semantic_index_query(ctx: &mut ProjectTestContext) {
    let collection = dataset::semantic::setup(ctx).await;

    let result = ctx
        .client
        .collection(&collection.name)
        .query(
            select([("sim", fns::semantic_similarity("title", "dummy"))])
                .sort((field("sim"), SortOrder::Asc))
                .limit(3),
            None,
            None,
        )
        .await
        .expect("could not query");

    assert_eq!(result.len(), 3);
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_semantic_index_query_with_text_filter(ctx: &mut ProjectTestContext) {
    let collection = dataset::semantic::setup(ctx).await;

    let result = ctx
        .client
        .collection(&collection.name)
        .query(
            select([("sim", fns::semantic_similarity("title", "dummy"))])
                .filter(r#match("love", Some("summary"), None, false))
                .sort((field("sim"), SortOrder::Asc))
                .limit(3),
            None,
            None,
        )
        .await
        .expect("could not query");

    assert_doc_ids!(result, ["gatsby", "pride"]);
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_semantic_index_query_with_missing_index(ctx: &mut ProjectTestContext) {
    let collection = dataset::semantic::setup(ctx).await;

    let err = ctx
        .client
        .collection(&collection.name)
        .query(
            select([("sim", fns::semantic_similarity("published_year", "dummy"))])
                .sort((field("sim"), SortOrder::Asc))
                .limit(3),
            None,
            None,
        )
        .await
        .expect_err("should not query");

    assert!(matches!(err, Error::InvalidArgument(_)));
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_semantic_index_query_document_similarity(ctx: &mut ProjectTestContext) {
    let collection = dataset::semantic::setup(ctx).await;

    let result = ctx
        .client
        .collection(&collection.name)
        .query(
            select([(
                "sim",
                fns::document_similarity("summary", "A story about love"),
            )])
            .sort((field("sim"), SortOrder::Desc))
            .limit(3),
            None,
            None,
        )
        .await
        .expect("could not query");

    assert_eq!(result.len(), 3);
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_semantic_index_query_document_similarity_with_image(ctx: &mut ProjectTestContext) {
    let collection = dataset::semantic::setup(ctx).await;

    let result = ctx
        .client
        .collection(&collection.name)
        .query(
            select([(
                "sim",
                fns::document_similarity(
                    "image",
                    Value::jpeg(include_bytes!("../../assets/test/img/cat.jpg").as_slice()),
                ),
            )])
            .sort((field("sim"), SortOrder::Desc))
            .limit(1),
            None,
            None,
        )
        .await
        .expect("could not query");

    // `mockingbird` stores the same image
    assert_doc_ids_ordered!(&result, ["mockingbird"]);
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_semantic_index_query_document_similarity_with_missing_index(
    ctx: &mut ProjectTestContext,
) {
    let collection = dataset::semantic::setup(ctx).await;

    let err = ctx
        .client
        .collection(&collection.name)
        .query(
            select([("sim", fns::document_similarity("published_year", "dummy"))])
                .sort((field("sim"), SortOrder::Desc))
                .limit(3),
            None,
            None,
        )
        .await
        .expect_err("should not query");

    assert!(matches!(err, Error::InvalidArgument(_)));
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_semantic_index_query_multiple_fields(ctx: &mut ProjectTestContext) {
    let collection = dataset::semantic::setup(ctx).await;

    let result = ctx
        .client
        .collection(&collection.name)
        .query(
            select([
                ("title_sim", fns::semantic_similarity("title", "dummy")),
                (
                    "summary_sim",
                    fns::semantic_similarity("summary", "love")
                        .with_objective("Find novels about romantic relationships."),
                ),
            ])
            .sort((field("title_sim").add(field("summary_sim")), SortOrder::Asc))
            .limit(5),
            None,
            None,
        )
        .await
        .expect("could not query");

    assert_eq!(result.len(), 5);
}

#[test_context(ProjectTestContext)]
#[tokio::test]
async fn test_semantic_index_query_image_field(ctx: &mut ProjectTestContext) {
    let collection = dataset::semantic::setup(ctx).await;

    let result = ctx
        .client
        .collection(&collection.name)
        .query(
            select([("image_sim", fns::semantic_similarity("image", "doggo"))])
                .sort((field("image_sim"), SortOrder::Desc))
                .limit(2),
            None,
            None,
        )
        .await
        .expect("could not query");

    assert_eq!(result.len(), 2);
}
