use mongodb::bson;
use topk::import::source::Uri;
use topk::import::Error;

pub const URL: &str = "mongodb://localhost:27017/demo";

pub fn source(collection: &str) -> Result<Uri, Error> {
    format!("{URL}#{collection}").parse()
}

pub async fn client() -> mongodb::Client {
    mongodb::Client::with_uri_str(URL).await.unwrap()
}

pub async fn seed(name: &str, docs: Vec<bson::Document>) -> anyhow::Result<String> {
    client()
        .await
        .database("demo")
        .collection::<bson::Document>(name)
        .insert_many(docs)
        .await?;

    Ok(name.to_string())
}
