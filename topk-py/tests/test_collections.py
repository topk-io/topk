from typing import Literal

import pytest
from topk_sdk import error
from topk_sdk.schema import (
    image,
    keyword_index,
    matrix,
    multi_vector_index,
    ngram_index,
    semantic_index,
    text,
    vector_index,
)

from . import ProjectContext


def test_list_collections(ctx: ProjectContext):
    c = ctx.client.collections().create(ctx.scope("test"), schema={})
    response = list(ctx.client.collections().list())
    assert c in response


def test_list_collections_with_prefix(ctx: ProjectContext):
    names = [ctx.scope(name) for name in ["a", "ab", "b"]]
    for name in names:
        ctx.client.collections().create(name, schema={})

    for prefix, expected in [(ctx.scope_prefix, names), (ctx.scope("a"), names[:2])]:
        collections = list(ctx.client.collections().list(prefix=prefix))
        assert [c.name for c in collections] == expected


def test_list_collections_with_invalid_prefix(ctx: ProjectContext):
    with pytest.raises(error.InvalidArgumentError):
        list(ctx.client.collections().list(prefix="-books"))


def test_create_collection(ctx: ProjectContext):
    c = ctx.client.collections().create(ctx.scope("test"), schema={})
    collections = list(ctx.client.collections().list())
    assert c in collections


def test_collection_schema_with_exact_keyword_index_round_trip(ctx: ProjectContext):
    schema = {"title": text().required().index(keyword_index(type="exact"))}

    created = ctx.client.collections().create(ctx.scope("test"), schema=schema)
    fetched = ctx.client.collections().get(created.name)
    collections = list(ctx.client.collections().list())
    listed = next(c for c in collections if c.name == created.name)

    assert created.schema["title"] == schema["title"]
    assert fetched.schema["title"] == schema["title"]
    assert listed.schema["title"] == schema["title"]


def test_collection_schema_with_ngram_index_round_trip(ctx: ProjectContext):
    schema = {"title": text().required().index(ngram_index())}

    created = ctx.client.collections().create(ctx.scope("test"), schema=schema)
    fetched = ctx.client.collections().get(created.name)
    collections = list(ctx.client.collections().list())
    listed = next(c for c in collections if c.name == created.name)

    assert created.schema["title"] == schema["title"]
    assert fetched.schema["title"] == schema["title"]
    assert listed.schema["title"] == schema["title"]


@pytest.mark.parametrize("inverted_index", [None, "keyword", "ngram", "none"])
def test_collection_schema_with_semantic_inverted_index_round_trip(
    ctx: ProjectContext, inverted_index: Literal["keyword", "ngram", "none"] | None
):
    schema = {"title": text().index(semantic_index(inverted_index=inverted_index))}

    created = ctx.client.collections().create(ctx.scope("test"), schema=schema)
    fetched = ctx.client.collections().get(created.name)

    assert created.schema["title"] == schema["title"]
    assert fetched.schema["title"] == schema["title"]


@pytest.mark.parametrize("inverted_index", ["keyword", "ngram"])
def test_semantic_inverted_index_on_image(
    ctx: ProjectContext, inverted_index: Literal["keyword", "ngram"]
):
    with pytest.raises(error.SchemaValidationError) as exc_info:
        ctx.client.collections().create(
            ctx.scope("test"),
            schema={"cover": image().index(semantic_index(inverted_index=inverted_index))},
        )
    assert 'InvalidSemanticIndex { field: "cover"' in str(exc_info.value)


def test_create_duplicate_collection(ctx: ProjectContext):
    ctx.client.collections().create(ctx.scope("test"), schema={})

    with pytest.raises(error.CollectionAlreadyExistsError):
        ctx.client.collections().create(ctx.scope("test"), schema={})


def test_delete_non_existent_collection(ctx: ProjectContext):
    with pytest.raises(error.CollectionNotFoundError):
        ctx.client.collections().delete(ctx.scope("test"))


def test_delete_collection(ctx: ProjectContext):
    c = ctx.client.collections().create(ctx.scope("test"), schema={})
    ctx.client.collections().delete(ctx.scope("test"))

    collections = list(ctx.client.collections().list())
    assert c not in collections


def test_get_collection(ctx: ProjectContext):
    # Test getting non-existent collection
    with pytest.raises(error.CollectionNotFoundError):
        ctx.client.collections().get(ctx.scope("test"))

    # Create collection
    c = ctx.client.collections().create(ctx.scope("test"), schema={})

    # Get collection
    collection = ctx.client.collections().get(ctx.scope("test"))
    assert collection == c


def test_matrix_schema(ctx: ProjectContext):
    matrix_value_types: list[tuple[str, str]] = [
        ("f32", "F32"),
        ("u8", "U8"),
        ("i8", "I8"),
        ("f16", "F16"),
        ("f8", "F8"),
    ]

    for value_type, expected_value_type in matrix_value_types:
        schema = {
            "token_embeddings": matrix(7, value_type).index(multi_vector_index("maxsim")),  # type: ignore
        }
        collection = ctx.client.collections().create(
            ctx.scope(f"test_matrix_{value_type}"), schema=schema
        )
        field_spec_str = str(collection.schema["token_embeddings"])
        assert "data_type: Matrix" in field_spec_str
        assert "dimension: 7" in field_spec_str
        assert f"value_type: {expected_value_type}" in field_spec_str
        assert "required: false" in field_spec_str
        assert "index: Some(MultiVectorIndex" in field_spec_str
        assert "metric: Maxsim" in field_spec_str


def test_incorrect_schema(ctx: ProjectContext):
    # Test that text field cannot have vector index
    with pytest.raises(error.SchemaValidationError) as exc_info:
        ctx.client.collections().create(
            ctx.scope("books"),
            schema={"name": text().index(vector_index(metric="cosine"))},
        )
    assert (
        'InvalidIndex { field: "name", index: "vector", data_type: "text" }'
        in str(exc_info.value)
    )
