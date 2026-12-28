import builtins
import typing

class FieldIndex:
    """
    *Internal*

    Instances of the `FieldIndex` class represents a field index created by [`vector_index`](#vector-index), [`keyword_index`](#keyword-index), [`semantic_index`](#semantic-index), [`ngram_index`](#ngram-index), or [`multi_vector_index`](#multi-vector-index) functions.
    """

    ...

class FieldSpec:
    """
    *Internal*

    Instances of the `FieldSpec` class represents a field specification created by [`text`](#text), [`int`](#int), [`float`](#float), [`bool`](#bool), [`f32_vector`](#f32-vector), [`u8_vector`](#u8-vector), [`i8_vector`](#i8-vector), [`binary_vector`](#binary-vector), [`f32_sparse_vector`](#f32-sparse-vector), [`u8_sparse_vector`](#u8-sparse-vector), [`bytes`](#bytes), [`timestamp`](#timestamp), [`image`](#image), [`list`](#list), [`struct`](#struct), or [`matrix`](#matrix) functions.
    """

    def required(self) -> FieldSpec:
        """
        Mark a field as required. All fields are optional by default.

        Example:

        ```python
        from topk_sdk.schema import text

        client.collections().create("books", schema={
            "title": text().required()
        })
        ```
        """
        ...
    def optional(self) -> FieldSpec: ...
    def index(self, index: FieldIndex) -> FieldSpec:
        """
        Create an index on a field.

        Example:

        ```python
        from topk_sdk.schema import text, keyword_index

        client.collections().create("books", schema={
            "title": text().index(keyword_index())
        })
        ```
        """
        ...

SchemaFieldSpec = typing.Union[FieldSpec, typing.Mapping[builtins.str, "SchemaFieldSpec"]]

# data types
def text() -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `text` values.

    Example:

    ```python
    from topk_sdk.schema import text

    client.collections().create("books", schema={
        "title": text()
    })
    ```
    """
    ...

def int() -> FieldSpec:
    """
    Create an integer field specification.
    """
    ...

def float() -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `float` values.

    Example:

    ```python
    from topk_sdk.schema import float

    client.collections().create("books", schema={
        "price": float()
    })
    ```
    """
    ...

def bool() -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `bool` values.

    Example:

    ```python
    from topk_sdk.schema import bool

    client.collections().create("books", schema={
        "is_published": bool()
    })
    ```
    """
    ...

def f8_vector(dimension: builtins.int) -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `f8_vector` values.

    Example:

    ```python
    from topk_sdk.schema import f8_vector

    client.collections().create("books", schema={
        "title_embedding": f8_vector(dimension=1536)
    })
    ```
    """
    ...

def f16_vector(dimension: builtins.int) -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `f16_vector` values.

    Example:

    ```python
    from topk_sdk.schema import f16_vector

    client.collections().create("books", schema={
        "title_embedding": f16_vector(dimension=1536)
    })
    ```
    """
    ...

def f32_vector(dimension: builtins.int) -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `f32_vector` values.

    Example:

    ```python
    from topk_sdk.schema import f32_vector

    client.collections().create("books", schema={
        "title_embedding": f32_vector(dimension=1536)
    })
    ```
    """
    ...

def u8_vector(dimension: builtins.int) -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `u8_vector` values.

    Example:

    ```python
    from topk_sdk.schema import u8_vector

    client.collections().create("books", schema={
        "title_embedding": u8_vector(dimension=1536)
    })
    ```
    """
    ...

def i8_vector(dimension: builtins.int) -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `i8_vector` values.

    Example:

    ```python
    from topk_sdk.schema import i8_vector

    client.collections().create("books", schema={
        "title_embedding": i8_vector(dimension=1536)
    })
    ```
    """
    ...

def binary_vector(dimension: builtins.int) -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `binary_vector` values.

    Example:

    ```python
    from topk_sdk.schema import binary_vector

    client.collections().create("books", schema={
        "title_embedding": binary_vector(dimension=128)
    })
    ```
    """
    ...

def f32_sparse_vector() -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `f32_sparse_vector` values.

    Note: Sparse vectors use u32 dimension indices to support dictionaries of up to 2^32 - 1 terms.

    Example:

    ```python
    from topk_sdk.schema import f32_sparse_vector

    client.collections().create("books", schema={
        "sparse_field": f32_sparse_vector()
    })
    ```
    """
    ...

def u8_sparse_vector() -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `u8_sparse_vector` values.

    Note: Sparse vectors use u32 dimension indices to support dictionaries of up to 2^32 - 1 terms.

    Example:

    ```python
    from topk_sdk.schema import u8_sparse_vector

    client.collections().create("books", schema={
        "sparse_field": u8_sparse_vector()
    })
    ```
    """
    ...

def bytes() -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `bytes` values.

    Example:

    ```python
    from topk_sdk.schema import bytes

    client.collections().create("books", schema={
        "image": bytes()
    })
    ```
    """
    ...

def timestamp() -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `timestamp` values.

    Timestamps are stored as milliseconds since UNIX epoch.

    When upserting timestamps, use:
    - ``datetime.datetime`` — timezone-aware datetime (timezone-naive datetimes are not supported)
    - ``datetime.date`` — date (padded to midnight UTC)
    - ``int`` — epoch milliseconds

    Example:

    ```python
    from topk_sdk.schema import timestamp

    client.collections().create("books", schema={
        "published_ts": timestamp()
    })
    ```
    """
    ...

def image() -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `image` values.

    Images are stored as JPEG or PNG.

    When upserting images, use:
    - ``PIL.Image.Image`` — images decoded from JPEG are kept as JPEG, everything else is encoded as PNG
    - [`image()`](https://docs.topk.io/sdk/topk-py/data#image) — encoded JPEG or PNG bytes

    Example:

    ```python
    from topk_sdk.schema import image, semantic_index

    client.collections().create("books", schema={
        "cover": image().index(semantic_index())
    })
    ```
    """
    ...

def list(value_type: typing.Literal["text", "integer", "float"]) -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `list` values.

    Example:

    ```python
    from topk_sdk.schema import list

    client.collections().create("books", schema={
        "tags": list(value_type="text")
    })
    ```
    """
    ...

def struct(fields: typing.Mapping[builtins.str, SchemaFieldSpec]) -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `struct` values.

    Example:

    ```python
    from topk_sdk.schema import int, struct, text

    client.collections().create("books", schema={
        "meta": struct({"author": text(), "year": int()})
    })
    ```
    """
    ...

def matrix(
    dimension: builtins.int, value_type: typing.Literal["f32", "f16", "f8", "u8", "i8"]
) -> FieldSpec:
    """
    Create a [FieldSpec](https://docs.topk.io/sdk/topk-py/schema#FieldSpec) type for `matrix` values.

    Supported `value_type`s:
    - `f32`
    - `f16`
    - `f8`
    - `u8`
    - `i8`

    Example:

    ```python
    from topk_sdk.schema import matrix

    client.collections().create("books", schema={
        "title_embedding": matrix(dimension=1536, value_type="f32")
    })
    ```
    """
    ...

# indexes
def vector_index(
    metric: typing.Literal["cosine", "euclidean", "dot_product", "hamming"],
) -> FieldIndex:
    """
    Create a [FieldIndex](https://docs.topk.io/sdk/topk-py/schema#FieldIndex) type for `vector_index` values.

    Supported `metric`s:
    - `euclidean` (only dense vectors)
    - `cosine` (only dense vectors)
    - `dot_product` (dense and sparse vectors)
    - `hamming` (only binary vectors)

    Example:

    ```python
    from topk_sdk.schema import f32_vector, vector_index

    client.collections().create("books", schema={
        "title_embedding": f32_vector(dimension=1536).index(vector_index(metric="cosine"))
    })
    ```
    """
    ...

def keyword_index(type: typing.Literal["text", "exact"] = "text") -> FieldIndex:
    """
    Create a [FieldIndex](https://docs.topk.io/sdk/topk-py/schema#FieldIndex) type for `keyword_index` values.

    Supported index `type`s:
    - `text` (default) - text is tokenized before indexing
    - `exact` - text is indexed as a single term

    Example:

    ```python
    from topk_sdk.schema import text, keyword_index

    client.collections().create("books", schema={
        "title": text().index(keyword_index())
    })
    ```
    """
    ...

def semantic_index(
    inverted_index: typing.Optional[typing.Literal["keyword", "ngram", "none"]] = None,
) -> FieldIndex:
    """
    Create a [FieldIndex](https://docs.topk.io/sdk/topk-py/schema#FieldIndex) type for `semantic_index` values.

    On text fields, `semantic_index()` also builds an inverted index over the raw text:
    - `keyword` (default) - supports BM25 keyword search
    - `ngram` - accelerates `contains` and `regexp_match` filters
    - `none` - no inverted index

    Example:

    ```python
    from topk_sdk.schema import text, semantic_index

    client.collections().create("books", schema={
        "title": text().index(semantic_index()),
        "body": text().index(semantic_index(inverted_index="ngram")),
    })
    ```
    """
    ...

def ngram_index() -> FieldIndex:
    """
    Create a [FieldIndex](https://docs.topk.io/sdk/topk-py/schema#FieldIndex) type for `ngram_index` values.

    Example:

    ```python
    from topk_sdk.schema import text, ngram_index

    client.collections().create("books", schema={
        "title": text().index(ngram_index())
    })
    ```
    """
    ...

def multi_vector_index(
    metric: typing.Literal["maxsim"],
    quantization: typing.Optional[typing.Literal["1bit", "2bit", "scalar"]] = None,
    width: typing.Optional[builtins.int] = None,
    top_k: typing.Optional[builtins.int] = None,
) -> FieldIndex:
    """
    Create a [FieldIndex](https://docs.topk.io/sdk/topk-py/schema#FieldIndex) type for `multi_vector_index` values.

    Supported `metric`s:
    - `maxsim`

    Example:

    ```python
    from topk_sdk.schema import matrix, multi_vector_index

    client.collections().create("books", schema={
        "title_embedding": matrix(dimension=1536, value_type="f32").index(multi_vector_index(metric="maxsim"))
    })
    ```
    """
    ...
