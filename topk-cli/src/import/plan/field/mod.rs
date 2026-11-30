mod coerce;

use serde::{Deserialize, Serialize};
use topk_rs::proto::v1::control::{
    field_index, field_index::Index, field_type::DataType, field_type_list::ListValueType,
    field_type_matrix::MatrixValueType, FieldSpec, KeywordIndexType, MultiVectorDistanceMetric,
    MultiVectorQuantization, VectorDistanceMetric,
};

use crate::import::error::Error;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Field {
    pub from: Option<String>,
    pub schema: FieldSpec,
}

impl Field {
    pub fn new(schema: FieldSpec) -> Self {
        Self { from: None, schema }
    }

    pub fn source<'a>(&'a self, name: &'a str) -> &'a str {
        self.from.as_deref().unwrap_or(name)
    }

    pub fn vector_dimension(&self) -> Option<u32> {
        match self.schema.data_type.as_ref()?.data_type.as_ref()? {
            DataType::F32Vector(v) => Some(v.dimension),
            DataType::F16Vector(v) => Some(v.dimension),
            DataType::F8Vector(v) => Some(v.dimension),
            DataType::U8Vector(v) => Some(v.dimension),
            DataType::I8Vector(v) => Some(v.dimension),
            DataType::BinaryVector(v) => Some(v.dimension),
            _ => None,
        }
    }

    #[allow(deprecated)]
    pub fn matches(&self, got: &FieldSpec) -> bool {
        let want = &self.schema;
        if want.data_type != got.data_type || want.required != got.required {
            return false;
        }
        let mut index = want.index.clone();
        match (
            index.as_mut().and_then(|i| i.index.as_mut()),
            got.index.as_ref().and_then(|i| i.index.as_ref()),
        ) {
            (Some(Index::VectorIndex(want)), Some(Index::VectorIndex(got))) => {
                want.exact = want.exact.or(got.exact);
            }
            (Some(Index::SemanticIndex(want)), Some(Index::SemanticIndex(got))) => {
                want.model = want.model.clone().or_else(|| got.model.clone());
                want.embedding_type = want.embedding_type.or(got.embedding_type);
            }
            (Some(Index::MultiVectorIndex(index)), Some(Index::MultiVectorIndex(got))) => {
                index.encoding_version = got.encoding_version;
                if !index.skip_smve {
                    index.width.get_or_insert(32768);
                    index.top_k.get_or_insert(32);
                }
                if let Some(DataType::Matrix(matrix)) =
                    want.data_type.as_ref().and_then(|t| t.data_type.as_ref())
                {
                    if matches!(
                        matrix.value_type(),
                        MatrixValueType::F32 | MatrixValueType::F16 | MatrixValueType::F8
                    ) && index.quantization() == MultiVectorQuantization::Unspecified
                    {
                        index.quantization = Some(MultiVectorQuantization::Scalar.into());
                    }
                }
            }
            _ => {}
        }
        index == got.index
    }
}

pub fn validate_schema(schema: &FieldSpec) -> Result<(), Error> {
    let ty = schema
        .data_type
        .as_ref()
        .and_then(|ty| ty.data_type.as_ref())
        .ok_or_else(|| Error::InvalidArgument("field has no data type".into()))?;
    match ty {
        DataType::List(list)
            if !matches!(
                ListValueType::try_from(list.value_type),
                Ok(ListValueType::String | ListValueType::Integer | ListValueType::Float)
            ) =>
        {
            return Err(Error::InvalidArgument(
                "unsupported list element type".into(),
            ))
        }
        DataType::Matrix(matrix)
            if !matches!(
                MatrixValueType::try_from(matrix.value_type),
                Ok(MatrixValueType::F32
                    | MatrixValueType::F16
                    | MatrixValueType::F8
                    | MatrixValueType::U8
                    | MatrixValueType::I8)
            ) =>
        {
            return Err(Error::InvalidArgument(
                "unsupported matrix element type".into(),
            ))
        }
        DataType::Struct(nested) => {
            for schema in nested.fields.values() {
                validate_schema(schema)?;
            }
        }
        _ => {}
    }
    if let Some(index) = &schema.index {
        let valid = match &index.index {
            Some(field_index::Index::KeywordIndex(index)) => {
                matches!(
                    KeywordIndexType::try_from(index.index_type),
                    Ok(KeywordIndexType::Text | KeywordIndexType::Exact)
                ) && match ty {
                    DataType::Text(_) => true,
                    DataType::List(list) => list.value_type == ListValueType::String as i32,
                    _ => false,
                }
            }
            Some(field_index::Index::SemanticIndex(_)) => {
                matches!(ty, DataType::Text(_) | DataType::Image(_))
            }
            Some(field_index::Index::NgramIndex(_)) => matches!(ty, DataType::Text(_)),
            Some(field_index::Index::VectorIndex(index)) => {
                matches!(
                    VectorDistanceMetric::try_from(index.metric),
                    Ok(VectorDistanceMetric::Cosine
                        | VectorDistanceMetric::Euclidean
                        | VectorDistanceMetric::DotProduct
                        | VectorDistanceMetric::Hamming)
                ) && matches!(
                    ty,
                    DataType::F32Vector(_)
                        | DataType::F16Vector(_)
                        | DataType::F8Vector(_)
                        | DataType::U8Vector(_)
                        | DataType::I8Vector(_)
                        | DataType::BinaryVector(_)
                        | DataType::F32SparseVector(_)
                        | DataType::F16SparseVector(_)
                        | DataType::F8SparseVector(_)
                        | DataType::U8SparseVector(_)
                        | DataType::I8SparseVector(_)
                )
            }
            Some(field_index::Index::MultiVectorIndex(index)) => {
                index.metric == MultiVectorDistanceMetric::Maxsim as i32
                    && index
                        .quantization
                        .is_none_or(|q| MultiVectorQuantization::try_from(q).is_ok())
                    && matches!(ty, DataType::Matrix(_))
            }
            None => false,
        };
        if !valid {
            return Err(Error::InvalidArgument(
                "incompatible index for field type".into(),
            ));
        }
    }
    Ok(())
}
