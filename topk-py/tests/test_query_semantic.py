from typing import Literal

import pytest
from topk_sdk import error
from topk_sdk.query import field, filter, fn, match, select
from topk_sdk.schema import semantic_index, text

from . import ProjectContext
from .utils import dataset


def test_semantic_index_schema(ctx: ProjectContext):
    collection = dataset.semantic.setup(ctx)

    for f in collection.schema:
        assert not f.startswith("_"), f"Schema contains reserved field: {field}"


def test_semantic_index_write_docs(ctx: ProjectContext):
    collection = dataset.semantic.setup(ctx)

    result = ctx.client.collection(collection.name).count()
    assert result == 10


def test_semantic_index_query(ctx: ProjectContext):
    collection = dataset.semantic.setup(ctx)

    result = ctx.client.collection(collection.name).query(
        select(sim=fn.semantic_similarity("title", "dummy")).topk(field("sim"), 3, True)
    )

    assert len(result) == 3


def test_semantic_index_query_document_similarity(ctx: ProjectContext):
    collection = dataset.semantic.setup(ctx)

    result = ctx.client.collection(collection.name).query(
        select(sim=fn.document_similarity("summary", "A story about love"))
        .sort(field("sim"), False)
        .limit(3)
    )

    assert len(result) == 3


def test_semantic_index_query_document_similarity_with_missing_index(
    ctx: ProjectContext,
):
    collection = dataset.semantic.setup(ctx)

    with pytest.raises(error.InvalidArgumentError):
        ctx.client.collection(collection.name).query(
            select(sim=fn.document_similarity("published_year", "dummy"))
            .sort(field("sim"), False)
            .limit(3)
        )


def test_semantic_index_query_with_text_filter(ctx: ProjectContext):
    collection = dataset.semantic.setup(ctx)

    result = ctx.client.collection(collection.name).query(
        select(sim=fn.semantic_similarity("title", "dummy"))
        .filter(match("love", "summary"))
        .topk(field("sim"), 3, True)
    )

    # order is not guaranteed, since we're using a "dummy" embedder
    assert {doc["_id"] for doc in result} == {"gatsby", "pride"}


def test_semantic_index_query_with_missing_index(ctx: ProjectContext):
    collection = dataset.semantic.setup(ctx)

    with pytest.raises(error.InvalidArgumentError):
        ctx.client.collection(collection.name).query(
            select(sim=fn.semantic_similarity("published_year", "dummy")).topk(
                field("sim"), 3, True
            )
        )


def test_semantic_index_query_multiple_fields(ctx: ProjectContext):
    collection = dataset.semantic.setup(ctx)

    result = ctx.client.collection(collection.name).query(
        select(
            title_sim=fn.semantic_similarity("title", "dummy"),
            summary_sim=fn.semantic_similarity("summary", "query"),
        ).topk(field("title_sim") + field("summary_sim"), 5, True)
    )

    assert len(result) == 5


def test_semantic_index_query_image_field(ctx: ProjectContext):
    collection = dataset.semantic.setup(ctx)

    result = ctx.client.collection(collection.name).query(
        select(image_sim=fn.semantic_similarity("image", "doggo"))
        .sort(field("image_sim"), False)
        .limit(2)
    )

    assert len(result) == 2


@pytest.mark.parametrize("inverted_index", ["ngram", "none"])
def test_semantic_index_without_keyword_index_rejects_text_query(
    ctx: ProjectContext, inverted_index: Literal["ngram", "none"]
):
    collection = ctx.client.collections().create(
        ctx.scope("semantic"),
        schema={"title": text().index(semantic_index(inverted_index=inverted_index))},
    )

    with pytest.raises(error.InvalidArgumentError):
        ctx.client.collection(collection.name).query(
            filter(match("love", "title")).limit(10)
        )
