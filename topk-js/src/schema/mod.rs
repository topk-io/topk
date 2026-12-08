use std::collections::HashMap;

pub mod data_type;
pub mod field_index;
pub mod field_spec;

use data_type::DataType;
use field_index::{
    FieldIndex, InvertedIndexType, KeywordIndexType, MultiVectorDistanceMetric,
    MultiVectorQuantization, VectorDistanceMetric,
};
use field_spec::FieldSpec;
use napi_derive::napi;

use crate::schema::data_type::{ListValueType, MatrixValueType};

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `text` values.
///
/// Example:
///
/// ```javascript
/// import { text } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title: text()
/// });
/// ```
#[napi(namespace = "schema")]
pub fn text() -> FieldSpec {
    FieldSpec::create(DataType::Text)
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `int` values.
///
/// Example:
///
/// ```javascript
/// import { int } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   published_year: int()
/// });
/// ```
#[napi(namespace = "schema")]
pub fn int() -> FieldSpec {
    FieldSpec::create(DataType::Integer {})
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `float` values.
///
/// Example:
///
/// ```javascript
/// import { float } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   price: float()
/// });
/// ```
#[napi(namespace = "schema")]
pub fn float() -> FieldSpec {
    FieldSpec::create(DataType::Float {})
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `bool` values.
///
/// Example:
///
/// ```javascript
/// import { bool } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   is_published: bool()
/// });
/// ```
#[napi(namespace = "schema")]
pub fn bool() -> FieldSpec {
    FieldSpec::create(DataType::Boolean {})
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `struct` values.
///
/// Example:
///
/// ```javascript
/// import { struct, text, int } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   meta: struct({ author: text(), year: int() })
/// });
/// ```
#[napi(js_name = "struct", namespace = "schema")]
pub fn struct_(
    #[napi(ts_arg_type = "Record<string, SchemaFieldSpec>")] fields: HashMap<String, FieldSpec>,
) -> FieldSpec {
    FieldSpec::create(DataType::Struct { fields })
}

/// Options for vector field specifications.
///
/// This struct contains configuration options for vector fields,
/// including the required dimension parameter.
#[napi(object, namespace = "schema")]
pub struct VectorOptions {
    /// The dimension of the vector
    pub dimension: u32,
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `f8_vector` values.
///
/// Example:
///
/// ```javascript
/// import { f8Vector } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title_embedding: f8Vector({ dimension: 1536 })
/// });
/// ```
#[napi(namespace = "schema")]
pub fn f8_vector(options: VectorOptions) -> FieldSpec {
    FieldSpec::create(DataType::F8Vector {
        dimension: options.dimension,
    })
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `f16_vector` values.
///
/// Example:
///
/// ```javascript
/// import { f16Vector } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title_embedding: f16Vector({ dimension: 1536 })
/// });
/// ```
#[napi(namespace = "schema")]
pub fn f16_vector(options: VectorOptions) -> FieldSpec {
    FieldSpec::create(DataType::F16Vector {
        dimension: options.dimension,
    })
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `f32_vector` values.
///
/// Example:
///
/// ```javascript
/// import { f32Vector } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title_embedding: f32Vector({ dimension: 1536 })
/// });
/// ```
#[napi(namespace = "schema")]
pub fn f32_vector(options: VectorOptions) -> FieldSpec {
    FieldSpec::create(DataType::F32Vector {
        dimension: options.dimension,
    })
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `u8_vector` values.
///
/// Example:
///
/// ```javascript
/// import { u8Vector } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title_embedding: u8Vector({ dimension: 1536 })
/// });
/// ```
#[napi(namespace = "schema")]
pub fn u8_vector(options: VectorOptions) -> FieldSpec {
    FieldSpec::create(DataType::U8Vector {
        dimension: options.dimension,
    })
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `i8_vector` values.
///
/// Example:
///
/// ```javascript
/// import { i8Vector } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title_embedding: i8Vector({ dimension: 1536 })
/// });
/// ```
#[napi(namespace = "schema")]
pub fn i8_vector(options: VectorOptions) -> FieldSpec {
    FieldSpec::create(DataType::I8Vector {
        dimension: options.dimension,
    })
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `binary_vector` values.
///
/// Example:
///
/// ```javascript
/// import { binaryVector } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title_embedding: binaryVector({ dimension: 128 })
/// });
/// ```
#[napi(namespace = "schema")]
pub fn binary_vector(options: VectorOptions) -> FieldSpec {
    FieldSpec::create(DataType::BinaryVector {
        dimension: options.dimension,
    })
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `bytes` values.
///
/// Example:
///
/// ```javascript
/// import { bytes } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   image: bytes()
/// });
/// ```
#[napi(namespace = "schema")]
pub fn bytes() -> FieldSpec {
    FieldSpec::create(DataType::Bytes {})
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `timestamp` values.
///
/// Timestamps are stored as milliseconds since UNIX epoch.
///
/// When upserting timestamps, use:
/// - `Date` objects
/// - `number` — epoch milliseconds
///
/// Example:
///
/// ```javascript
/// import { timestamp } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   published_ts: timestamp()
/// });
/// ```
#[napi(namespace = "schema")]
pub fn timestamp() -> FieldSpec {
    FieldSpec::create(DataType::Timestamp)
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `image` values.
///
/// Images are stored as JPEG or PNG. When upserting images, use [`image()`](https://docs.topk.io/sdk/topk-js/data#image).
///
/// Example:
///
/// ```javascript
/// import { image, semanticIndex } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   cover: image().index(semanticIndex())
/// });
/// ```
#[napi(namespace = "schema")]
pub fn image() -> FieldSpec {
    FieldSpec::create(DataType::Image)
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `f32_sparse_vector` values.
///
/// Note: Sparse vectors use u32 dimension indices to support dictionaries of up to 2^32 - 1 terms.
///
/// Example:
///
/// ```javascript
/// import { f32SparseVector } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   sparse_field: f32SparseVector()
/// });
/// ```
#[napi(namespace = "schema")]
pub fn f32_sparse_vector() -> FieldSpec {
    FieldSpec::create(DataType::F32SparseVector {})
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `u8_sparse_vector` values.
///
/// Note: Sparse vectors use u32 dimension indices to support dictionaries of up to 2^32 - 1 terms.
///
/// Example:
///
/// ```javascript
/// import { u8SparseVector } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   sparse_field: u8SparseVector()
/// });
/// ```
#[napi(namespace = "schema")]
pub fn u8_sparse_vector() -> FieldSpec {
    FieldSpec::create(DataType::U8SparseVector {})
}

/// Options for vector index specifications.
///
/// This struct contains configuration options for vector indexes,
/// including the distance metric to use.
#[napi(object, namespace = "schema")]
pub struct VectorIndexOptions {
    /// The distance metric to use for vector similarity
    pub metric: VectorDistanceMetric,
}

/// Creates a [FieldIndex](https://docs.topk.io/sdk/topk-js/schema#FieldIndex) type for `vector_index` values.
///
/// Supported `metric`s:
/// - `euclidean` (not supported for sparse vectors)
/// - `cosine` (not supported for sparse vectors)
/// - `dot_product` (supported for dense and sparse vectors)
/// - `hamming` (only supported for binary_vector type)
///
/// Example:
///
/// ```javascript
/// import { f32Vector, vectorIndex } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title_embedding: f32Vector({ dimension: 1536 }).index(
///     vectorIndex({ metric: "cosine" })
///   )
/// });
/// ```
#[napi(namespace = "schema")]
pub fn vector_index(options: VectorIndexOptions) -> FieldIndex {
    FieldIndex::vector_index(options.metric)
}

/// Creates a [FieldIndex](https://docs.topk.io/sdk/topk-js/schema#FieldIndex) type for `keyword_index` values.
///
/// Supported `index_type`s:
/// - `text` (default) - text is tokenized before indexing
/// - `exact` - text is indexed as a single term
///
/// Example:
///
/// ```javascript
/// import { text, keywordIndex } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title: text().index(keywordIndex())
/// });
/// ```
///
/// Adding a keyword index allows you to perform keyword search on this field.
#[napi(namespace = "schema")]
pub fn keyword_index(index_type: Option<KeywordIndexType>) -> FieldIndex {
    FieldIndex::keyword_index(index_type.unwrap_or(KeywordIndexType::Text))
}

/// Options for semantic index specifications.
#[napi(object, namespace = "schema")]
pub struct SemanticIndexOptions {
    /// Inverted index built over the raw text: `keyword` (default), `ngram` or `none`
    pub inverted_index: Option<InvertedIndexType>,
}

/// Creates a [FieldIndex](https://docs.topk.io/sdk/topk-js/schema#FieldIndex) type for `semantic_index` values.
///
/// On text fields, `semanticIndex()` also builds an inverted index over the raw text:
/// - `keyword` (default) - supports BM25 keyword search
/// - `ngram` - accelerates `contains` and `regexp_match` filters
/// - `none` - no inverted index
///
/// Example:
///
/// ```javascript
/// import { text, semanticIndex } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title: text().index(semanticIndex()),
///   body: text().index(semanticIndex({ invertedIndex: "ngram" }))
/// });
/// ```
#[napi(namespace = "schema")]
pub fn semantic_index(options: Option<SemanticIndexOptions>) -> FieldIndex {
    FieldIndex::semantic_index(options.and_then(|o| o.inverted_index))
}

/// Creates a [FieldIndex](https://docs.topk.io/sdk/topk-js/schema#FieldIndex) type for `ngram_index` values.
///
/// Example:
///
/// ```javascript
/// import { text, ngramIndex } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   title: text().index(ngramIndex())
/// });
/// ```
#[napi(namespace = "schema")]
pub fn ngram_index() -> FieldIndex {
    FieldIndex::ngram_index()
}

/// Options for multi-vector index specifications.
///
/// This struct contains configuration options for multi-vector indexes,
/// including the distance metric to use.
#[napi(object, namespace = "schema")]
pub struct MultiVectorIndexOptions {
    /// The distance metric to use for multi-vector similarity
    pub metric: MultiVectorDistanceMetric,
    /// The quantization to use for multi-vector values
    pub quantization: Option<MultiVectorQuantization>,
    /// Width of the sparse projection
    pub width: Option<u32>,
    /// Top-k projected values to keep
    #[napi(js_name = "topK")]
    pub top_k: Option<u32>,
}

/// Creates a [FieldIndex](https://docs.topk.io/sdk/topk-js/schema#FieldIndex) type for `multi_vector_index` values.
///
/// Example:
///
/// ```javascript
/// import { matrix, multiVectorIndex } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   token_embeddings: matrix({ dimension: 7, valueType: "f32" }).index(
///     multiVectorIndex({ metric: "max_sim" })
///   )
/// });
/// ```
#[napi(namespace = "schema")]
pub fn multi_vector_index(options: MultiVectorIndexOptions) -> FieldIndex {
    FieldIndex::multi_vector_index(
        options.metric,
        options.quantization,
        options.width,
        options.top_k,
    )
}

/// Options for list field specifications.
///
/// This struct contains configuration options for list fields,
/// including the type of values the list can contain.
#[napi(object, namespace = "schema")]
pub struct ListOptions {
    /// The type of values the list can contain
    pub value_type: ListValueType,
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `list` values.
///
/// Example:
///
/// ```javascript
/// import { list } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   tags: list({ valueType: "text" })
/// });
/// ```
#[napi(namespace = "schema")]
pub fn list(options: ListOptions) -> FieldSpec {
    FieldSpec::create(DataType::List {
        value_type: options.value_type,
    })
}

/// Options for matrix field specifications.
///
/// This struct contains configuration options for matrix fields,
/// including the dimension and value type.
#[napi(object, namespace = "schema")]
pub struct MatrixOptions {
    /// The dimension (number of columns) of the matrix
    pub dimension: u32,
    /// The value type of the matrix elements
    pub value_type: MatrixValueType,
}

/// Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `matrix` values.
///
/// Example:
///
/// ```javascript
/// import { matrix } from "topk-js/schema";
///
/// await client.collections().create("books", {
///   token_embeddings: matrix({ dimension: 7, valueType: "f32" })
/// });
/// ```
#[napi(namespace = "schema")]
pub fn matrix(options: MatrixOptions) -> FieldSpec {
    FieldSpec::create(DataType::Matrix {
        dimension: options.dimension,
        value_type: options.value_type,
    })
}
