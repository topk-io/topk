mod document;
mod field;
mod spec;

use std::collections::{BTreeMap, HashMap, HashSet};

use futures::{Stream, TryStreamExt};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use topk_rs::proto::v1::control::{field_type::DataType, FieldSpec};
use topk_rs::proto::v1::data::Document;
use tracing::{debug, info};

use crate::import::error::Error;
use crate::import::source::{Format, Projection, ReadEvent, Readers, Scan, Source};
use crate::import::value::floats;

pub use field::Field;
pub use spec::Spec;
use spec::Type;

pub type Schema = HashMap<String, FieldSpec>;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// Source URI with credentials redacted.
    pub source: String,
    pub format: Option<Format>,
    pub collection: String,
    pub scan: Scan,
    pub id: String,
    pub partition: Option<String>,
    pub fields: IndexMap<String, Field>,
    /// Source columns left out with `--exclude`; any other unplanned key passes through.
    pub exclude: Vec<String>,
}

impl Plan {
    /// Returns a plan validated against the source and optional destination schema.
    pub async fn build(
        source: &Source,
        collection: &str,
        options: &Spec,
        existing: Option<&Schema>,
    ) -> Result<Self, Error> {
        let collection = collection.to_string();
        let table = source.discover(options.sample_files).await?;
        let id = options
            .id
            .as_deref()
            .or(table.key.as_deref())
            .or_else(|| {
                table
                    .columns
                    .iter()
                    .find(|(name, _)| matches!(name.to_ascii_lowercase().as_str(), "_id" | "id"))
                    .map(|(name, _)| name.as_str())
            })
            .ok_or_else(|| Error::MissingId {
                from: table.from.to_string(),
                columns: table.columns.iter().map(|(name, _)| name.clone()).collect(),
            })?;

        // Field names may not start with `_`, but sources use it for bookkeeping
        // columns (`_lang`, `_n_chars`); strip it and keep the source column in
        // `from`. A name that strips to nothing or onto another column is left
        // for validation to reject.
        let mut fields: IndexMap<String, Field> = IndexMap::new();
        let taken: HashSet<&str> = table
            .columns
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        for (name, field) in table.columns.iter().filter(|(name, _)| name.as_str() != id) {
            let mut field = Field::new(field.clone());
            let stripped = name.trim_start_matches('_');
            if name.starts_with('_')
                && !stripped.is_empty()
                && !taken.contains(stripped)
                && !fields.contains_key(stripped)
            {
                field.from = Some(name.clone());
                fields.insert(stripped.to_string(), field);
            } else {
                fields.insert(name.clone(), field);
            }
        }
        let scan = Scan {
            file_schema: match options.filter {
                Some(_) => table.file_schema.clone(),
                None => Vec::new(),
            },
            filter: options.filter.clone(),
            limit: options.limit,
            shard: options.shard,
            from: table.from.clone(),
        };
        let mut plan = Self {
            source: source.locator().to_string(),
            format: source.format(),
            collection,
            scan,
            id: id.to_string(),
            partition: options.partition.clone(),
            fields,
            exclude: Vec::new(),
        };
        debug!(collection = %plan.collection, existing = existing.is_some(), "resolving collection fields");
        let typed = table.complete;
        if typed {
            let columns: Vec<&str> = table
                .columns
                .iter()
                .map(|(name, _)| name.as_str())
                .collect();
            for (what, column) in [
                ("id", Some(&plan.id)),
                ("partition", plan.partition.as_ref()),
            ] {
                if let Some(column) = column.filter(|column| !columns.contains(&column.as_str())) {
                    return Err(Error::InvalidArgument(format!(
                        "{what} column {column:?} is not in {:?} — available: {}",
                        plan.scan.from.to_string(),
                        columns.join(", ")
                    )));
                }
            }
        }
        let mut renamed = HashSet::new();
        for rename in &options.renames {
            if !renamed.insert(rename.source.as_str()) {
                return Err(Error::InvalidArgument(format!(
                    "column {:?} is renamed twice",
                    rename.source
                )));
            }
            let old = plan
                .fields
                .iter()
                .find(|(name, field)| field.source(name) == rename.source)
                .map(|(name, _)| name.clone());
            if old.as_ref() == Some(&rename.target) {
                continue;
            }
            if plan.fields.contains_key(&rename.target) {
                return Err(Error::InvalidArgument(format!(
                    "field {:?} already exists",
                    rename.target
                )));
            }
            let mut field = match old {
                Some(old) => plan.fields.shift_remove(&old),
                None => (!typed).then(Field::default),
            }
            .ok_or_else(|| {
                Error::InvalidArgument(format!("source field {:?} was not found", rename.source))
            })?;
            field.from = Some(rename.source.clone());
            plan.fields.insert(rename.target.clone(), field);
        }
        for excluded in &options.exclude {
            let matches: Vec<_> = plan
                .fields
                .iter()
                .enumerate()
                .filter(|(_, (name, field))| *name == excluded || field.source(name) == excluded)
                .map(|(index, (name, _))| (index, name))
                .collect();
            if matches.len() > 1 {
                return Err(Error::InvalidArgument(format!(
                    "excluded field {excluded:?} is ambiguous after renaming"
                )));
            }
            let name = matches.first().map_or(excluded, |(_, name)| *name);
            if options
                .fields
                .iter()
                .any(|arg| arg.name == *name || arg.name == *excluded)
            {
                return Err(Error::InvalidArgument(format!(
                    "field {name:?} is both excluded and set with -f"
                )));
            }
            let index = matches.first().map(|(index, _)| *index);
            let column = match index.and_then(|index| plan.fields.shift_remove_index(index)) {
                Some((name, field)) => field.source(&name).to_string(),
                None if !typed => excluded.clone(),
                None => {
                    return Err(Error::InvalidArgument(format!(
                        "excluded field {excluded:?} was not found"
                    )))
                }
            };
            plan.exclude.push(column);
        }
        if let Some(schema) = existing {
            let read: HashSet<String> = plan
                .source_columns()
                .chain(plan.exclude.iter().map(String::as_str))
                .map(str::to_string)
                .collect();
            for (name, spec) in schema.iter().collect::<BTreeMap<_, _>>() {
                match plan.fields.get_mut(name) {
                    Some(field)
                        if options
                            .fields
                            .iter()
                            .any(|arg| arg.name == *name && arg.ty.is_some()) =>
                    {
                        field.schema.required = spec.required
                    }
                    Some(field) => field.schema = spec.clone(),
                    None if !typed && !read.contains(name) => {
                        plan.fields.insert(name.clone(), Field::new(spec.clone()));
                    }
                    None => {}
                }
            }
        }
        let mut selected = HashSet::new();
        for arg in &options.fields {
            if !selected.insert(arg.name.as_str()) {
                return Err(Error::InvalidArgument(format!(
                    "field {:?} selected twice",
                    arg.name
                )));
            }
            if arg.name == plan.id && !plan.fields.contains_key(&arg.name) {
                return Err(Error::InvalidArgument(format!(
                    "{:?} is the document id and imports as _id; pick another id column with --id to also import it as a field",
                    arg.name
                )));
            }
            // CONVENTION: -f on a field discovery did not see starts as text; a type choice replaces it
            if !typed && !plan.fields.contains_key(&arg.name) {
                plan.fields
                    .insert(arg.name.clone(), Field::new(FieldSpec::text(false)));
            }
            let field = plan.fields.get_mut(&arg.name).ok_or_else(|| {
                Error::InvalidArgument(format!("field {:?} was not found", arg.name))
            })?;
            let dimension = if matches!(arg.ty, Some(Type::Vector(None)))
                && field.vector_dimension().is_none()
            {
                let mut stream = source
                    .scan(
                        &plan.scan.capped(100),
                        Projection {
                            required: [field.source(&arg.name)].into_iter().collect(),
                            exclude: &plan.exclude,
                        },
                        None,
                        Readers::one(),
                    )
                    .await?
                    .events;
                let mut dimension = None;
                'sample: while let Some(event) = stream.try_next().await? {
                    if let ReadEvent::Rows { rows, .. } = event {
                        for row in rows {
                            let row = row?;
                            let value =
                                row.iter().find(|(name, _)| name == field.source(&arg.name));
                            let size = value
                                .and_then(|(_, value)| floats(value))
                                .map(|values| values.len());
                            if let Some(size) = size.filter(|size| *size > 0) {
                                let size = u32::try_from(size).map_err(|_| {
                                    Error::InvalidArgument(format!(
                                        "{}: vector dimension exceeds u32",
                                        arg.name
                                    ))
                                })?;
                                dimension = Some(size);
                                break 'sample;
                            }
                        }
                    }
                }
                dimension
            } else {
                None
            };
            arg.apply(field, dimension)?;
        }
        let untyped: Vec<&str> = plan
            .fields
            .iter()
            .filter(|(_, field)| field.schema.data_type.is_none())
            .map(|(name, _)| name.as_str())
            .collect();
        if !untyped.is_empty() {
            return Err(Error::InvalidArgument(format!(
                "{} {} no TopK type: leave {} out with `--exclude {}`, or set a type with -f <field>=<type> where one applies",
                untyped.join(", "),
                if untyped.len() == 1 { "has" } else { "have" },
                if untyped.len() == 1 { "it" } else { "them" },
                untyped.join(",")
            )));
        }
        plan.validate()?;
        if let Some(schema) = existing {
            plan.validate_schema(schema)?;
        }
        info!(create = existing.is_none(), "import plan resolved");
        Ok(plan)
    }

    /// The first `rows` documents the plan writes, each with its partition.
    pub fn sample<'a>(
        &'a self,
        source: &'a Source,
        rows: u64,
    ) -> impl Stream<Item = Result<(Option<String>, Document), Error>> + 'a {
        async_stream::try_stream! {
            if source.locator() != self.source || self.format.is_some_and(|format| source.format() != Some(format)) {
                Err(Error::InvalidArgument("source does not match the plan".into()))?;
            }
            let mut events = source
                .scan(
                    &self.scan.capped(rows),
                    self.projection(),
                    None,
                    Readers::one(),
                )
                .await?
                .events;
            while let Some(event) = events.try_next().await? {
                if let ReadEvent::Rows { rows, .. } = event {
                    for row in rows {
                        yield self.document(row?)?;
                    }
                }
            }
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        collection_name(&self.collection)?;
        self.scan.validate()?;
        if self.id.trim().is_empty() {
            return Err(Error::InvalidArgument("`id` cannot be empty".into()));
        }
        for (field_name, field) in &self.fields {
            field::validate_schema(&field.schema)?;
            if field_name.is_empty() || field_name.starts_with('_') {
                return Err(Error::InvalidArgument(format!("{field_name:?}: field names cannot be empty or start with `_` — rename the column with `--rename {field_name}=<name>` or leave it out with `--exclude {field_name}`")));
            }
            for (dot, _) in field_name.match_indices('.') {
                let parent = &field_name[..dot];
                if matches!(
                    self.fields
                        .get(parent)
                        .and_then(|field| field.schema.data_type.as_ref())
                        .and_then(|ty| ty.data_type.as_ref()),
                    Some(DataType::Struct(_))
                ) {
                    return Err(Error::InvalidArgument(format!(
                        "field {field_name:?} conflicts with struct field {parent:?}; rename one with --rename"
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn projection(&self) -> Projection<'_> {
        Projection {
            required: self.source_columns().collect(),
            exclude: &self.exclude,
        }
    }

    fn source_columns(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.id.as_str())
            .chain(self.fields.iter().map(|(name, field)| field.source(name)))
            .chain(self.partition.as_deref())
    }
    /// The collection's schema was chosen at create: declared fields must match it, undeclared
    /// fields are written without one, and a declared required field must come from the source.
    pub fn validate_schema(&self, got: &Schema) -> Result<(), Error> {
        let name = &self.collection;
        let mut drift = Vec::new();
        for (field, want) in &self.fields {
            match got.get(field) {
                Some(got) if !want.matches(got) => drift.push(format!(
                    "{name}.{field}: want {}, the collection declares {}",
                    serde_json::to_string(&want.schema)?,
                    serde_json::to_string(got)?,
                )),
                None if want.schema.index.is_some() => drift.push(format!(
                    "{name}.{field}: an index needs the field declared, and the collection does not declare it"
                )),
                _ => {}
            }
        }
        for (field, spec) in got {
            if spec.required && !self.fields.contains_key(field) {
                drift.push(format!(
                    "{name}.{field}: the collection requires it, and this import leaves it out"
                ));
            }
        }
        if !drift.is_empty() {
            return Err(Error::SchemaMismatch(drift.join("\n  ")));
        }
        Ok(())
    }
}

pub fn collection_name(name: &str) -> Result<String, Error> {
    let mut chars = name.chars();
    let valid = matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        && name.len() <= 255;
    match valid {
        true => Ok(name.to_string()),
        false => Err(Error::InvalidArgument(format!("{name:?}: collection names start with a letter or digit, then letters, digits, `_`, `.` or `-` (max 255 characters)"))),
    }
}
