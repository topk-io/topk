#![allow(dead_code)]

use topk_rs::proto::v1::data::{Document, Value};

pub const TEXTS: [&str; 6] = [
    "tokio is an asynchronous runtime for the rust programming language",
    "bake a moist chocolate cake with cocoa butter and sugar",
    "ocean tides are caused by the gravitational pull of the moon",
    "the sicilian defense is a popular chess opening for black",
    "fix a flat bicycle tire with a patch kit and a pump",
    "bebop jazz emerged in new york in the 1940s",
];

/// Five variants of each of `TEXTS`, so each query has several close matches, tagged with
/// `run` in `title` so queries can filter to them.
pub fn docs(run: &str) -> Vec<Document> {
    (0..TEXTS.len() * 5)
        .map(|i| {
            Document::from([
                ("_id", Value::string(format!("{run}-{i}"))),
                (
                    "text",
                    Value::string(format!("{} {}", TEXTS[i % TEXTS.len()], i / TEXTS.len())),
                ),
                ("title", Value::string(run)),
                (
                    "url",
                    Value::string(format!("https://example.com/{run}/{i}")),
                ),
                ("date", Value::i64(20260101 + i as i64)),
            ])
        })
        .collect()
}
