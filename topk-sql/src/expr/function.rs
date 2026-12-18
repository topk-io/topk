use sqlparser::ast::{Expr as SqlExpr, Function as SqlFunction};

use topk_rs::proto::v1::data::{
    image, list, text_expr::Term, value, FunctionExpr, LogicalExpr, TextExpr, Value,
};

use super::typed::{coerce_i64s, ElemType, TypedValues};
use crate::expr::regexp;
use crate::expr::Expr;
use crate::ext::{SqlExprExt, SqlFunctionExt};
use crate::{sql_invalid, sql_unsupported, Error, FromSql};

impl TryFrom<SqlFunction> for Expr {
    type Error = Error;

    fn try_from(func: SqlFunction) -> Result<Self, Self::Error> {
        let name = func.name();
        let key = name.to_ascii_lowercase();
        let args = func.args()?;

        Ok(match key.as_str() {
            "abs" => Self::Logical(unary(args, &name)?.abs()),
            "ln" => Self::Logical(unary(args, &name)?.ln()),
            "exp" => Self::Logical(unary(args, &name)?.exp()),
            "sqrt" => Self::Logical(unary(args, &name)?.sqrt()),
            "square" => Self::Logical(unary(args, &name)?.square()),
            "coalesce" => {
                let (left, right) = binary(args, &name)?;
                Self::Logical(left.coalesce(right))
            }
            "least" => {
                let (left, right) = binary(args, &name)?;
                Self::Logical(left.min(right))
            }
            "greatest" => {
                let (left, right) = binary(args, &name)?;
                Self::Logical(left.max(right))
            }
            "match_all" => {
                let [left, right]: [SqlExpr; 2] = exact(args, &name)?;
                Self::Logical(LogicalExpr::from_sql(left)?.match_all(LogicalExpr::from_sql(right)?))
            }
            "match_any" => {
                let [left, right]: [SqlExpr; 2] = exact(args, &name)?;
                Self::Logical(LogicalExpr::from_sql(left)?.match_any(LogicalExpr::from_sql(right)?))
            }
            "regexp_like" => {
                let (string, pattern, pg_flags) = match args.len() {
                    2 => {
                        let [string, pattern]: [SqlExpr; 2] = exact(args, &name)?;
                        (string, pattern, None)
                    }
                    3 => {
                        let [string, pattern, flags]: [SqlExpr; 3] = exact(args, &name)?;
                        (string, pattern, Some(flags))
                    }
                    n => sql_invalid!("{name}: expected 2..=3 args, got {n}"),
                };
                let pattern = pattern.string_literal(&format!("{name}: pattern"))?;
                let pg_flags = match pg_flags {
                    Some(flags) => flags.string_literal(&format!("{name}: flags"))?,
                    None => String::new(),
                };
                let (pattern, flags) = regexp::translate(&pattern, &pg_flags)?;
                Self::Logical(LogicalExpr::from_sql(string)?.regexp_match(pattern, flags))
            }
            "match" => Self::Text(text_match(args, &name)?),
            "match_tokens" => Self::Text(text_match_tokens(args, &name)?),
            "should" => Self::Text(text_should(args, &name)?),
            "date_part" => {
                let [part, expr]: [SqlExpr; 2] = exact(args, &name)?;
                let part = part.string_literal(&format!("{name}: part"))?;
                Self::Logical(LogicalExpr::from_sql(expr)?.date_part(part))
            }
            "elapsed" => {
                let [start, end, interval]: [SqlExpr; 3] = exact(args, &name)?;
                let interval = interval.string_literal(&format!("{name}: interval"))?;
                Self::Logical(
                    LogicalExpr::from_sql(start)?.elapsed(LogicalExpr::from_sql(end)?, interval),
                )
            }
            "boost" => {
                let [score, cond, factor]: [SqlExpr; 3] = exact(args, &name)?;
                let score = LogicalExpr::from_sql(score)?;
                let cond = LogicalExpr::from_sql(cond)?;
                let factor = Value::from_sql(factor)?;
                Self::Logical(score.mul(cond.choose(LogicalExpr::literal(factor), Value::i64(1))))
            }
            "binary_vector" => Self::Literal(list_ctor(args, &name, ElemType::U8Vector)?),
            "f16_vector" => Self::Literal(list_ctor(args, &name, ElemType::F16Vector)?),
            "f32_vector" => Self::Literal(list_ctor(args, &name, ElemType::F32Vector)?),
            "f64_vector" => Self::Literal(list_ctor(args, &name, ElemType::F64Vector)?),
            "f8_vector" => Self::Literal(list_ctor(args, &name, ElemType::F8Vector)?),
            "u8_vector" => Self::Literal(list_ctor(args, &name, ElemType::U8Vector)?),
            "u32_vector" => Self::Literal(list_ctor(args, &name, ElemType::U32Vector)?),
            "u64_vector" => Self::Literal(list_ctor(args, &name, ElemType::U64Vector)?),
            "i8_vector" => Self::Literal(list_ctor(args, &name, ElemType::I8Vector)?),
            "i32_vector" => Self::Literal(list_ctor(args, &name, ElemType::I32Vector)?),
            "i64_vector" => Self::Literal(list_ctor(args, &name, ElemType::I64Vector)?),
            "f16_sparse_vector" => Self::Literal(sparse_ctor(args, &name, ElemType::F16Vector)?),
            "f32_sparse_vector" => Self::Literal(sparse_ctor(args, &name, ElemType::F32Vector)?),
            "f8_sparse_vector" => Self::Literal(sparse_ctor(args, &name, ElemType::F8Vector)?),
            "u8_sparse_vector" => Self::Literal(sparse_ctor(args, &name, ElemType::U8Vector)?),
            "i8_sparse_vector" => Self::Literal(sparse_ctor(args, &name, ElemType::I8Vector)?),
            "f16_matrix" => Self::Literal(matrix_ctor(args, &name, ElemType::F16Vector)?),
            "f32_matrix" => Self::Literal(matrix_ctor(args, &name, ElemType::F32Vector)?),
            "f8_matrix" => Self::Literal(matrix_ctor(args, &name, ElemType::F8Vector)?),
            "u8_matrix" => Self::Literal(matrix_ctor(args, &name, ElemType::U8Vector)?),
            "i8_matrix" => Self::Literal(matrix_ctor(args, &name, ElemType::I8Vector)?),
            "bytes" => Self::Literal(Value::bytes(bytes(args, &name)?)),
            "image_png" => Self::Literal(Value::png(bytes(args, &name)?)),
            "image_jpeg" => Self::Literal(Value::jpeg(bytes(args, &name)?)),
            "image" => {
                let [arg]: [SqlExpr; 1] = exact(args, &name)?;
                let uri = match Value::from_sql(arg)?.value {
                    Some(value::Value::String(uri)) => uri,
                    _ => sql_invalid!("{name}: argument must be a data URI string"),
                };
                Self::Literal(Value::image(image::Data::try_from(uri)?))
            }
            "struct" => {
                if !args.len().is_multiple_of(2) {
                    return Err(Error::Invalid(format!(
                        "{name}: expected (field, value) pairs"
                    )));
                }
                let mut fields: Vec<(String, Value)> = Vec::with_capacity(args.len() / 2);
                let mut it = args.into_iter();
                while let Some(k_expr) = it.next() {
                    let v_expr = it.next().unwrap();
                    let k = k_expr.string_literal(&format!("{name}: field name"))?;
                    fields.push((k, Value::from_sql(v_expr)?));
                }
                Self::Literal(Value::r#struct(fields))
            }
            "contains" | "array_contains" => {
                let [field, value]: [SqlExpr; 2] = exact(args, &name)?;
                let field = LogicalExpr::from_sql(field)?;
                let value = Value::from_sql(value)?;
                Self::Logical(field.contains(value))
            }
            "vector_distance" => {
                let (field, query, skip_refine) = match args.len() {
                    2 => {
                        let [field, query]: [SqlExpr; 2] = exact(args, &name)?;
                        (field, query, false)
                    }
                    3 => {
                        let [field, query, skip_refine]: [SqlExpr; 3] = exact(args, &name)?;
                        let skip_refine = skip_refine.as_bool().ok_or_else(|| {
                            Error::Invalid(format!("{name}: skip_refine must be a bool literal"))
                        })?;
                        (field, query, skip_refine)
                    }
                    n => sql_invalid!("{name}: expected 2..=3 args, got {n}"),
                };
                let field = field.as_ident().ok_or_else(|| {
                    Error::Invalid(format!("{name}: field must be an identifier"))
                })?;
                Self::Function(FunctionExpr::vector_distance(
                    field,
                    Value::from_sql(query)?,
                    skip_refine,
                ))
            }
            "multi_vector_distance" => {
                let (field, query, candidates) = match args.len() {
                    2 => {
                        let [field, query]: [SqlExpr; 2] = exact(args, &name)?;
                        (field, query, None)
                    }
                    3 => {
                        let [field, query, candidates]: [SqlExpr; 3] = exact(args, &name)?;
                        let candidates = candidates
                            .as_i64()
                            .and_then(|n| u32::try_from(n).ok())
                            .ok_or_else(|| {
                                Error::Invalid(format!("{name}: candidates must be a u32 literal"))
                            })?;
                        (field, query, Some(candidates))
                    }
                    n => sql_invalid!("{name}: expected 2..=3 args, got {n}"),
                };
                let field = field.as_ident().ok_or_else(|| {
                    Error::Invalid(format!("{name}: field must be an identifier"))
                })?;
                Self::Function(FunctionExpr::multi_vector_distance(
                    field,
                    Value::from_sql(query)?,
                    candidates,
                ))
            }
            "bm25_score" => match args.len() {
                0 => Self::Function(FunctionExpr::bm25_score(None, None)),
                2 => {
                    let [b, k1]: [SqlExpr; 2] = exact(args, &name)?;
                    Self::Function(FunctionExpr::bm25_score(
                        Some(f32_literal(b)?),
                        Some(f32_literal(k1)?),
                    ))
                }
                n => sql_invalid!("{name}: expected 0 or 2 args, got {n}"),
            },
            "semantic_similarity" => {
                let [field, query]: [SqlExpr; 2] = exact(args, &name)?;
                let query = query.string_literal(&format!("{name}: query"))?;
                let field = field.as_ident().ok_or_else(|| {
                    Error::Invalid(format!("{name}: field must be an identifier"))
                })?;
                Self::Function(FunctionExpr::semantic_similarity(field, query))
            }
            "document_similarity" => {
                let [field, doc]: [SqlExpr; 2] = exact(args, &name)?;
                let doc = Value::from_sql(doc)?;
                sql_invalid!(
                    !matches!(
                        doc.value,
                        Some(value::Value::String(_) | value::Value::Image(_))
                    ),
                    "{name}: doc must be a string literal or an image"
                );
                let field = field.as_ident().ok_or_else(|| {
                    Error::Invalid(format!("{name}: field must be an identifier"))
                })?;
                Self::Function(FunctionExpr::document_similarity(field, doc))
            }
            _ => return Err(Error::UnknownFunction(name)),
        })
    }
}

fn bytes(args: Vec<SqlExpr>, name: &str) -> Result<Vec<u8>, Error> {
    let [arg]: [SqlExpr; 1] = exact(args, name)?;
    match Value::from_sql(arg)?.value {
        Some(value::Value::Binary(b)) => Ok(b.to_vec()),
        Some(value::Value::String(hex)) => Ok(hex::decode(hex)?),
        _ => sql_invalid!("{name}: argument must be a hex string or bytes"),
    }
}

fn unary(args: Vec<SqlExpr>, sig: &str) -> Result<LogicalExpr, Error> {
    let [arg]: [SqlExpr; 1] = exact(args, sig)?;
    LogicalExpr::from_sql(arg)
}

fn binary(args: Vec<SqlExpr>, sig: &str) -> Result<(LogicalExpr, LogicalExpr), Error> {
    let [left, right]: [SqlExpr; 2] = exact(args, sig)?;
    Ok((LogicalExpr::from_sql(left)?, LogicalExpr::from_sql(right)?))
}

fn text_match(args: Vec<SqlExpr>, name: &str) -> Result<TextExpr, Error> {
    let (query, field, weight, all) = match args.len() {
        1 => {
            let [query]: [SqlExpr; 1] = exact(args, name)?;
            (query, None, 1.0, false)
        }
        2 => {
            let [query, field]: [SqlExpr; 2] = exact(args, name)?;
            (query, optional_field(field, name)?, 1.0, false)
        }
        3 => {
            let [query, field, weight]: [SqlExpr; 3] = exact(args, name)?;
            (
                query,
                optional_field(field, name)?,
                f32_literal(weight)?,
                false,
            )
        }
        4 => {
            let [query, field, weight, all]: [SqlExpr; 4] = exact(args, name)?;
            let all = all
                .as_bool()
                .ok_or_else(|| Error::Invalid(format!("{name}: all must be a bool literal")))?;
            (
                query,
                optional_field(field, name)?,
                f32_literal(weight)?,
                all,
            )
        }
        n => sql_invalid!("{name}: expected 1..=4 args, got {n}"),
    };

    let token = query.string_literal(&format!("{name}: query"))?;

    Ok(TextExpr::terms(
        all,
        vec![Term {
            token,
            field,
            weight,
        }],
    ))
}

fn text_should(args: Vec<SqlExpr>, name: &str) -> Result<TextExpr, Error> {
    let (query, field, weight) = match args.len() {
        1 => {
            let [query]: [SqlExpr; 1] = exact(args, name)?;
            (query, None, 1.0)
        }
        2 => {
            let [query, field]: [SqlExpr; 2] = exact(args, name)?;
            (query, optional_field(field, name)?, 1.0)
        }
        3 => {
            let [query, field, weight]: [SqlExpr; 3] = exact(args, name)?;
            (query, optional_field(field, name)?, f32_literal(weight)?)
        }
        n => sql_invalid!("{name}: expected 1..=3 args, got {n}"),
    };

    let token = query.string_literal(&format!("{name}: query"))?;

    Ok(TextExpr::should(vec![Term {
        token,
        field,
        weight,
    }]))
}

fn text_match_tokens(args: Vec<SqlExpr>, name: &str) -> Result<TextExpr, Error> {
    let (tokens, field, all) = match args.len() {
        1 => {
            let [tokens]: [SqlExpr; 1] = exact(args, name)?;
            (tokens, None, false)
        }
        2 => {
            let [tokens, field]: [SqlExpr; 2] = exact(args, name)?;
            (tokens, optional_field(field, name)?, false)
        }
        3 => {
            let [tokens, field, all]: [SqlExpr; 3] = exact(args, name)?;
            let all = all
                .as_bool()
                .ok_or_else(|| Error::Invalid(format!("{name}: all must be a bool literal")))?;
            (tokens, optional_field(field, name)?, all)
        }
        n => sql_invalid!("{name}: expected 1..=3 args, got {n}"),
    };

    let value = Value::from_sql(tokens)?;
    let tokens = match value.value {
        Some(value::Value::List(values)) => match values.values {
            Some(list::Values::String(tokens)) => tokens.values,
            _ => {
                return Err(Error::Invalid(format!(
                    "{name}: tokens must be an array of strings"
                )));
            }
        },
        _ => {
            return Err(Error::Invalid(format!(
                "{name}: tokens must be an array of strings"
            )));
        }
    };

    Ok(TextExpr::terms(
        all,
        tokens
            .into_iter()
            .map(|token| Term {
                token,
                field: field.clone(),
                weight: 1.0,
            })
            .collect(),
    ))
}

fn optional_field(expr: SqlExpr, name: &str) -> Result<Option<String>, Error> {
    if let Ok(value) = Value::from_sql(expr.clone()) {
        if value.as_null().is_some() {
            return Ok(None);
        }
        if let Some(field) = value.as_string() {
            return Ok(Some(field.to_string()));
        }
    }

    expr.as_ident().map(Some).ok_or_else(|| {
        Error::Invalid(format!(
            "{name}: field must be an identifier, string, or NULL"
        ))
    })
}

fn f32_literal(expr: SqlExpr) -> Result<f32, Error> {
    let v = Value::from_sql(expr)?;
    v.as_f64()
        .or_else(|| v.as_i64().map(|n| n as f64))
        .map(|x| x as f32)
        .ok_or_else(|| Error::Invalid("expected a numeric literal".to_string()))
}

impl FromSql<SqlFunction> for Value {
    fn from_sql(func: SqlFunction) -> Result<Value, Error> {
        let name = func.name();
        match Expr::try_from(func)? {
            Expr::Literal(v) => Ok(v),
            Expr::Logical(_) | Expr::Text(_) | Expr::Function(_) => {
                sql_unsupported!("`{name}` does not produce a Value")
            }
        }
    }
}

impl FromSql<SqlFunction> for LogicalExpr {
    fn from_sql(func: SqlFunction) -> Result<LogicalExpr, Error> {
        let name = func.name();
        match Expr::try_from(func)? {
            Expr::Logical(expr) => Ok(expr),
            Expr::Literal(value) => Ok(LogicalExpr::literal(value)),
            Expr::Text(_) => sql_unsupported!(
                "`{name}` is a text filter function — only valid in WHERE (e.g. \
                 `WHERE {name}('query', field)`)"
            ),
            Expr::Function(func) => Ok(LogicalExpr::function(func)),
        }
    }
}

// =============================================================================
// Ctor-args helpers.
// =============================================================================

fn list_ctor(args: Vec<SqlExpr>, name: &str, elem_type: ElemType) -> Result<Value, Error> {
    Ok(parse_typed_values(single_array(args, name)?, name, elem_type)?.into_list_value())
}

fn sparse_ctor(args: Vec<SqlExpr>, name: &str, elem_type: ElemType) -> Result<Value, Error> {
    let [idx, val]: [SqlExpr; 2] = exact(args, name)?;
    let idx = array_elems(idx, name)?;
    let val = array_elems(val, name)?;
    if idx.len() != val.len() {
        return Err(Error::Invalid(format!(
            "{name}: index and value arrays must have equal length"
        )));
    }
    parse_typed_values(val, name, elem_type)?.into_sparse_value(parse_ints(idx, name, "u32")?, name)
}

fn matrix_ctor(args: Vec<SqlExpr>, name: &str, elem_type: ElemType) -> Result<Value, Error> {
    let outer = single_array(args, name)?;
    if outer.is_empty() {
        return Err(Error::Invalid(format!(
            "{name}: must have at least one row"
        )));
    }
    let mut num_cols: Option<usize> = None;
    let mut values = Vec::new();
    for row in outer {
        let row_elems = match row {
            SqlExpr::Array(arr) => arr.elem,
            other => {
                return Err(Error::Invalid(format!(
                    "{name}: expected ARRAY of ARRAY, got {other}"
                )));
            }
        };
        match num_cols {
            None => num_cols = Some(row_elems.len()),
            Some(n) if n == row_elems.len() => {}
            Some(n) => {
                return Err(Error::Invalid(format!(
                    "{name}: all rows must have the same length (got {} after {n})",
                    row_elems.len()
                )));
            }
        }
        values.extend(row_elems);
    }
    let cols = num_cols.unwrap() as u32;
    let flat = parse_typed_values(values, name, elem_type)?;
    flat.into_matrix_value(cols, name)
}

fn parse_typed_values(
    elements: Vec<SqlExpr>,
    sig: &str,
    elem_type: ElemType,
) -> Result<TypedValues, Error> {
    match elem_type {
        ElemType::F16Vector | ElemType::F32Vector | ElemType::F64Vector | ElemType::F8Vector => {
            elem_type.from_floats(parse_floats(elements, sig)?, sig)
        }
        ElemType::U8Vector
        | ElemType::U32Vector
        | ElemType::U64Vector
        | ElemType::I8Vector
        | ElemType::I32Vector
        | ElemType::I64Vector => elem_type.from_i64s(parse_i64s(elements, sig)?, sig),
    }
}

fn single_array(args: Vec<SqlExpr>, sig: &str) -> Result<Vec<SqlExpr>, Error> {
    let [arr]: [SqlExpr; 1] = exact(args, sig)?;
    array_elems(arr, sig)
}

fn array_elems(expr: SqlExpr, sig: &str) -> Result<Vec<SqlExpr>, Error> {
    match expr {
        SqlExpr::Array(a) => Ok(a.elem),
        other => Err(Error::Invalid(format!(
            "{sig}: expected an ARRAY[…] literal, got {other}"
        ))),
    }
}

fn parse_floats(elements: Vec<SqlExpr>, sig: &str) -> Result<Vec<f64>, Error> {
    require_non_empty(&elements, sig)?;
    elements
        .into_iter()
        .map(|e| {
            let v = Value::from_sql(e)?;
            v.as_f64()
                .or_else(|| v.as_i64().map(|n| n as f64))
                .ok_or_else(|| Error::Invalid(format!("{sig}: expected numeric elements")))
        })
        .collect()
}

fn parse_ints<T: TryFrom<i64>>(
    elements: Vec<SqlExpr>,
    sig: &str,
    target: &str,
) -> Result<Vec<T>, Error> {
    coerce_i64s(parse_i64s(elements, sig)?, sig, target)
}

fn parse_i64s(elements: Vec<SqlExpr>, sig: &str) -> Result<Vec<i64>, Error> {
    require_non_empty(&elements, sig)?;
    elements
        .into_iter()
        .map(|e| {
            Value::from_sql(e)?
                .as_i64()
                .ok_or_else(|| Error::Invalid(format!("{sig}: expected integer elements")))
        })
        .collect()
}

fn require_non_empty(elements: &[SqlExpr], sig: &str) -> Result<(), Error> {
    if elements.is_empty() {
        Err(Error::Invalid(format!("{sig}: must be non-empty")))
    } else {
        Ok(())
    }
}

fn exact<const N: usize>(args: Vec<SqlExpr>, sig: &str) -> Result<[SqlExpr; N], Error> {
    args.try_into()
        .map_err(|v: Vec<_>| Error::Invalid(format!("{sig}: expected {N} args, got {}", v.len())))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use topk_rs::proto::v1::data::{FunctionExpr, Stage, Value};

    use crate::{convert_sql, parse_sql, Statement};

    #[rstest]
    #[case::text("'A hobbit sets out.'", Value::string("A hobbit sets out."))]
    #[case::png("image_png('89504e47')", Value::png(vec![0x89, 0x50, 0x4e, 0x47]))]
    #[case::jpeg("image_jpeg('ffd8ffe0')", Value::jpeg(vec![0xff, 0xd8, 0xff, 0xe0]))]
    #[case::data_uri(
        "image('data:image/png;base64,iVBORw==')",
        Value::png(vec![0x89, 0x50, 0x4e, 0x47])
    )]
    fn document_similarity(#[case] doc: &str, #[case] expected: Value) {
        let sql = format!(
            "SELECT document_similarity(cover, {doc}) AS sim FROM t ORDER BY sim DESC LIMIT 3"
        );
        let Statement::Select { query, .. } =
            convert_sql(parse_sql(&sql).unwrap()).unwrap().remove(0).0
        else {
            panic!("expected a SELECT statement");
        };
        assert_eq!(
            query.stages[0],
            Stage::select([("sim", FunctionExpr::document_similarity("cover", expected))])
        );
    }

    #[rstest]
    #[case::number("42")]
    #[case::bytes("bytes('deadbeef')")]
    #[case::vector("f32_vector(ARRAY[1, 0])")]
    #[case::null("NULL")]
    fn document_similarity_invalid_doc(#[case] doc: &str) {
        let sql = format!(
            "SELECT document_similarity(cover, {doc}) AS sim FROM t ORDER BY sim DESC LIMIT 3"
        );
        let error = parse_sql(&sql).and_then(convert_sql).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Invalid: document_similarity: doc must be a string literal or an image"
        );
    }
}
