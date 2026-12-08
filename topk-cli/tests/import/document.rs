use rstest::rstest;
use topk::import::source::{Scan, SourceLocation};
use topk::import::{Error, Field, Plan, To};
use topk_rs::proto::v1::control::field_type_list::ListValueType;
use topk_rs::proto::v1::control::field_type_matrix::MatrixValueType;
use topk_rs::proto::v1::control::{
    field_index::Index, FieldIndex, FieldSpec, MultiVectorDistanceMetric, MultiVectorIndex,
};
use topk_rs::proto::v1::data::{Document, Value};
use topk_rs::{doc, schema};

use crate::import::common::refused;

fn document_plan<const N: usize>(fields: [(&str, Field); N]) -> Plan {
    Plan {
        source: "part.parquet".into(),
        format: None,
        to: To::Collection("test".into()),
        scan: Scan {
            from: SourceLocation::Local("part.parquet".into()),
            filter: None,
            limit: None,
            file_schema: Vec::new(),
            shard: None,
        },
        id: "_id".into(),
        fields: fields
            .into_iter()
            .map(|(name, field)| (name.into(), field))
            .collect(),
        partition: None,
        exclude: Vec::new(),
    }
}

/// Every accepted (declared field, source cell) pair. A binary cell is a packed
/// little-endian array whose element width follows from `dim`, not the declared
/// type; a JSON string cell reshapes into any container.
#[rstest]
#[case::text_from_string(FieldSpec::text(false), Value::string("hello"), Value::string("hello"))]
#[case::text_from_bool(FieldSpec::text(false), Value::bool(true), Value::string("true"))]
#[case::text_from_int(FieldSpec::text(false), Value::i64(42), Value::string("42"))]
#[case::text_from_float(FieldSpec::text(false), Value::f64(4.3), Value::string("4.3"))]
#[case::text_from_utf8_bytes(FieldSpec::text(false), Value::bytes(b"hello".to_vec()), Value::string("hello"))]
#[case::text_from_struct(FieldSpec::text(false), Value::r#struct([("a", Value::i64(1))]), Value::string(r#"{"a":1}"#))]
#[case::int_from_int(FieldSpec::integer(false), Value::i64(42), Value::i64(42))]
#[case::int_from_integral_float(FieldSpec::integer(false), Value::f64(4.0), Value::i64(4))]
#[case::int_at_lower_bound(FieldSpec::integer(false), Value::f64(i64::MIN as f64), Value::i64(i64::MIN))]
#[case::int_below_upper_bound(FieldSpec::integer(false), Value::f64(((1_u64 << 63) - 1024) as f64), Value::i64(i64::MAX - 1023))]
#[case::int_from_bool(FieldSpec::integer(false), Value::bool(true), Value::i64(1))]
#[case::int_from_string(FieldSpec::integer(false), Value::string("42"), Value::i64(42))]
#[case::int_from_padded_string(FieldSpec::integer(false), Value::string("  42  "), Value::i64(42))]
#[case::int_from_negative_string(FieldSpec::integer(false), Value::string("-7"), Value::i64(-7))]
#[case::int_from_decimal_string(FieldSpec::integer(false), Value::string("3.00"), Value::i64(3))]
#[case::float_from_int(FieldSpec::float(false), Value::i64(1), Value::f64(1.0))]
#[case::float_from_float(FieldSpec::float(false), Value::f64(4.25), Value::f64(4.25))]
#[case::float_from_padded_string(
    FieldSpec::float(false),
    Value::string(" 4.25 "),
    Value::f64(4.25)
)]
#[case::bool_from_bool(FieldSpec::boolean(false), Value::bool(true), Value::bool(true))]
#[case::bool_from_nonzero_int(FieldSpec::boolean(false), Value::i64(3), Value::bool(true))]
#[case::bool_from_zero_int(FieldSpec::boolean(false), Value::i64(0), Value::bool(false))]
#[case::bool_from_true_word(FieldSpec::boolean(false), Value::string("yes"), Value::bool(true))]
#[case::bool_from_false_word(FieldSpec::boolean(false), Value::string("no"), Value::bool(false))]
#[case::bool_from_false_digit(FieldSpec::boolean(false), Value::string("0"), Value::bool(false))]
#[case::bytes_stay_bytes(FieldSpec::bytes(false), Value::bytes(vec![0xde, 0xad]), Value::bytes(vec![0xde, 0xad]))]
#[case::struct_from_json(FieldSpec::r#struct(false, Vec::<(String, FieldSpec)>::new()), Value::string(r#"{"k": {"deep": 1}}"#), Value::r#struct([("k", Value::r#struct([("deep", Value::i64(1))]))]))]
#[case::int_list_from_ints(FieldSpec::list(false, ListValueType::Integer), Value::list(vec![1_i64, 2]), Value::list(vec![1_i64, 2]))]
#[case::int_list_from_i32(FieldSpec::list(false, ListValueType::Integer), Value::list(vec![1_i32, 2]), Value::list(vec![1_i64, 2]))]
#[case::int_list_integral_floats(FieldSpec::list(false, ListValueType::Integer), Value::list(vec![1.0_f64, 2.0]), Value::list(vec![1_i64, 2]))]
#[case::int_list_from_json(FieldSpec::list(false, ListValueType::Integer), Value::string("[1, 2]"), Value::list(vec![1_i64, 2]))]
#[case::int_list_decimal_strings(FieldSpec::list(false, ListValueType::Integer), Value::list(vec!["1.00", "2"]), Value::list(vec![1_i64, 2]))]
#[case::float_list_from_floats(FieldSpec::list(false, ListValueType::Float), Value::list(vec![0.5_f64, 1.5]), Value::list(vec![0.5_f32, 1.5]))]
#[case::float_list_from_ints(FieldSpec::list(false, ListValueType::Float), Value::list(vec![1_i64, 2]), Value::list(vec![1.0_f32, 2.0]))]
#[case::float_list_from_json(FieldSpec::list(false, ListValueType::Float), Value::string("[0.5, 1.5]"), Value::list(vec![0.5_f32, 1.5]))]
#[case::float_list_decimal_strings(FieldSpec::list(false, ListValueType::Float), Value::list(vec!["1.50", "2.25"]), Value::list(vec![1.5_f32, 2.25]))]
#[case::text_list_from_strings(FieldSpec::list(false, ListValueType::String), Value::list(vec!["a", "b"]), Value::list(vec!["a", "b"]))]
#[case::text_list_from_json(FieldSpec::list(false, ListValueType::String), Value::string(r#"["a", "b"]"#), Value::list(vec!["a", "b"]))]
#[case::vector_f32(FieldSpec::f32_vector(3, false), Value::list(vec![1_i64, 2, 3]), Value::list(vec![1.0_f32, 2.0, 3.0]))]
#[case::vector_f32_pgvector_text(FieldSpec::f32_vector(3, false), Value::string("[1,2,3]"), Value::list(vec![1.0_f32, 2.0, 3.0]))]
#[case::vector_f32_json_floats(FieldSpec::f32_vector(3, false), Value::string("[0.5, 1.5, 2.5]"), Value::list(vec![0.5_f32, 1.5, 2.5]))]
#[case::vector_f32_from_floats(FieldSpec::f32_vector(3, false), Value::list(vec![0.5_f64, 1.5, 2.5]), Value::list(vec![0.5_f32, 1.5, 2.5]))]
#[case::vector_f16(FieldSpec::f16_vector(3, false), Value::list(vec![1_i64, 2, 3]), Value::list(vec![half::f16::from_f32(1.0), half::f16::from_f32(2.0), half::f16::from_f32(3.0)]))]
#[case::vector_f8(FieldSpec::f8_vector(3, false), Value::list(vec![1_i64, 2, 3]), Value::list(vec![float8::F8E4M3::from_f32(1.0), float8::F8E4M3::from_f32(2.0), float8::F8E4M3::from_f32(3.0)]))]
#[case::vector_u8(FieldSpec::u8_vector(3, false), Value::list(vec![1_i64, 2, 3]), Value::list(vec![1_u8, 2, 3]))]
#[case::vector_u8_integral_floats(FieldSpec::u8_vector(3, false), Value::list(vec![1.0_f64, 2.0, 3.0]), Value::list(vec![1_u8, 2, 3]))]
#[case::vector_i8(FieldSpec::i8_vector(3, false), Value::list(vec![1_i64, 2, 3]), Value::list(vec![1_i8, 2, 3]))]
#[case::vector_binary(FieldSpec::binary_vector(3, false), Value::list(vec![1_i64, 2, 3]), Value::list(vec![1_u8, 2, 3]))]
#[case::vector_f16_at_max(FieldSpec::f16_vector(1, false), Value::list(vec![65504.0_f64]), Value::list(vec![half::f16::MAX]))]
#[case::vector_f8_in_range(FieldSpec::f8_vector(1, false), Value::list(vec![400.0_f64]), Value::list(vec![float8::F8E4M3::from_f64(400.0)]))]
#[case::packed_f16_to_f32(FieldSpec::f32_vector(3, false), le_f16(&[1.0, 2.0, 3.0]), Value::list(vec![1.0_f32, 2.0, 3.0]))]
#[case::packed_f32_to_f32(FieldSpec::f32_vector(3, false), le_f32(&[0.5, 1.5, 2.5]), Value::list(vec![0.5_f32, 1.5, 2.5]))]
#[case::packed_f64_to_f32(FieldSpec::f32_vector(3, false), le_f64(&[0.5, 1.5, 2.5]), Value::list(vec![0.5_f32, 1.5, 2.5]))]
#[case::packed_f32_to_f16(FieldSpec::f16_vector(3, false), le_f32(&[1.0, 2.0, 3.0]), Value::list(vec![half::f16::from_f32(1.0), half::f16::from_f32(2.0), half::f16::from_f32(3.0)]))]
#[case::packed_u8_from_bytes(FieldSpec::u8_vector(3, false), Value::bytes(vec![1, 2, 3]), Value::list(vec![1_u8, 2, 3]))]
#[case::packed_i8_signed_bytes(FieldSpec::i8_vector(3, false), Value::bytes(vec![0xff, 2, 3]), Value::list(vec![-1_i8, 2, 3]))]
#[case::packed_binary_from_bytes(FieldSpec::binary_vector(3, false), Value::bytes(vec![1, 2, 3]), Value::list(vec![1_u8, 2, 3]))]
#[case::matrix_stays_a_matrix(FieldSpec::matrix(false, 3, MatrixValueType::F32), Value::matrix(3, vec![1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0]), Value::matrix(3, vec![1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0]))]
#[case::matrix_f32_flat_list(FieldSpec::matrix(false, 3, MatrixValueType::F32), Value::list(vec![1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0]), Value::matrix(3, vec![1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0]))]
#[case::matrix_f16_flat_list(FieldSpec::matrix(false, 3, MatrixValueType::F16), Value::list(vec![1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0]), Value::matrix(3, vec![half::f16::from_f32(1.0), half::f16::from_f32(2.0), half::f16::from_f32(3.0), half::f16::from_f32(4.0), half::f16::from_f32(5.0), half::f16::from_f32(6.0)]))]
#[case::matrix_u8_flat_list(FieldSpec::matrix(false, 3, MatrixValueType::U8), Value::list(vec![1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0]), Value::matrix(3, vec![1_u8, 2, 3, 4, 5, 6]))]
#[case::matrix_i8_flat_list(FieldSpec::matrix(false, 3, MatrixValueType::I8), Value::list(vec![1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0]), Value::matrix(3, vec![1_i8, 2, 3, 4, 5, 6]))]
#[case::matrix_from_json_text(FieldSpec::matrix(false, 2, MatrixValueType::F32), Value::string("[1.0, 2.0, 3.0, 4.0]"), Value::matrix(2, vec![1.0_f32, 2.0, 3.0, 4.0]))]
#[case::nested_f16(FieldSpec::matrix(false, 2, MatrixValueType::F16), Value::string("[[1,2],[3,4]]"), Value::matrix(2, [1., 2., 3., 4.].map(half::f16::from_f64).to_vec()))]
#[case::nested_f8(FieldSpec::matrix(false, 2, MatrixValueType::F8), Value::string("[[1,2],[3,4]]"), Value::matrix(2, [1., 2., 3., 4.].map(float8::F8E4M3::from_f64).to_vec()))]
#[case::nested_u8(FieldSpec::matrix(false, 2, MatrixValueType::U8), Value::string("[[1,2],[3,4]]"), Value::matrix(2, vec![1_u8, 2, 3, 4]))]
#[case::nested_i8(FieldSpec::matrix(false, 2, MatrixValueType::I8), Value::string("[[1,2],[3,4]]"), Value::matrix(2, vec![1_i8, 2, 3, 4]))]
#[case::sparse_f32_from_json(FieldSpec::f32_sparse_vector(false), Value::string(r#"{"3": 1.5, "1": 0.5}"#), Value::sparse_vector(vec![1, 3], vec![0.5, 1.5]))]
#[case::sparse_f32_from_struct(FieldSpec::f32_sparse_vector(false), Value::r#struct([("2", Value::f64(0.25))]), Value::sparse_vector(vec![2], vec![0.25]))]
#[case::sparse_u8_from_ints(FieldSpec::u8_sparse_vector(false), Value::r#struct([("7", Value::i64(3))]), Value::sparse_vector(vec![7], vec![3u8]))]
#[case::sparse_skips_null_entries(FieldSpec::f32_sparse_vector(false), Value::r#struct([("0", Value::f64(1.0)), ("3", Value::null()), ("7", Value::f64(0.5))]), Value::sparse_vector(vec![0, 7], vec![1.0, 0.5]))]
#[case::sparse_f32_parallel_lists(FieldSpec::f32_sparse_vector(false), Value::r#struct([("indices", Value::list(vec![3_i64, 1])), ("values", Value::list(vec![1.5_f64, 0.5]))]), Value::sparse_vector(vec![1, 3], vec![0.5, 1.5]))]
#[case::sparse_u8_parallel_lists(FieldSpec::u8_sparse_vector(false), Value::r#struct([("indices", Value::list(vec![7_i64])), ("values", Value::list(vec![3_i64]))]), Value::sparse_vector(vec![7], vec![3u8]))]
#[case::sparse_empty_parallel_lists(FieldSpec::f32_sparse_vector(false), Value::r#struct([("indices", Value::list(Vec::<i64>::new())), ("values", Value::list(Vec::<f64>::new()))]), Value::sparse_vector(Vec::<u32>::new(), Vec::<f32>::new()))]
#[case::image_from_jpeg_bytes(FieldSpec::image(false), Value::bytes(JPEG.to_vec()), Value::jpeg(JPEG))]
#[case::image_from_png_bytes(FieldSpec::image(false), Value::bytes(PNG.to_vec()), Value::png(PNG))]
#[case::image_from_data_uri(
    FieldSpec::image(false),
    Value::string("data:image/png;base64,iVBORw0KGgo="),
    Value::png(PNG)
)]
#[case::image_stays_image(FieldSpec::image(false), Value::jpeg(JPEG), Value::jpeg(JPEG))]
#[case::image_from_hf_struct(
    FieldSpec::image(false),
    Value::r#struct([("bytes", Value::bytes(PNG.to_vec())), ("path", Value::string("p.png"))]),
    Value::png(PNG)
)]
#[case::timestamp_from_sql_text(
    FieldSpec::timestamp(false),
    Value::string("2024-02-29 12:34:56.000000+00"),
    Value::i64(1_709_210_096_000)
)]
#[case::semantic_text_capped(
    FieldSpec::text(false).with_index(FieldIndex::semantic()),
    Value::string("é".repeat(32769)), Value::string("é".repeat(32768))
)]
#[case::plain_text_unchanged(
    FieldSpec::text(false), Value::string("é".repeat(32769)), Value::string("é".repeat(32769))
)]
#[case::null_text(FieldSpec::text(false), Value::null(), Value::null())]
#[case::null_vector(FieldSpec::f32_vector(3, false), Value::null(), Value::null())]
#[case::null_matrix(
    FieldSpec::matrix(false, 3, MatrixValueType::F32),
    Value::null(),
    Value::null()
)]
fn coerces(#[case] schema: FieldSpec, #[case] input: Value, #[case] expected: Value) {
    assert_eq!(
        Field::new(schema).coerce(&input).expect("coerces"),
        expected
    );
}

fn le_f16(ns: &[f32]) -> Value {
    Value::bytes(
        ns.iter()
            .flat_map(|n| half::f16::from_f32(*n).to_le_bytes())
            .collect::<Vec<u8>>(),
    )
}

fn le_f32(ns: &[f32]) -> Value {
    Value::bytes(ns.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>())
}

fn le_f64(ns: &[f64]) -> Value {
    Value::bytes(ns.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>())
}

#[rstest]
#[case::text_non_utf8_bytes(FieldSpec::text(false), Value::bytes(vec![0xff, 0xfe]), "not valid UTF-8")]
#[case::int_from_words(FieldSpec::integer(false), Value::string("x"), " to int")]
#[case::int_from_a_list(FieldSpec::integer(false), Value::list(vec![1_i64]), " to int")]
#[case::int_from_fractional_float(FieldSpec::integer(false), Value::f64(4.9), " to int")]
#[case::int_from_fractional_string(FieldSpec::integer(false), Value::string("3.7"), " to int")]
#[case::int_at_upper_bound(FieldSpec::integer(false), Value::f64((1_u64 << 63) as f64), " to int")]
#[case::int_list_upper_bound(FieldSpec::list(false, ListValueType::Integer), Value::list(vec![(1_u64 << 63) as f64]), " to int_list")]
#[case::int_from_huge_u64(FieldSpec::integer(false), Value::u64(u64::MAX), " to int")]
#[case::int_list_fractional_floats(FieldSpec::list(false, ListValueType::Integer), Value::list(vec![1.9_f64, 2.1]), " to int_list")]
#[case::int_list_huge_u64s(FieldSpec::list(false, ListValueType::Integer), Value::list(vec![u64::MAX]), " to int_list")]
#[case::u8_vector_fractional_floats(FieldSpec::u8_vector(3, false), Value::list(vec![1.9_f64, 2.9, 3.9]), " to u8_vector")]
#[case::u8_vector_from_negative(FieldSpec::u8_vector(3, false), Value::list(vec![-1.0_f64, 2.0, 3.0]), " to u8_vector")]
#[case::matrix_from_fraction(FieldSpec::matrix(false, 2, MatrixValueType::U8), Value::matrix(2, vec![1.5_f32, 2.0]), " to u8_matrix")]
#[case::matrix_from_negative(FieldSpec::matrix(false, 2, MatrixValueType::U8), Value::matrix(2, vec![-1.0_f32, 2.0]), " to u8_matrix")]
#[case::matrix_from_overflow(FieldSpec::matrix(false, 2, MatrixValueType::I8), Value::matrix(2, vec![128.0_f32, 2.0]), " to i8_matrix")]
#[case::u8_sparse_from_fraction(FieldSpec::u8_sparse_vector(false), Value::r#struct([("7", Value::f64(3.5))]), " to u8_sparse_vector")]
#[case::float_from_words(FieldSpec::float(false), Value::string("x"), " to float")]
#[case::bool_from_maybe(FieldSpec::boolean(false), Value::string("maybe"), " to bool")]
#[case::bool_from_a_float(FieldSpec::boolean(false), Value::f64(1.0), " to bool")]
#[case::bytes_from_a_string(FieldSpec::bytes(false), Value::string("hello"), " to bytes")]
#[case::struct_from_json_array(FieldSpec::r#struct(false, Vec::<(String, FieldSpec)>::new()), Value::string("[1, 2]"), " to struct")]
#[case::struct_from_an_int(FieldSpec::r#struct(false, Vec::<(String, FieldSpec)>::new()), Value::i64(1), " to struct")]
#[case::int_list_from_strings(FieldSpec::list(false, ListValueType::Integer), Value::list(vec!["a"]), " to int_list")]
#[case::float_list_from_strings(FieldSpec::list(false, ListValueType::Float), Value::list(vec!["a"]), " to float_list")]
#[case::text_list_from_ints(FieldSpec::list(false, ListValueType::String), Value::list(vec![1_i64]), " to text_list")]
#[case::sparse_from_word_key(
    FieldSpec::f32_sparse_vector(false),
    Value::string(r#"{"a": 1}"#),
    " to f32_sparse_vector"
)]
#[case::sparse_from_a_list(FieldSpec::f32_sparse_vector(false), Value::list(vec![1.0_f32]), " to f32_sparse_vector")]
#[case::sparse_ragged_parallel_lists( FieldSpec::f32_sparse_vector(false), Value::r#struct([("indices", Value::list(vec![1_i64, 2])), ("values", Value::list(vec![0.5_f64]))]),
    "sparse vector has 2 indices and 1 values"
)]
#[case::sparse_from_negative_index( FieldSpec::f32_sparse_vector(false), Value::r#struct([("indices", Value::list(vec![-1_i64])), ("values", Value::list(vec![0.5_f64]))]),
    " to f32_sparse_vector"
)]
#[case::vector_too_short(FieldSpec::f32_vector(3, false), Value::list(vec![1.0_f32, 2.0]), "vector has 2 values, declared dim=3")]
#[case::vector_too_long(FieldSpec::f32_vector(3, false), Value::list(vec![1.0_f32, 2.0, 3.0, 4.0]), "vector has 4 values, declared dim=3")]
#[case::vector_from_json_string(
    FieldSpec::f32_vector(3, false),
    Value::string("\"abc\""),
    " to f32_vector"
)]
#[case::vector_from_garbage_text(
    FieldSpec::f32_vector(3, false),
    Value::string("abc"),
    "expected value"
)]
#[case::packed_uneven( FieldSpec::f32_vector(3, false), Value::bytes(vec![0; 8]), "8 bytes does not divide into dim=3" )]
#[case::packed_width_three( FieldSpec::f32_vector(3, false), Value::bytes(vec![0; 9]), "is 3 bytes per element" )]
#[case::packed_floats_into_bytes( FieldSpec::u8_vector(3, false), Value::bytes(vec![0; 6]), "but u8_vector reads 1" )]
#[case::packed_non_finite( FieldSpec::f32_vector(1, false), le_f32(&[f32::INFINITY]), "non-finite float" )]
#[case::vector_f32_overflows(FieldSpec::f32_vector(1, false), Value::list(vec![1.0e300_f64]), " to f32_vector")]
#[case::vector_f16_overflows(FieldSpec::f16_vector(1, false), Value::list(vec![1.0e6_f64]), " to f16_vector")]
#[case::vector_f8_overflows(FieldSpec::f8_vector(1, false), Value::list(vec![1000.0_f64]), " to f8_vector")]
#[case::matrix_cols_mismatch(FieldSpec::matrix(false, 3, MatrixValueType::F32), Value::matrix(2, vec![1.0_f32, 2.0]), "matrix has 2 columns, declared cols=3")]
#[case::matrix_uneven(FieldSpec::matrix(false, 3, MatrixValueType::F32), Value::list(vec![1.0_f32, 2.0, 3.0, 4.0]), "4 values do not divide into cols=3")]
#[case::matrix_from_text(
    FieldSpec::matrix(false, 3, MatrixValueType::F32),
    Value::string("abc"),
    "expected value"
)]
#[case::image_from_other_bytes(FieldSpec::image(false), Value::bytes(b"GIF89a".to_vec()), "not a JPEG or PNG")]
#[case::image_mislabelled_uri(
    FieldSpec::image(false),
    Value::string("data:image/jpeg;base64,R0lGODlh"),
    "not a JPEG or PNG"
)]
#[case::image_from_plain_text(
    FieldSpec::image(false),
    Value::string("page.jpg"),
    "Cannot parse provided string as image data"
)]
#[case::image_from_an_int(FieldSpec::image(false), Value::i64(1), " to image")]
#[case::image_over_512kib(FieldSpec::image(false), Value::bytes([JPEG, &[0; 512 * 1024]].concat()), "over the 524288 byte limit")]
#[case::packed_zero(FieldSpec::f32_vector(0, false), Value::bytes(vec![0; 4]), "dim=0")]
#[case::matrix_zero(FieldSpec::matrix(false, 0, MatrixValueType::F32), Value::list(vec![1.0_f32]), "cols=0")]
fn refusals(#[case] schema: FieldSpec, #[case] input: Value, #[case] fragment: &str) {
    let message = refused(Field::new(schema).coerce(&input));
    assert!(message.contains(fragment), "got: {message}");
}

#[rstest]
/// One column may feed several fields — the id column included.
#[case::shared_source_columns(
    document_plan([
        ("sku", Field { from: Some("_id".into()), ..Field::new(FieldSpec::text(false)) }),
        ("a", Field { from: Some("v".into()), ..Field::new(FieldSpec::integer(false)) }),
        ("b", Field { from: Some("v".into()), ..Field::new(FieldSpec::float(false)) }),
    ]),
    vec![("_id", Value::string("1")), ("v", Value::i64(7))],
    doc!("_id" => "1", "sku" => "1", "a" => 7_i64, "b" => 7.0_f64)
)]
#[case::unplanned_keys_pass_through(
    Plan { exclude: vec!["secret".into()], ..document_plan([("title", Field::new(FieldSpec::text(false)))]) },
    vec![("_id", Value::string("one")), ("title", Value::string("Dune")),
         ("year", Value::i64(1965)), ("_lang", Value::string("en")), ("secret", Value::string("x"))],
    doc!("_id" => "one", "title" => "Dune", "year" => 1965_i64, "lang" => "en")
)]
fn documents(#[case] plan: Plan, #[case] record: Vec<(&str, Value)>, #[case] expected: Document) {
    let record = record
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    let (_, doc) = plan.document(record).expect("document");
    assert_eq!(doc, expected);
}

#[test]
fn oversized_document() {
    let oversized = document_plan([("body", Field::new(FieldSpec::text(false)))]);
    let record = vec![
        ("_id".to_string(), Value::string("1")),
        ("body".to_string(), Value::string("x".repeat(2_000_000))),
    ];
    let message = refused(oversized.document(record));
    assert_eq!(
        message.matches("exceeds the 2.0 MB document limit").count(),
        1,
        "{message}"
    );
    assert!(message.contains("largest field \"body\""), "got: {message}");

    let truncated = document_plan([(
        "body",
        Field::new(FieldSpec::text(false).with_index(FieldIndex::semantic())),
    )]);
    let record = vec![
        ("_id".to_string(), Value::string("1")),
        ("body".to_string(), Value::string("x".repeat(2_000_000))),
    ];
    let (_, doc) = truncated.document(record).expect("truncated document fits");
    assert_eq!(doc.fields["body"], Value::string("x".repeat(32768)));
}

#[rstest]
#[case::null_id(
    document_plan([("title", Field::new(FieldSpec::text(false)))]),
    vec![("_id", Value::null())], &["id is null"]
)]
#[case::empty_id(
    document_plan([("title", Field::new(FieldSpec::text(false)))]),
    vec![("_id", Value::string(""))], &["empty value cannot be a document id"]
)]
#[case::absent_id(
    document_plan([("title", Field::new(FieldSpec::text(false)))]),
    vec![("title", Value::string("Dune")), ("author", Value::string("Herbert"))],
    &["which has: title, author"]
)]
#[case::required_field_missing(
    document_plan([("title", Field::new(FieldSpec::text(true)))]),
    vec![("_id", Value::string("1"))], &["required field is missing"]
)]
#[case::unplanned_key_collision(
    document_plan([("lang", Field::new(FieldSpec::text(false)))]),
    vec![("_id", Value::string("one")), ("lang", Value::string("en")), ("_lang", Value::string("de"))],
    &["--exclude _lang"]
)]
#[case::coercion_names_value(
    document_plan([("price", Field::new(FieldSpec::float(false)))]),
    vec![("_id", Value::string("3")), ("price", Value::string("abc"))],
    &[r#"cannot coerce "abc" to float"#]
)]
#[case::struct_invalid_json(
    document_plan([("v", Field::new(FieldSpec::r#struct(false, Vec::<(String, FieldSpec)>::new())))]),
    vec![("_id", Value::string("1")), ("v", Value::string("not json"))],
    &[r#"doc "1""#, r#"field "v""#]
)]
/// A double beyond 2^53 has already dropped digits, so it cannot be an id.
#[case::imprecise_double_id(
    document_plan([("v", Field::new(FieldSpec::integer(false)))]),
    vec![("_id", Value::f64(18446744073709551615_u64 as f64)), ("v", Value::i64(1))],
    &["lost integer precision"]
)]
fn rejected_documents(
    #[case] plan: Plan,
    #[case] record: Vec<(&str, Value)>,
    #[case] fragments: &[&str],
) {
    let record = record
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    let message = refused(plan.document(record));
    for fragment in fragments {
        assert!(message.contains(fragment), "got: {message}");
    }
}

const JPEG: &[u8] = b"\xFF\xD8\xFF\xE0";
const PNG: &[u8] = b"\x89PNG\r\n\x1A\n";

#[rstest]
#[allow(deprecated)]
#[case::nested_drift(
    FieldSpec::r#struct(false, [("child", FieldSpec::integer(false))]),
    FieldSpec::r#struct(false, [("child", FieldSpec::text(false))]),
    true
)]
#[case::server_defaults(
    FieldSpec::matrix(false, 128, MatrixValueType::U8).with_index(FieldIndex::multi_vector(MultiVectorDistanceMetric::Maxsim, None, None, None)),
    FieldSpec::matrix(false, 128, MatrixValueType::U8).with_index(FieldIndex { index: Some(Index::MultiVectorIndex(MultiVectorIndex { metric: MultiVectorDistanceMetric::Maxsim.into(), width: Some(32768), top_k: Some(32), encoding_version: 2, ..Default::default() })) }),
    false
)]
#[case::changed_width(
    FieldSpec::matrix(false, 128, MatrixValueType::U8).with_index(FieldIndex::multi_vector(MultiVectorDistanceMetric::Maxsim, None, None, None)),
    FieldSpec::matrix(false, 128, MatrixValueType::U8).with_index(FieldIndex { index: Some(Index::MultiVectorIndex(MultiVectorIndex { metric: MultiVectorDistanceMetric::Maxsim.into(), width: Some(4096), top_k: Some(32), encoding_version: 2, ..Default::default() })) }),
    true
)]
fn existing_schema(#[case] want: FieldSpec, #[case] got: FieldSpec, #[case] mismatch: bool) {
    let plan = document_plan([("v", Field::new(want))]);

    let result = plan.validate_schema(&schema!("v" => got));

    let actual = match result {
        Ok(()) => false,
        Err(Error::SchemaMismatch(_)) => true,
        Err(error) => panic!("{error}"),
    };
    assert_eq!(actual, mismatch);
}
