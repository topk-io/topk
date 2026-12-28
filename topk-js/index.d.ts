// dts-header.d.ts
type SchemaFieldSpec = schema.FieldSpec | { [field: string]: SchemaFieldSpec }
/** Client for interacting with the TopK API. For available regions see https://docs.topk.io/regions */
export declare class Client {
  /** Creates a new TopK client with the provided configuration. */
  constructor(config: ClientConfig)
  /**
   * Returns a client for managing collections.
   *
   * This method provides access to collection management operations like creating,
   * listing, and deleting collections.
   */
  collections(): CollectionsClient
  /**
   * Returns a client for interacting with a specific collection.
   *
   * Optionally, pass partition name to scope data operations to that partition.
   */
  collection(name: string, partition?: string | undefined | null): CollectionClient
}

/**
 * Client for interacting with a specific collection.
 *
 * This client provides methods to perform operations on a specific collection,
 * including querying, upserting, and deleting documents.
 * @internal
 * @hideconstructor
 */
export declare class CollectionClient {
  /** Retrieves documents by their IDs. */
  get(ids: Array<string>, fields?: Array<string> | undefined | null, options?: QueryOptions | undefined | null): Promise<Record<string, Record<string, any>>>
  /** Counts the number of documents in the collection. */
  count(options?: QueryOptions | undefined | null): Promise<number>
  /** Executes a query against the collection. */
  query(query: query.Query, options?: QueryOptions | undefined | null): Promise<Array<Record<string, any>>>
  /** Inserts or updates documents in the collection. */
  upsert(docs: Array<Record<string, any>>): Promise<string>
  /**
   * Updates documents in the collection.
   *
   * Existing documents will be merged with the provided fields.
   * Missing documents will be ignored.
   *
   * @returns The `LSN` at which the update was applied.
   * If no updates were applied, this will be empty.
   */
  update(docs: Array<Record<string, any>>, failOnMissing?: boolean | undefined | null): Promise<string>
  /**
   * Deletes documents from the collection by their IDs or using a filter expression.
   *
   * Example:
   * Delete documents by their IDs:
   * ```javascript
   * await client.collection("books").delete(["id_1", "id_2"])
   * ```
   *
   * Delete documents by a filter expression:
   * ```javascript
   * import { field } from "topk-js/query";
   *
   * await client.collection("books").delete(field("published_year").gt(1997))
   * ```
   */
  delete(expr: Array<string> | query.LogicalExpression): Promise<string>
  /** List partitions in the collection as an async iterator. */
  listPartitions(prefix?: string | undefined | null): PartitionListStream
  /** Delete a partition and all documents within it. */
  deletePartition(name: string): Promise<void>
}

/**
 * Iterator for collection list responses.
 *
 * This type implements JavaScript's async iterable protocol.
 * It can be used with `for await...of` loops.
 *
 * @see https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Iteration_protocols#the_async_iterator_and_async_iterable_protocols
 */
export declare class CollectionListStream {
  [Symbol.asyncIterator](): AsyncGenerator<Collection, void, undefined>
  /** Returns the next collection in the stream. */
  next(): Promise<Collection | null>
}

/**
 * Client for managing collections.
 *
 * This client provides methods to create, list, get, and delete collections.
 * @internal
 * @hideconstructor
 */
export declare class CollectionsClient {
  /** Lists collections in the current project, ordered by name, as an async iterator. */
  list(options?: ListCollectionsOptions | undefined | null): CollectionListStream
  /** Creates a new collection with the specified schema. */
  create(name: string, schema: Record<string, SchemaFieldSpec>): Promise<Collection>
  /** Retrieves information about a specific collection. */
  get(name: string): Promise<Collection>
  /**
   * Deletes a collection and all its data.
   *
   * <Warning>
   *   This operation is irreversible and will permanently delete all data in the collection.
   * </Warning>
   */
  delete(name: string): Promise<void>
}

/**
 * Iterator for partition list responses.
 *
 * This type implements JavaScript's async iterable protocol.
 * It can be used with `for await...of` loops.
 *
 * @see https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Iteration_protocols#the_async_iterator_and_async_iterable_protocols
 */
export declare class PartitionListStream {
  [Symbol.asyncIterator](): AsyncGenerator<Partition, void, undefined>
  /** Returns the next partition in the stream. */
  next(): Promise<Partition | null>
}

/**
 * Configuration for exponential backoff between retry attempts.
 *
 * This struct controls how the delay between retry attempts increases over time.
 * All fields are optional and will use sensible defaults if not provided.
 */
export interface BackoffConfig {
  /** Base multiplier for exponential backoff (default: 2.0) */
  base?: number
  /** Initial delay before the first retry in milliseconds */
  initBackoff?: number
  /** Maximum delay between retries in milliseconds */
  maxBackoff?: number
}

/**
 * Configuration for the TopK client.
 *
 * This struct contains all the necessary configuration options to connect to the TopK API.
 * The `api_key` and `region` are required, while other options have sensible defaults.
 */
export interface ClientConfig {
  /** Your TopK API key for authentication */
  apiKey: string
  /** The region where your data is stored. For available regions see: https://docs.topk.io/regions. */
  region: string
  /** Custom host URL (optional, defaults to the standard TopK endpoint) */
  host?: string
  /** Whether to use HTTPS (optional, defaults to true) */
  https?: boolean
  /** Retry configuration for failed requests (optional) */
  retryConfig?: RetryConfig
}

/**
 * Represents a collection in the TopK service.
 *
 * A collection is a container for documents with a defined schema.
 * This struct contains metadata about the collection including its name,
 * organization, project, schema, and region.
 */
export interface Collection {
  /** Name of the collection */
  name: string
  /** Organization ID that owns the collection */
  orgId: string
  /** Project ID that contains the collection */
  projectId: string
  /** Schema definition for the collection fields */
  schema: Record<string, CollectionFieldSpec>
  /** Region where the collection is stored */
  region: string
  /** Timestamp when the collection was created (ISO 8601) */
  createdAt: string
}

/**
 * Represents a field specification within a collection schema.
 *
 * This struct defines the properties of a field in a collection,
 * including its data type, whether it's required, and any index configuration.
 */
export interface CollectionFieldSpec {
  /** Data type of the field */
  dataType: schema.DataType
  /** Whether the field is required (must be present in all documents) */
  required: boolean
  /** Index configuration for the field (optional) */
  index?: schema.FieldIndexUnion
}

/**
 * Consistency levels for query operations.
 *
 * - `Indexed`: Query returns results as soon as they are indexed (faster, eventual consistency)
 * - `Strong`: Query waits for all replicas to be consistent (slower, strong consistency)
 */
export type ConsistencyLevel = /** Indexed consistency - faster| eventual consistency */
'indexed'|
/** Strong consistency - slower| waits for all replicas */
'strong';

/** Options for listing collections. */
export interface ListCollectionsOptions {
  /** Only list collections whose name starts with this prefix */
  prefix?: string
}

/** A partition within a collection. */
export interface Partition {
  /** Partition name */
  name: string
  /** RFC3339 created_at timestamp */
  createdAt: string
}

/**
 * Options for query operations.
 *
 * These options control the behavior of query operations, including consistency
 * guarantees and sequence number constraints.
 */
export interface QueryOptions {
  /** Last sequence number to query at (for consistency) */
  lsn?: string
  /** Consistency level for the query */
  consistency?: ConsistencyLevel
}

/**
 * Configuration for retry behavior when requests fail.
 *
 * This struct allows you to customize how the client handles retries for failed requests.
 * All fields are optional and will use sensible defaults if not provided.
 */
export interface RetryConfig {
  /** Maximum number of retries to attempt before giving up */
  maxRetries?: number
  /** Total timeout for the entire retry chain in milliseconds */
  timeout?: number
  /** Backoff configuration for spacing out retry attempts */
  backoff?: BackoffConfig
}

export declare namespace data {
  /**
   * @hideconstructor
   * Instances of the `Image` class are used to represent images in TopK.
   * Created using the [`image()`](https://docs.topk.io/sdk/topk-js/data#image) helper and returned for image fields by `get()`.
   * Image fields can't be selected in queries, use `get()` with the `_id`s returned from a query instead.
   *
   * Example:
   *
   * ```javascript
   * import sharp from "sharp";
   *
   * const docs = await client.collection("books").get(["gatsby"]);
   * const cover = docs["gatsby"].cover;
   *
   * cover.format // "jpeg"
   * await sharp(cover.data).resize(64).toFile("thumbnail.png");
   * ```
   */
  export class Image {
    /** Encoding format of the image. */
    get format(): 'jpeg' | 'png'
    /**
     * Encoded image bytes.
     *
     * The same `Buffer` is returned on every access, modifying it doesn't change the image.
     */
    get data(): Buffer
    /** @ignore */
    toString(): string
  }
  /**
   * @internal
   * @hideconstructor
   * Instances of the `List` class are used to represent lists of values in TopK.
   * Usually created using data constructors such as [`f32_list()`](#f32list), [`i32_list()`](#i32list), etc.
   */
  export class List {
    /** @ignore */
    toString(): string
  }
  /**
   * @internal
   * @hideconstructor
   * Instances of the `Matrix` class are used to represent matrices in TopK.
   * Usually created using data constructors such as [`matrix()`](#matrix).
   */
  export class Matrix {
    /** @ignore */
    toString(): string
  }
  /**
   * @internal
   * @hideconstructor
   * Instances of the `SparseVector` class are used to represent sparse vectors in TopK.
   * Usually created using data constructors such as [`f32_sparse_vector()`](#f32sparsevector) or [`u8_sparse_vector()`](#u8sparsevector).
   */
  export class SparseVector {
    /** @ignore */
    toString(): string
  }
  /**
   * @internal
   * @hideconstructor
   * Instances of the `Struct` class are used to represent nested object values in TopK.
   * Usually created using the [`struct()`](https://docs.topk.io/sdk/topk-js/data#struct-2) helper.
   */
  export class Struct {
    /** @ignore */
    toString(): string
  }
  /**
   * @internal
   * Placeholder for a value this version of the SDK cannot represent.
   */
  export class UnknownValue {
    /** @ignore */
    constructor()
    /** @ignore */
    toString(): string
  }
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing a binary vector. This function is an alias for [binaryList()](https://docs.topk.io/sdk/topk-js/data#binarylist).
   *
   * Example:
   *
   * ```javascript
   * import { binaryVector } from "topk-js/data";
   *
   * binaryVector([0, 1, 1, 0])
   * ```
   */
  export function binaryVector(values: Array<number>): data.List
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing bytes data.
   *
   * Example:
   *
   * ```javascript
   * import { bytes } from "topk-js/data";
   *
   * bytes([0, 1, 1, 0])
   * ```
   */
  export function bytes(buffer: Array<number> | Buffer): Buffer
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing a 16-bit float vector.
   *
   * Example:
   *
   * ```javascript
   * import { f16Vector } from "topk-js/data";
   *
   * f16Vector([0.12, 0.67, 0.82, 0.53])
   * ```
   */
  export function f16Vector(values: Array<number>): data.List
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing a list of 32-bit floating point numbers.
   *
   * Example:
   *
   * ```javascript
   * import { f32List } from "topk-js/data";
   *
   * f32List([0.12, 0.67, 0.82, 0.53])
   * ```
   */
  export function f32List(values: Array<number>): data.List
  /**
   * Creates a [SparseVector](https://docs.topk.io/sdk/topk-js/data#SparseVector) type containing a sparse vector of 32-bit floats. This function is an alias for [f32SparseList()](https://docs.topk.io/sdk/topk-js/data#f32sparselist).
   *
   * Example:
   *
   * ```javascript
   * import { f32SparseVector } from "topk-js/data";
   *
   * f32SparseVector({0: 0.12, 6: 0.67, 17: 0.82, 97: 0.53})
   * ```
   */
  export function f32SparseVector(vector: Record<number, number>): data.SparseVector
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing a 32-bit float vector. This function is an alias for [f32List()](https://docs.topk.io/sdk/topk-js/data#f32list).
   *
   * Example:
   *
   * ```javascript
   * import { f32Vector } from "topk-js/data";
   *
   * f32Vector([0.12, 0.67, 0.82, 0.53])
   * ```
   */
  export function f32Vector(values: Array<number>): data.List
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing a list of 64-bit floating point numbers.
   *
   * Example:
   *
   * ```javascript
   * import { f64List } from "topk-js/data";
   *
   * f64List([0.12, 0.67, 0.82, 0.53])
   * ```
   */
  export function f64List(values: Array<number>): data.List
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing an 8-bit float vector.
   *
   * Example:
   *
   * ```javascript
   * import { f8Vector } from "topk-js/data";
   *
   * f8Vector([0.12, 0.67, 0.82, 0.53])
   * ```
   */
  export function f8Vector(values: Array<number>): data.List
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing a list of 32-bit signed integers.
   *
   * Example:
   *
   * ```javascript
   * import { i32List } from "topk-js/data";
   *
   * i32List([0, 1, 2, 3])
   * ```
   */
  export function i32List(values: Array<number>): data.List
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing a list of 64-bit signed integers.
   *
   * Example:
   *
   * ```javascript
   * import { i64List } from "topk-js/data";
   *
   * i64List([0, 1, 2, 3])
   * ```
   */
  export function i64List(values: Array<number>): data.List
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing an 8-bit signed integer vector. This function is an alias for [i8List()](https://docs.topk.io/sdk/topk-js/data#i8list).
   *
   * Example:
   *
   * ```javascript
   * import { i8Vector } from "topk-js/data";
   *
   * i8Vector([-128, 127, -1, 0, 1])
   * ```
   */
  export function i8Vector(values: Array<number>): data.List
  /**
   * Creates an [Image](https://docs.topk.io/sdk/topk-js/data#Image) type from encoded JPEG or PNG bytes.
   *
   * Example:
   *
   * ```javascript
   * import { readFileSync } from "fs";
   * import { image } from "topk-js/data";
   *
   * image(readFileSync("cover.jpg"))
   * ```
   */
  export function image(data: Buffer | Uint8Array): data.Image
  /**
   * Create a [Matrix](https://docs.topk.io/sdk/topk-js/data#Matrix) type containing matrix values.
   *
   * The `values` parameter must be an array of number arrays. When passing an array of number arrays,
   * the optional `valueType` parameter specifies the matrix type.
   * If `valueType` is not provided, the matrix defaults to f32.
   *
   * ```javascript
   * import { matrix } from "topk-js/data";
   *
   * // Array of number arrays with explicit type
   * matrix([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]], "f32")
   *
   * // Array of number arrays defaults to f32
   * matrix([[1.0, 2.0], [3.0, 4.0]])
   * ```
   */
  export function matrix(values: Array<Array<number>>, valueType?: data.MatrixValueType | undefined | null): data.Matrix
  /** Matrix element value type. */
  export type MatrixValueType =  'f32'|
  'f16'|
  'f8'|
  'u8'|
  'i8';
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing a list of strings.
   *
   * Example:
   *
   * ```javascript
   * import { stringList } from "topk-js/data";
   *
   * stringList(["foo", "bar", "baz"])
   * ```
   */
  export function stringList(values: Array<string>): data.List
  /**
   * Creates a [Struct](https://docs.topk.io/sdk/topk-js/data#Struct) type containing nested object values.
   *
   * Example:
   *
   * ```javascript
   * import { struct } from "topk-js/data";
   *
   * struct({ author: "alice", year: 2024 })
   * ```
   */
  export function struct(fields: Record<string, any>): data.Struct
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing a list of 32-bit unsigned integers.
   *
   * Example:
   *
   * ```javascript
   * import { u32List } from "topk-js/data";
   *
   * u32List([0, 1, 2, 3])
   * ```
   */
  export function u32List(values: Array<number>): data.List
  /**
   * Creates a [SparseVector](https://docs.topk.io/sdk/topk-js/data#SparseVector) type containing a sparse vector of 8-bit unsigned integers. This function is an alias for [u8SparseList()](https://docs.topk.io/sdk/topk-js/data#u8sparselist).
   *
   * Example:
   *
   * ```javascript
   * import { u8SparseVector } from "topk-js/data";
   *
   * u8SparseVector({0: 12, 6: 67, 17: 82, 97: 53})
   * ```
   */
  export function u8SparseVector(vector: Record<number, number>): data.SparseVector
  /**
   * Creates a [List](https://docs.topk.io/sdk/topk-js/data#List) type containing an 8-bit unsigned integer vector. This function is an alias for [u8List()](https://docs.topk.io/sdk/topk-js/data#u8list).
   *
   * Example:
   *
   * ```javascript
   * import { u8Vector } from "topk-js/data";
   *
   * u8Vector([0, 255, 1, 2, 3])
   * ```
   */
  export function u8Vector(values: Array<number>): data.List
}

export declare namespace query {
  /**
   * @internal
   * @hideconstructor
   */
  export class AggregateExpression {

  }
  /**
   * @internal
   * @hideconstructor
   */
  export class FunctionExpression {
    eq(other: LogicalExpression | string | number | boolean | null | undefined): LogicalExpression
    ne(other: LogicalExpression | string | number | boolean | null | undefined): LogicalExpression
    lt(other: LogicalExpression | number | string): LogicalExpression
    lte(other: LogicalExpression | number | string): LogicalExpression
    gt(other: LogicalExpression | number | string): LogicalExpression
    gte(other: LogicalExpression | number | string): LogicalExpression
    add(other: LogicalExpression | number): LogicalExpression
    sub(other: LogicalExpression | number): LogicalExpression
    mul(other: LogicalExpression | number): LogicalExpression
    div(other: LogicalExpression | number): LogicalExpression
    min(other: LogicalExpression | number | string): LogicalExpression
    max(other: LogicalExpression | number | string): LogicalExpression
    coalesce(other: LogicalExpression | number): LogicalExpression
    isNull(): LogicalExpression
    isNotNull(): LogicalExpression
    abs(): LogicalExpression
    ln(): LogicalExpression
    exp(): LogicalExpression
    sqrt(): LogicalExpression
    square(): LogicalExpression
    choose(x: LogicalExpression | string | number | boolean | null | undefined, y: LogicalExpression | string | number | boolean | null | undefined): LogicalExpression
    boost(condition: LogicalExpression | boolean, boost: LogicalExpression | number): LogicalExpression
  }
  /**
   * @internal
   * @hideconstructor
   */
  export class LogicalExpression {
    /** Returns a string representation of the logical expression. */
    toString(): string
    /** Checks if the expression evaluates to null. */
    isNull(): query.LogicalExpression
    /** Checks if the expression evaluates to a non-null value. */
    isNotNull(): query.LogicalExpression
    /** Computes the absolute value of the expression. */
    abs(): query.LogicalExpression
    /** Computes the natural logarithm of the expression. */
    ln(): query.LogicalExpression
    /** Computes the exponential of the expression. */
    exp(): query.LogicalExpression
    /** Computes the square root of the expression. */
    sqrt(): query.LogicalExpression
    /** Computes the square of the expression. */
    square(): query.LogicalExpression
    /** Checks if the expression equals another value. */
    eq(other: LogicalExpression | string | number | boolean | null | undefined): query.LogicalExpression
    /** Checks if the expression does not equal another value. */
    ne(other: LogicalExpression | string | number | boolean | null | undefined): query.LogicalExpression
    /** Checks if the expression is less than another value. */
    lt(other: LogicalExpression | number | string): query.LogicalExpression
    /** Checks if the expression is less than or equal to another value. */
    lte(other: LogicalExpression | number | string): query.LogicalExpression
    /** Checks if the expression is greater than another value. */
    gt(other: LogicalExpression | number | string): query.LogicalExpression
    /** Checks if the expression is greater than or equal to another value. */
    gte(other: LogicalExpression | number | string): query.LogicalExpression
    /** Adds another value to the expression. */
    add(other: LogicalExpression | number): query.LogicalExpression
    /** Subtracts another value from the expression. */
    sub(other: LogicalExpression | number): query.LogicalExpression
    /** Multiplies the expression by another value. */
    mul(other: LogicalExpression | number): query.LogicalExpression
    /** Divides the expression by another value. */
    div(other: LogicalExpression | number): query.LogicalExpression
    /** Computes the minimum of the expression and another value. */
    min(other: LogicalExpression | number | string): query.LogicalExpression
    /** Computes the maximum of the expression and another value. */
    max(other: LogicalExpression | number | string): query.LogicalExpression
    /**
     * Extracts a part of a timestamp expression as an integer.
     *
     * Supported parts:
     *
     * - `"year"` — calendar year
     * - `"month"` — 1-12
     * - `"week"` — ISO week number
     * - `"day"` — day of month, 1-31
     * - `"day_of_year"` — 1-366
     * - `"day_of_week"` — 0-6, Monday = 0
     * - `"hour"` — 0-23
     * - `"minute"` — 0-59
     * - `"second"` — 0-59
     * - `"millisecond"` — 0-999
     */
    datePart(part: query.DatePart): query.LogicalExpression
    /** Computes the logical AND of the expression and another expression. */
    and(other: LogicalExpression | boolean): query.LogicalExpression
    /** Computes the logical OR of the expression and another expression. */
    or(other: LogicalExpression | boolean): query.LogicalExpression
    /**
     * Checks if the expression starts with another value.
     * Can be applied on a string field or a list of strings field.
     *
     * ```ts
     * // Example:
     * import { field, startsWith } from "topk-js/query";
     * client.collection("books").query(
     *   filter(field("title").startsWith("The") | field("tags").startsWith("fiction"))
     * )
     * ```
     */
    startsWith(other: LogicalExpression | string): query.LogicalExpression
    /** Checks if the expression contains another value. */
    contains(other: LogicalExpression | string | number): query.LogicalExpression
    /** Checks if the expression is in another value. */
    in(other: LogicalExpression | string | Array<string> | Array<number> | data.List): query.LogicalExpression
    /** Checks if the expression matches all terms against the field with keyword index. */
    matchAll(other: LogicalExpression | string | string[]): query.LogicalExpression
    /** Checks if the expression matches any term against the field with keyword index. */
    matchAny(other: LogicalExpression | string | string[]): query.LogicalExpression
    /** Coalesces nulls in the expression with another value. */
    coalesce(other: LogicalExpression | number): query.LogicalExpression
    /** Chooses between two values based on the expression. */
    choose(x: LogicalExpression | string | number | boolean | null | undefined, y: LogicalExpression | string | number | boolean | null | undefined): query.LogicalExpression
    /**
     * Multiplies the scoring expression by the provided `boost` value if the `condition` is true.
     * Otherwise, the scoring expression is unchanged (multiplied by 1).
     */
    boost(condition: LogicalExpression | boolean, boost: LogicalExpression | number): query.LogicalExpression
    /** Computes the number of `interval` units elapsed between the expression and `end`. */
    elapsed(end: LogicalExpression | number, interval: query.Interval): query.LogicalExpression
    /** Check if the expression matches the provided regexp pattern. */
    regexpMatch(other: string, flags?: string | null): query.LogicalExpression
  }
  /**
   * @internal
   * @hideconstructor
   * A query object that represents a sequence of query stages.
   *
   * Queries are built by chaining together different stages like select, filter, topk, etc.
   * Each stage performs a specific operation on the data.
   */
  export class Query {
    /** Adds a filter stage to the query. */
    filter(expr: LogicalExpression | FunctionExpression | TextExpression): query.Query
    /** Adds a select stage to the query. */
    select(exprs: Record<string, LogicalExpression | FunctionExpression>): query.Query
    /**
     * Adds a top-k stage to the query.
     *
     * @deprecated Use `.sort(expr, false).limit(k)` instead.
     */
    topk(expr: LogicalExpression | FunctionExpression, k: number, asc?: boolean | undefined | null): query.Query
    /** Adds a limit stage to the query. */
    limit(k: number): query.Query
    /** Adds an offset stage to the query. */
    offset(offset: number): query.Query
    /** Adds a sort stage to the query. */
    sort(expr: LogicalExpression | FunctionExpression, asc?: boolean | undefined | null): Query
    sort(expr: Array<SortExpr>): Query
    /** Adds a count stage to the query. */
    count(): query.Query
    /**
     * Adds a group-by stage to the query.
     *
     * Groups documents by one or more key expressions and computes aggregations for each group.
     */
    groupBy(keys: Record<string, LogicalExpression | FunctionExpression>, aggs: Record<string, AggregateExpression>): query.Query
  }
  export class TextExpression {
    /** Computes the logical AND of the expression and another text expression. */
    and(other: query.TextExpression): query.TextExpression
    /** Computes the logical OR of the expression and another text expression. */
    or(other: query.TextExpression): query.TextExpression
  }
  /** Creates an absolute value expression. */
  export function abs(expr: query.LogicalExpression): query.LogicalExpression
  /** Evaluates to true if each `expr` is true. */
  export function all(exprs: Array<query.LogicalExpression>): query.LogicalExpression
  /** Evaluates to true if at least one `expr` is true. */
  export function any(exprs: Array<query.LogicalExpression>): query.LogicalExpression
  /** @ignore */
  export type BinaryOperator =  'and'|
  'or'|
  'eq'|
  'neq'|
  'lt'|
  'lte'|
  'gt'|
  'gte'|
  'startsWith'|
  'contains'|
  'in'|
  'add'|
  'sub'|
  'mul'|
  'div'|
  'matchAll'|
  'matchAny'|
  'coalesce'|
  'min'|
  'max'|
  'datePart';
  export type DatePart =  'year'|
  'month'|
  'week'|
  'day'|
  'day_of_year'|
  'day_of_week'|
  'hour'|
  'minute'|
  'second'|
  'millisecond';
  /** Creates a field reference expression. */
  export function field(name: string): query.LogicalExpression
  /** Creates a new query with a filter stage. */
  export function filter(expr: LogicalExpression | FunctionExpression | TextExpression): query.Query
  /**
   * Creates a new query with a group-by stage.
   *
   * Groups documents by one or more key expressions and computes aggregations for each group.
   */
  export function groupBy(keys: Record<string, LogicalExpression>, aggs: Record<string, AggregateExpression>): query.Query
  export type Interval =  'millisecond'|
  'second'|
  'minute'|
  'hour'|
  'day'|
  'week';
  /** Creates a literal value expression. */
  export function literal(value: number | string | string[] | number[] | boolean | Date | data.List): query.LogicalExpression
  /**
   * Perform a BM25 keyword search using TopK's built-in tokenizer.
   *
   * The `token` argument is a raw query string — TopK tokenizes it automatically,
   * removes stop words, and scores documents using BM25. Pass the full query string
   * directly; tokenization and stop-word removal happen server-side.
   *
   * - `options.field`: restrict matching to a specific keyword-indexed field (default: all).
   * - `options.weight`: scale the BM25 contribution of this expression (default: 1.0).
   * - `options.all`: if true, require all tokens to match (AND); default is any-token (OR).
   */
  export function match(token: string, options?: query.MatchOptions | undefined | null): query.TextExpression
  /**
   * Options for text matching.
   *
   * This struct contains configuration options for text matching operations,
   * including field specification, weight, and matching behavior.
   */
  export interface MatchOptions {
    /** Field to match against */
    field?: string
    /** Weight for the match */
    weight?: number
    /** Whether to match all terms */
    all?: boolean
  }
  /** A token for match_tokens */
  export interface MatchTokenInput {
    /** The token to match */
    token: string
    /** Weight for the term (defaults to 1.0) */
    weight?: number
  }
  /**
   * Creates a text match expression from multiple tokens with optional per-token weights.
   * Each token can be a string (with the default weight of 1.0) or a `MatchTokenInput` object.
   */
  export function matchTokens(tokens: Array<string | MatchTokenInput>, options?: query.MatchTokensOptions | undefined | null): query.TextExpression
  /** Options for match_tokens. */
  export interface MatchTokensOptions {
    /** Field to match against */
    field?: string
    /** Whether to match all terms */
    all?: boolean
  }
  /** Creates a MAX expression that returns the larger of two values. */
  export function max(left: LogicalExpression | number | string, right: LogicalExpression | number | string): query.LogicalExpression
  /** Creates a MIN expression that returns the smaller of two values. */
  export function min(left: LogicalExpression | number | string, right: LogicalExpression | number | string): query.LogicalExpression
  /** Creates a logical NOT expression. */
  export function not(expr: query.LogicalExpression): query.LogicalExpression
  /** Creates a new query with a select stage. */
  export function select(exprs: Record<string, LogicalExpression | FunctionExpression>): query.Query
  /**
   * Adds an optional BM25 scoring term without filtering documents from the result set.
   *
   * Documents containing the term receive a higher BM25 score, while documents that
   * do not contain it remain eligible for the results. Use `should()` together with
   * `match()` when some terms are required and others should only influence ranking.
   *
   * When used on its own, `should()` matches the entire collection and ranks
   * documents according to how well they match the term.
   *
   * ```js
   * match("hobbit rings", { field: "title" }).and(should("lord", { field: "title" }))
   * ```
   *
   * This returns only documents matching `hobbit` or `rings`, while boosting
   * documents that also match `lord`.
   *
   * - `options.field`: Keyword-indexed field used for scoring. Searches all eligible fields when omitted.
   * - `options.weight`: Multiplier applied to the term's BM25 contribution. Defaults to `1.0`.
   */
  export function should(token: string, options?: query.ShouldOptions | undefined | null): query.TextExpression
  /** Options for `should` scoring. */
  export interface ShouldOptions {
    /** Field to score against */
    field?: string
    /** Weight for the term */
    weight?: number
  }
  /** An expression to sort by with its sort order. */
  export interface SortExpr {
    /** The expression to sort by. */
    expr: LogicalExpression | FunctionExpression
    /** Sort order. */
    order: query.SortOrder
  }
  /** Sort order. */
  export type SortOrder =  'asc'|
  'desc';
  export interface Term {
    /** The token to match. */
    token: string
    /** The field to match against. */
    field?: string
    /** The weight of the term. */
    weight: number
  }
  /** @ignore */
  export type TernaryOperator =  'choose'|
  'regexpMatch'|
  'elapsed';
  /** @ignore */
  export type UnaryOperator =  'not'|
  'isNull'|
  'isNotNull'|
  'abs'|
  'ln'|
  'exp'|
  'sqrt'|
  'square';
}

export declare namespace query_agg {
  /** Calculate the average value of the given field. */
  export function avg(field: string): query.AggregateExpression
  /**
   * Count the number of non-null values for the given field.
   * If not provided, count the number of rows in the input.
   */
  export function count(field?: string | undefined | null): query.AggregateExpression
  /** Count the approximate number of distinct non-null values of the given field. */
  export function countDistinct(field: string): query.AggregateExpression
  /** Find the maximum value of the given field. */
  export function max(field: string): query.AggregateExpression
  /** Find the minimum value of the given field. */
  export function min(field: string): query.AggregateExpression
  /** Calculate the approximate `q`-quantile of the given field, where `q` is in `[0, 1]`. */
  export function quantile(field: string, q: number): query.AggregateExpression
  /** Sum the values of the given field. */
  export function sum(field: string): query.AggregateExpression
}

export declare namespace query_fn {
  /** Computes the BM25 score for a keyword search. */
  export function bm25Score(options?: query_fn.Bm25ScoreOptions | undefined | null): query.FunctionExpression
  /** Options for BM25 scoring. */
  export interface Bm25ScoreOptions {
    /** BM25 parameter b (0-1) */
    b?: number
    /** BM25 parameter k1 (>= 0) */
    k1?: number
  }
  /**
   * Computes the semantic similarity between a field and a document.
   *
   * Unlike [`semanticSimilarity()`](#semanticsimilarity), which embeds its input as a search query,
   * `documentSimilarity()` embeds its input as a document. Use it to find documents similar to
   * an existing article, passage or image.
   *
   * ```javascript
   * import { field, fn, select } from "topk-js/query";
   *
   * client.collection("books").query(
   *   select({
   *     title: field("title"),
   *     summary_similarity: fn.documentSimilarity(
   *       "summary",
   *       "A young man drifts through New York after being expelled from school."
   *     )
   *   })
   *   .sort(field("summary_similarity"), false).limit(10)
   * )
   * ```
   *
   * To search with an image, pass an [`Image`](https://docs.topk.io/sdk/topk-js/data#Image).
   * The field can store images or text.
   *
   * ```javascript
   * import { readFileSync } from "node:fs";
   * import { image } from "topk-js/data";
   * import { field, fn, select } from "topk-js/query";
   *
   * client.collection("books").query(
   *   select({
   *     title: field("title"),
   *     cover_similarity: fn.documentSimilarity("cover", image(readFileSync("cover.jpg")))
   *   })
   *   .sort(field("cover_similarity"), false).limit(10)
   * )
   * ```
   */
  export function documentSimilarity(field: string, doc: string | data.Image): query.FunctionExpression
  /**
   * Calculate the multi-vector distance between a field and a query matrix.
   *
   * The query matrix can be an array of number arrays (defaults to f32),
   * or a [`Matrix`](https://docs.topk.io/sdk/topk-js/data#Matrix) instance. To specify a different matrix type,
   * use [`matrix()`](https://docs.topk.io/sdk/topk-js/data#matrix) with `valueType`.
   *
   * The optional `candidates` parameter limits the number of candidate vectors considered during retrieval.
   *
   * ```javascript
   * import { field, fn, select } from "topk-js/query";
   *
   * client.collection("books").query(
   *   select({
   *     title: field("title"),
   *     title_distance: fn.multiVectorDistance(
   *       "title_embedding",
   *       [[0.1, 0.2, 0.3, ...], [0.4, 0.5, 0.6, ...]],
   *       100
   *     )
   *   })
   *   .sort(field("title_distance"), false).limit(10)
   * )
   * ```
   */
  export function multiVectorDistance(field: string, query: Array<Array<number>> | data.Matrix, candidates?: number | undefined | null): query.FunctionExpression
  /** Computes the semantic similarity between a field and a query string. */
  export function semanticSimilarity(field: string, query: string): query.FunctionExpression
  /** Computes the vector distance between a field and a query vector. */
  export function vectorDistance(field: string, query: Array<number> | Record<number, number> | data.List | data.SparseVector, options?: query_fn.VectorDistanceOptions | undefined | null): query.FunctionExpression
  export interface VectorDistanceOptions {
    skipRefine?: boolean
  }
}

export declare namespace schema {
  /**
   * @internal
   * @hideconstructor
   */
  export class FieldIndex {

  }
  /**
   * @internal
   * @hideconstructor
   */
  export class FieldSpec {
    /**
     * Marks the field as required. All fields are optional by default.
     *
     * Example:
     *
     * ```javascript
     * import { text } from "topk-js/schema";
     *
     * await client.collections().create("books", {
     *   title: text().required()
     * });
     * ```
     */
    required(): schema.FieldSpec
    /**
     * Creates an index on a field.
     *
     * Example:
     *
     * ```javascript
     * import { text, keywordIndex } from "topk-js/schema";
     *
     * await client.collections().create("books", {
     *   title: text().index(keywordIndex())
     * });
     * ```
     */
    index(index: schema.FieldIndex): schema.FieldSpec
    /** @ignore */
    toString(): string
  }
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `binary_vector` values.
   *
   * Example:
   *
   * ```javascript
   * import { binaryVector } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title_embedding: binaryVector({ dimension: 128 })
   * });
   * ```
   */
  export function binaryVector(options: schema.VectorOptions): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `bool` values.
   *
   * Example:
   *
   * ```javascript
   * import { bool } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   is_published: bool()
   * });
   * ```
   */
  export function bool(): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `bytes` values.
   *
   * Example:
   *
   * ```javascript
   * import { bytes } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   image: bytes()
   * });
   * ```
   */
  export function bytes(): schema.FieldSpec
  /** @ignore */
  export type DataType =
    | { type: 'Text' }
    | { type: 'Integer' }
    | { type: 'Float' }
    | { type: 'Boolean' }
    | { type: 'F8Vector', dimension: number }
    | { type: 'F16Vector', dimension: number }
    | { type: 'F32Vector', dimension: number }
    | { type: 'U8Vector', dimension: number }
    | { type: 'I8Vector', dimension: number }
    | { type: 'BinaryVector', dimension: number }
    | { type: 'F32SparseVector' }
    | { type: 'F16SparseVector' }
    | { type: 'F8SparseVector' }
    | { type: 'I8SparseVector' }
    | { type: 'U8SparseVector' }
    | { type: 'Bytes' }
    | { type: 'Timestamp' }
    | { type: 'Image' }
    | { type: 'List', valueType: ListValueType }
    | { type: 'Struct', fields: Record<string, FieldSpec> }
    | { type: 'Matrix', dimension: number, valueType: data.MatrixValueType }
    | { type: 'Unknown' }
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `f16_vector` values.
   *
   * Example:
   *
   * ```javascript
   * import { f16Vector } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title_embedding: f16Vector({ dimension: 1536 })
   * });
   * ```
   */
  export function f16Vector(options: schema.VectorOptions): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `f32_sparse_vector` values.
   *
   * Note: Sparse vectors use u32 dimension indices to support dictionaries of up to 2^32 - 1 terms.
   *
   * Example:
   *
   * ```javascript
   * import { f32SparseVector } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   sparse_field: f32SparseVector()
   * });
   * ```
   */
  export function f32SparseVector(): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `f32_vector` values.
   *
   * Example:
   *
   * ```javascript
   * import { f32Vector } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title_embedding: f32Vector({ dimension: 1536 })
   * });
   * ```
   */
  export function f32Vector(options: schema.VectorOptions): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `f8_vector` values.
   *
   * Example:
   *
   * ```javascript
   * import { f8Vector } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title_embedding: f8Vector({ dimension: 1536 })
   * });
   * ```
   */
  export function f8Vector(options: schema.VectorOptions): schema.FieldSpec
  /** @ignore */
  export type FieldIndexUnion =
    | { type: 'KeywordIndex', indexType: KeywordIndexType }
    | { type: 'VectorIndex', metric: VectorDistanceMetric }
    | { type: 'SemanticIndex', invertedIndex?: InvertedIndexType }
    | { type: 'NGramIndex' }
    | { type: 'MultiVectorIndex', metric: MultiVectorDistanceMetric, quantization?: MultiVectorQuantization, width?: number, topK?: number }
    | { type: 'Unknown' }
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `float` values.
   *
   * Example:
   *
   * ```javascript
   * import { float } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   price: float()
   * });
   * ```
   */
  export function float(): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `i8_vector` values.
   *
   * Example:
   *
   * ```javascript
   * import { i8Vector } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title_embedding: i8Vector({ dimension: 1536 })
   * });
   * ```
   */
  export function i8Vector(options: schema.VectorOptions): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `image` values.
   *
   * Images are stored as JPEG or PNG. When upserting images, use [`image()`](https://docs.topk.io/sdk/topk-js/data#image).
   *
   * Example:
   *
   * ```javascript
   * import { image, semanticIndex } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   cover: image().index(semanticIndex())
   * });
   * ```
   */
  export function image(): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `int` values.
   *
   * Example:
   *
   * ```javascript
   * import { int } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   published_year: int()
   * });
   * ```
   */
  export function int(): schema.FieldSpec
  export type InvertedIndexType =  'keyword'|
  'ngram'|
  'none';
  /**
   * Creates a [FieldIndex](https://docs.topk.io/sdk/topk-js/schema#FieldIndex) type for `keyword_index` values.
   *
   * Supported `index_type`s:
   * - `text` (default) - text is tokenized before indexing
   * - `exact` - text is indexed as a single term
   *
   * Example:
   *
   * ```javascript
   * import { text, keywordIndex } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title: text().index(keywordIndex())
   * });
   * ```
   *
   * Adding a keyword index allows you to perform keyword search on this field.
   */
  export function keywordIndex(indexType?: schema.KeywordIndexType | undefined | null): schema.FieldIndex
  export type KeywordIndexType =  'text'|
  'exact';
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `list` values.
   *
   * Example:
   *
   * ```javascript
   * import { list } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   tags: list({ valueType: "text" })
   * });
   * ```
   */
  export function list(options: schema.ListOptions): schema.FieldSpec
  /**
   * Options for list field specifications.
   *
   * This struct contains configuration options for list fields,
   * including the type of values the list can contain.
   */
  export interface ListOptions {
    /** The type of values the list can contain */
    valueType: schema.ListValueType
  }
  export type ListValueType =  'text'|
  'integer'|
  'float';
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `matrix` values.
   *
   * Example:
   *
   * ```javascript
   * import { matrix } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   token_embeddings: matrix({ dimension: 7, valueType: "f32" })
   * });
   * ```
   */
  export function matrix(options: schema.MatrixOptions): schema.FieldSpec
  /**
   * Options for matrix field specifications.
   *
   * This struct contains configuration options for matrix fields,
   * including the dimension and value type.
   */
  export interface MatrixOptions {
    /** The dimension (number of columns) of the matrix */
    dimension: number
    /** The value type of the matrix elements */
    valueType: schema.MatrixValueType
  }
  export type MatrixValueType =  'f32'|
  'f16'|
  'f8'|
  'u8'|
  'i8';
  export type MultiVectorDistanceMetric =  'maxsim';
  /**
   * Creates a [FieldIndex](https://docs.topk.io/sdk/topk-js/schema#FieldIndex) type for `multi_vector_index` values.
   *
   * Example:
   *
   * ```javascript
   * import { matrix, multiVectorIndex } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   token_embeddings: matrix({ dimension: 7, valueType: "f32" }).index(
   *     multiVectorIndex({ metric: "max_sim" })
   *   )
   * });
   * ```
   */
  export function multiVectorIndex(options: schema.MultiVectorIndexOptions): schema.FieldIndex
  /**
   * Options for multi-vector index specifications.
   *
   * This struct contains configuration options for multi-vector indexes,
   * including the distance metric to use.
   */
  export interface MultiVectorIndexOptions {
    /** The distance metric to use for multi-vector similarity */
    metric: schema.MultiVectorDistanceMetric
    /** The quantization to use for multi-vector values */
    quantization?: schema.MultiVectorQuantization
    /** Width of the sparse projection */
    width?: number
    /** Top-k projected values to keep */
    topK?: number
  }
  export type MultiVectorQuantization =  '1bit'|
  '2bit'|
  'scalar';
  /**
   * Creates a [FieldIndex](https://docs.topk.io/sdk/topk-js/schema#FieldIndex) type for `ngram_index` values.
   *
   * Example:
   *
   * ```javascript
   * import { text, ngramIndex } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title: text().index(ngramIndex())
   * });
   * ```
   */
  export function ngramIndex(): schema.FieldIndex
  /**
   * Creates a [FieldIndex](https://docs.topk.io/sdk/topk-js/schema#FieldIndex) type for `semantic_index` values.
   *
   * On text fields, `semanticIndex()` also builds an inverted index over the raw text:
   * - `keyword` (default) - supports BM25 keyword search
   * - `ngram` - accelerates `contains` and `regexp_match` filters
   * - `none` - no inverted index
   *
   * Example:
   *
   * ```javascript
   * import { text, semanticIndex } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title: text().index(semanticIndex()),
   *   body: text().index(semanticIndex({ invertedIndex: "ngram" }))
   * });
   * ```
   */
  export function semanticIndex(options?: schema.SemanticIndexOptions | undefined | null): schema.FieldIndex
  /** Options for semantic index specifications. */
  export interface SemanticIndexOptions {
    /** Inverted index built over the raw text: `keyword` (default), `ngram` or `none` */
    invertedIndex?: schema.InvertedIndexType
  }
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `struct` values.
   *
   * Example:
   *
   * ```javascript
   * import { struct, text, int } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   meta: struct({ author: text(), year: int() })
   * });
   * ```
   */
  export function struct(fields: Record<string, SchemaFieldSpec>): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `text` values.
   *
   * Example:
   *
   * ```javascript
   * import { text } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title: text()
   * });
   * ```
   */
  export function text(): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `timestamp` values.
   *
   * Timestamps are stored as milliseconds since UNIX epoch.
   *
   * When upserting timestamps, use:
   * - `Date` objects
   * - `number` — epoch milliseconds
   *
   * Example:
   *
   * ```javascript
   * import { timestamp } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   published_ts: timestamp()
   * });
   * ```
   */
  export function timestamp(): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `u8_sparse_vector` values.
   *
   * Note: Sparse vectors use u32 dimension indices to support dictionaries of up to 2^32 - 1 terms.
   *
   * Example:
   *
   * ```javascript
   * import { u8SparseVector } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   sparse_field: u8SparseVector()
   * });
   * ```
   */
  export function u8SparseVector(): schema.FieldSpec
  /**
   * Creates a [FieldSpec](https://docs.topk.io/sdk/topk-js/schema#FieldSpec) type for `u8_vector` values.
   *
   * Example:
   *
   * ```javascript
   * import { u8Vector } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title_embedding: u8Vector({ dimension: 1536 })
   * });
   * ```
   */
  export function u8Vector(options: schema.VectorOptions): schema.FieldSpec
  export type VectorDistanceMetric =  'cosine'|
  'euclidean'|
  'dot_product'|
  'hamming';
  /**
   * Creates a [FieldIndex](https://docs.topk.io/sdk/topk-js/schema#FieldIndex) type for `vector_index` values.
   *
   * Supported `metric`s:
   * - `euclidean` (not supported for sparse vectors)
   * - `cosine` (not supported for sparse vectors)
   * - `dot_product` (supported for dense and sparse vectors)
   * - `hamming` (only supported for binary_vector type)
   *
   * Example:
   *
   * ```javascript
   * import { f32Vector, vectorIndex } from "topk-js/schema";
   *
   * await client.collections().create("books", {
   *   title_embedding: f32Vector({ dimension: 1536 }).index(
   *     vectorIndex({ metric: "cosine" })
   *   )
   * });
   * ```
   */
  export function vectorIndex(options: schema.VectorIndexOptions): schema.FieldIndex
  /**
   * Options for vector index specifications.
   *
   * This struct contains configuration options for vector indexes,
   * including the distance metric to use.
   */
  export interface VectorIndexOptions {
    /** The distance metric to use for vector similarity */
    metric: schema.VectorDistanceMetric
  }
  /**
   * Options for vector field specifications.
   *
   * This struct contains configuration options for vector fields,
   * including the required dimension parameter.
   */
  export interface VectorOptions {
    /** The dimension of the vector */
    dimension: number
  }
}
