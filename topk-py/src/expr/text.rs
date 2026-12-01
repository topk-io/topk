use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;

#[pyclass(from_py_object)]
#[derive(Debug, Clone)]
pub enum TextExpr {
    Terms {
        all: bool,
        should: bool,
        terms: Vec<Term>,
    },
    And {
        left: Py<TextExpr>,
        right: Py<TextExpr>,
    },
    Or {
        left: Py<TextExpr>,
        right: Py<TextExpr>,
    },
}

#[pymethods]
impl TextExpr {
    fn __repr__(&self) -> PyResult<String> {
        Ok(format!("{:?}", self))
    }

    /// since `and` and `or` keywords cannot be overridden via magic methods.
    ///
    /// Example: `match("foo") and match("bar")` evaluates to `match("bar")`.
    fn __bool__(&self) -> PyResult<bool> {
        Err(PyTypeError::new_err(
            "Using `and` or `or` keywords with Text expressions is not supported. Please use `&` or `|` instead.",
        ))
    }

    fn __and__(&self, py: Python<'_>, other: TextExpr) -> PyResult<Self> {
        Ok(Self::And {
            left: Py::new(py, self.clone())?,
            right: Py::new(py, other)?,
        })
    }

    fn __rand__(&self, py: Python<'_>, other: TextExpr) -> PyResult<Self> {
        Ok(Self::And {
            left: Py::new(py, other)?,
            right: Py::new(py, self.clone())?,
        })
    }

    fn __or__(&self, py: Python<'_>, other: TextExpr) -> PyResult<Self> {
        Ok(Self::Or {
            left: Py::new(py, self.clone())?,
            right: Py::new(py, other)?,
        })
    }

    fn __ror__(&self, py: Python<'_>, other: TextExpr) -> PyResult<Self> {
        Ok(Self::Or {
            left: Py::new(py, other)?,
            right: Py::new(py, self.clone())?,
        })
    }
}

impl From<TextExpr> for topk_rs::proto::v1::data::TextExpr {
    fn from(expr: TextExpr) -> Self {
        match expr {
            TextExpr::Terms { all, should, terms } => {
                let terms = terms.into_iter().map(|term| term.into()).collect();
                if should {
                    topk_rs::proto::v1::data::TextExpr::should(terms)
                } else {
                    topk_rs::proto::v1::data::TextExpr::terms(all, terms)
                }
            }
            TextExpr::And { left, right } => {
                let left: topk_rs::proto::v1::data::TextExpr = left.get().clone().into();
                let right: topk_rs::proto::v1::data::TextExpr = right.get().clone().into();
                left.and(right)
            }
            TextExpr::Or { left, right } => {
                let left: topk_rs::proto::v1::data::TextExpr = left.get().clone().into();
                let right: topk_rs::proto::v1::data::TextExpr = right.get().clone().into();
                left.or(right)
            }
        }
    }
}

#[pyclass(from_py_object)]
#[derive(Debug, Clone, PartialEq)]
pub struct Term {
    pub token: String,
    pub field: Option<String>,
    pub weight: f32,
}

impl From<Term> for topk_rs::proto::v1::data::text_expr::Term {
    fn from(term: Term) -> Self {
        topk_rs::proto::v1::data::text_expr::Term {
            token: term.token,
            field: term.field,
            weight: term.weight,
        }
    }
}
