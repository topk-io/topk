use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::Arc;

use duckdb::arrow::array::{
    Array, ArrayRef, BinaryArray, BooleanArray, FixedSizeListArray, Float32Array, Float64Array,
    Int32Array, Int64Array, Int8Array, ListArray, NullArray, StringArray, StructArray, UInt32Array,
    UInt64Array, UInt8Array,
};
use duckdb::arrow::buffer::{NullBuffer, OffsetBuffer};
use duckdb::arrow::compute::concat;
use duckdb::arrow::datatypes::{DataType, Field, Fields, Schema};
use duckdb::arrow::record_batch::RecordBatch;
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;
use topk_rs::proto::v1::data::{
    image, list, matrix, sparse_vector, value, vector, Document, Value,
};
use uuid::Uuid;

use crate::import::error::Error;

use super::Sink;

/// Writes each batch as one `part-<uuid>.parquet` in `dir`, or in `dir/<partition>`.
pub struct Parquet {
    pub dir: PathBuf,
}

impl Sink for Parquet {
    /// Writes through a temporary file, so every `*.parquet` part is complete.
    async fn write(&self, partition: Option<&str>, docs: Vec<Document>) -> Result<(), Error> {
        let dir = match partition {
            Some(partition) => self.dir.join(partition),
            None => self.dir.clone(),
        };
        tokio::task::spawn_blocking(move || {
            let (fields, columns) = columns("", docs.into_iter().map(|doc| Some(doc.fields)))?;
            let batch = RecordBatch::try_new(Arc::new(Schema::new(fields)), columns)?;

            fs::create_dir_all(&dir)?;
            let path = dir.join(format!("part-{}.parquet", Uuid::new_v4()));
            let tmp = path.with_extension("parquet.tmp");
            let props = WriterProperties::builder()
                .set_compression(Compression::ZSTD(ZstdLevel::default()))
                .build();
            let mut writer =
                ArrowWriter::try_new(File::create(&tmp)?, batch.schema(), Some(props))?;
            writer.write(&batch)?;
            writer.close()?;
            fs::rename(&tmp, &path)?;
            Ok(())
        })
        .await?
    }
}

/// One nullable column per name in `rows`, typed by its first value; rows without it hold null.
fn columns(
    parent: &str,
    rows: impl ExactSizeIterator<Item = Option<HashMap<String, Value>>>,
) -> Result<(Fields, Vec<ArrayRef>), Error> {
    let len = rows.len();
    let mut cells: BTreeMap<String, Vec<Option<value::Value>>> = BTreeMap::new();
    for (row, fields) in rows.enumerate() {
        for (name, value) in fields.into_iter().flatten() {
            cells.entry(name).or_insert_with(|| vec![None; len])[row] = value
                .value
                .filter(|value| !matches!(value, value::Value::Null(_)));
        }
    }

    let (fields, columns): (Vec<Field>, Vec<ArrayRef>) = cells
        .into_iter()
        .map(|(name, cells)| {
            let path = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}.{name}")
            };
            let column = column(&path, cells)?;
            Ok((Field::new(name, column.data_type().clone(), true), column))
        })
        .collect::<Result<Vec<_>, Error>>()?
        .into_iter()
        .unzip();
    Ok((fields.into(), columns))
}

fn column(name: &str, cells: Vec<Option<value::Value>>) -> Result<ArrayRef, Error> {
    macro_rules! cells {
        ($variant:ident($v:ident) => $out:expr) => {
            cells
                .into_iter()
                .map(|cell| match cell {
                    None => Ok(None),
                    Some(value::Value::$variant($v)) => Ok(Some($out)),
                    Some(_) => Err(mixed(name)),
                })
                .collect::<Result<Vec<_>, Error>>()?
        };
    }

    Ok(match cells.iter().flatten().next() {
        None | Some(value::Value::Null(_)) => Arc::new(NullArray::new(cells.len())),
        Some(value::Value::Bool(_)) => Arc::new(BooleanArray::from(cells!(Bool(v) => v))),
        Some(value::Value::U32(_)) => Arc::new(UInt32Array::from(cells!(U32(v) => v))),
        Some(value::Value::U64(_)) => Arc::new(UInt64Array::from(cells!(U64(v) => v))),
        Some(value::Value::I32(_)) => Arc::new(Int32Array::from(cells!(I32(v) => v))),
        Some(value::Value::I64(_)) => Arc::new(Int64Array::from(cells!(I64(v) => v))),
        Some(value::Value::F32(_)) => Arc::new(Float32Array::from(cells!(F32(v) => v))),
        Some(value::Value::F64(_)) => Arc::new(Float64Array::from(cells!(F64(v) => v))),
        Some(value::Value::String(_)) => Arc::new(StringArray::from(cells!(String(v) => v))),
        Some(value::Value::Binary(_)) => Arc::new(BinaryArray::from_iter(cells!(Binary(v) => v))),
        // CONVENTION: image → STRUCT{bytes: BLOB, path: VARCHAR} (Hugging Face image)
        Some(value::Value::Image(_)) => {
            let bytes: Vec<_> = cells!(Image(v) => v.data)
                .into_iter()
                .map(|data| match data.flatten()? {
                    image::Data::Jpeg(bytes) | image::Data::Png(bytes) => Some(bytes),
                })
                .collect();
            let nulls = NullBuffer::from(bytes.iter().map(Option::is_some).collect::<Vec<_>>());
            let len = bytes.len();
            Arc::new(StructArray::try_new(
                Fields::from(vec![
                    Field::new("bytes", DataType::Binary, true),
                    Field::new("path", DataType::Utf8, true),
                ]),
                vec![
                    Arc::new(BinaryArray::from_iter(bytes)),
                    Arc::new(StringArray::new_null(len)),
                ],
                Some(nulls),
            )?)
        }
        Some(value::Value::Struct(_)) => {
            let rows = cells!(Struct(v) => v.fields);
            let nulls = NullBuffer::from(rows.iter().map(Option::is_some).collect::<Vec<_>>());
            let (fields, columns) = columns(name, rows.into_iter())?;
            ensure!(
                !fields.is_empty(),
                "field {name:?}: Parquet cannot store a struct with no fields"
            );
            Arc::new(StructArray::try_new(fields, columns, Some(nulls))?)
        }
        // CONVENTION: sparse → STRUCT{indices: LIST, values: LIST}
        Some(value::Value::SparseVector(_)) => {
            let (indices, values): (Vec<_>, Vec<_>) = cells!(SparseVector(v) => {
                let values: ArrayRef = match v.values {
                    Some(sparse_vector::Values::F32(values)) => {
                        Arc::new(Float32Array::from(values.values))
                    }
                    Some(sparse_vector::Values::F16(values)) => widened(values.as_ref()),
                    Some(sparse_vector::Values::F8(values)) => widened(values.as_ref()),
                    Some(sparse_vector::Values::U8(values)) => {
                        Arc::new(UInt8Array::from(values.values))
                    }
                    Some(sparse_vector::Values::I8(values)) => {
                        Arc::new(Int8Array::from(values.as_ref().to_vec()))
                    }
                    None => Arc::new(Float32Array::from(Vec::<f32>::new())),
                };
                (Arc::new(UInt32Array::from(v.indices)) as ArrayRef, values)
            })
            .into_iter()
            .map(|cell| cell.map_or((None, None), |(i, v)| (Some(i), Some(v))))
            .unzip();
            let nulls = NullBuffer::from(indices.iter().map(Option::is_some).collect::<Vec<_>>());
            let indices = list(name, indices)?;
            let values = list(name, values)?;
            Arc::new(StructArray::try_new(
                Fields::from(vec![
                    Field::new("indices", indices.data_type().clone(), true),
                    Field::new("values", values.data_type().clone(), true),
                ]),
                vec![indices, values],
                Some(nulls),
            )?)
        }
        // CONVENTION: matrix → LIST<FIXED_SIZE_LIST<numeric, cols>>; vector and list → LIST
        #[allow(deprecated)]
        Some(value::Value::Vector(_) | value::Value::List(_) | value::Value::Matrix(_)) => {
            let items = cells
                .into_iter()
                .map(|cell| cell.map(|value| items(name, value)).transpose())
                .collect::<Result<Vec<_>, Error>>()?;
            list(name, items)?
        }
    })
}

/// The items of a list or vector, or the rows of a matrix.
fn items(name: &str, value: value::Value) -> Result<ArrayRef, Error> {
    let floats = |values: Vec<f32>| -> ArrayRef { Arc::new(Float32Array::from(values)) };
    Ok(match value {
        #[allow(deprecated)]
        value::Value::Vector(v) => match v.vector {
            Some(vector::Vector::Float(v)) => floats(v.values),
            Some(vector::Vector::Byte(v)) => Arc::new(UInt8Array::from(v.values)),
            None => floats(Vec::new()),
        },
        value::Value::List(v) => match v.values {
            Some(list::Values::U32(v)) => Arc::new(UInt32Array::from(v.values)),
            Some(list::Values::U64(v)) => Arc::new(UInt64Array::from(v.values)),
            Some(list::Values::I32(v)) => Arc::new(Int32Array::from(v.values)),
            Some(list::Values::I64(v)) => Arc::new(Int64Array::from(v.values)),
            Some(list::Values::F32(v)) => floats(v.values),
            Some(list::Values::F64(v)) => Arc::new(Float64Array::from(v.values)),
            Some(list::Values::String(v)) => Arc::new(StringArray::from(v.values)),
            Some(list::Values::U8(v)) => Arc::new(UInt8Array::from(v.values)),
            Some(list::Values::I8(v)) => Arc::new(Int8Array::from(v.as_ref().to_vec())),
            Some(list::Values::F16(v)) => widened(v.as_ref()),
            Some(list::Values::F8(v)) => widened(v.as_ref()),
            None => floats(Vec::new()),
        },
        value::Value::Matrix(v) => {
            let values: ArrayRef = match v.values {
                Some(matrix::Values::F32(values)) => floats(values.values),
                Some(matrix::Values::F16(values)) => widened(values.as_ref()),
                Some(matrix::Values::F8(values)) => widened(values.as_ref()),
                Some(matrix::Values::U8(values)) => Arc::new(UInt8Array::from(values.values)),
                Some(matrix::Values::I8(values)) => {
                    Arc::new(Int8Array::from(values.as_ref().to_vec()))
                }
                None => floats(Vec::new()),
            };
            let field = Field::new_list_field(values.data_type().clone(), true);
            Arc::new(FixedSizeListArray::try_new(
                Arc::new(field),
                v.num_cols as i32,
                values,
                None,
            )?)
        }
        _ => return Err(mixed(name)),
    })
}

/// A list column from each row's items; all rows must share one item type.
fn list(name: &str, cells: Vec<Option<ArrayRef>>) -> Result<ArrayRef, Error> {
    let items: Vec<&dyn Array> = cells.iter().flatten().map(|cell| cell.as_ref()).collect();
    if !items
        .windows(2)
        .all(|pair| pair[0].data_type() == pair[1].data_type())
    {
        return Err(mixed(name));
    }
    let values = concat(&items)?;
    let offsets = OffsetBuffer::from_lengths(
        cells
            .iter()
            .map(|cell| cell.as_ref().map_or(0, |cell| cell.len())),
    );
    let nulls = NullBuffer::from(cells.iter().map(Option::is_some).collect::<Vec<_>>());
    let field = Field::new_list_field(values.data_type().clone(), true);
    Ok(Arc::new(ListArray::try_new(
        Arc::new(field),
        offsets,
        values,
        Some(nulls),
    )?))
}

fn widened<T: Copy + Into<f32>>(values: &[T]) -> ArrayRef {
    Arc::new(Float32Array::from_iter_values(
        values.iter().map(|&n| n.into()),
    ))
}

fn mixed(name: &str) -> Error {
    invalid!("field {name:?} holds values of different types in one batch")
}
