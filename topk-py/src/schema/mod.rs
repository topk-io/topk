use std::collections::HashMap;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use topk_rs::proto::v1::control::{
    FieldSpec as FieldSpecPb, InvertedIndexType as InvertedIndexTypePb,
    KeywordIndexType as KeywordIndexTypePb,
};

use crate::data::unknown::UNSUPPORTED;
use crate::schema::{data_type::DataType, field_index::FieldIndex, field_spec::FieldSpec};

pub mod data_type;
pub mod field_index;
pub mod field_spec;

/// Accepts a `FieldSpec` instance or a plain dict (treated as an implicit struct).
pub struct SchemaFieldSpec(pub(crate) FieldSpec);

impl<'a, 'py> FromPyObject<'a, 'py> for SchemaFieldSpec {
    type Error = PyErr;

    fn extract(ob: Borrowed<'a, 'py, PyAny>) -> Result<Self, Self::Error> {
        if let Ok(fs) = ob.extract::<PyRef<FieldSpec>>() {
            if fs.has_unknown() {
                return Err(pyo3::exceptions::PyTypeError::new_err(format!(
                    "cannot write an unknown field type or index: {UNSUPPORTED}"
                )));
            }
            return Ok(SchemaFieldSpec((*fs).clone()));
        }
        if let Ok(dict) = ob.cast::<pyo3::types::PyDict>() {
            let mut fields = HashMap::new();
            for (key, value) in dict.iter() {
                let field: SchemaFieldSpec = value.extract()?;
                fields.insert(key.extract::<String>()?, field.0);
            }
            return Ok(SchemaFieldSpec(FieldSpec::new(DataType::Struct { fields })));
        }
        Err(pyo3::exceptions::PyTypeError::new_err(
            "Expected FieldSpec or dict[str, FieldSpec]",
        ))
    }
}

////////////////////////////////////////////////////////////
/// Schema
///
/// This module contains the schema definition for the TopK SDK.
////////////////////////////////////////////////////////////

#[pymodule]
#[pyo3(name = "schema")]
pub fn pymodule(m: &Bound<'_, PyModule>) -> PyResult<()> {
    // classes
    m.add_class::<FieldSpec>()?;
    m.add_class::<FieldIndex>()?;

    // data types
    m.add_wrapped(wrap_pyfunction!(text))?;
    m.add_wrapped(wrap_pyfunction!(int))?;
    m.add_wrapped(wrap_pyfunction!(float))?;
    m.add_wrapped(wrap_pyfunction!(self::bool))?;
    m.add_wrapped(wrap_pyfunction!(f8_vector))?;
    m.add_wrapped(wrap_pyfunction!(f16_vector))?;
    m.add_wrapped(wrap_pyfunction!(f32_vector))?;
    m.add_wrapped(wrap_pyfunction!(u8_vector))?;
    m.add_wrapped(wrap_pyfunction!(i8_vector))?;
    m.add_wrapped(wrap_pyfunction!(binary_vector))?;
    m.add_wrapped(wrap_pyfunction!(self::bytes))?;
    m.add_wrapped(wrap_pyfunction!(timestamp))?;
    m.add_wrapped(wrap_pyfunction!(image))?;
    m.add_wrapped(wrap_pyfunction!(f32_sparse_vector))?;
    m.add_wrapped(wrap_pyfunction!(u8_sparse_vector))?;
    m.add_wrapped(wrap_pyfunction!(list))?;
    m.add_wrapped(wrap_pyfunction!(struct_))?;
    m.add_wrapped(wrap_pyfunction!(matrix))?;

    // indexes
    m.add_wrapped(wrap_pyfunction!(vector_index))?;
    m.add_wrapped(wrap_pyfunction!(keyword_index))?;
    m.add_wrapped(wrap_pyfunction!(semantic_index))?;
    m.add_wrapped(wrap_pyfunction!(ngram_index))?;
    m.add_wrapped(wrap_pyfunction!(multi_vector_index))?;

    Ok(())
}

#[pyfunction]
pub fn text() -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::Text())
}

#[pyfunction]
pub fn int() -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::Integer())
}

#[pyfunction]
pub fn float() -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::Float())
}

#[pyfunction]
pub fn bool() -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::Boolean())
}

#[pyfunction]
pub fn f8_vector(dimension: u32) -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::F8Vector { dimension })
}

#[pyfunction]
pub fn f16_vector(dimension: u32) -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::F16Vector { dimension })
}

#[pyfunction]
pub fn f32_vector(dimension: u32) -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::F32Vector { dimension })
}

#[pyfunction]
pub fn u8_vector(dimension: u32) -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::U8Vector { dimension })
}

#[pyfunction]
pub fn i8_vector(dimension: u32) -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::I8Vector { dimension })
}

#[pyfunction]
pub fn binary_vector(dimension: u32) -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::BinaryVector { dimension })
}

#[pyfunction]
pub fn f32_sparse_vector() -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::F32SparseVector())
}

#[pyfunction]
pub fn u8_sparse_vector() -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::U8SparseVector())
}

#[pyfunction]
pub fn bytes() -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::Bytes())
}

#[pyfunction]
pub fn timestamp() -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::Timestamp())
}

#[pyfunction]
pub fn image() -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::Image())
}

#[pyfunction]
pub fn list(value_type: String) -> PyResult<field_spec::FieldSpec> {
    let value_type = match value_type.to_lowercase().as_str() {
        "text" => data_type::ListValueType::Text,
        "integer" => data_type::ListValueType::Integer,
        "float" => data_type::ListValueType::Float,
        _ => {
            return Err(PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
                "Invalid list value type: {}. Supported value types are: text, integer, float.",
                value_type
            )))
        }
    };

    Ok(field_spec::FieldSpec::new(data_type::DataType::List {
        value_type,
    }))
}

#[pyfunction]
#[pyo3(name = "struct")]
pub fn struct_(fields: HashMap<String, SchemaFieldSpec>) -> field_spec::FieldSpec {
    field_spec::FieldSpec::new(data_type::DataType::Struct {
        fields: fields.into_iter().map(|(k, v)| (k, v.0)).collect(),
    })
}

#[pyfunction]
pub fn matrix(dimension: u32, value_type: String) -> PyResult<field_spec::FieldSpec> {
    let value_type = match value_type.to_lowercase().as_str() {
        "f32" => data_type::MatrixValueType::F32,
        "f16" => data_type::MatrixValueType::F16,
        "f8" => data_type::MatrixValueType::F8,
        "u8" => data_type::MatrixValueType::U8,
        "i8" => data_type::MatrixValueType::I8,
        _ => {
            return Err(PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
                "Invalid matrix value type: {}. Supported value types are: f32, f16, f8, u8, i8.",
                value_type
            )))
        }
    };

    Ok(field_spec::FieldSpec::new(data_type::DataType::Matrix {
        dimension,
        value_type,
    }))
}

#[pyfunction]
pub fn vector_index(metric: String) -> PyResult<field_index::FieldIndex> {
    let metric = match metric.to_lowercase().as_str() {
        "cosine" => field_index::VectorDistanceMetric::Cosine,
        "euclidean" => field_index::VectorDistanceMetric::Euclidean,
        "dot_product" => field_index::VectorDistanceMetric::DotProduct,
        "hamming" => field_index::VectorDistanceMetric::Hamming,
        _ => {
            return Err(PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
                "Invalid vector distance metric: {}. Supported metrics are: cosine, euclidean, dot_product, hamming.",
                metric
            )))
        }
    };

    Ok(field_index::FieldIndex::VectorIndex { metric })
}

#[pyfunction]
#[pyo3(signature = (r#type="text".into()))]
pub fn keyword_index(r#type: String) -> PyResult<field_index::FieldIndex> {
    let index_type = r#type
        .parse::<KeywordIndexTypePb>()
        .and_then(field_index::KeywordIndexType::try_from)
        .map_err(|e| PyValueError::new_err(e.to_string()))?;

    Ok(field_index::FieldIndex::KeywordIndex { index_type })
}

#[pyfunction]
#[pyo3(signature = (inverted_index=None))]
pub fn semantic_index(inverted_index: Option<String>) -> PyResult<field_index::FieldIndex> {
    let inverted_index = inverted_index
        .map(|s| {
            s.parse::<InvertedIndexTypePb>()
                .and_then(field_index::InvertedIndexType::try_from)
        })
        .transpose()
        .map_err(|e| PyValueError::new_err(e.to_string()))?;

    Ok(field_index::FieldIndex::SemanticIndex { inverted_index })
}

#[pyfunction]
pub fn ngram_index() -> PyResult<field_index::FieldIndex> {
    Ok(field_index::FieldIndex::NGramIndex {})
}

#[pyfunction]
#[pyo3(signature=(metric, quantization=None, width=None, top_k=None))]
pub fn multi_vector_index(
    metric: String,
    quantization: Option<String>,
    width: Option<u32>,
    top_k: Option<u32>,
) -> PyResult<field_index::FieldIndex> {
    let metric = match metric.to_lowercase().as_str() {
        "maxsim" => field_index::MultiVectorDistanceMetric::Maxsim,
        _ => {
            return Err(PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
                "Invalid multi-vector distance metric: {}. Supported metrics are: maxsim.",
                metric
            )))
        }
    };
    let quantization = match quantization {
        Some(quantization) => match quantization.to_lowercase().as_str() {
            "1bit" => Some(field_index::MultiVectorQuantization::Binary1bit),
            "2bit" => Some(field_index::MultiVectorQuantization::Binary2bit),
            "scalar" => Some(field_index::MultiVectorQuantization::Scalar),
            q => {
                return Err(PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
                    "Invalid multi-vector quantization: {q}. Supported quantizations are: 1bit, 2bit, scalar.",
                )))
            }
        },
        None => None,
    };

    Ok(field_index::FieldIndex::MultiVectorIndex {
        metric,
        quantization,
        width,
        top_k,
    })
}

pub struct Schema(pub(crate) HashMap<String, FieldSpec>);

impl Into<HashMap<String, FieldSpecPb>> for Schema {
    fn into(self) -> HashMap<String, FieldSpecPb> {
        self.0.into_iter().map(|(k, v)| (k, v.into())).collect()
    }
}
