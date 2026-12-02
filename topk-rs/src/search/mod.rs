//! Search queries: query text plus typed field filters, e.g.
//! `transformer attention date:2020..2023 -lang:de title:"Deep Learning"`.
//!
//! ```text
//! query  = clause { clause }                  clauses are ANDed
//! clause = ["-"] name ":" value               filter
//!        | word                               query text
//! name   = (letter | "_") { letter | digit | "_" | "." }
//! value  = word | "…" | '…' | (">" | ">=" | "<" | "<=") word | [word] ".." [word]
//! word   = a run of non-whitespace
//! ```
//!
//! Every word that isn't a filter is query text, joined by single spaces; query text is required.
//! `16:9`, `x: y`, `std::vec` and `https://x` are text. A filter's value is typed by its field:
//!
//! | field               | `v` / `"v"`  | range                     |
//! |---------------------|--------------|---------------------------|
//! | text, no index      | `eq`         |                           |
//! | text, keyword index | `match_all`  |                           |
//! | integer, float      | `eq`         | `gt`, `gte`, `lt`, `lte`  |
//! | boolean             | `eq`         |                           |
//!
//! `a..b`, `a..` and `..b` are inclusive; `-` negates a filter. `OR`, a field that is unknown,
//! starts with `_` or isn't in the table, and a value that doesn't fit its field are errors at
//! their byte offset.

use std::collections::HashMap;
use std::fmt;

use crate::proto::v1::control::{field_index::Index, field_type::DataType, FieldSpec};
use crate::proto::v1::data::LogicalExpr;
use crate::query::field;

mod parse;
use parse::{Clause, Value};

/// Longest query text, in characters.
pub const MAX_TEXT_LENGTH: usize = 4096;
/// Most filters in one query; a router expression takes at most 32 operands.
pub const MAX_FILTERS: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub struct Search {
    pub text: String,
    /// ANDed.
    pub filters: Vec<LogicalExpr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub offset: usize,
    pub message: String,
    pub hint: Option<String>,
}

impl Error {
    pub fn new(offset: usize, message: impl Into<String>) -> Self {
        Self {
            offset,
            message: message.into(),
            hint: None,
        }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Keyword,
    Integer,
    Float,
    Boolean,
}

impl Kind {
    /// `None` for a field that can't be filtered.
    fn of(spec: &FieldSpec) -> Option<Kind> {
        let index = spec.index.as_ref().and_then(|i| i.index.as_ref());
        match (spec.data_type.as_ref()?.data_type.as_ref()?, index) {
            (DataType::Text(_), None) => Some(Kind::Text),
            (DataType::Text(_), Some(Index::KeywordIndex(_))) => Some(Kind::Keyword),
            (DataType::Integer(_), None) => Some(Kind::Integer),
            (DataType::Float(_), None) => Some(Kind::Float),
            (DataType::Boolean(_), None) => Some(Kind::Boolean),
            _ => None,
        }
    }

    fn literal(self, value: &str) -> Option<LogicalExpr> {
        match self {
            Kind::Text | Kind::Keyword => Some(value.into()),
            Kind::Integer => value.parse::<i64>().ok().map(Into::into),
            Kind::Float => value.parse::<f64>().ok().map(Into::into),
            Kind::Boolean => value.parse::<bool>().ok().map(Into::into),
        }
    }
}

/// Compiles `input` against `schema`.
pub fn compile(input: &str, schema: &HashMap<String, FieldSpec>) -> Result<Search, Error> {
    let mut text = vec![];
    let mut filters = vec![];
    for clause in parse::parse(input)? {
        let f = match clause {
            Clause::Text(t) => {
                text.push(t);
                continue;
            }
            Clause::Field(f) => f,
        };
        let spec = schema.get(&f.name).filter(|_| !f.name.starts_with('_'));
        let kind = match spec.map(Kind::of) {
            Some(Some(kind)) => kind,
            found => {
                let mut names: Vec<&str> = schema
                    .iter()
                    .filter(|(name, spec)| !name.starts_with('_') && Kind::of(spec).is_some())
                    .map(|(name, _)| name.as_str())
                    .collect();
                names.sort_unstable();
                let message = match found {
                    None => format!("unknown field `{}`", f.name),
                    Some(_) => format!("`{}` can't be filtered", f.name),
                };
                return Err(Error::new(f.at, message).hint(format!("fields: {}", names.join(", "))));
            }
        };
        let literal = |v: &str| {
            kind.literal(v)
                .ok_or_else(|| Error::new(f.at, format!("invalid value `{v}` for `{}`", f.name)))
        };
        let filter = match (kind, f.value) {
            (Kind::Keyword, Value::Literal(v)) => field(&f.name).match_all(v),
            (_, Value::Literal(v)) => field(&f.name).eq(literal(&v)?),
            (Kind::Integer | Kind::Float, Value::Range { lo, hi }) => {
                let mut bounds = vec![];
                if let Some(b) = lo {
                    let v = literal(&b.value)?;
                    bounds.push(match b.inclusive {
                        true => field(&f.name).gte(v),
                        false => field(&f.name).gt(v),
                    });
                }
                if let Some(b) = hi {
                    let v = literal(&b.value)?;
                    bounds.push(match b.inclusive {
                        true => field(&f.name).lte(v),
                        false => field(&f.name).lt(v),
                    });
                }
                bounds
                    .into_iter()
                    .reduce(|lo, hi| lo.and(hi))
                    .ok_or_else(|| Error::new(f.at, "expected a value"))?
            }
            (_, Value::Range { .. }) => {
                return Err(Error::new(f.at, format!("`{}` takes no range", f.name)))
            }
        };
        if filters.len() == MAX_FILTERS {
            return Err(Error::new(f.at, format!("at most {MAX_FILTERS} filters")));
        }
        filters.push(match f.negated {
            true => LogicalExpr::not(filter),
            false => filter,
        });
    }

    let text = text.join(" ");
    if text.is_empty() {
        return Err(Error::new(0, "query text is required"));
    }
    if text.chars().count() > MAX_TEXT_LENGTH {
        return Err(Error::new(
            0,
            format!("query text exceeds {MAX_TEXT_LENGTH} characters"),
        ));
    }
    Ok(Search { text, filters })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::v1::control::{FieldIndex, KeywordIndexType};
    use rstest::rstest;

    fn schema() -> HashMap<String, FieldSpec> {
        HashMap::from([
            (
                "text".into(),
                FieldSpec::text(true).with_index(FieldIndex::semantic()),
            ),
            ("title".into(), FieldSpec::text(false)),
            (
                "tags".into(),
                FieldSpec::text(false).with_index(FieldIndex::keyword(KeywordIndexType::Text)),
            ),
            (
                "body".into(),
                FieldSpec::text(false).with_index(FieldIndex::ngram()),
            ),
            ("date".into(), FieldSpec::integer(false)),
            ("rank".into(), FieldSpec::float(false)),
            ("live".into(), FieldSpec::boolean(false)),
            ("embedding".into(), FieldSpec::f32_vector(4, false)),
            ("_secret".into(), FieldSpec::text(false)),
        ])
    }

    #[rstest]
    #[case::text_only("large language models", "large language models", vec![])]
    #[case::quotes_and_url("\"diffusion model\" https://x.org", "\"diffusion model\" https://x.org", vec![])]
    #[case::text_eq("llm title:\"Deep Learning\"", "llm", vec![field("title").eq("Deep Learning")])]
    #[case::keyword_match("llm tags:\"rust async\"", "llm", vec![field("tags").match_all("rust async")])]
    #[case::integer_range("llm date:2020..2023", "llm", vec![field("date").gte(2020_i64).and(field("date").lte(2023_i64))])]
    #[case::open_bounds("llm date:>2020 date:<=2023", "llm", vec![field("date").gt(2020_i64), field("date").lte(2023_i64)])]
    #[case::float_eq("llm rank:0.5", "llm", vec![field("rank").eq(0.5_f64)])]
    #[case::negated_bool("llm -live:true", "llm", vec![LogicalExpr::not(field("live").eq(true))])]
    #[case::text_around_filters("llm date:2020 agents", "llm agents", vec![field("date").eq(2020_i64)])]
    #[case::parentheses("rust (programming language)", "rust (programming language)", vec![])]
    #[case::caret("x^2 equation", "x^2 equation", vec![])]
    #[case::leading_slash("/r/rust subreddit", "/r/rust subreddit", vec![])]
    #[case::double_colon("rust std::vec docs", "rust std::vec docs", vec![])]
    #[case::ratio("aspect ratio 16:9", "aspect ratio 16:9", vec![])]
    #[case::clock("meeting at 10:30", "meeting at 10:30", vec![])]
    #[case::leading_dash("temperature -5 degrees", "temperature -5 degrees", vec![])]
    #[case::regex_chars_are_literal("llm title:/a.*/", "llm", vec![field("title").eq("/a.*/")])]
    fn test_compile(#[case] input: &str, #[case] text: &str, #[case] filters: Vec<LogicalExpr>) {
        let search = compile(input, &schema()).unwrap();
        assert_eq!(
            search,
            Search {
                text: text.into(),
                filters
            }
        );
    }

    #[rstest]
    #[case::parse_error("llm title:\"abc", 10, "unterminated `\"`")]
    #[case::empty_bound("llm date:>", 10, "expected a value")]
    #[case::unknown_field("llm yaer:2020", 4, "unknown field `yaer`")]
    #[case::reserved_field("llm _secret:x", 4, "unknown field `_secret`")]
    #[case::semantic_field("llm text:\"x\"", 4, "`text` can't be filtered")]
    #[case::ngram_field("llm body:x", 4, "`body` can't be filtered")]
    #[case::vector_field("llm embedding:x", 4, "`embedding` can't be filtered")]
    #[case::or("llm title:a OR date:1", 12, "OR is not supported")]
    #[case::invalid_integer("llm date:2024-06", 4, "invalid value `2024-06` for `date`")]
    #[case::invalid_bool("llm live:yes", 4, "invalid value `yes` for `live`")]
    #[case::range_on_text("llm title:a..c", 4, "`title` takes no range")]
    #[case::filters_only("date:2020", 0, "query text is required")]
    fn test_reject(#[case] input: &str, #[case] offset: usize, #[case] message: &str) {
        let err = compile(input, &schema()).unwrap_err();
        assert_eq!(err.to_string(), format!("{message} at byte {offset}"));
    }

    #[test]
    fn test_unknown_field_hint() {
        let err = compile("llm yaer:2020", &schema()).unwrap_err();
        assert_eq!(
            err.hint.as_deref(),
            Some("fields: date, live, rank, tags, title")
        );
    }

    #[test]
    fn test_limits() {
        assert!(compile(&"a".repeat(MAX_TEXT_LENGTH), &schema()).is_ok());
        let err = compile(&"a".repeat(MAX_TEXT_LENGTH + 1), &schema()).unwrap_err();
        assert_eq!(err.message, "query text exceeds 4096 characters");

        let filters = |n: usize| format!("llm{}", " date:1".repeat(n));
        assert!(compile(&filters(MAX_FILTERS), &schema()).is_ok());
        let err = compile(&filters(MAX_FILTERS + 1), &schema()).unwrap_err();
        assert_eq!(
            (err.offset, err.message.as_str()),
            (4 + 7 * MAX_FILTERS, "at most 32 filters")
        );
    }
}
