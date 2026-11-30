use std::borrow::Cow;

use topk_rs::proto::v1::data::{image, matrix, sparse_vector, value::Value as Inner, Value};

use super::Field;
use crate::import::error::{Error, MAX_IMAGE_BYTES, SEMANTIC_TEXT_LIMIT};
use crate::import::value::{exact_int, finite, float, floats, int, ints, text};
use topk_rs::proto::v1::control::{
    field_type::DataType, field_type_list::ListValueType, field_type_matrix::MatrixValueType,
};

impl Field {
    pub fn coerce(&self, value: &Value) -> Result<Value, Error> {
        let ty = self
            .schema
            .data_type
            .as_ref()
            .and_then(|ty| ty.data_type.as_ref())
            .ok_or_else(|| Error::InvalidArgument("field has no data type".into()))?;
        if value.as_null().is_some() {
            return Ok(value.clone());
        }
        // Container types accept JSON in a string cell (TEXT columns).
        let value = match value.as_string().filter(|_| {
            !matches!(
                ty,
                DataType::Text(_)
                    | DataType::Integer(_)
                    | DataType::Float(_)
                    | DataType::Boolean(_)
                    | DataType::Image(_)
                    | DataType::Bytes(_)
                    | DataType::Timestamp(_)
            )
        }) {
            Some(json) => {
                Cow::Owned(serde_json::from_str::<topk_rs::json::Value>(json)?.into_inner())
            }
            None => Cow::Borrowed(value),
        };

        Ok(match ty {
            DataType::Text(_) => {
                let mut text = text(value.into_owned())?;
                if self.schema.as_semantic_index().is_some() {
                    if let Some((at, _)) = text.char_indices().nth(SEMANTIC_TEXT_LIMIT) {
                        text.truncate(at);
                    }
                }
                Value::string(text)
            }
            DataType::Integer(_) => Value::i64(int(&value).ok_or(Error::CannotCoerce("int"))?),
            DataType::Float(_) => {
                Value::f64(finite(float(&value).ok_or(Error::CannotCoerce("float"))?)?)
            }
            DataType::Boolean(_) => Value::bool(
                match value.value.as_ref() {
                    Some(Inner::Bool(b)) => Some(*b),
                    Some(Inner::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                        "true" | "t" | "1" | "yes" | "y" => Some(true),
                        "false" | "f" | "0" | "no" | "n" => Some(false),
                        _ => None,
                    },
                    Some(Inner::I32(_) | Inner::I64(_) | Inner::U32(_) | Inner::U64(_)) => {
                        int(&value).map(|n| n != 0)
                    }
                    _ => None,
                }
                .ok_or(Error::CannotCoerce("bool"))?,
            ),
            // Declared in the schema, carried as an epoch integer. Sources that
            // render a date as text (elasticsearch `_source`) parse
            // to the same instant; anything else is a `text` field, not a timestamp.
            DataType::Timestamp(_) => Value::i64(
                value
                    .as_string()
                    .and_then(|text| {
                        // Milliseconds since the epoch from a rendered date: RFC 3339 first, then
                        // the form `topk sql` prints (2024-02-29 12:34:56.000000+00), then a bare
                        // date, which is midnight UTC.
                        let text = text.trim();
                        if let Ok(stamp) =
                            chrono::DateTime::parse_from_rfc3339(text).or_else(|_| {
                                chrono::DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%#z")
                            })
                        {
                            return Some(stamp.timestamp_millis());
                        }
                        let date = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
                        Some(
                            date.and_time(chrono::NaiveTime::MIN)
                                .and_utc()
                                .timestamp_millis(),
                        )
                    })
                    .or_else(|| int(&value))
                    .ok_or(Error::CannotCoerce("timestamp"))?,
            ),
            DataType::Image(_) => {
                let value = value
                    .as_struct()
                    .and_then(|s| s.get("bytes"))
                    .unwrap_or(&value);
                let bytes = match value.value.as_ref() {
                    Some(Inner::Image(image)) => image
                        .data
                        .as_ref()
                        .ok_or(Error::CannotCoerce("image"))?
                        .bytes()
                        .clone(),
                    Some(Inner::Binary(bytes)) => bytes.clone(),
                    Some(Inner::String(uri)) => image::Data::try_from(uri.clone())?.bytes().clone(),
                    _ => return Err(Error::CannotCoerce("image")),
                };
                let data = image::Data::from_bytes(bytes).ok_or_else(|| {
                    Error::InvalidArgument("image bytes are not a JPEG or PNG".into())
                })?;
                if data.bytes().len() > MAX_IMAGE_BYTES {
                    return Err(Error::InvalidArgument(format!(
                        "image is {} bytes, over the {MAX_IMAGE_BYTES} byte limit",
                        data.bytes().len()
                    )));
                }
                Value::image(data)
            }
            DataType::Bytes(_) if value.as_binary().is_some() => value.into_owned(),
            DataType::Struct(_) if value.as_struct().is_some() => value.into_owned(),
            DataType::Bytes(_) => return Err(Error::CannotCoerce("bytes")),
            DataType::Struct(_) => return Err(Error::CannotCoerce("struct")),
            DataType::List(list) if list.value_type() == ListValueType::String => Value::list(
                value
                    .as_string_list()
                    .ok_or(Error::CannotCoerce("text_list"))?
                    .to_vec(),
            ),
            DataType::List(list) if list.value_type() == ListValueType::Integer => Value::list(
                ints(&value)
                    .or_else(|| floats(&value)?.into_iter().map(exact_int).collect())
                    .ok_or(Error::CannotCoerce("int_list"))?,
            ),
            DataType::List(list) if list.value_type() == ListValueType::Float => {
                Value::list(coerce_numbers::<f32>(
                    &floats(&value).ok_or(Error::CannotCoerce("float_list"))?,
                    "float_list",
                )?)
            }
            DataType::F32Vector(v) => match value.as_f32_list() {
                Some(values) => {
                    if values.len() != v.dimension as usize {
                        return Err(Error::InvalidArgument(format!(
                            "vector has {} values, declared dim={}",
                            values.len(),
                            v.dimension
                        )));
                    }
                    for &number in values {
                        finite(f64::from(number))?;
                    }
                    value.into_owned()
                }
                None => Value::list(coerce_numbers::<f32>(
                    &dense_floats(&value, v.dimension, ty, "f32_vector")?,
                    "f32_vector",
                )?),
            },
            DataType::F16Vector(v) => Value::list(coerce_numbers::<half::f16>(
                &dense_floats(&value, v.dimension, ty, "f16_vector")?,
                "f16_vector",
            )?),
            DataType::F8Vector(v) => Value::list(coerce_numbers::<float8::F8E4M3>(
                &dense_floats(&value, v.dimension, ty, "f8_vector")?,
                "f8_vector",
            )?),
            DataType::U8Vector(v) => Value::list(coerce_numbers::<u8>(
                &dense_floats(&value, v.dimension, ty, "u8_vector")?,
                "u8_vector",
            )?),
            DataType::I8Vector(v) => Value::list(coerce_numbers::<i8>(
                &dense_floats(&value, v.dimension, ty, "i8_vector")?,
                "i8_vector",
            )?),
            DataType::BinaryVector(v) => Value::list(coerce_numbers::<u8>(
                &dense_floats(&value, v.dimension, ty, "binary_vector")?,
                "binary_vector",
            )?),
            DataType::F32SparseVector(_) => {
                let (indices, nums) = sparse_pairs(&value, "f32_sparse_vector")?;
                Value::sparse_vector(indices, coerce_numbers::<f32>(&nums, "f32_sparse_vector")?)
            }
            DataType::F16SparseVector(_) => {
                let (indices, nums) = sparse_pairs(&value, "f16_sparse_vector")?;
                Value::sparse_vector(
                    indices,
                    coerce_numbers::<half::f16>(&nums, "f16_sparse_vector")?,
                )
            }
            DataType::F8SparseVector(_) => {
                let (indices, nums) = sparse_pairs(&value, "f8_sparse_vector")?;
                Value::sparse_vector(
                    indices,
                    coerce_numbers::<float8::F8E4M3>(&nums, "f8_sparse_vector")?,
                )
            }
            DataType::U8SparseVector(_) => {
                let (indices, nums) = sparse_pairs(&value, "u8_sparse_vector")?;
                Value::sparse_vector(indices, coerce_numbers::<u8>(&nums, "u8_sparse_vector")?)
            }
            DataType::I8SparseVector(_) => {
                let (indices, nums) = sparse_pairs(&value, "i8_sparse_vector")?;
                Value::sparse_vector(indices, coerce_numbers::<i8>(&nums, "i8_sparse_vector")?)
            }
            DataType::Matrix(matrix) => {
                let cols = matrix.dimension;
                let nums = match value.value.as_ref() {
                    Some(Inner::Matrix(m)) if m.num_cols == cols => match m.values.as_ref() {
                        Some(matrix::Values::F32(v)) => {
                            v.values.iter().map(|&n| n as f64).collect()
                        }
                        Some(matrix::Values::F16(v)) => {
                            v.as_ref().iter().map(|n| n.to_f64()).collect()
                        }
                        Some(matrix::Values::F8(v)) => {
                            v.as_ref().iter().map(|n| n.to_f64()).collect()
                        }
                        Some(matrix::Values::U8(v)) => v.values.iter().map(|&n| n as f64).collect(),
                        Some(matrix::Values::I8(v)) => {
                            v.as_ref().iter().map(|&n| n as f64).collect()
                        }
                        None => return Err(Error::CannotCoerce("matrix")),
                    },
                    Some(Inner::Matrix(m)) => {
                        return Err(Error::InvalidArgument(format!(
                            "matrix has {} columns, declared cols={cols}",
                            m.num_cols
                        )))
                    }
                    _ => {
                        // A flat numeric list as a matrix `cols` wide; multi-vector sources flatten
                        // their rows (colbert: one `FLOAT[]` per document). Not for binary: without a
                        // `dim` the element width is ambiguous (16 KiB over cols=128 is 32 f32 rows
                        // or 64 f16 rows).
                        let nums = floats(&value).ok_or(Error::CannotCoerce("matrix"))?;
                        if cols == 0 || nums.len() % cols as usize != 0 {
                            return Err(Error::InvalidArgument(format!(
                                "{} values do not divide into cols={cols} (a flat list becomes a matrix \
                                 cols wide; rows follow from the length)",
                                nums.len()
                            )));
                        }
                        nums
                    }
                };
                match matrix.value_type() {
                    MatrixValueType::F32 => {
                        Value::matrix(cols, coerce_numbers::<f32>(&nums, "f32_matrix")?)
                    }
                    MatrixValueType::F16 => {
                        Value::matrix(cols, coerce_numbers::<half::f16>(&nums, "f16_matrix")?)
                    }
                    MatrixValueType::F8 => {
                        Value::matrix(cols, coerce_numbers::<float8::F8E4M3>(&nums, "f8_matrix")?)
                    }
                    MatrixValueType::U8 => {
                        Value::matrix(cols, coerce_numbers::<u8>(&nums, "u8_matrix")?)
                    }
                    MatrixValueType::I8 => {
                        Value::matrix(cols, coerce_numbers::<i8>(&nums, "i8_matrix")?)
                    }
                    _ => {
                        return Err(Error::InvalidArgument(
                            "unsupported matrix element type".into(),
                        ))
                    }
                }
            }
            _ => return Err(Error::InvalidArgument("unsupported field type".into())),
        })
    }
}

/// One element of a typed vector, matrix or sparse vector from the f64 a
/// source produced. Floats narrow; integers must be exact.
trait Numeric: Sized {
    fn from_f64(n: f64) -> Option<Self>;
}

impl Numeric for f32 {
    fn from_f64(n: f64) -> Option<f32> {
        Some(n as f32).filter(|v| v.is_finite())
    }
}

impl Numeric for half::f16 {
    fn from_f64(n: f64) -> Option<half::f16> {
        Some(half::f16::from_f64(n)).filter(|v| v.is_finite())
    }
}

impl Numeric for float8::F8E4M3 {
    fn from_f64(n: f64) -> Option<float8::F8E4M3> {
        Some(float8::F8E4M3::from_f64(n)).filter(|v| v.is_finite())
    }
}

impl Numeric for u8 {
    fn from_f64(n: f64) -> Option<u8> {
        u8::try_from(exact_int(n)?).ok()
    }
}

impl Numeric for i8 {
    fn from_f64(n: f64) -> Option<i8> {
        i8::try_from(exact_int(n)?).ok()
    }
}

fn coerce_numbers<T: Numeric>(nums: &[f64], ty: &'static str) -> Result<Vec<T>, Error> {
    nums.iter()
        .map(|&n| T::from_f64(finite(n)?).ok_or(Error::CannotCoerce(ty)))
        .collect()
}

/// Numeric elements of a declared vector, checked against `dim`. Accepts a JSON
/// string cell (pgvector's text form) and a binary cell holding a packed array.
fn dense_floats(
    value: &Value,
    dim: u32,
    schema: &DataType,
    ty: &'static str,
) -> Result<Vec<f64>, Error> {
    let bytes = match value.as_binary() {
        Some(bytes) => bytes,
        None => {
            let nums = floats(value).ok_or(Error::CannotCoerce(ty))?;
            if nums.len() != dim as usize {
                return Err(Error::InvalidArgument(format!(
                    "vector has {} values, declared dim={dim}",
                    nums.len()
                )));
            }
            return Ok(nums);
        }
    };

    // The element width is `len / dim`, not the declared type's: blobs in the wild
    // routinely disagree with the target (numpy writes f64, our own datasets f16).
    let dim = dim as usize;
    if dim == 0 || bytes.len() % dim != 0 {
        // The dims this byte length could mean, for the error that says `dim` is wrong.
        let dims: Vec<String> = [(2, "f16"), (4, "f32"), (8, "f64")]
            .iter()
            .filter(|(width, _)| bytes.len() % width == 0)
            .map(|(width, name)| format!("{} as {name}", bytes.len() / width))
            .collect();
        return Err(Error::InvalidArgument(format!(
            "{} bytes does not divide into dim={dim} (a binary cell decodes as a packed \
             little-endian array{})",
            bytes.len(),
            match dims.is_empty() {
                true => String::new(),
                false => format!("; this length is dim {}", dims.join(", ")),
            }
        )));
    }
    let width = bytes.len() / dim;
    // Byte vectors read one byte per element; a wider cell would be lossy.
    if matches!(
        schema,
        DataType::U8Vector(_) | DataType::I8Vector(_) | DataType::BinaryVector(_)
    ) {
        if width != 1 {
            return Err(Error::InvalidArgument(format!(
                "{} bytes over dim={dim} is {width} bytes per element, but {ty} reads 1",
                bytes.len()
            )));
        }
        return Ok(match schema {
            DataType::I8Vector(_) => bytes.iter().map(|&b| b as i8 as f64).collect(),
            _ => bytes.iter().map(|&b| f64::from(b)).collect(),
        });
    }
    Ok(match width {
        2 => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| f64::from(half::f16::from_le_bytes(c)))
            .collect(),
        4 => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| f64::from(f32::from_le_bytes(c)))
            .collect(),
        8 => bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|&c| f64::from_le_bytes(c))
            .collect(),
        _ => {
            return Err(Error::InvalidArgument(format!(
                "{} bytes over dim={dim} is {width} bytes per element; a packed binary cell \
                 holds 2 (f16), 4 (f32) or 8 (f64) bytes per element",
                bytes.len()
            )))
        }
    })
}

/// (indices, values) sorted by index, from topk's sparse form, a struct of
/// parallel `indices` and `values` lists, or a struct of numeric keys.
fn sparse_pairs(value: &Value, ty: &'static str) -> Result<(Vec<u32>, Vec<f64>), Error> {
    let mut pairs: Vec<(u32, f64)> = match value.value.as_ref() {
        Some(Inner::SparseVector(sparse)) => {
            let values: Vec<f64> = match sparse.values.as_ref() {
                Some(sparse_vector::Values::F32(v)) => v.values.iter().map(|&n| n as f64).collect(),
                Some(sparse_vector::Values::F16(v)) => {
                    v.as_ref().iter().map(|n| n.to_f64()).collect()
                }
                Some(sparse_vector::Values::F8(v)) => {
                    v.as_ref().iter().map(|n| n.to_f64()).collect()
                }
                Some(sparse_vector::Values::U8(v)) => v.values.iter().map(|&n| n as f64).collect(),
                Some(sparse_vector::Values::I8(v)) => {
                    v.as_ref().iter().map(|&n| n as f64).collect()
                }
                None => return Err(Error::CannotCoerce(ty)),
            };
            if sparse.indices.len() != values.len() {
                return Err(Error::CannotCoerce(ty));
            }
            sparse.indices.iter().copied().zip(values).collect()
        }
        _ => {
            let entries = value.as_struct().ok_or(Error::CannotCoerce(ty))?;
            match (entries.get("indices"), entries.get("values")) {
                (Some(indices), Some(values)) => {
                    let indices = ints(indices).ok_or(Error::CannotCoerce(ty))?;
                    let values = floats(values).ok_or(Error::CannotCoerce(ty))?;
                    if indices.len() != values.len() {
                        return Err(Error::InvalidArgument(format!(
                            "sparse vector has {} indices and {} values",
                            indices.len(),
                            values.len()
                        )));
                    }
                    let mut pairs = Vec::with_capacity(indices.len());
                    for (index, value) in indices.into_iter().zip(values) {
                        let index = u32::try_from(index).map_err(|_| Error::CannotCoerce(ty))?;
                        pairs.push((index, value));
                    }
                    pairs
                }
                _ => {
                    let mut pairs = Vec::with_capacity(entries.len());
                    for (key, entry) in entries {
                        // duckdb unifies jsonl schemas by filling absent keys with null.
                        if entry.as_null().is_some() {
                            continue;
                        }
                        let index: u32 = key.trim().parse().map_err(|_| Error::CannotCoerce(ty))?;
                        pairs.push((index, float(entry).ok_or(Error::CannotCoerce(ty))?));
                    }
                    pairs
                }
            }
        }
    };
    pairs.sort_by_key(|(index, _)| *index);
    Ok(pairs.into_iter().unzip())
}
