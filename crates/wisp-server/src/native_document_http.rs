//! Bounded HTTP image reads for native HTML previews and share exports.
//! Transport is injectable so redirects, streaming and cancellation need no network tests.
use anyhow::{ensure, Context, Result};
use futures_util::{Stream, StreamExt};
use std::{
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub(crate) struct Response {
    pub status: u16,
    pub location: Option<String>,
    pub length: Option<u64>,
    pub partial: bool,
    pub body: Pin<Box<dyn Stream<Item = Result<Vec<u8>>> + Send>>,
}

#[async_trait::async_trait]
pub(crate) trait Transport: Send {
    async fn get(&mut self, url: &url::Url) -> Result<Response>;
}

struct HttpTransport(reqwest::Client);

pub(crate) fn transport(proxy: &str) -> Result<Box<dyn Transport>> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .referer(false);
    match proxy.trim() {
        "" => {}
        "none" => builder = builder.no_proxy(),
        proxy => builder = builder.proxy(reqwest::Proxy::all(proxy)?),
    }
    Ok(Box::new(HttpTransport(builder.build()?)))
}

impl HttpTransport {
    fn request(&self, url: &url::Url) -> reqwest::RequestBuilder {
        // A dedicated client carries no provider keys, browser cookies or
        // Authorization headers, including on cross-origin redirects.
        self.0
            .get(url.clone())
            .header(
                "Accept",
                "image/png,image/jpeg,image/gif,image/webp,image/bmp,image/svg+xml",
            )
            .header("Accept-Encoding", "identity")
    }
}

#[async_trait::async_trait]
impl Transport for HttpTransport {
    async fn get(&mut self, url: &url::Url) -> Result<Response> {
        let response = self.request(url).send().await?;
        let headers = response.headers();
        let location = headers
            .get(reqwest::header::LOCATION)
            .map(|value| value.to_str().map(str::to_owned))
            .transpose()?;
        let length = headers
            .get(reqwest::header::CONTENT_LENGTH)
            .map(|value| -> Result<u64> { Ok(value.to_str()?.parse()?) })
            .transpose()?;
        let partial = headers.contains_key(reqwest::header::CONTENT_RANGE);
        Ok(Response {
            status: response.status().as_u16(),
            location,
            length,
            partial,
            body: Box::pin(response.bytes_stream().map(|chunk| Ok(chunk?.to_vec()))),
        })
    }
}

/// One deadline includes all redirects, headers and chunks. Account received
/// bytes even on failure so a sequence of invalid images cannot reset the cap.
pub(crate) async fn read(
    transport: &mut dyn Transport,
    raw: &str,
    cap: u64,
    read_bytes: &mut u64,
    cancelled: &AtomicBool,
    request_deadline: Instant,
) -> Result<Vec<u8>> {
    ensure!(cap > 0, "Image preview byte limit reached");
    ensure!(!cancelled.load(Ordering::Relaxed), "Preview closed");
    ensure!(
        Instant::now() < request_deadline,
        "Image preview time limit reached"
    );
    let deadline = request_deadline.min(Instant::now() + Duration::from_secs(20));
    let operation = async {
        let mut url = wisp_app::notebook::share_http_url(raw).context("Invalid HTTP image URL")?;
        let mut redirects = 0;
        loop {
            ensure!(!cancelled.load(Ordering::Relaxed), "Preview closed");
            ensure!(
                Instant::now() < deadline,
                "Image preview time limit reached"
            );
            let mut response = transport.get(&url).await?;
            if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                ensure!(redirects < 5, "Too many image redirects");
                let target = response
                    .location
                    .context("Image redirect has no destination")?;
                ensure!(
                    target.len() <= 12_288 && !target.chars().any(|c| c.is_control() || c == '\\'),
                    "Invalid image redirect"
                );
                let next = url.join(&target)?;
                let next = wisp_app::notebook::share_http_url(next.as_str())
                    .context("Invalid image redirect")?;
                ensure!(
                    url.scheme() != "https" || next.scheme() == "https",
                    "Insecure image redirect"
                );
                url = next;
                redirects += 1;
                continue;
            }
            ensure!(
                (200..300).contains(&response.status)
                    && response.status != 206
                    && !response.partial,
                "Image download did not return a complete image"
            );
            ensure!(
                response.length.is_none_or(|size| size <= cap),
                "Image exceeds the preview byte limit"
            );
            let mut bytes = Vec::new();
            while let Some(chunk) = response.body.next().await {
                let chunk = chunk?;
                *read_bytes = read_bytes.saturating_add(chunk.len() as u64);
                ensure!(!cancelled.load(Ordering::Relaxed), "Preview closed");
                ensure!(
                    Instant::now() < deadline,
                    "Image preview time limit reached"
                );
                ensure!(
                    (chunk.len() as u64) <= cap.saturating_sub(bytes.len() as u64),
                    "Image exceeds the preview byte limit"
                );
                bytes.extend_from_slice(&chunk);
            }
            ensure!(!cancelled.load(Ordering::Relaxed), "Preview closed");
            ensure!(
                Instant::now() < deadline,
                "Image preview time limit reached"
            );
            ensure!(
                response
                    .length
                    .is_none_or(|size| size == bytes.len() as u64),
                "Incomplete image download"
            );
            return Ok(bytes);
        }
    };
    tokio::select! {
        biased;
        _ = async {
            loop {
                if cancelled.load(Ordering::Relaxed) { break; }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        } => anyhow::bail!("Preview closed"),
        result = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), operation) => {
            result.context("Image preview time limit reached")?
        }
    }
}

#[cfg(test)]
#[path = "native_document_http_tests.rs"]
mod tests;
