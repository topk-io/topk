use topk_rs::{Client, ClientConfig};

pub const COLLECTION: &str = "web";

/// `TOPK_WEB_OWNER_API_KEY` owns the web collection, `TOPK_API_KEY` is a customer.
pub fn client(key_var: &str, headers: &[(&'static str, &str)]) -> Client {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} not set"));

    Client::new(
        ClientConfig::new(env(key_var), env("TOPK_REGION"))
            .with_host(env("TOPK_HOST"))
            .with_https(env("TOPK_HTTPS") == "true")
            .with_headers(headers.iter().map(|(k, v)| (*k, v.to_string()))),
    )
}

pub fn owner() -> Client {
    client("TOPK_WEB_OWNER_API_KEY", &[])
}
