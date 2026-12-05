use super::*;
use std::{collections::VecDeque, sync::Arc};

struct Fake {
    responses: VecDeque<Response>,
    urls: Vec<String>,
}
#[async_trait::async_trait]
impl Transport for Fake {
    async fn get(&mut self, url: &url::Url) -> Result<Response> {
        self.urls.push(url.to_string());
        self.responses.pop_front().context("Unexpected request")
    }
}
fn response(
    status: u16,
    location: Option<&str>,
    length: Option<u64>,
    chunks: Vec<Result<Vec<u8>>>,
) -> Response {
    Response {
        status,
        location: location.map(str::to_owned),
        length,
        partial: false,
        body: Box::pin(futures_util::stream::iter(chunks)),
    }
}
fn fake(responses: impl IntoIterator<Item = Response>) -> Fake {
    Fake {
        responses: responses.into_iter().collect(),
        urls: vec![],
    }
}
async fn fetch(fake: &mut Fake, cap: u64, read_bytes: &mut u64) -> Result<Vec<u8>> {
    read(
        fake,
        "https://images.invalid/figure?sig=a%2Fb+%3D",
        cap,
        read_bytes,
        &AtomicBool::new(false),
        Instant::now() + Duration::from_secs(1),
    )
    .await
}

#[tokio::test]
async fn signed_urls_relative_redirects_and_chunked_bodies_are_preserved() {
    let mut fake = fake([
        response(
            302,
            Some("../download?sig=x%2Fy+%3D#view"),
            None,
            vec![Err(anyhow::anyhow!("redirect body must not be read"))],
        ),
        response(307, Some("https://cdn.invalid/get?b=2&a=1"), None, vec![]),
        response(200, None, None, vec![Ok(vec![1, 2]), Ok(vec![3])]),
    ]);
    let mut used = 7;
    assert_eq!(fetch(&mut fake, 3, &mut used).await.unwrap(), [1, 2, 3]);
    assert_eq!(used, 10);
    assert_eq!(
        fake.urls,
        [
            "https://images.invalid/figure?sig=a%2Fb+%3D",
            "https://images.invalid/download?sig=x%2Fy+%3D",
            "https://cdn.invalid/get?b=2&a=1"
        ]
    );
}

#[tokio::test]
async fn redirects_refuse_credentials_schemes_downgrades_missing_targets_and_cycles() {
    for destination in [
        None,
        Some("http://images.invalid/plain"),
        Some("https://user:password@images.invalid/a"),
        Some("file:///tmp/a.png"),
        Some("ssh://gpu/a.png"),
        Some("https://images.invalid/\\a"),
        Some("https://images.invalid/\na"),
    ] {
        let mut fake = fake([response(302, destination, None, vec![])]);
        assert!(
            fetch(&mut fake, 100, &mut 0).await.is_err(),
            "{destination:?}"
        );
        assert_eq!(fake.urls.len(), 1);
    }
    let mut fake = fake((0..7).map(|_| response(301, Some("/loop"), None, vec![])));
    assert!(fetch(&mut fake, 100, &mut 0).await.is_err());
    assert_eq!(fake.urls.len(), 6);
}

#[tokio::test]
async fn length_caps_partial_status_and_incomplete_bodies_fail_with_received_bytes_accounted() {
    let cases = [
        (response(200, None, Some(4), vec![Ok(vec![1; 4])]), 0),
        (
            response(200, None, None, vec![Ok(vec![1; 2]), Ok(vec![2; 2])]),
            4,
        ),
        (response(200, None, Some(3), vec![Ok(vec![1; 2])]), 2),
        (response(200, None, Some(1), vec![Ok(vec![1; 2])]), 2),
        (
            response(
                200,
                None,
                None,
                vec![Ok(vec![1]), Err(anyhow::anyhow!("connection lost"))],
            ),
            1,
        ),
        (response(206, None, Some(1), vec![Ok(vec![1])]), 0),
        (response(404, None, Some(1), vec![Ok(vec![1])]), 0),
        (
            {
                let mut r = response(200, None, Some(1), vec![Ok(vec![1])]);
                r.partial = true;
                r
            },
            0,
        ),
    ];
    for (response, expected) in cases {
        let mut fake = fake([response]);
        let mut used = 8;
        assert!(fetch(&mut fake, 3, &mut used).await.is_err());
        assert_eq!(used, 8 + expected);
    }
    let mut fake = fake([response(200, None, Some(3), vec![Ok(vec![1, 2, 3])])]);
    assert_eq!(fetch(&mut fake, 3, &mut 0).await.unwrap(), [1, 2, 3]);
}

#[tokio::test]
async fn cancellation_expiry_and_empty_budget_prevent_initial_requests() {
    for (cancelled, cap, deadline) in [
        (true, 3, Instant::now() + Duration::from_secs(1)),
        (false, 0, Instant::now() + Duration::from_secs(1)),
        (false, 3, Instant::now() - Duration::from_secs(1)),
    ] {
        let mut fake = fake([]);
        assert!(read(
            &mut fake,
            "https://images.invalid/a",
            cap,
            &mut 0,
            &AtomicBool::new(cancelled),
            deadline
        )
        .await
        .is_err());
        assert!(fake.urls.is_empty());
    }
}

#[tokio::test]
async fn stalled_headers_and_bodies_are_cancelled_or_timed_out() {
    struct Stalled;
    #[async_trait::async_trait]
    impl Transport for Stalled {
        async fn get(&mut self, _: &url::Url) -> Result<Response> {
            std::future::pending().await
        }
    }
    assert!(read(
        &mut Stalled,
        "https://images.invalid/a",
        10,
        &mut 0,
        &AtomicBool::new(false),
        Instant::now() + Duration::from_millis(10)
    )
    .await
    .unwrap_err()
    .to_string()
    .contains("time limit"));
    let mut pending = response(200, None, None, vec![]);
    pending.body = Box::pin(
        futures_util::stream::iter([Ok(vec![1, 2])]).chain(futures_util::stream::pending()),
    );
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = cancelled.clone();
    let cancellation = tokio::spawn(async move {
        tokio::task::yield_now().await;
        flag.store(true, Ordering::Relaxed);
    });
    let mut used = 0;
    assert!(read(
        &mut fake([pending]),
        "https://images.invalid/a",
        10,
        &mut used,
        &cancelled,
        Instant::now() + Duration::from_secs(1)
    )
    .await
    .unwrap_err()
    .to_string()
    .contains("closed"));
    cancellation.await.unwrap();
    assert_eq!(used, 2);
}

#[tokio::test]
async fn cancellation_at_end_of_stream_does_not_return_a_completed_image() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = cancelled.clone();
    let mut sent = false;
    let mut response = response(200, None, Some(2), vec![]);
    response.body = Box::pin(futures_util::stream::poll_fn(move |_| {
        if !sent {
            sent = true;
            std::task::Poll::Ready(Some(Ok(vec![1, 2])))
        } else {
            flag.store(true, Ordering::Relaxed);
            std::task::Poll::Ready(None)
        }
    }));
    let mut used = 0;
    assert!(read(
        &mut fake([response]),
        "https://images.invalid/a",
        10,
        &mut used,
        &cancelled,
        Instant::now() + Duration::from_secs(1)
    )
    .await
    .is_err());
    assert_eq!(used, 2);
}

#[test]
fn http_request_contains_only_explicit_image_headers_and_no_browser_or_provider_credentials() {
    let client = HttpTransport(reqwest::Client::builder().no_proxy().build().unwrap());
    let request = client
        .request(&url::Url::parse("https://images.invalid/a?sig=x%2Fy").unwrap())
        .build()
        .unwrap();
    assert_eq!(request.method(), reqwest::Method::GET);
    assert_eq!(request.headers()["accept-encoding"], "identity");
    assert!(request.headers()["accept"]
        .to_str()
        .unwrap()
        .contains("image/svg+xml"));
    for name in ["authorization", "cookie", "referer", "x-api-key"] {
        assert!(!request.headers().contains_key(name));
    }
}
