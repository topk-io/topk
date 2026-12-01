use std::io::Write;

use anyhow::Result;
use clap::ValueEnum;
use colored::Colorize;
use comfy_table::presets::{NOTHING, UTF8_FULL};
use comfy_table::{ContentArrangement, Row, Table};
use serde::Serialize;

use crate::config::{ProfileName, DEFAULT_PROFILE};

const MIN_WIDTH: u16 = 20;

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum Output {
    Text,
    Json,
}

pub trait Tabular: Serialize {
    /// Column labels for this resource in display order.
    fn columns(&self) -> Vec<(&'static str, String)>;
}

/// One JSON object per line.
pub fn json_line(out: &mut impl Write, value: &impl Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    out.write_all(&line)?;
    Ok(())
}

/// Print a single resource as labeled values, or one JSON object.
pub fn print_one(out: &mut impl Write, output: Output, item: impl Tabular) -> Result<()> {
    if output == Output::Json {
        return json_line(out, &item);
    }
    let mut table = Table::new();
    table.load_preset(NOTHING);
    for (label, value) in item.columns() {
        table.add_row([format!("{label}:"), value]);
    }
    writeln!(out, "{table}")?;
    Ok(())
}

/// Print a list as a table even with one result, or one JSON object per line.
pub fn print_list(
    out: &mut impl Write,
    output: Output,
    items: impl IntoIterator<Item = impl Tabular>,
) -> Result<()> {
    if output == Output::Json {
        for item in items {
            json_line(out, &item)?;
        }
        return Ok(());
    }
    let mut rows = items.into_iter().map(|item| item.columns());
    let Some(first) = rows.next() else {
        return Ok(());
    };
    let mut table = table(first.iter().map(|(label, _)| *label));
    table.add_rows(
        std::iter::once(first)
            .chain(rows)
            .map(|row| row.into_iter().map(|(_, value)| value)),
    );
    writeln!(out, "{table}")?;
    Ok(())
}

pub fn table(header: impl Into<Row>) -> Table {
    let mut table = Table::new();
    table.load_preset(UTF8_FULL).set_header(header);
    if table.width().is_some_and(|width| width >= MIN_WIDTH) {
        table.set_content_arrangement(ContentArrangement::Dynamic);
    }
    table
}

pub fn profile_label(profile: &ProfileName) -> String {
    match *profile == DEFAULT_PROFILE {
        true => String::new(),
        false => format!(" ({} profile)", profile.to_string().cyan().bold()),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, ErrorKind, Write};

    use super::json_line;

    struct Closed;

    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn closed_writer_fails_with_io_error() {
        let error = json_line(&mut Closed, &"x".repeat(4096)).unwrap_err();
        assert_eq!(
            error.downcast_ref::<io::Error>().map(io::Error::kind),
            Some(ErrorKind::BrokenPipe),
            "{error:?}"
        );
    }
}
