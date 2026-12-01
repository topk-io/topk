use pyo3::prelude::*;

#[pyclass(from_py_object)]
#[derive(Debug, Clone)]
pub enum AggregateExpr {
    Count { field: Option<String> },
    Sum { field: String },
    Min { field: String },
    Max { field: String },
    Avg { field: String },
    Quantile { field: String, q: f64 },
    CountDistinct { field: String },
}

impl From<AggregateExpr> for topk_rs::proto::v1::data::AggregateExpr {
    fn from(expr: AggregateExpr) -> Self {
        match expr {
            AggregateExpr::Count { field } => topk_rs::proto::v1::data::AggregateExpr::count(field),
            AggregateExpr::Sum { field } => topk_rs::proto::v1::data::AggregateExpr::sum(field),
            AggregateExpr::Min { field } => topk_rs::proto::v1::data::AggregateExpr::min(field),
            AggregateExpr::Max { field } => topk_rs::proto::v1::data::AggregateExpr::max(field),
            AggregateExpr::Avg { field } => topk_rs::proto::v1::data::AggregateExpr::avg(field),
            AggregateExpr::Quantile { field, q } => {
                topk_rs::proto::v1::data::AggregateExpr::quantile(field, q)
            }
            AggregateExpr::CountDistinct { field } => {
                topk_rs::proto::v1::data::AggregateExpr::count_distinct(field)
            }
        }
    }
}
