use rstest::rstest;
use test_macros::rstest_ctx;
use topk::import::source::{File, Shard, SourceLocation, Uri};
use topk::import::source::{Format, ObjectStore};
use topk::import::Error;

use crate::import::common::{refused, Ctx};

#[rstest]
#[case::postgres(
    "postgres://u:p@localhost/db?sslmode=require#public.orders",
    "public.orders"
)]
#[case::postgresql("postgresql://localhost/db#orders", "orders")]
#[case::bare_postgres("postgres://#orders", "orders")]
#[case::mysql("mysql://root@localhost:3307/demo#orders", "orders")]
#[case::mariadb("mariadb://localhost/demo#orders", "orders")]
#[case::mongo("mongodb://localhost:27017/demo#orders", "orders")]
#[case::mongo_ipv6("mongodb://[::1]:27017,127.0.0.1:27018/demo#orders", "orders")]
#[case::mongo_srv("mongodb+srv://cluster.example.com/demo#orders", "orders")]
#[case::encoded_name("postgres://localhost/db#orders%20%23%25%C3%A9", "orders #%é")]
fn database_urls(#[case] input: &str, #[case] expected: &str) {
    let uri: Uri = input.parse().unwrap();
    match &uri {
        Uri::Postgres { object, .. } | Uri::Mysql { object, .. } | Uri::Mongo { object, .. } => {
            assert_eq!(object, expected);
        }
        uri => panic!("expected database, got {uri:?}"),
    }
    assert_eq!(
        uri.to_string().parse::<Uri>().unwrap().to_string(),
        uri.to_string()
    );
}

#[rstest]
#[case::long_http(
    "elasticsearch://localhost:19200/orders",
    "http://localhost:19200/orders"
)]
#[case::explicit_http(
    "elasticsearch+http://localhost:19200/orders",
    "http://localhost:19200/orders"
)]
#[case::long_https(
    "elasticsearch+https://es.example.com/orders",
    "https://es.example.com/orders"
)]
#[case::short_http("es://localhost:19200/orders", "http://localhost:19200/orders")]
#[case::short_https("es+https://es.example.com/orders", "https://es.example.com/orders")]
#[case::elastic_cloud(
    "https://demo.es.us-east-1.aws.cloud.es.io/orders",
    "https://demo.es.us-east-1.aws.cloud.es.io/orders"
)]
fn elasticsearch_urls(#[case] input: &str, #[case] expected: &str) {
    match input.parse::<Uri>().unwrap() {
        Uri::Elasticsearch { url, index } => {
            assert_eq!(index, "orders");
            assert_eq!(url.0.as_str(), expected.strip_suffix("orders").unwrap());
        }
        uri => panic!("expected Elasticsearch, got {uri:?}"),
    }
}

#[rstest]
#[case::postgres("postgres://u:hunter2@localhost/db#orders")]
#[case::mysql("mysql://u:hunter2@localhost/db#orders")]
#[case::mongo("mongodb://u:hunter2@localhost/db#orders")]
#[case::elasticsearch("es+https://u:hunter2@es.example.com/orders")]
#[case::query_parameter("postgres://u@localhost/db?sslmode=require&password=hunter2#orders")]
#[case::encoded_query_key("postgres://u@localhost/db?%70assword=hunter2#orders")]
#[case::encoded_ssl_key("postgres://u@localhost/db?ssl%70assword=hunter2#orders")]
#[case::mongo_host_list("mongodb://u:hunter2@localhost:27017,localhost:27018/db#orders")]
#[case::mongo_ipv6("mongodb://u:hunter2@[::1]:27017,localhost:27018/db#orders")]
fn printing_hides_the_password(#[case] input: &str) {
    let uri = input.parse::<Uri>().unwrap();
    assert_eq!(uri.password(), Some("hunter2"));
    let saved = uri.to_string().parse::<Uri>().unwrap();
    assert_eq!(saved.password(), Some("***"));
    for printed in [uri.to_string(), format!("{uri:?}")] {
        assert!(
            printed.contains("***") && !printed.contains("hunter2"),
            "{printed}"
        );
    }
}

#[rstest]
#[case::absolute_path(
    "sqlite:///tmp/books.db#books",
    std::path::PathBuf::from("/tmp/books.db")
)]
#[case::relative_path("sqlite:books.db#books", std::env::current_dir().unwrap().join("books.db"))]
#[case::home_path("sqlite:~/books.db#books", dirs::home_dir().unwrap().join("books.db"))]
#[case::encoded_path("sqlite:books%23%25.db#books", std::env::current_dir().unwrap().join("books#%.db"))]
fn sqlite_paths(#[case] input: &str, #[case] expected: std::path::PathBuf) {
    let uri: Uri = input.parse().unwrap();
    match &uri {
        Uri::Sqlite { path, object } => {
            assert_eq!(std::path::Path::new(path), expected);
            assert_eq!(object, "books");
        }
        uri => panic!("expected SQLite, got {uri:?}"),
    }
    assert_eq!(
        uri.to_string().parse::<Uri>().unwrap().to_string(),
        uri.to_string()
    );
}

#[rstest]
#[case::local_fragment("./books#edition.parquet")]
#[case::http_fragment("https://example.com/books.parquet?token=x#part")]
#[case::huggingface_file("hf://datasets/org/name@~parquet/default/train/*.parquet")]
#[case::local_file("./books.parquet")]
#[case::http_file("https://example.com/books.parquet")]
#[case::bucket_file("s3://bucket/books.parquet")]
fn routes_to_files(#[case] input: &str) {
    match input.parse::<Uri>().unwrap() {
        Uri::Files(file) => assert_eq!(
            file.path,
            match file.store {
                None => std::path::absolute(input).unwrap().display().to_string(),
                Some(_) => input.to_string(),
            }
        ),
        uri => panic!("expected a file, got {uri:?}"),
    }
}

#[rstest]
#[case::collection_only("topk://books", None)]
#[case::explicit_project("topk://source/books", Some("source"))]
fn topk_targets(#[case] input: &str, #[case] project: Option<&str>) {
    match input.parse::<Uri>().unwrap() {
        Uri::Topk {
            collection,
            project: actual,
        } => {
            assert_eq!(collection, "books");
            assert_eq!(actual.as_ref().map(|id| id.as_str()), project);
        }
        uri => panic!("expected TopK, got {uri:?}"),
    }
}

#[rstest]
#[case::http_file(
    "http://example.com/data/books.parquet",
    Some(ObjectStore::Http),
    Format::Parquet
)]
#[case::https_presigned(
    "https://example.com/books.jsonl?X-Amz-Signature=abc",
    Some(ObjectStore::Http),
    Format::Json
)]
#[case::s3("s3://bucket/books.parquet", Some(ObjectStore::S3), Format::Parquet)]
#[case::r2("r2://bucket/books.parquet", Some(ObjectStore::S3), Format::Parquet)]
#[case::gs("gs://bucket/books.parquet", Some(ObjectStore::Gcs), Format::Parquet)]
#[case::gcs("gcs://bucket/books.parquet", Some(ObjectStore::Gcs), Format::Parquet)]
#[case::azure_short(
    "az://container/books.parquet",
    Some(ObjectStore::Azure),
    Format::Parquet
)]
#[case::azure(
    "azure://container/books.parquet",
    Some(ObjectStore::Azure),
    Format::Parquet
)]
#[case::huggingface(
    "hf://datasets/org/name/default/train-00000-of-00001.parquet",
    Some(ObjectStore::HuggingFace),
    Format::Parquet
)]
#[case::huggingface_converted(
    "hf://datasets/org/name@~parquet/default/train/*.parquet",
    Some(ObjectStore::HuggingFace),
    Format::Parquet
)]
#[case::relative_file("./books.parquet", None, Format::Parquet)]
#[case::absolute_glob("/data/part_*.jsonl", None, Format::Json)]
#[case::avro_file("books.avro", None, Format::Avro)]
#[case::uppercase_gzip("books.JSONL.GZ", None, Format::Json)]
#[case::zstd_json("books.ndjson.zst", None, Format::Json)]
#[case::gzip_http_query(
    "https://example.com/books.jsonl.gz?token=x#part",
    Some(ObjectStore::Http),
    Format::Json
)]
#[case::bucket_question_glob("s3://bucket/part?.parquet", Some(ObjectStore::S3), Format::Parquet)]
#[case::bucket_tilde("s3://bucket/~/books.parquet", Some(ObjectStore::S3), Format::Parquet)]
#[case::http_tilde(
    "https://example.com/~books/data.jsonl",
    Some(ObjectStore::Http),
    Format::Json
)]
fn files(#[case] input: &str, #[case] store: Option<ObjectStore>, #[case] format: Format) {
    assert_eq!(
        input.parse::<File>().unwrap(),
        File {
            path: match store {
                None => std::path::absolute(input).unwrap().display().to_string(),
                Some(_) => input.into(),
            },
            store,
            format,
            path_columns: Vec::new(),
        }
    );
}

#[rstest]
#[case::home_file("data/books.parquet")]
#[case::home_glob("data/*.parquet")]
fn file_home_expands(#[case] path: &str) {
    let file = format!("~/{path}").parse::<File>().unwrap();
    assert_eq!(
        file,
        File {
            path: dirs::home_dir().unwrap().join(path).display().to_string(),
            store: None,
            format: Format::Parquet,
            path_columns: Vec::new(),
        }
    );
}

#[rstest]
#[case::missing_index("es://localhost", "requires one index")]
#[case::multiple_indices("es://localhost/a,b", "requires one index")]
#[case::encoded_glob("es://localhost/a%2A", "requires one index")]
#[case::missing_selector(
    "postgres://localhost/db",
    "postgres source requires #<table>, e.g. postgres://host/db#orders"
)]
#[case::empty_selector(
    "mysql://localhost/db#",
    "mysql source requires #<table>, e.g. mysql://host/db#orders"
)]
#[case::sqlite_selector(
    "sqlite:books.db",
    "sqlite source requires #<table>, e.g. sqlite:books.db#orders"
)]
#[case::mongo_selector(
    "mongodb://localhost/shop",
    "mongodb source requires #<collection>, e.g. mongodb://host/db#products"
)]
#[case::bad_escape("postgres://localhost/db#bad%2", "invalid percent encoding")]
#[case::bad_hex("postgres://localhost/db#bad%zz", "invalid percent encoding")]
#[case::invalid_utf8("mongodb://localhost/db#bad%FF", "not UTF-8")]
#[case::empty("", "empty source uri")]
#[case::only_space("   ", "empty source uri")]
#[case::mongo_without_a_database("mongodb://localhost:27017", "must include a database")]
#[case::malformed("postgres://[oops", "bad source uri")]
#[case::former_api_key("topk://key@dev/books", "does not take an API key")]
#[case::empty_source_project("topk:///books", "invalid project ID")]
#[case::old_query("topk://books?project_id=source", "exact collection name")]
#[case::extra_segment("topk://source/books/other", "cannot contain")]
#[case::all_collections("topk://", "exact collection name")]
#[case::collection_glob("topk://books*", "exact collection name")]
fn bad_uris(#[case] input: &str, #[case] fragment: &str) {
    let message = refused(input.parse::<Uri>());
    assert!(message.contains(fragment), "got: {message}");
}

#[test]
fn malformed_uri_redacts_password() {
    let error = "postgres://user:hunter2@[oops".parse::<Uri>().unwrap_err();
    let error = anyhow::Error::new(error);
    let cause = error.chain().last().unwrap().to_string();
    let message = format!("{error:#}");
    assert!(message.contains("bad source uri"), "{message}");
    assert!(!message.contains("hunter2"), "{message}");
    assert_eq!(message.matches(&cause).count(), 1, "{message}");
}

#[rstest]
#[case::unknown_file_type("data.txt", "cannot tell the file type")]
#[case::csv_file("data.csv.gz", "import does not read csv files")]
#[case::no_extension("data/books", "cannot tell the file type")]
#[case::huggingface_dataset("hf://datasets/org/name", "@~parquet")]
#[case::elasticsearch_index("http://localhost:19200/articles", "use es://localhost:19200/articles")]
#[case::elasticsearch_endpoint("https://es.example.com/", "use es+https://es.example.com/<index>")]
#[case::sqlite_file("./notes.db", "use sqlite:./notes.db#<table>")]
#[case::column_twice("{lang}/{lang}/x.parquet", "appears twice")]
#[case::double_star_both_sides("**/{lang}/**/x.parquet", "`**` on both sides")]
#[case::http_column("https://h/{lang}/x.parquet", "http(s) cannot list folders")]
fn bad_files(#[case] input: &str, #[case] fragment: &str) {
    let message = refused(input.parse::<File>());
    assert!(message.contains(fragment), "got: {message}");
}

#[rstest]
#[case::plain("/d/a.parquet", "/d/a.parquet", &[])]
#[case::from_the_end("/d/{lang}/*.parquet", "/d/sw/a.parquet", &[("lang", "sw")])]
#[case::bucket_prefix("s3://b/**/{lang}/x.parquet", "s3://b/p/q/sw/x.parquet", &[("lang", "sw")])]
#[case::double_star_after("/{year}/**/x.parquet", "/2024/a/b/x.parquet", &[("year", "2024")])]
#[case::double_star_empty("/{year}/**/x.parquet", "/2024/x.parquet", &[("year", "2024")])]
#[case::file_scheme("file:///d/{year}/**/x.parquet", "/d/2024/a/x.parquet", &[("year", "2024")])]
#[case::two_columns("/{year}/{lang}/x.parquet", "/2024/sw/x.parquet", &[("year", "2024"), ("lang", "sw")])]
#[case::not_an_identifier("/d/{1lang}/x.parquet", "/d/{1lang}/x.parquet", &[])]
#[case::part_of_a_segment("/d/lang={lang}/x.parquet", "/d/lang={lang}/x.parquet", &[])]
#[case::braced_file_name("/d/{lang}.parquet", "/d/{lang}.parquet", &[])]
fn path_values(#[case] pattern: &str, #[case] matched: &str, #[case] expected: &[(&str, &str)]) {
    let file: File = pattern.parse().unwrap();

    let values = file.path_values(matched).unwrap();

    assert_eq!(values, expected);
}

#[rstest]
#[case::fixed_folder("/d/*.parquet", "/d/a.parquet", "a.parquet")]
#[case::other_root("/mnt/e/d/*.parquet", "/mnt/e/d/a.parquet", "a.parquet")]
#[case::nested_glob("/d/**/x.parquet", "/d/a/b/x.parquet", "a/b/x.parquet")]
#[case::path_column("/d/{lang}/*.parquet", "/d/sw/a.parquet", "sw/a.parquet")]
#[case::name_prefix("/d/part-*.parquet", "/d/part-1.parquet", "part-1.parquet")]
#[case::bucket_prefix("s3://b/p/*.parquet", "s3://b/p/a.parquet", "a.parquet")]
#[case::plain_file("/d/a.parquet", "/d/a.parquet", "a.parquet")]
fn below_fixed_folders(#[case] pattern: &str, #[case] listed: &str, #[case] below: &str) {
    let file: File = pattern.parse().unwrap();

    let depth = file.fixed_depth();

    assert_eq!(
        listed
            .splitn(depth + 1, std::path::is_separator)
            .last()
            .unwrap(),
        below
    );
}

#[rstest]
#[case::first_of_three("1/3", true)]
#[case::last_of_three("3/3", true)]
#[case::share_zero("0/3", false)]
#[case::past_the_last("4/3", false)]
#[case::no_shares("1/0", false)]
#[case::not_a_fraction("2", false)]
fn shard_is_a_share_of_shares(#[case] shard: &str, #[case] valid: bool) {
    let parsed = shard.parse::<Shard>();

    assert_eq!(
        parsed.ok().map(|shard| shard.to_string()).as_deref(),
        valid.then_some(shard)
    );
}

#[test]
fn shards_split_every_file_once() {
    let shards: Vec<Shard> = ["1/3", "2/3", "3/3"]
        .iter()
        .map(|shard| shard.parse().unwrap())
        .collect();
    let mut taken = [0; 3];

    for n in 0..300 {
        let file = format!("s3://bucket/part-{n}.parquet");
        let owners: Vec<_> = (0..3).filter(|&i| shards[i].takes(&file)).collect();
        assert_eq!(owners.len(), 1, "{file}");
        taken[owners[0]] += 1;
    }

    assert!(taken.iter().all(|&files| files > 60), "{taken:?}");
}

#[test]
fn location_display_preserves_identity() {
    let path = std::env::current_dir().unwrap().join("books.jsonl");
    let path = path.to_str().unwrap();
    let file = path.parse::<File>().unwrap();
    for (location, display) in [
        (file.location(&file.path), "books.jsonl"),
        (SourceLocation::Object(path.into()), path),
    ] {
        assert_eq!(location.value(), path);
        assert_eq!(location.to_string(), display);
        let encoded = serde_json::to_string(&location).unwrap();
        assert_eq!(
            serde_json::from_str::<SourceLocation>(&encoded).unwrap(),
            location
        );
    }
}

#[rstest]
#[case::file_scheme(
    "file:///data/part_*.parquet",
    Some("file:///data/part_*.parquet"),
    "/data/part_*.parquet",
    None
)]
#[case::new_password(
    "postgres://u:***@host/db?sslmode=require#public.orders",
    Some("postgres://u:new-password@host/db?sslmode=require#public.orders"),
    "postgres://u:***@host/db?sslmode=require#public.orders",
    Some("new-password")
)]
#[case::mongo_host_list(
    "mongodb://u:***@[::1]:27017,localhost:27018/db#orders",
    Some("mongodb://u:new%40password@[::1]:27017,localhost:27018/db#orders"),
    "mongodb://u:***@[::1]:27017,localhost:27018/db#orders",
    Some("new@password")
)]
fn resume_source(
    #[case] saved: &str,
    #[case] supplied: Option<&str>,
    #[case] shown: &str,
    #[case] password: Option<&str>,
) -> Result<(), Error> {
    let supplied: Option<Uri> = supplied.map(str::parse).transpose()?;

    let source = Uri::resume(saved, None, supplied.as_ref())?;

    assert_eq!(source.to_string(), shown);
    assert_eq!(source.password(), password);
    Ok(())
}

#[rstest]
#[case::other_source("books.parquet", Some("other.parquet"), "books.parquet")]
#[case::password_missing(
    "postgres://u:***@host/db?sslmode=require#public.orders",
    None,
    "needs source credentials"
)]
#[case::mongo_password_missing(
    "mongodb://u:***@[::1]:27017,localhost:27018/db#orders",
    None,
    "needs source credentials"
)]
#[case::other_table(
    "postgres://u:***@host/db?sslmode=require#public.orders",
    Some("postgres://u:new-password@host/db?sslmode=require#public.customers"),
    "saved run reads"
)]
#[case::no_table("postgres://u:***@host/db", None, "start a new import")]
fn resume_source_refused(
    #[case] saved: &str,
    #[case] supplied: Option<&str>,
    #[case] message: &str,
) -> Result<(), Error> {
    let supplied: Option<Uri> = supplied.map(str::parse).transpose()?;

    let source = Uri::resume(saved, None, supplied.as_ref());

    let error = refused(source);
    assert!(error.contains(message), "{error}");
    Ok(())
}

#[rstest_ctx(Ctx)]
fn resume_accepts_equivalent_path(ctx: &Ctx) -> Result<(), Error> {
    let saved = ctx.src().raw("rows.jsonl", "");
    let supplied = ctx.path("./rows.jsonl").to_str().unwrap().parse()?;

    let source = Uri::resume(&saved.to_string(), None, Some(&supplied))?;

    assert_eq!(source.to_string(), saved.to_string());
    Ok(())
}
