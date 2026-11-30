use duckdb::arrow::array::{self, Array, ArrayRef, AsArray};
use duckdb::arrow::datatypes::{
    DataType, Float32Type, Float64Type, Int64Type, TimeUnit, TimestampMicrosecondType,
    TimestampMillisecondType, TimestampNanosecondType, TimestampSecondType, UInt64Type,
};
use topk_rs::proto::v1::data::Value;

use crate::import::error::Error;
use crate::import::value::floats;
use topk_rs::proto::v1::control::{
    field_type_list::ListValueType, field_type_matrix::MatrixValueType, FieldSpec,
};

/// The field type a column plans as; `None` when `value` cannot read it as one.
pub fn ty(input: &DataType) -> Option<FieldSpec> {
    Some(match input {
        DataType::Boolean => FieldSpec::boolean(false),
        ty if ty.is_integer() => FieldSpec::integer(false),
        ty if is_numeric(ty) => FieldSpec::float(false),
        DataType::Binary | DataType::LargeBinary | DataType::FixedSizeBinary(_) => {
            FieldSpec::bytes(false)
        }
        DataType::List(f) | DataType::LargeList(f) | DataType::FixedSizeList(f, _) => {
            match f.data_type() {
                // CONVENTION: LIST<FIXED_SIZE_LIST<numeric, cols>> → matrix:<cols>
                DataType::FixedSizeList(row, cols) if *cols > 0 && is_numeric(row.data_type()) => {
                    FieldSpec::matrix(false, *cols as u32, MatrixValueType::F32)
                }
                element if element.is_integer() => FieldSpec::list(false, ListValueType::Integer),
                element if is_numeric(element) => FieldSpec::list(false, ListValueType::Float),
                DataType::Utf8
                | DataType::LargeUtf8
                | DataType::Decimal128(_, _)
                | DataType::Decimal256(_, _)
                | DataType::Null => FieldSpec::list(false, ListValueType::String),
                _ => return None,
            }
        }

        // CONVENTION: STRUCT{indices: LIST, values: LIST} → sparse
        DataType::Struct(fields)
            if fields.len() == 2
                && ["indices", "values"].iter().all(|name| {
                    fields
                        .iter()
                        .any(|f| f.name() == name && is_list(f.data_type()))
                }) =>
        {
            FieldSpec::f32_sparse_vector(false)
        }
        // CONVENTION: STRUCT{bytes: BLOB, path: VARCHAR} (Hugging Face image) → image
        DataType::Struct(fields)
            if fields.len() == 2
                && fields.iter().any(|f| {
                    f.name() == "bytes"
                        && matches!(f.data_type(), DataType::Binary | DataType::LargeBinary)
                })
                && fields.iter().any(|f| {
                    f.name() == "path"
                        && matches!(f.data_type(), DataType::Utf8 | DataType::LargeUtf8)
                }) =>
        {
            FieldSpec::image(false)
        }
        DataType::Struct(fields) => {
            for field in fields {
                ty(field.data_type())?;
            }
            FieldSpec::r#struct(false, Vec::<(String, FieldSpec)>::new())
        }
        // value() renders these to RFC 3339 / a bare date, which the Timestamp
        // coercion reads back to epoch millis.
        DataType::Timestamp(_, _) | DataType::Date32 | DataType::Date64 => {
            FieldSpec::timestamp(false)
        }
        _ => FieldSpec::text(false),
    })
}

pub fn value(array: &ArrayRef, row: usize) -> Result<Value, Error> {
    if array.is_null(row) {
        return Ok(Value::null());
    }
    macro_rules! get {
        ($ty:ty) => {
            array.as_any().downcast_ref::<$ty>().unwrap().value(row)
        };
    }
    macro_rules! decimal {
        ($ty:ty) => {
            Value::string(
                array
                    .as_any()
                    .downcast_ref::<$ty>()
                    .unwrap()
                    .value_as_string(row),
            )
        };
    }
    Ok(match array.data_type() {
        DataType::Boolean => Value::bool(get!(array::BooleanArray)),
        DataType::Int8 => Value::i64(i64::from(get!(array::Int8Array))),
        DataType::Int16 => Value::i64(i64::from(get!(array::Int16Array))),
        DataType::Int32 => Value::i64(i64::from(get!(array::Int32Array))),
        DataType::Int64 => Value::i64(get!(array::Int64Array)),
        DataType::UInt8 => Value::i64(i64::from(get!(array::UInt8Array))),
        DataType::UInt16 => Value::i64(i64::from(get!(array::UInt16Array))),
        DataType::UInt32 => Value::i64(i64::from(get!(array::UInt32Array))),
        DataType::UInt64 => Value::u64(get!(array::UInt64Array)),
        DataType::Float16 => {
            let f = f32::from(get!(array::Float16Array));
            Value::f64(f64::from(f))
        }
        DataType::Float32 => Value::f64(f64::from(get!(array::Float32Array))),
        DataType::Float64 => Value::f64(get!(array::Float64Array)),
        DataType::Utf8 => Value::string(get!(array::StringArray)),
        DataType::LargeUtf8 => Value::string(get!(array::LargeStringArray)),
        DataType::Binary => Value::binary(get!(array::BinaryArray).to_vec()),
        DataType::LargeBinary => Value::binary(get!(array::LargeBinaryArray).to_vec()),
        DataType::FixedSizeBinary(_) => Value::binary(get!(array::FixedSizeBinaryArray).to_vec()),
        DataType::Decimal128(_, _) => decimal!(array::Decimal128Array),
        DataType::Decimal256(_, _) => decimal!(array::Decimal256Array),
        DataType::Timestamp(unit, _) => {
            let dt = match unit {
                TimeUnit::Second => array
                    .as_primitive::<TimestampSecondType>()
                    .value_as_datetime(row),
                TimeUnit::Millisecond => array
                    .as_primitive::<TimestampMillisecondType>()
                    .value_as_datetime(row),
                TimeUnit::Microsecond => array
                    .as_primitive::<TimestampMicrosecondType>()
                    .value_as_datetime(row),
                TimeUnit::Nanosecond => array
                    .as_primitive::<TimestampNanosecondType>()
                    .value_as_datetime(row),
            };
            match dt {
                Some(dt) => Value::string(dt.and_utc().to_rfc3339()),
                None => {
                    return Err(Error::InvalidArgument(
                        "timestamp is outside the representable range".to_string(),
                    ))
                }
            }
        }
        ty if is_list(ty) => return list(&elements_at(array, row)),
        DataType::Struct(fields) => {
            let columns = array.as_any().downcast_ref::<array::StructArray>().unwrap();
            let mut out = Vec::with_capacity(fields.len());
            for (i, field) in fields.iter().enumerate() {
                let value = value(columns.column(i), row)?;
                out.push((field.name().clone(), value));
            }
            return Ok(Value::r#struct(out));
        }
        other => Value::string(
            duckdb::arrow::util::display::array_value_to_string(&array, row).map_err(|e| {
                Error::InvalidArgument(format!("cannot render a {other} value as text: {e}"))
            })?,
        ),
    })
}

/// The element array of one list cell. Callers reach it only from a list
/// `DataType`, and arrow's three list layouts differ solely in their offset type.
fn elements_at(array: &ArrayRef, row: usize) -> ArrayRef {
    match array.data_type() {
        DataType::LargeList(_) => array.as_list::<i64>().value(row),
        DataType::FixedSizeList(_, _) => array.as_fixed_size_list().value(row),
        _ => array.as_list::<i32>().value(row),
    }
}

fn list(elements: &ArrayRef) -> Result<Value, Error> {
    if elements.null_count() > 0 {
        return Err(Error::InvalidArgument(
            "list contains a null element, which TopK lists cannot hold".to_string(),
        ));
    }
    let dtype = elements.data_type();
    Ok(match dtype {
        DataType::Null if elements.is_empty() => Value::list(Vec::<String>::new()),
        ty if is_list(ty) => return matrix(elements),
        // A u64 past i64::MAX has no wider integer to read as.
        DataType::UInt64 => Value::list(
            elements.as_primitive::<UInt64Type>()
                .values()
                .to_vec(),
        ),
        dtype if dtype.is_integer() => Value::list(
            cast(elements, &DataType::Int64)?
                .as_primitive::<Int64Type>()
                .values()
                .to_vec(),
        ),
        DataType::Float32 => Value::list(
            elements.as_primitive::<Float32Type>()
                .values()
                .to_vec(),
        ),
        dtype if is_numeric(dtype) => Value::list(
            cast(elements, &DataType::Float64)?
                .as_primitive::<Float64Type>()
                .values()
                .to_vec(),
        ),
        DataType::Utf8
        | DataType::LargeUtf8
        | DataType::Decimal128(_, _)
        | DataType::Decimal256(_, _) => Value::list(
            cast(elements, &DataType::Utf8)?
                .as_string::<i32>()
                .iter()
                .map(|value| value.unwrap_or_default().to_string())
                .collect::<Vec<String>>(),
        ),
        _ => {
            return Err(Error::InvalidArgument(format!(
                "a list of {dtype} has no equivalent in TopK — lists hold numbers or strings. \
                 Flatten it in the source (a view can project the fields you need), or drop the field"
            )))
        }
    })
}

/// The elements as `to`, which they are read as directly. Out of range is a
/// null in a safe cast, and a list holds no nulls by the time it gets here.
fn cast(elements: &ArrayRef, to: &DataType) -> Result<ArrayRef, Error> {
    let from = elements.data_type();
    let cast = duckdb::arrow::compute::cast(elements, to).map_err(|e| {
        Error::InvalidArgument(format!("cannot read a list of {from} as {to}: {e}"))
    })?;
    match cast.null_count() {
        0 => Ok(cast),
        _ => Err(Error::InvalidArgument(format!(
            "a list of {from} holds values that do not fit {to}"
        ))),
    }
}

fn matrix(rows: &ArrayRef) -> Result<Value, Error> {
    let mut values: Vec<f32> = Vec::new();
    let mut cols = 0usize;
    for i in 0..rows.len() {
        let row = floats(&list(&elements_at(rows, i))?).ok_or_else(|| {
            Error::InvalidArgument("matrix rows must be numeric lists".to_string())
        })?;
        if i == 0 {
            cols = row.len();
        } else if row.len() != cols {
            return Err(Error::InvalidArgument(format!(
                "matrix rows differ in length ({cols} then {})",
                row.len()
            )));
        }
        values.extend(row.into_iter().map(|n| n as f32));
    }
    if cols == 0 {
        return Err(Error::InvalidArgument(
            "matrix must have at least one column".to_string(),
        ));
    }
    Ok(Value::matrix(cols as u32, values))
}

fn is_numeric(ty: &DataType) -> bool {
    match ty {
        // CONVENTION: DECIMAL(p > 15) → text, DECIMAL(p <= 15) → float; f64 holds ~15 digits
        DataType::Decimal128(p, _) | DataType::Decimal256(p, _) => *p <= 15,
        _ => ty.is_integer() || ty.is_floating(),
    }
}

fn is_list(ty: &DataType) -> bool {
    matches!(
        ty,
        DataType::List(_) | DataType::LargeList(_) | DataType::FixedSizeList(_, _)
    )
}
