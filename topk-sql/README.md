# topk-sql

TopK exposes a PostgreSQL wire protocol endpoint — any standard SQL client can connect and issue queries and writes against your collections.

## Prerequisites

- **API key** — sign in to [console.topk.io](https://console.topk.io) and generate an API key.
- **Region** — see [docs.topk.io/regions](https://docs.topk.io/regions) for available regions.

## Setup

Connect using any PostgreSQL-compatible client — `psql`, `psycopg2`, `node-postgres`, `tokio-postgres`, and others.

```bash
psql "host=<region>.sql.topk.io port=5432 user=topk password=<api-key> dbname=topk"
```

Replace `<region>` with your selected region and `<api-key>` with your API key.

> [!TIP]
> See [available regions](https://docs.topk.io/regions) and get your [API key](https://console.topk.io/api-key).


## Quick Start

Create a collection, insert documents, and run a semantic search with SQL:

```sql
-- 1. Create a collection
CREATE TABLE books (
    title   TEXT NOT NULL,
    content TEXT          INDEX semantic_index(),
    author  TEXT NOT NULL,
    rating  FLOAT
);

-- 2. Insert documents
INSERT INTO books (_id, title, content, author, rating)
VALUES
    ('1', 'The Hobbit',
     'A hobbit embarks on an unexpected journey through Middle-earth.',
     'Tolkien', 4.3),
    ('2', '1984',
     'A dystopian novel about totalitarian surveillance and control.',
     'George Orwell', 4.7),
    ('3', 'Dune',
     'An epic saga of politics, religion, and ecology on a desert planet.',
     'Frank Herbert', 4.5);

-- 3. Search
SELECT _id, title, semantic_similarity(content, 'political control and oppression') AS score
FROM books
ORDER BY score DESC
LIMIT 10;
```

> [!NOTE]
> The `INDEX` clause is a TopK extension to SQL that lets you declare search indexes inline with your column definitions.


## Schemaless by default

TopK collections are schemaless by default. Documents can have any fields with any
types — no schema declaration is required to store or query them.

The only exception: **fields you want to index must be declared**, because index
configuration (metric, index type, etc.) is attached to the field definition.

> [!TIP]
> Column types are inferred from the schema, search function return values, and explicit casts. Columns that can't be typed statically (e.g. unindexed fields with mixed values) fall back to JSON. Use the `::` cast operator to force a specific wire type.

For example, to cast `published_year` to `int4` and `rating` to `float8`, use:

```sql
SELECT title, published_year::int4, rating::float8 FROM books LIMIT 10;
```


## SQL Reference

### Table references

Statements use `<table>` as either a collection name or a collection plus partition:

```text
<table> ::= [schema.]collection[$partition]
```

> [!NOTE]
> The `schema` prefix is accepted but ignored — all collections live in a single namespace per project.

> [!NOTE]
> Every `TABLE` keyword has a `COLLECTION` alias:
>
> | Statement | Alias |
> | --- | --- |
> | `CREATE TABLE` | `CREATE COLLECTION` |
> | `DROP TABLE` | `DROP COLLECTION` |
> | `DESCRIBE TABLE` | `DESCRIBE COLLECTION` |
> | `SHOW TABLES` | `SHOW COLLECTIONS` |
> | `SHOW PARTITIONS FROM TABLE` | `SHOW PARTITIONS FROM COLLECTION` |

#### Partitions

Partitions can be specified with `$` or the `PARTITION` keyword:

| Form | Example |
|------|---------|
| `collection` | `books` |
| `schema.collection` | `public.books` |
| `collection$partition` | `books$2024` |
| `schema.collection$partition` | `public.books$2024` |
| `collection PARTITION name` | `books PARTITION 2024` |

> [!WARNING]
> A `/` in a table name is not a partition separator.

Partition syntax applies to `SELECT`, `INSERT`, `UPDATE`, and `DELETE` only. `CREATE TABLE`, `DROP TABLE`, `DESCRIBE` and `SHOW PARTITIONS` name collections without partitions; partitions are created implicitly on first write.


### SELECT

The primary query interface. Compute search scores in the projection, filter by metadata or text predicates in `WHERE`, and rank results by any scoring expression in `ORDER BY`.

```sql
SELECT <projection> FROM <table> [WITH (<option> = <value> [, ...])]
  [WHERE <filter>]
  [ORDER BY <expr> [ASC | DESC] LIMIT <n> [OFFSET <m>]]
```

`OFFSET` requires a `LIMIT` — `OFFSET` alone is not supported.

#### Read options

To set read options for a `SELECT`, add `WITH (...)` after the table name.

| Option | Values | Behavior |
|--------|--------|----------|
| `consistency` | `'indexed'`, `'strong'` | Read consistency mode. Omit it to use balanced consistency (the default). |
| `required_lsn` | integer | Only returns results that are at least as recent as the write with this LSN. |

> [!IMPORTANT]
> There is no session-level setting. Read options must be set on each statement.

```sql
SELECT title FROM books WITH (consistency = 'strong') LIMIT 10;
```

For read-after-write consistency, get the LSN of a write with [`RETURNING _lsn`](#returning-_lsn) and pass it as `required_lsn` in subsequent queries:

```sql
INSERT INTO books (_id, title) VALUES ('book-1', 'Dune') RETURNING _lsn;
-- returns _lsn = 1

SELECT title FROM books WITH (required_lsn = 1) WHERE _id = 'book-1';
```

> [!IMPORTANT]
> An unknown option or an invalid value returns an error.

#### Projection

Each item in the select list must be one of:

- A **named column**: `SELECT title, rating`
- A **struct subfield**: `SELECT metadata.publisher`
- An **aliased expression**: `SELECT rating * 2 AS double_rating` — expressions **must** have an `AS` alias
- A **search function**: `SELECT vector_distance(embedding, '[1,0,0,0]'::f32_vector) AS score`
- A **wire-type cast**: `SELECT rating::float8 AS rating_f64`

Wire-type casts (`::int4`, `::float8`, `::text`, …) control how the column is typed on the wire, which is useful when your driver infers the wrong type. Unaliased casts use the inner expression as the column name (`SELECT title::text` → column `title`). See [Output type mapping](#output-type-mapping) for the full table.

> [!TIP]
> `COUNT(*)` returns the number of matching documents. The result column is named `_count` unless aliased with `AS`.

#### WHERE filters

| Operator | Example |
|----------|---------|
| `=`, `<>`, `!=`, `<`, `<=`, `>`, `>=` | `rating > 4.0` |
| `AND`, `OR`, `NOT` | `genre = 'fantasy' AND in_print = true` |
| `IS NULL`, `IS NOT NULL` | `checksum IS NOT NULL` |
| `IN`, `NOT IN` | `genre IN ('fantasy', 'fiction')` |
| `BETWEEN`, `NOT BETWEEN` | `published_year BETWEEN 1900 AND 2000` |
| `LIKE`, `NOT LIKE` | `title LIKE 'The%'` |
| `~` (regex) | `author ~ 'Tol.*'` |
| Arithmetic | `rating * 10 > 40` |
| `CASE WHEN … THEN … ELSE … END` | `CASE WHEN rating > 4.0 THEN 'top' ELSE 'other' END AS tier` |
| `contains(field, scalar)` | `contains(tags, 'classic')` |
| `scalar = ANY(field)` | `'classic' = ANY(tags)` |
| `match(query [, field [, weight [, all]]])` | `match('hobbit rings', title)` |
| `match_tokens(tokens [, field [, all]])` | `match_tokens(ARRAY['love', 'classic'], tags)` |
| `should(query [, field [, weight]])` | `should('rings', title)` |
| `match_all(field, query)` | `match_all(title, 'hobbit rings')` |
| `match_any(field, query)` | `match_any(tags, ARRAY['love', 'classic'])` |

`match(...)` and `match_tokens(...)` search keyword-indexed text and can be ranked
with `bm25_score()`. Combine text searches with `AND` / `OR`; add metadata filters
with `AND`:

```sql
WHERE (match('hobbit', title) OR match('dune', title))
  AND rating > 4.0
```

Text searches can be combined with each other using `OR`, and with metadata filters using `AND`.

#### Timestamps

Declare a timestamp column with `TIMESTAMP`:

```sql
CREATE TABLE books (
    title        TEXT,
    published_ts TIMESTAMP
);
```

Timestamps are stored as milliseconds since UNIX epoch and returned as `int8`.

To write timestamp values, use the `TIMESTAMP '...'` literal:

```sql
INSERT INTO books (_id, title, published_ts)
VALUES ('gatsby', 'The Great Gatsby', TIMESTAMP '1925-04-10');
```

Accepted formats:
- `'YYYY-MM-DD'` — midnight UTC
- `'YYYY-MM-DDTHH:MM:SS[.fff]Z'` — UTC, `Z` = UTC
- `'YYYY-MM-DDTHH:MM:SS[.fff]±HH:MM'` — UTC offset, e.g. `+02:00`

To filter by a timestamp column, compare it against a `TIMESTAMP '...'` literal:

```sql
SELECT _id, title
FROM books
WHERE published_ts < TIMESTAMP '1929-01-01'
ORDER BY published_ts ASC
LIMIT 10;
```

Use `EXTRACT(YEAR FROM ts)` (or `date_part('year', ts)`) to extract parts of a timestamp:

```sql
-- Books published in July
SELECT _id, published_ts
FROM books
WHERE EXTRACT(MONTH FROM published_ts) = 7
LIMIT 10;
```

Supported parts:

| `EXTRACT` | `date_part` | Value |
|-----------|-------------|-------|
| `YEAR` | `'year'` | calendar year |
| `MONTH` | `'month'` | 1-12 |
| `WEEK` | `'week'` | ISO week number |
| `DAY` | `'day'` | day of month, 1-31 |
| `DOY` | `'day_of_year'` | 1-366 |
| `DOW` | `'day_of_week'` | 0-6, Monday = 0 |
| `HOUR` | `'hour'` | 0-23 |
| `MINUTE` | `'minute'` | 0-59 |
| `SECOND` | `'second'` | 0-59 |
| `MILLISECOND` | `'millisecond'` | 0-999 |

Use `elapsed(start, end, interval)` to compute the number of interval units between two timestamps:

```sql
-- Days elapsed between two timestamps
SELECT _id, elapsed(published_ts, TIMESTAMP '2000-01-01', 'day') AS age_days
FROM books
ORDER BY age_days ASC
LIMIT 10;
```

Supported intervals:

- `'millisecond'`
- `'second'`
- `'minute'`
- `'hour'`
- `'day'`
- `'week'`

#### Search Functions

TopK extends SQL with search-specific functions for scoring and filtering. Scoring functions compute relevance in `SELECT`; text search predicates filter documents in `WHERE`.

##### **Scoring functions**

Scoring functions compute a relevance score for each document. Call them in `SELECT`, give them an alias, then use that alias in `ORDER BY` to rank results. All scoring functions return the score as `f32`:

```sql
SELECT _id, title, bm25_score() AS score
FROM books
WHERE match('dune', title)
ORDER BY score DESC
LIMIT 10;
```

| Function | Description |
|----------|-------------|
| `vector_distance(field, query [, skip_refine])` | Dense or sparse ANN distance |
| `multi_vector_distance(field, query [, candidates])` | Multi-vector MaxSim distance |
| `semantic_similarity(field, query)` | Semantic embedding similarity |
| `document_similarity(field, doc)` | Semantic similarity to a document; `doc` is a string or an image (`image()`, `image_png()`, `image_jpeg()`) and is embedded as a document, not a search query |
| `bm25_score([b, k1])` | Keyword relevance score; requires `match(...)` or `match_tokens(...)` in `WHERE` |
| `boost(score, condition, factor)` | Multiply score when condition is true |

##### **Text search predicates**

Text search predicates filter documents in `WHERE` based on keyword matches. `match(...)` and `match_tokens(...)` enable BM25 scoring via `bm25_score()`.

```sql
SELECT _id, title, bm25_score() AS score
FROM books
WHERE match('dune', title)
ORDER BY score DESC
LIMIT 10;
```

| Function | Description |
|----------|-------------|
| `match(query [, field [, weight [, all]]])` | Keyword text search |
| `match_tokens(tokens [, field [, all]])` | Keyword token search |
| `should(query [, field [, weight]])` | Optional BM25 scoring term without filtering |
| `match_all(field, query)` | Boolean predicate — all terms must match |
| `match_any(field, query)` | Boolean predicate — any term must match |
| `contains(field, scalar)` | List membership or string substring |

> [!NOTE]
> List membership can also be written `scalar = ANY(field)` or `array_contains(field, scalar)`.

`should(...)` adds an optional BM25 scoring term without filtering documents from the result set — documents containing the term score higher, while documents that do not contain it remain eligible. On its own it matches the entire collection; combine it with `match(...)` using `AND` when some terms are required and others should only influence ranking:

```sql
SELECT _id, title, bm25_score() AS score
FROM books
WHERE match('hobbit rings', title) AND should('lord', title)
ORDER BY score DESC
LIMIT 10;
```

`match_all(...)` and `match_any(...)` are boolean-only predicates — they filter documents but do not affect relevance ranking:

```sql
SELECT _id, title
FROM books
WHERE match_any(title, ARRAY['dune', 'hobbit'])
  AND rating > 4.0;
```

Text searches can be combined with each other using `OR`, and with metadata filters using `AND`:

```sql
SELECT _id, title, bm25_score() AS score
FROM books
WHERE (match('hobbit', title) OR match('dune', title))
  AND rating > 4.0
ORDER BY score DESC
LIMIT 10;
```

> [!NOTE]
> `match(...)` and `match_tokens(...)` cannot be combined with metadata conditions using `OR`. Use `match_any(...)` or `match_all(...)` for keyword predicates that need to appear in an `OR` alongside other conditions — they work in any logical expression but do not affect `bm25_score()`.

##### **Example queries**

```sql
-- Vector ANN
SELECT
    _id,
    title,
    vector_distance(embedding, '[1,0,0,0]'::f32_vector) AS vec_dist
FROM books
ORDER BY vec_dist DESC  -- DESC for cosine/dot_product; ASC for euclidean
LIMIT 3;

-- Sparse vector ANN
SELECT
    _id,
    title,
    vector_distance(sparse_emb, '{"0":1.0,"1":0.5}'::f32_sparse_vector) AS vec_dist
FROM books
ORDER BY vec_dist DESC
LIMIT 3;

-- Multi-vector MaxSim
SELECT
    _id,
    title,
    multi_vector_distance(multi_emb, '[[1.0,0.0,0.0,0.0]]'::f32_matrix) AS vec_dist
FROM books
ORDER BY vec_dist DESC
LIMIT 3;

-- Full-text BM25
SELECT
    _id,
    title,
    bm25_score() AS bm25_score
FROM books
WHERE match('hobbit rings', title)
ORDER BY bm25_score DESC
LIMIT 5;

-- Semantic similarity
SELECT
    _id,
    title,
    semantic_similarity(bio, 'tales of magic and adventure') AS sem_similarity
FROM books
ORDER BY sem_similarity DESC
LIMIT 3;

-- Hybrid: vector + boost
SELECT
    _id,
    title,
    vector_distance(embedding, '[1,0,0,0]'::f32_vector) AS vec_dist
FROM books
WHERE match_any(title, 'hobbit')
ORDER BY boost(vec_dist, in_print = true, 1.5)
LIMIT 5;

-- Boolean keyword predicates
SELECT _id, title
FROM books
WHERE match_all(title, 'the hobbit')
   OR match_any(title, ARRAY['dune', '1984'])
LIMIT 5;
```

#### GROUP BY

Group rows by one or more key expressions and compute aggregations per group.

```sql
SELECT <keys and/or aggregate calls> FROM <table>
  [WHERE <filter>]
  GROUP BY <key> [, <key> ...]
  [HAVING <filter on aggregates>]
  [ORDER BY <expr> [ASC | DESC] LIMIT <n>]
```

A GROUP BY key must be a bare identifier — either a real column (`GROUP BY genre`) or a SELECT-list alias for a computed expression:

```sql
SELECT published_year < 1940 AS is_classic, COUNT(*) AS count
FROM books
GROUP BY is_classic;
```

Every item in the SELECT list of a GROUP BY query must be either a group key or an aggregate function call — arbitrary columns are not allowed.

| Function | Description |
|----------|-------------|
| `COUNT(*)` | Number of rows in the group |
| `COUNT(field)` | Number of non-null values of `field` in the group |
| `SUM(field)` | Sum of `field` in the group |
| `MIN(field)` | Minimum value of `field` in the group |
| `MAX(field)` | Maximum value of `field` in the group |
| `AVG(field)` | Average value of `field` in the group |
| `APPROX_PERCENTILE(field, q)` | Approximate `q`-quantile of `field` in the group, with `q` a number in `[0, 1]` |
| `APPROX_COUNT_DISTINCT(field)` | Approximate number of distinct non-null values of `field` in the group |

`HAVING` filters on the grouped/aggregated output and requires a `GROUP BY` clause:

```sql
SELECT genre, COUNT(*) AS count, AVG(rating) AS avg_rating
FROM books
GROUP BY genre
HAVING COUNT(*) > 1
ORDER BY avg_rating DESC
LIMIT 5;
```

> [!NOTE]
> `GROUP BY ALL` and `ROLLUP` / `CUBE` / `GROUPING SETS` modifiers are not supported.


### INSERT

Upsert semantics: inserting a document with an existing `_id` replaces it.
`_id` is required and must appear in the column list.

```sql
INSERT INTO <table> (<col>, ...) VALUES (<val>, ...) [, (<val>, ...) ...];
```

Scalars use plain literals. TopK-native values use `::topk_type` casts or constructor
calls — see [Type System](#type-system). Prefer casts in `VALUES`:

```sql
INSERT INTO books (_id, title, author, published_year, rating, embedding, sparse_emb)
VALUES
    (
        'hobbit', 'The Hobbit', 'Tolkien', 1937, 4.3,
        '[1.0, 0.0, 0.0, 0.0]'::f32_vector,
        '{"0": 1.0, "1": 0.5}'::f32_sparse_vector
    );
```



### UPDATE

Updates one or more fields on existing documents. `_id` cannot be updated. A `WHERE`
clause is required and must resolve to a set of document IDs.

Value expressions in `SET` follow the same rules as [INSERT](#insert) `VALUES`.

```sql
UPDATE <table> SET <col> = <val> [, ...] WHERE _id = '<id>';
UPDATE <table> SET <col> = <val> [, ...] WHERE _id IN ('<id1>', '<id2>', ...);
```


### DELETE

Deletes documents by ID or by filter expression. A `WHERE` clause is required unless
the target is a partition, in which case the entire partition is dropped.

```sql
DELETE FROM <table> WHERE _id = '<id>';
DELETE FROM <table> WHERE _id IN ('<id1>', '<id2>', ...);
DELETE FROM <table> WHERE <filter_expr>;
DELETE FROM <collection>$<partition>;
```


### RETURNING _lsn

`INSERT`, `UPDATE` and `DELETE` accept `RETURNING _lsn`, which returns the LSN of the write. Pass it as `required_lsn` in subsequent [queries](#read-options) to ensure read-after-write consistency. `_lsn` is the only column `RETURNING` supports.

```sql
INSERT INTO books (_id, title) VALUES ('book-1', 'Dune') RETURNING _lsn;
UPDATE books SET title = 'Dune Messiah' WHERE _id = 'book-1' RETURNING _lsn;
DELETE FROM books WHERE _id = 'book-1' RETURNING _lsn;
```


### CREATE TABLE

Schema is defined once at collection creation. Indexes are declared inline on each column using a TopK-specific `INDEX` clause — standalone `CREATE INDEX` statements are not supported.

```sql
CREATE TABLE [IF NOT EXISTS] <table> (
    <column> <type> [NOT NULL] [INDEX <method>(<options>)],
    ...
);
```

> [!NOTE]
> `IF NOT EXISTS` suppresses the error if the collection already exists.

#### Column types

| SQL type | TopK field type |
|----------|-----------------|
| `BOOLEAN` | `boolean` |
| `INTEGER` / `BIGINT` / `INT` / `INT8` | `integer` |
| `SMALLINT` / `INT2` / `INT4` | `integer` |
| `FLOAT` / `REAL` / `DOUBLE PRECISION` | `float` |
| `TEXT` / `VARCHAR` | `text` |
| `BYTEA` | `bytes` |
| `IMAGE` | `image` |
| `TIMESTAMP` | `timestamp` |
| `TEXT[]` | `list<string>` |
| `INTEGER[]` | `list<integer>` |
| `FLOAT[]` | `list<float>` |
| `JSONB` | `struct` |
| `f32_vector(n)` | `f32_vector(n)` |
| `f16_vector(n)` | `f16_vector(n)` |
| `f8_vector(n)` | `f8_vector(n)` |
| `u8_vector(n)` | `u8_vector(n)` |
| `i8_vector(n)` | `i8_vector(n)` |
| `binary_vector(n)` | `binary_vector(n)` |
| `f32_sparse_vector` | `f32_sparse_vector` |
| `f16_sparse_vector` | `f16_sparse_vector` |
| `f8_sparse_vector` | `f8_sparse_vector` |
| `u8_sparse_vector` | `u8_sparse_vector` |
| `i8_sparse_vector` | `i8_sparse_vector` |
| `f32_matrix(n)` | `f32_matrix(n)` |
| `f16_matrix(n)` | `f16_matrix(n)` |
| `f8_matrix(n)` | `f8_matrix(n)` |
| `u8_matrix(n)` | `u8_matrix(n)` |
| `i8_matrix(n)` | `i8_matrix(n)` |

> [!NOTE]
> `NOT NULL` marks a field as required. All columns are optional by default.

> [!NOTE]
> `IMAGE` columns can't be selected in queries. To fetch the raw document, use the [Get API](https://docs.topk.io/collections/get).

#### Index types

| Method | Applies to | Options |
|--------|------------|---------|
| `keyword_index()` | `TEXT`, `VARCHAR` | type: `text` (default) — tokenized before indexing<br/>`exact` — indexed as a single term |
| `semantic_index()` | `TEXT`, `VARCHAR`, `IMAGE` | inverted_index (text only): `keyword` (default) — BM25 keyword search<br/>`ngram` — accelerates `contains` and `regexp_match`<br/>`none` — no inverted index |
| `ngram_index()` | `TEXT`, `VARCHAR` | — |
| `vector_index()` | `*_vector(n)`, `*_sparse_vector` | metric: `cosine`, `dot_product`, `euclidean`, `hamming` |
| `multi_vector_index()` | `*_matrix(n)` | metric: `maxsim`<br/>quantization: `1bit`, `2bit`, `scalar`<br/>width, top_k |

#### Example

```sql
CREATE TABLE books (
    title          TEXT NOT NULL               INDEX keyword_index(),
    author         TEXT NOT NULL,
    published_year INTEGER NOT NULL,
    rating         FLOAT,
    genre          TEXT                        INDEX keyword_index(type = 'exact'),
    in_print       BOOLEAN,
    bio            TEXT                        INDEX semantic_index(),
    embedding      f32_vector(4)               INDEX vector_index(metric = 'cosine'),
    sparse_emb     f32_sparse_vector           INDEX vector_index(metric = 'dot_product'),
    multi_emb      f32_matrix(4)               INDEX multi_vector_index(metric = 'maxsim'),
    tags           TEXT[],
    checksum       BYTEA,
    metadata       JSONB
);
```


### DROP TABLE

Permanently deletes a collection and all of its documents and indexes. This operation is irreversible.

```sql
DROP TABLE [IF EXISTS] <table>;
```

> [!NOTE]
> `IF EXISTS` suppresses the error if the collection does not exist.

> [!WARNING]
> Wait at least 60 seconds after `DROP TABLE` before you run `CREATE TABLE` with the same name. Writes sent sooner can be lost. See [Re-creating a collection with the same name](/collections/manage#delete).


### SHOW TABLES

Lists the project's collections, one row per collection with its `table_name` and `created_at`. `STARTS WITH` keeps only collections whose name starts with the given prefix, and `LIMIT` caps the number of rows.

```sql
SHOW TABLES [STARTS WITH '<prefix>'] [LIMIT <n>];
```


### DESCRIBE

Lists a collection's fields, one row per field.

```sql
DESCRIBE [TABLE] <collection>;
```

```text
 column_name | data_type     | nullable | index
-------------+---------------+----------+----------------------------------
 _id         | TEXT          | f        |
 embedding   | f32_vector(4) | t        | vector_index(metric = 'cosine')
 title       | TEXT          | f        | keyword_index()
```

> [!IMPORTANT]
> `DESC` is an alias for `DESCRIBE`.


### SHOW PARTITIONS

Lists a collection's partitions, one row per partition with its `partition_name` and `created_at`. `STARTS WITH` keeps only partitions whose name starts with the given prefix, and `LIMIT` caps the number of rows.

```sql
SHOW PARTITIONS FROM TABLE <collection> [STARTS WITH '<prefix>'] [LIMIT <n>];
```


### information_schema

TopK exposes two `information_schema` virtual tables for inspecting collections and their schemas. Specify column names explicitly in the select list — `SELECT *` is not supported on virtual tables.

#### information_schema.tables

Returns one row per collection in the project. Use it to list collections or check whether a specific collection exists.

```sql
SELECT table_name, table_schema, table_type FROM information_schema.tables;
```

> [!WARNING]
> `WHERE` clauses are accepted but **silently ignored** — all collections are always returned.

| Column | Type | Value |
|--------|------|-------|
| `table_name` | `text` | collection name |
| `table_schema` | `text` | `"public"` |
| `table_type` | `text` | `"BASE TABLE"` |
| `table_owner` | `text` | `"topk"` |


#### information_schema.columns

Returns one row per declared field in a collection. Filter by collection name using `WHERE table_name = '<name>'`.

```sql
SELECT column_name, data_type
FROM information_schema.columns
WHERE table_name = 'books';
```

> [!WARNING]
> Additional `AND` clauses (e.g. `AND table_schema = 'public'`) are accepted but **silently ignored**.

| Column | Type | Value |
|--------|------|-------|
| `column_name` | `text` | field name |
| `data_type` | `text` | see mapping below |
| `is_nullable` | `text` | `"YES"` or `"NO"` |
| `table_name` | `text` | collection name |

**Data type mapping:**

| TopK field type | `data_type` |
|-----------------|-------------|
| `text` | `text` |
| `integer` | `bigint` |
| `float` | `double precision` |
| `boolean` | `boolean` |
| `bytes`, `image` | `bytea` |
| `*_vector(n)` (all dense variants) | `real[]` |
| `*_sparse_vector` (all variants) | `jsonb` |
| `list`, `struct`, `*_matrix` | `jsonb` |


### EXPLAIN

Returns the parsed `Statement` AST as a single `plan TEXT` column:

```sql
EXPLAIN <statement>;
EXPLAIN VERBOSE <statement>;
```


### Session commands

Session variables are not supported — `SET <variable>` and `SHOW <variable>` return an error.

To set read consistency, use [read options](#read-options) on each statement.

The following commands are accepted and silently succeed:

| Command |
|---------|
| `BEGIN` |
| `COMMIT` |
| `ROLLBACK` |
| `DISCARD <anything>` |



## PostgreSQL Compatibility

TopK speaks the PostgreSQL wire protocol but is purpose-built for search — not general-purpose relational queries. Some SQL features are intentionally absent because they don't map to search semantics or would work against search performance.

### Queries

**Single `ORDER BY` key** — Ranking is a single scoring expression. Combine multiple signals into one composite score rather than sorting by multiple columns: `ORDER BY vec_dist * 0.7 + bm25_score() * 0.3 DESC`.

**No `SELECT *`** — Selecting all columns is not supported. Indexed vector fields cannot be projected directly — use search functions (`vector_distance`, `semantic_similarity`, …) to get scores from them instead.

**`COUNT(*)` without `GROUP BY` is a standalone aggregate** — it returns a document count and cannot be combined with other columns in the same `SELECT` list. Inside a `GROUP BY` query, `COUNT(*)` behaves as an ordinary per-group aggregate and can be combined with other keys/aggregates — see [GROUP BY](#group-by).

**`GROUP BY` keys must be identifiers** — group by a real column or a SELECT-list alias for a computed expression; you can't group by an inline expression directly. `GROUP BY ALL` and `ROLLUP`/`CUBE`/`GROUPING SETS` are not supported.

**No implicit string-to-timestamp coercion** — `WHERE published_ts < '1929-01-01'` compares against a string and silently matches nothing. Use a typed literal instead: `WHERE published_ts < TIMESTAMP '1929-01-01'`.

**Timestamps require a timezone** — datetime literals without a timezone (e.g. `TIMESTAMP '1925-04-10 00:00:00'`) are rejected. Use an RFC 3339 offset (`TIMESTAMP '1925-04-10T00:00:00Z'`) or a date-only literal (`TIMESTAMP '1925-04-10'`, midnight UTC). `TIMESTAMPTZ` is not supported.

**No whole-value equality on complex types** — `tags = ARRAY['a']` is not supported. Use `contains(tags, 'a')` to check whether a single value exists in a list field — `contains` checks for one value at a time, not a list of values.

### Writes

**Upsert-only `INSERT`** — `INSERT` always replaces a document when `_id` already exists, so `ON CONFLICT` is built-in and not needed. `INSERT … SELECT` is not supported, and `RETURNING` only supports [`RETURNING _lsn`](#returning-_lsn).

**`::topk_type` casts in `VALUES`** — Standard PostgreSQL casts (`::float8`, `CAST(… AS text)`) aren't supported inside `INSERT`/`UPDATE` values. Use TopK-native casts (`::f32_vector`, `::f32_sparse_vector`, …) instead — see [Type System](#type-system).

### Transactions

`BEGIN`/`COMMIT`/`ROLLBACK` are accepted without error so that drivers that auto-wrap statements in transactions (psycopg2, SQLAlchemy, JDBC) connect without modification. Writes are not transactional; `ROLLBACK` does not undo changes.

### Structs

Individual struct subfields can be selected using dot notation:

```sql
SELECT metadata.publisher, metadata.year FROM books LIMIT 10;
```

To retrieve multiple subfields, list each one explicitly — selecting a whole struct column is **not supported**:

```sql
-- not supported
SELECT metadata FROM books;
```

## Type System

TopK-native literals use **`::topk_type` casts** (preferred in `INSERT`/`UPDATE`
`VALUES` and search-function arguments) or equivalent **constructor calls**.
PostgreSQL wire-type casts (`::float8`, …) apply only in `SELECT` projection.

| Constructor | Example |
|-------------|---------|
| `f32_vector(ARRAY[…])` | `'[0.1, 0.2, 0.3]'::f32_vector` or `f32_vector(ARRAY[0.1, 0.2, 0.3])` |
| `f16_vector(ARRAY[…])` | (same pattern) |
| `f8_vector(ARRAY[…])` | (same pattern) |
| `u8_vector(ARRAY[…])` | (same pattern) |
| `i8_vector(ARRAY[…])` | (same pattern) |
| `binary_vector(ARRAY[…])` | (same pattern) |
| `f32_sparse_vector(ARRAY[idx], ARRAY[val])` | `f32_sparse_vector(ARRAY[0, 2], ARRAY[1.0, 0.5])` or `'{"0":1.0,"2":0.5}'::f32_sparse_vector` or `'{"indices":[0,2],"values":[1.0,0.5]}'::f32_sparse_vector` |
| `f16_sparse_vector(…)` | (same pattern) |
| `f8_sparse_vector(…)` | (same pattern) |
| `u8_sparse_vector(…)` | (same pattern) |
| `i8_sparse_vector(…)` | (same pattern) |
| `f32_matrix(ARRAY[ARRAY[row1],…])` | `'[[1.0, 0.0], [0.5, 0.5]]'::f32_matrix` |
| `f16_matrix(…)` | (same pattern) |
| `f8_matrix(…)` | (same pattern) |
| `u8_matrix(…)` | (same pattern) |
| `i8_matrix(…)` | (same pattern) |
| `bytes('hexstring')` | `bytes('deadbeef')` |
| `X'hexstring'` | `X'deadbeef'` (bytes) |
| `image('data URI')` | `image('data:image/png;base64,iVBORw0KGgo…')` (PNG or JPEG) |
| `image_png('hexstring')` | `image_png('89504e470d0a1a0a…')` |
| `image_jpeg('hexstring')` | `image_jpeg('ffd8ffe0…')` |
| `struct(key1, val1, …)` | `struct('publisher', 'Penguin', 'pages', 320)` |
| `ARRAY[elem, …]` | `ARRAY['classic', 'fiction']` (list) |

### Complex types → JSON

Vector, matrix, sparse, and list types are returned as JSON when selected. Indexed vector fields cannot be projected directly — use scoring functions to compute scores from them. The table below documents the wire format for each type:

| TopK type | JSON wire representation |
|-----------|--------------------------|
| Dense vector | `[0.1, 0.2, 0.3]` |
| Sparse vector | `{"indices":[0,2],"values":[1.0,0.5]}` or `{"0":1.0,"2":0.5}` |
| Matrix (multi-vector) | `[[1.0,0.0],[0.5,0.1]]` (row-major) |
| List | `["a","b"]` / `[1,2,3]` |
| Struct | `{"publisher":"Scribner","pages":180}` |
| Binary | `\xdeadbeef` |

### Output type mapping

pgwire maps SELECT-list expressions to PostgreSQL OIDs. Explicit `::cast` in the
projection list overrides inference. Casts are stripped from the query plan — they
only affect the wire type.

| Expression | pg OID |
|------------|--------|
| `::bool` | 16 `BOOL` |
| `::smallint` / `::int2` | 21 `INT2` |
| `::int` / `::int4` | 23 `INT4` |
| `::bigint` / `::int8` | 20 `INT8` |
| `::real` / `::float4` | 700 `FLOAT4` |
| `::float` / `::float8` | 701 `FLOAT8` |
| `::text` | 25 `TEXT` |
| `::bytea` | 17 `BYTEA` |
| `::json` / `::jsonb` | 114 `JSON` |
| plain column (no cast) | 114 `JSON` |
| search function (no cast) | 700 `FLOAT4` |
| `COUNT(*)` (no cast) | 20 `INT8` |
