use super::Error;

#[derive(Debug, Clone, PartialEq)]
pub enum Clause {
    Text(String),
    Field(Field),
}

/// `-name:value`
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// Byte offset of the clause in the input.
    pub at: usize,
    pub negated: bool,
    pub name: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Literal(String),
    /// At least one bound.
    Range {
        lo: Option<Bound>,
        hi: Option<Bound>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bound {
    pub value: String,
    pub inclusive: bool,
}

/// Clauses in input order.
pub fn parse(input: &str) -> Result<Vec<Clause>, Error> {
    let mut p = Parser { s: input, pos: 0 };
    let mut clauses = vec![];
    loop {
        p.skip_ws();
        if p.rest().is_empty() {
            return Ok(clauses);
        }
        if p.rest().split_whitespace().next() == Some("OR") {
            return Err(Error::new(p.pos, "OR is not supported"));
        }
        clauses.push(p.clause()?);
    }
}

struct Parser<'a> {
    s: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn clause(&mut self) -> Result<Clause, Error> {
        let at = self.pos;
        let negated = self.eat('-');
        match self.name() {
            Some(name) => Ok(Clause::Field(Field {
                at,
                negated,
                name,
                value: self.value()?,
            })),
            None => {
                self.pos = at;
                Ok(Clause::Text(self.word()))
            }
        }
    }

    /// `name:` before a value. A name starts with a letter or `_`, so `16:9` is text, and so are
    /// `x: …`, `x::y` and `x://y`.
    fn name(&mut self) -> Option<String> {
        let rest = self.rest();
        if !rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            return None;
        }
        let len = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))?;
        let after = rest[len..].strip_prefix(':')?;
        if after.is_empty()
            || after.starts_with(char::is_whitespace)
            || after.starts_with(':')
            || after.starts_with("//")
        {
            return None;
        }
        let name = rest[..len].to_string();
        self.pos += len + 1;
        Some(name)
    }

    fn value(&mut self) -> Result<Value, Error> {
        match self.peek() {
            Some(q @ ('"' | '\'')) => Ok(Value::Literal(self.quoted(q)?)),
            Some('>' | '<') => {
                let greater = self.eat('>') || !self.eat('<');
                let inclusive = self.eat('=');
                let at = self.pos;
                let value = self.word();
                if value.is_empty() {
                    return Err(Error::new(at, "expected a value"));
                }
                let bound = Some(Bound { value, inclusive });
                Ok(match greater {
                    true => Value::Range {
                        lo: bound,
                        hi: None,
                    },
                    false => Value::Range {
                        lo: None,
                        hi: bound,
                    },
                })
            }
            _ => {
                let word = self.word();
                let bound = |v: &str| {
                    (!v.is_empty()).then(|| Bound {
                        value: v.to_string(),
                        inclusive: true,
                    })
                };
                Ok(match word.split_once("..") {
                    Some(("", "")) => return Err(Error::new(self.pos, "expected a value")),
                    Some((lo, hi)) => Value::Range {
                        lo: bound(lo),
                        hi: bound(hi),
                    },
                    None => Value::Literal(word),
                })
            }
        }
    }

    /// Reads `<q>…<q>`, where `\<q>` and `\\` are escapes; returns the unescaped text.
    fn quoted(&mut self, q: char) -> Result<String, Error> {
        let start = self.pos;
        let mut text = String::new();
        let mut escaped = false;
        for (i, c) in self.s[start + 1..].char_indices() {
            match (escaped, c) {
                (false, '\\') => escaped = true,
                (false, c) if c == q => {
                    self.pos = start + 1 + i + 1;
                    return Ok(text);
                }
                (true, c) if c != q && c != '\\' => {
                    text.push('\\');
                    text.push(c);
                    escaped = false;
                }
                (_, c) => {
                    text.push(c);
                    escaped = false;
                }
            }
        }
        Err(Error::new(start, format!("unterminated `{q}`")))
    }

    fn word(&mut self) -> String {
        let len = self
            .rest()
            .find(char::is_whitespace)
            .unwrap_or(self.rest().len());
        let word = self.rest()[..len].to_string();
        self.pos += len;
        word
    }

    fn eat(&mut self, c: char) -> bool {
        let ok = self.peek() == Some(c);
        if ok {
            self.pos += c.len_utf8();
        }
        ok
    }

    fn skip_ws(&mut self) {
        self.pos += self.rest().len() - self.rest().trim_start().len();
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn rest(&self) -> &str {
        &self.s[self.pos..]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn field(at: usize, negated: bool, name: &str, value: Value) -> Clause {
        Clause::Field(Field {
            at,
            negated,
            name: name.into(),
            value,
        })
    }

    fn literal(v: &str) -> Value {
        Value::Literal(v.into())
    }

    fn bound(value: &str, inclusive: bool) -> Option<Bound> {
        Some(Bound {
            value: value.into(),
            inclusive,
        })
    }

    #[rstest]
    #[case::word("diffusion", Clause::Text("diffusion".into()))]
    #[case::punctuation("(x^2)", Clause::Text("(x^2)".into()))]
    #[case::quotes_in_text("\"diffusion", Clause::Text("\"diffusion".into()))]
    #[case::url("http://x.org", Clause::Text("http://x.org".into()))]
    #[case::double_colon("std::vec", Clause::Text("std::vec".into()))]
    #[case::digits_before_colon("16:9", Clause::Text("16:9".into()))]
    #[case::trailing_colon("note:", Clause::Text("note:".into()))]
    #[case::dash_without_field("-5", Clause::Text("-5".into()))]
    #[case::field_word("cites:1706.03762", field(0, false, "cites", literal("1706.03762")))]
    #[case::field_phrase("image:\"robot arm\"", field(0, false, "image", literal("robot arm")))]
    #[case::single_quoted("image:'robot arm'", field(0, false, "image", literal("robot arm")))]
    #[case::escaped_quote("text:\"a \\\"b\\\"\"", field(0, false, "text", literal("a \"b\"")))]
    #[case::escaped_single_quote(
        "text:'don\\'t stop'",
        field(0, false, "text", literal("don't stop"))
    )]
    #[case::double_quote_in_single(
        "title:'say \"hi\"'",
        field(0, false, "title", literal("say \"hi\""))
    )]
    #[case::apostrophe_in_value("author:o'brien", field(0, false, "author", literal("o'brien")))]
    #[case::regex_chars_are_literal("title:/a.*/", field(0, false, "title", literal("/a.*/")))]
    #[case::negated("-cat:cs.CV", field(0, true, "cat", literal("cs.CV")))]
    #[case::open_range("year:2023..", field(0, false, "year", Value::Range { lo: bound("2023", true), hi: None }))]
    #[case::closed_range("year:2020..2023", field(0, false, "year", Value::Range { lo: bound("2020", true), hi: bound("2023", true) }))]
    #[case::greater("created:>2024", field(0, false, "created", Value::Range { lo: bound("2024", false), hi: None }))]
    #[case::at_most("page:<=3", field(0, false, "page", Value::Range { lo: None, hi: bound("3", true) }))]
    fn test_clause(#[case] input: &str, #[case] clause: Clause) {
        assert_eq!(parse(input).unwrap(), vec![clause]);
    }

    #[test]
    fn test_clauses() {
        assert_eq!(
            parse("llm  -cat:x agents").unwrap(),
            vec![
                Clause::Text("llm".into()),
                field(5, true, "cat", literal("x")),
                Clause::Text("agents".into()),
            ]
        );
    }

    #[rstest]
    #[case::unterminated_quote("text:\"abc", 5, "unterminated `\"`")]
    #[case::unterminated_single_quote("text:'abc", 5, "unterminated `'`")]
    #[case::or("rock OR roll", 5, "OR is not supported")]
    #[case::empty_greater("year:>", 6, "expected a value")]
    #[case::empty_at_most("year:<=", 7, "expected a value")]
    #[case::empty_range("year:..", 7, "expected a value")]
    fn test_parse_error(#[case] input: &str, #[case] offset: usize, #[case] message: &str) {
        let err = parse(input).unwrap_err();
        assert_eq!((err.offset, err.message.as_str()), (offset, message));
    }
}
