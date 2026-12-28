use crate::import::source::file::{File, Format, ObjectStore};

pub fn table(name: &str) -> String {
    name.split('.').map(quoted).collect::<Vec<_>>().join(".")
}

/// Listed files, each read as named: a glob character in a name matches only itself.
pub fn files<'a>(file: &File, paths: impl IntoIterator<Item = &'a str>) -> String {
    let quoted: Vec<_> = paths
        .into_iter()
        .map(|path| {
            if file.store == Some(ObjectStore::Http) {
                return format!("'{}'", lit(path));
            }
            // `[` first: the later escapes add brackets of their own.
            let path = path.replace('[', "[[]").replace('*', "[*]");
            let path = match file.store {
                None => path.replace('?', "[?]"),
                // A bucket url keeps its `?query`.
                Some(_) => path,
            };
            format!("'{}'", lit(&path))
        })
        .collect();
    let files = match quoted.as_slice() {
        [one] => one.clone(),
        _ => format!("[{}]", quoted.join(", ")),
    };
    read(file.format, files)
}

pub fn read(format: Format, files: String) -> String {
    // Take the union of every file read, so a column present in only some of
    // them is kept, not dropped to the first file's schema.
    let (reader, opts) = match format {
        Format::Json => ("read_json_auto", ", union_by_name=true"),
        Format::Parquet => ("read_parquet", ", union_by_name=true"),
        Format::Arrow => ("read_arrow", ""),
        Format::Avro => ("read_avro", ""),
    };
    format!("{reader}({files}{opts})")
}

pub fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A single-quoted SQL literal's body.
pub fn lit(value: &str) -> String {
    value.replace('\'', "''")
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::{files, read, File};

    #[rstest]
    #[case::bucket_query(
        "s3://b/*.jsonl",
        "s3://b/a[1]*.jsonl?x=1",
        "s3://b/a[[]1][*].jsonl?x=1"
    )]
    #[case::http_query(
        "https://h/a[1].jsonl",
        "https://h/a[1].jsonl?v=*",
        "https://h/a[1].jsonl?v=*"
    )]
    fn listed_names_are_literal(#[case] glob: &str, #[case] listed: &str, #[case] escaped: &str) {
        let file: File = glob.parse().unwrap();
        assert_eq!(
            files(&file, [listed]),
            format!("read_json_auto('{escaped}', union_by_name=true)")
        );
        assert_eq!(
            read(file.format, format!("'{glob}'")),
            format!("read_json_auto('{glob}', union_by_name=true)")
        );
    }
}
