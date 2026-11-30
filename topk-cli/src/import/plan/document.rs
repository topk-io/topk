use std::collections::{HashMap, HashSet};

use prost::Message;
use topk_rs::proto::v1::data::{Document, Value};

use crate::import::error::{Error, MAX_DOC_BYTES};
use crate::import::source::Record;
use crate::import::value::{id_string, text, ID};

use super::Plan;

impl Plan {
    /// This row's partition, from the value of the `partition` column, and its document.
    pub fn document(&self, record: Record) -> Result<(Option<String>, Document), Error> {
        let fail = |id: Option<&str>, field: Option<&str>, source: Error| Error::Doc {
            id: id.map(str::to_string),
            field: field.map(str::to_string),
            source: Box::new(source),
        };
        let partition = if let Some(column) = self.partition.as_deref() {
            let value = record
                .iter()
                .find(|(key, _)| key == column)
                .map(|(_, value)| value)
                .filter(|value| value.as_null().is_none())
                .ok_or_else(|| {
                    fail(
                        None,
                        Some(column),
                        Error::InvalidArgument("partition column is missing or null".to_string()),
                    )
                })?;
            let partition = text(value.clone()).map_err(|e| fail(None, Some(column), e))?;
            let mut chars = partition.chars();
            if partition.len() > 128
                || !matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
                || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            {
                return Err(fail(
                    None,
                    Some(column),
                    Error::InvalidArgument(format!(
                        "partition value {partition:?} must start with a letter or digit, \
                     contain only letters, digits, `_` or `-`, and be at most 128 bytes"
                    )),
                ));
            }
            Some(partition)
        } else {
            None
        };
        let id_column = self.id.as_str();
        let id = match record.iter().find(|(key, _)| key == id_column) {
            Some((_, value)) => id_string(id_column, value.clone())?,
            None => {
                let seen: Vec<_> = record.iter().map(|(key, _)| key.as_str()).collect();
                return Err(fail(
                    None,
                    Some(id_column),
                    Error::InvalidArgument(format!(
                        "id column not present in this row, which has: {}",
                        seen.join(", ")
                    )),
                ));
            }
        };
        // Several fields may read one column, the id included.
        let mut doc = Document {
            fields: HashMap::with_capacity(self.fields.len() + 1),
        };
        for (name, field) in &self.fields {
            let missing = || {
                fail(
                    Some(&id),
                    Some(name),
                    Error::InvalidArgument("required field is missing".to_string()),
                )
            };
            let value = match record.iter().find(|(key, _)| key == field.source(name)) {
                Some((_, value)) => value,
                None if field.schema.required => return Err(missing()),
                None => continue,
            };
            let value = field.coerce(value).map_err(|e| {
                let e = match (e, text(value.clone())) {
                    (Error::CannotCoerce(to), Ok(shown)) => Error::InvalidArgument(format!(
                        "cannot coerce {:?} to {to}",
                        shown.chars().take(40).collect::<String>()
                    )),
                    (e, _) => e,
                };
                fail(Some(&id), Some(name), e)
            })?;
            if field.schema.required && value.as_null().is_some() {
                return Err(missing());
            }
            doc.fields.insert(name.clone(), value);
        }
        let planned: HashSet<_> = self
            .source_columns()
            .chain(self.exclude.iter().map(String::as_str))
            .collect();
        for (key, value) in record {
            if planned.contains(key.as_str()) {
                continue;
            }
            let name = key.trim_start_matches('_');
            if name.is_empty() || doc.fields.contains_key(name) {
                return Err(fail(
                    Some(&id),
                    Some(&key),
                    Error::InvalidArgument(format!(
                        "unplanned field collides with another field name; leave it out with `--exclude {key}`"
                    )),
                ));
            }
            doc.fields.insert(name.to_string(), value);
        }

        doc.fields.insert(ID.to_string(), Value::string(id.clone()));
        let size = doc.encoded_len();
        if size > MAX_DOC_BYTES {
            let field = doc
                .fields
                .iter()
                .max_by_key(|(name, value)| name.len() + value.encoded_len())
                .map(|(name, _)| name.clone())
                .unwrap_or_default();
            return Err(Error::Oversized { id, size, field });
        }
        Ok((partition, doc))
    }
}
