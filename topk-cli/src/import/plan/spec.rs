use std::str::FromStr;

use topk_rs::proto::v1::control::{
    field_type::DataType, field_type_list::ListValueType, field_type_matrix::MatrixValueType,
    FieldIndex, FieldSpec, FieldType, KeywordIndexType, MultiVectorDistanceMetric,
    VectorDistanceMetric,
};

use super::{field, Field};
use crate::import::error::Error;
use crate::import::source::Shard;

#[derive(clap::Args, Clone, Debug)]
pub struct Spec {
    #[arg(
        long,
        help_heading = "Source options",
        help = "Read matching rows: SQL WHERE for files and databases, JSON for MongoDB and Elasticsearch"
    )]
    pub filter: Option<String>,
    #[arg(
        long,
        help_heading = "Source options",
        help = "Read at most this many rows"
    )]
    pub limit: Option<u64>,
    #[arg(
        long,
        value_name = "SHARE/SHARES",
        help_heading = "Source options",
        help = "Divide matching files among separate imports: 1/3 selects group 1 of 3.
Run with 1/3, 2/3, and 3/3 to cover all files without overlap. Files stay whole."
    )]
    pub shard: Option<Shard>,
    #[arg(
        long,
        value_name = "COLUMN",
        help_heading = "Field options",
        help = "Document ID column; auto-detected when omitted"
    )]
    pub id: Option<String>,
    #[arg(
        short = 'f',
        long = "field",
        value_name = "FIELD",
        value_delimiter = ',',
        help_heading = "Field options",
        help = "Override name=type[:index] or name=index. Repeat or separate with commas.

Types:   text int float bool bytes image timestamp text_list int_list float_list
Indexes: keyword semantic ngram
Vectors: vector[:<dim>][:<metric>]  matrix[:<cols>][:maxsim]  sparse[:dot_product]
Metrics: cosine euclidean dot_product hamming"
    )]
    pub fields: Vec<FieldSelection>,
    #[arg(
        long,
        value_name = "FIELD",
        value_delimiter = ',',
        help_heading = "Field options",
        help = "Leave these fields out. Repeatable"
    )]
    pub exclude: Vec<String>,
    #[arg(
        long = "rename",
        value_name = "SOURCE=TARGET",
        help_heading = "Field options",
        help = "Rename a column before mapping fields. Repeatable.
Field names cannot start with _: _lang imports as lang unless renamed."
    )]
    pub renames: Vec<Rename>,
    #[arg(
        long,
        value_name = "COLUMN",
        help_heading = "Field options",
        help = "Route each row to the partition named by this column"
    )]
    pub partition: Option<String>,
    #[arg(long, hide = true, default_value = "100", value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(2..))]
    pub sample_files: usize,
}

#[derive(Clone, Debug)]
pub struct FieldSelection {
    pub name: String,
    pub ty: Option<Type>,
    pub index: Option<FieldIndex>,
}

impl FieldSelection {
    pub fn apply(&self, field: &mut Field, sampled_dimension: Option<u32>) -> Result<(), Error> {
        match &self.ty {
            Some(Type::Concrete(ty)) => field.schema.data_type = Some(ty.clone()),
            Some(Type::Vector(dim)) => {
                let native_dim = field.vector_dimension();
                let dim = dim.or(sampled_dimension).or(native_dim).ok_or_else(|| {
                    Error::InvalidArgument(format!(
                        "{}: vector dimension cannot be inferred; use vector:<dimension>",
                        self.name
                    ))
                })?;
                if let Some(source) = native_dim.filter(|source| *source != dim) {
                    return Err(Error::InvalidArgument(format!(
                        "{}: vector dimension {dim} differs from source dimension {source}",
                        self.name
                    )));
                }
                if native_dim.is_none() {
                    field.schema.data_type = Some(FieldType::f32_vector(dim));
                }
            }
            Some(Type::Matrix(cols)) => {
                let native_cols = field.schema.as_matrix().map(|m| m.dimension);
                let cols = cols.or(native_cols).ok_or_else(|| {
                    Error::InvalidArgument(format!(
                        "{}: matrix column count cannot be inferred; use matrix:<columns>",
                        self.name
                    ))
                })?;
                if let Some(source) = native_cols.filter(|source| *source != cols) {
                    return Err(Error::InvalidArgument(format!(
                        "{}: matrix columns {cols} differ from source columns {source}",
                        self.name
                    )));
                }
                if native_cols.is_none() {
                    field.schema.data_type = Some(FieldType::matrix(cols, MatrixValueType::F32));
                }
            }
            Some(Type::Sparse)
                if !matches!(
                    field
                        .schema
                        .data_type
                        .as_ref()
                        .and_then(|ty| ty.data_type.as_ref()),
                    Some(
                        DataType::F32SparseVector(_)
                            | DataType::F16SparseVector(_)
                            | DataType::F8SparseVector(_)
                            | DataType::U8SparseVector(_)
                            | DataType::I8SparseVector(_)
                    )
                ) =>
            {
                field.schema.data_type = Some(FieldType::f32_sparse_vector());
            }
            _ => {}
        }
        if self.ty.is_some() || self.index.is_some() {
            field.schema.index = self.index.clone();
        }
        Ok(())
    }
}

impl FromStr for FieldSelection {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self, Error> {
        let (name, value) = match raw.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (raw, None),
        };
        if name.is_empty() || name.starts_with('_') {
            return Err(Error::InvalidArgument(format!(
                "invalid field name {name:?}"
            )));
        }
        let value = value.ok_or_else(|| Error::InvalidArgument(format!(
            "-f takes <field>=<type or index>, e.g. {name}=keyword; to leave {name} out, use --exclude {name}"
        )))?;
        let (kind, suffix) = value
            .split_once(':')
            .map_or((value, None), |(kind, suffix)| (kind, Some(suffix)));
        let (ty, index) = match kind {
            "vector" => {
                let (dim, metric) = parse_shape(suffix, value)?;
                (
                    Some(Type::Vector(dim)),
                    metric
                        .map(|metric| match metric {
                            "cosine" => Ok(VectorDistanceMetric::Cosine),
                            "euclidean" => Ok(VectorDistanceMetric::Euclidean),
                            "dot_product" => Ok(VectorDistanceMetric::DotProduct),
                            "hamming" => Ok(VectorDistanceMetric::Hamming),
                            _ => Err(Error::InvalidArgument(format!(
                                "unknown vector metric {metric:?}"
                            ))),
                        })
                        .transpose()?
                        .map(FieldIndex::vector),
                )
            }
            "matrix" => {
                let (cols, index) = parse_shape(suffix, value)?;
                if !matches!(index, None | Some("maxsim")) {
                    return Err(Error::InvalidArgument(format!(
                        "unknown matrix index {index:?}"
                    )));
                }
                (
                    Some(Type::Matrix(cols)),
                    index.map(|_| {
                        FieldIndex::multi_vector(
                            MultiVectorDistanceMetric::Maxsim,
                            None,
                            None,
                            None,
                        )
                    }),
                )
            }
            "sparse" if matches!(suffix, None | Some("dot_product")) => (
                Some(Type::Sparse),
                suffix.map(|_| FieldIndex::vector(VectorDistanceMetric::DotProduct)),
            ),
            "keyword" | "semantic" | "ngram" if suffix.is_none() => {
                (None, Some(parse_index(kind)?))
            }
            _ => {
                let ty = match kind {
                    "text" => FieldType::text(),
                    "int" => FieldType::integer(),
                    "float" => FieldType::float(),
                    "bool" => FieldType::boolean(),
                    "bytes" => FieldType::bytes(),
                    "image" => FieldType::image(),
                    "timestamp" => FieldType::timestamp(),
                    "text_list" => FieldType::list(ListValueType::String),
                    "int_list" => FieldType::list(ListValueType::Integer),
                    "float_list" => FieldType::list(ListValueType::Float),
                    _ => {
                        return Err(Error::InvalidArgument(format!(
                            "unknown field choice {value:?}"
                        )))
                    }
                };
                (
                    Some(Type::Concrete(ty)),
                    suffix.map(parse_index).transpose()?,
                )
            }
        };
        let selection = Self {
            name: name.into(),
            ty,
            index,
        };
        if let Some(Type::Concrete(ty)) = &selection.ty {
            field::validate_schema(&FieldSpec {
                data_type: Some(ty.clone()),
                index: selection.index.clone(),
                required: false,
            })?;
        }
        Ok(selection)
    }
}

#[derive(Clone, Debug)]
pub enum Type {
    Concrete(FieldType),
    Vector(Option<u32>),
    Matrix(Option<u32>),
    Sparse,
}

#[derive(Clone, Debug)]
pub struct Rename {
    pub source: String,
    pub target: String,
}

impl FromStr for Rename {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self, Error> {
        let (source, target) = raw
            .split_once('=')
            .ok_or_else(|| Error::InvalidArgument("rename must be source=target".into()))?;
        if source.is_empty() || target.is_empty() || target.starts_with('_') || target.contains('=')
        {
            return Err(Error::InvalidArgument(format!("invalid rename {raw:?}")));
        }
        Ok(Self {
            source: source.into(),
            target: target.into(),
        })
    }
}

fn parse_shape<'a>(
    suffix: Option<&'a str>,
    value: &str,
) -> Result<(Option<u32>, Option<&'a str>), Error> {
    let suffix = match suffix {
        None => return Ok((None, None)),
        Some(suffix) => suffix,
    };
    let (first, second) = match suffix.split_once(':') {
        Some((first, second)) => (first, Some(second)),
        None => (suffix, None),
    };
    if let Ok(dim) = first.parse::<u32>() {
        if dim == 0 || second == Some("") {
            return Err(Error::InvalidArgument(format!(
                "invalid field choice {value:?}"
            )));
        }
        return Ok((Some(dim), second));
    }
    if second.is_some() || first.is_empty() {
        return Err(Error::InvalidArgument(format!(
            "invalid field choice {value:?}"
        )));
    }
    Ok((None, Some(first)))
}

fn parse_index(index: &str) -> Result<FieldIndex, Error> {
    match index {
        "keyword" => Ok(FieldIndex::keyword(KeywordIndexType::Text)),
        "semantic" => Ok(FieldIndex::semantic()),
        "ngram" => Ok(FieldIndex::ngram()),
        _ => Err(Error::InvalidArgument(format!(
            "unknown field index {index:?}"
        ))),
    }
}
