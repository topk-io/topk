# topk-es

TopK exposes an Elasticsearch-compatible HTTP endpoint. You can use Elasticsearch clients
to create collections, index documents, and run queries.

## Setup

Connect to `https://<region>.es.topk.io`. Send your TopK API key in the `Authorization`
header using the `ApiKey` scheme.

> [!TIP]
> Find your [region](https://docs.topk.io/regions) and get an [API key](https://console.topk.io/api-key).

To connect from Python, install the client with `pip install "elasticsearch>=8,<9"`.
Replace `aws-us-east-1-elastica` with your region.

```python
from getpass import getpass

from elasticsearch import Elasticsearch

es = Elasticsearch(
    "https://aws-us-east-1-elastica.es.topk.io",
    api_key=getpass("TopK API key: "),
)
print(es.info())
```

## Quick Start

Create a `books` index, add two books, and search by title and publication date.
Use `Content-Type: application/json` for JSON requests and `application/x-ndjson` for bulk writes.

### Create an index

Each Elasticsearch index maps to a TopK collection. Use `mappings` to define the fields
you want to search.

`PUT /books`

```json
{
  "mappings": {
    "properties": {
      "title": { "type": "text" },
      "author": { "type": "keyword" },
      "published": { "type": "date" },
      "rating": { "type": "float" },
      "in_print": { "type": "boolean" },
      "summary": { "type": "semantic_text" },
      "embedding": { "type": "dense_vector", "dims": 4, "similarity": "cosine" },
      "features": { "type": "sparse_vector" }
    }
  }
}
```

### Add documents

Use `_bulk` to index both books in one request. Set `refresh=wait_for` so you can
search them as soon as the request returns.

Give each action an `_id`. Put the action and document on separate lines and end
the request with a newline.

`POST /books/_bulk?refresh=wait_for`

```ndjson
{"index":{"_id":"mockingbird"}}
{"title":"To Kill a Mockingbird","author":"Lee","published":"1960-07-11","rating":4.3,"in_print":true,"summary":"A lawyer defends a man falsely accused of a crime.","embedding":[1.0,0.0,0.0,0.0],"features":{"0":1.0}}
{"index":{"_id":"gatsby"}}
{"title":"The Great Gatsby","author":"Fitzgerald","published":"1925-04-10","rating":3.9,"in_print":true,"summary":"A wealthy man hosts parties hoping to reunite with a former love.","embedding":[0.9,0.1,0.0,0.0],"features":{"1":0.8}}
```

> [!IMPORTANT]
> A bulk request can succeed even if individual writes fail. If `errors` is `true`,
> check `items` to see which writes failed.

### Search

Find books published since 1950 with “mockingbird” in the title.

`POST /books/_search`

```json
{
  "query": {
    "bool": {
      "must": [{ "match": { "title": "mockingbird" } }],
      "filter": [{ "range": { "published": { "gte": "1950-01-01" } } }]
    }
  },
  "_source": ["title", "author"]
}
```

The query returns the title and author of *To Kill a Mockingbird*.

## Endpoints

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/`, `/_license` | Read server or license information. |
| `PUT` | `/<index>` | Create an index with mappings. |
| `GET`, `HEAD`, `DELETE` | `/<index>` | Get index details, check whether an index exists, or delete it. |
| `GET` | `/<index>/_mapping` | Read field mappings. |
| `GET`, `POST` | `/<index>/_field_caps` | Read field capabilities. |
| `GET`, `POST` | `/_resolve/index/<pattern>` | Resolve an exact name or `*` for all indexes. |
| `PUT`, `POST` | `/<index>/_doc/<id>`, `/<index>/_create/<id>` | Write or replace a document. |
| `GET`, `DELETE` | `/<index>/_doc/<id>` | Read or delete a document. |
| `GET` | `/<index>/_source/<id>` | Read the document source. |
| `PUT`, `POST` | `/_bulk`, `/<index>/_bulk` | Run `index`, `update`, and `delete` actions. |
| `GET`, `POST` | `/<index>/_search`, `/<index>/_count` | Search or count matching documents. |
| `GET`, `POST` | `/_msearch`, `/<index>/_msearch` | Run multiple searches using newline-delimited JSON. |
| `GET`, `POST` | `/_mget`, `/<index>/_mget` | Read multiple documents by ID. |
| `GET`, `POST` | `/<index>/_refresh` | Acknowledge a refresh request. |

If you send a bulk request to `/_bulk`, include `_index` in each action.

> [!WARNING]
> Both `_doc/<id>` and `_create/<id>` can overwrite an existing document.
> Bulk `create` always returns an item error. Use `index` to insert or replace a document.

### Read after a write

By default, new documents may take a moment to appear in search results.
To include the latest changes in your next query, choose when to wait.

- **Wait when writing.** Set `refresh=wait_for` or `refresh=true` on individual writes, deletes, or bulk requests. The default is `false`.
- **Wait when reading.** Pass the write’s `_seq_no` as `required_lsn` to `_search`, `_count`, or a document read on the same index. For bulk writes, use the highest `_seq_no` among successful writes to that index.

For example, if the write returns `"_seq_no": 42`, use `POST /books/_search?required_lsn=42`.
The `_mget` and `_msearch` endpoints ignore `required_lsn`.

> [!NOTE]
> The standalone `_refresh` endpoint returns immediately. It doesn't wait for writes to become searchable.

## Query DSL Reference

Use the `query` field in the request body to specify which documents to match.
TopK doesn't support the `q` URL parameter.

| Clause | Notes |
| --- | --- |
| `match_all` | Match every document. Use `boost` to adjust the score. |
| `match` | Search text with `query`, `operator` (`or` or `and`), and `boost`. |
| `multi_match` | Match across several fields. |
| `term` | Match an indexed token on a `text` field or an exact value on a `keyword` field. |
| `terms` | Match any of a list of terms. |
| `ids` | Match documents by `_id`. |
| `prefix` | Match strings that start with a prefix. |
| `regexp` | Match strings with a regular expression. |
| `range` | Set bounds with `gt`, `gte`, `lt`, and `lte`. |
| `exists` | Match documents where the field has a non-null value. |
| `bool` | Combine clauses with `must`, `should`, `must_not`, `filter`. Accepts `boost`. |
| `semantic` | Search a `semantic_text` field by meaning. |
| `sparse_vector` | Rank documents using sparse vector weights. |

### Boolean queries

Set `minimum_should_match` in a `bool` query to control how many `should` clauses must match.
For example, `2` requires at least two matches. With four clauses, `"-25%"` allows one
to miss. If the query contains only `should` clauses, at least one must match.

### Date ranges

Use date math in a `range` query to filter by relative dates. For example, `now-7d/d`
rounds down to the start of the day seven days ago. Set `time_zone` to use local time
for date parsing and rounding.

## Search Requests

Send the following examples to `POST /books/_search`.

| Field | Description |
| --- | --- |
| `query` | Query DSL clause. |
| `size` | Number of hits to return. Defaults to `10`. |
| `from` | Offset. `from + size` must be 10,000 or less. |
| `sort` | Sort by up to 8 fields, including `_score`. |
| `knn` | Vector search. One clause or an array of clauses. |
| `rank` | Reciprocal rank fusion across result sets. |
| `track_scores` | Return scores even when sorting by a field. |
| `aggs` | Aggregations (alias: `aggregations`). |
| `_source` | Choose which fields to return. The URL parameter overrides the request body. |

### Vector search

Use `knn` to find the `k` nearest vectors to `query_vector` in a given `field`.
This example limits the search to books in print.

Set `k` to a positive integer. If you specify `num_candidates`, it must be at least `k`.
You can also set `boost` and `similarity`.

```json
{
  "knn": {
    "field": "embedding",
    "query_vector": [1.0, 0.0, 0.0, 0.0],
    "k": 10,
    "filter": [{ "term": { "in_print": true } }]
  }
}
```

### Hybrid search

Combine `query` and `knn` to search by keyword and vector in one request.
By default, TopK adds the scores. To combine results by rank, use reciprocal rank
fusion (RRF). The default `rank_constant` is `60`.

```json
{
  "query": { "match": { "title": "mockingbird" } },
  "knn": {
    "field": "embedding",
    "query_vector": [1.0, 0.0, 0.0, 0.0],
    "k": 10
  },
  "rank": { "rrf": { "rank_constant": 60, "rank_window_size": 100 } }
}
```

### Semantic search

Search a `semantic_text` field by meaning. TopK generates embeddings for each book’s
`summary` when you index it and for the search text when you query it.
Set `doc: true` to treat the search text as another document.

> [!NOTE]
> Use `semantic` directly in `query` or inside `must` or `should`.
> TopK rejects it in `filter`, `must_not`, and `_count`.

```json
{
  "query": { "semantic": { "field": "summary", "query": "a trial in court" } }
}
```

### Sparse vector search

Use `sparse_vector` to search by dimension ID and weight. Each weight must be positive.
TopK finds documents that share a dimension with the query and ranks them by dot product.

```json
{
  "query": { "sparse_vector": { "field": "features", "query_vector": { "0": 1.0 } } }
}
```

## Aggregations

Use `aggs` or `aggregations` in a search request. Set `size` to `0` to omit document hits.

| Aggregation | Description |
| --- | --- |
| `terms` | Group by field value. Use `size` to limit the number of buckets. |
| `date_histogram` | Group dates by calendar or fixed intervals. |
| `sum`, `avg`, `min`, `max` | Calculate a metric over field values. |
| `value_count` | Count values. |
| `cardinality` | Count distinct values. |
| `percentiles` | Set `percents` to a nonempty array of values from 0 to 100. Set `keyed: false` for an array of results. |

You can calculate metrics within each `terms` or `date_histogram` bucket.
TopK doesn't support nested buckets.

This query groups books by publication year and calculates each year's average rating.
It also counts distinct authors and finds the median rating across all books.

```json
{
  "size": 0,
  "aggs": {
    "by_year": {
      "date_histogram": { "field": "published", "calendar_interval": "year", "min_doc_count": 1 },
      "aggs": { "avg_rating": { "avg": { "field": "rating" } } }
    },
    "authors": { "cardinality": { "field": "author" } },
    "median": { "percentiles": { "field": "rating", "percents": [50] } }
  }
}
```

Use exactly one of `calendar_interval` or `fixed_interval`. Calendar intervals accept
named time zones such as `Europe/Prague`. For fixed intervals, use UTC or a numeric
offset such as `+02:00`. Use `extended_bounds` with `min_doc_count: 0` to include empty
buckets beyond the range of the data.

## Mapping Types

> [!TIP]
> Use `keyword` for strings you want to sort or group by. TopK rejects sorting and
> `terms` aggregations on indexed `text` and `semantic_text` fields.

| Type | Aliases | Options |
| --- | --- | --- |
| `text` | | `index`, `fields` |
| `keyword` | | `index`, `fields`, `ignore_above` |
| `integer` | `long`, `short`, `byte` | `index` |
| `date` | `date_nanos` | ISO dates or epoch milliseconds |
| `float` | `double`, `half_float` | `index` |
| `boolean` | | `index` |
| `object` | `nested` | `properties` |
| `dense_vector` | | `dims`, `similarity`, `element_type`, `index` |
| `rank_vectors` | `matrix` | `dims`, `element_type`, `quantization`, `top_k`, `width` |
| `sparse_vector` | | Numeric dimension IDs and weights |
| `semantic_text` | | — |

### Dense vectors

Set `similarity` to `cosine`, `dot_product`, or `l2_norm`. The default `element_type` is
`float`. You can also use `byte` or `bit`.

For bit vectors, set `dims` to a multiple of 8. Omit `similarity` or set it to `l2_norm`.

### Multi-vector embeddings

Use `rank_vectors` to store a matrix of embeddings. Set `element_type` to `float` (default)
or `byte`. Supported `quantization` values are `scalar`, `binary1_bit`, and `binary2_bit`.

## Elasticsearch Compatibility

| Feature | TopK behavior |
| --- | --- |
| Partial updates | Use `doc` in a bulk `update` action. TopK doesn't support scripts or `doc_as_upsert: true`. |
| N-gram indexes | The Elasticsearch API supports `regexp` and `prefix` queries, but its mappings can't define an n-gram index. Use a [TopK SDK or SQL](https://docs.topk.io/collections/manage#ngram-index) to create one. |
| Nested objects | TopK treats `nested` as `object` and does not index nested documents separately. |
| Hit counts | Check `hits.total.relation`. The count is exact for `eq` and a lower bound for `gte`. Hybrid searches return `gte`. |
| Sorting | When you sort by a field, TopK returns `null` scores by default. Set `track_scores: true` to include scores. |
| Deletes | Deleting a missing document returns `200` with `"result": "deleted"`. |
| Dates | TopK stores both `date` and `date_nanos` at millisecond precision and ignores custom date formats. |

TopK accepts but ignores index `settings`, multi-fields (`fields`), `ignore_above`,
sparse vector pruning options, `cardinality.precision_threshold`, and `percentiles.tdigest`.

TopK doesn't support scroll, point-in-time search, `_update_by_query`,
`_delete_by_query`, highlighting, suggesters, `collapse`, or `script_fields`.

## Errors

Most errors include a status code, type, reason, and root cause.

```json
{
  "error": {
    "root_cause": [{ "type": "index_not_found_exception", "reason": "..." }],
    "type": "index_not_found_exception",
    "reason": "..."
  },
  "status": 404
}
```

| Status | `error.type` | Cause |
| --- | --- | --- |
| `400` | `parsing_exception` | The query body could not be parsed. |
| `400` | `illegal_argument_exception` | Unsupported field value. |
| `400` | `action_request_validation_exception` | Invalid request structure or unknown mapping type. |
| `400` | `invalid_index_name_exception` | Index name violates the naming rules. |
| `400` | `invalid_document_id_exception` | Document ID is empty or over 512 bytes. |
| `400` | `resource_already_exists_exception` | The index already exists. |
| `400` | `json_parse_exception` | The body was not valid JSON, or contained an unknown field. |
| `401`, `403` | `security_exception` | Authentication failed or access was denied. |
| `403` | `cluster_block_exception` | A quota blocked the request. |
| `404` | `index_not_found_exception` | The index does not exist. |
| `404` | `not_found` | The document does not exist. |
| `404` | `resource_not_found_exception` | The document was not found when reading `_source`. |
| `406` | `media_type_header_exception` | Unsupported `Content-Type` or `Accept`. |
| `410` | `api_not_available_exception` | An unavailable API such as `/_cluster/health`. |
| `413` | `content_too_long_exception` | Request too large. |
| `429` | `es_rejected_execution_exception` | Too many requests. |
| `503` | `unavailable_shards_exception` | Service unavailable. |
| `504` | `timeout_exception` | Request timed out. |

An unknown route returns `400` with an error string. A missing document returns
`404` with `"found": false` on `GET /<index>/_doc/<id>`.

For `_search` and `_count`, set `ignore_unavailable=true` to return an empty result
when the index is missing.

## Limits

| Limit | Value |
| --- | --- |
| `from + size` | 10,000 |
| Sort fields per search | 8 |
| Index name | Up to 255 ASCII letters, digits, underscores, dashes, or dots. Start with a letter or digit. |
| Document ID | 1–512 bytes |

See also [collection limits](https://docs.topk.io/limits).
