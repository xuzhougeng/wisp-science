//! Blocking models.dev download, behind the `fetch` feature.

use std::time::Duration;

pub const MODELS_DEV_API: &str = "https://models.dev/api.json";

/// Download models.dev and distill it into the compact catalog JSON that is
/// baked into the desktop binary and stored as the checked-in snapshot.
pub fn fetch_distilled() -> Result<String, Box<dyn std::error::Error>> {
    let mut builder = reqwest::blocking::Client::builder().timeout(Duration::from_secs(20));
    // curl-style env proxy, lowercase first: some sandboxes export a dead
    // HTTPS_PROXY next to a working https_proxy; reqwest's system-proxy picks
    // the wrong one, so resolve explicitly.
    let proxy = ["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]
        .iter()
        .find_map(|key| std::env::var(key).ok().filter(|v| !v.trim().is_empty()));
    if let Some(proxy) = proxy {
        builder = builder.proxy(reqwest::Proxy::https(proxy)?);
    }
    let body = builder
        .build()?
        .get(MODELS_DEV_API)
        .send()?
        .error_for_status()?
        .text()?;
    Ok(crate::distill(&body)?)
}

/// `err <- cause <- cause` for one-line build warnings.
pub fn error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        out.push_str(&format!(" <- {cause}"));
        source = cause.source();
    }
    out
}
