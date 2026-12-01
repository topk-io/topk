use std::collections::HashMap;

use pyo3::{pyclass, pymethods};

use crate::data::value::Value;

#[pyclass(from_py_object)]
#[derive(Debug, Clone, PartialEq)]
pub struct Struct {
    pub(crate) fields: HashMap<String, Value>,
}

#[pymethods]
impl Struct {
    fn __str__(&self) -> String {
        format!("Struct({:?})", self.fields)
    }
}
