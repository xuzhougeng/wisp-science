//! Shared cancellation for media requests, including HTTP waits and poll sleeps.
use crate::ToolEnv;

pub(crate) async fn generate<T>(
    env: &dyn ToolEnv,
    request: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::select! {
        biased;
        _ = async {
            while !env.is_cancelled() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        } => Err("Media generation stopped; an already submitted provider job may still finish".into()),
        result = request => result,
    }
}

pub(crate) fn redact(error: String, key: &str) -> String {
    let key = key.trim();
    if key.is_empty() {
        error
    } else {
        error.replace(key, "[redacted]")
    }
}
