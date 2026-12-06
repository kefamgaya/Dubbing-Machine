use crate::{project::Progress, providers::Provider, storage};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    RequestBuilder, Response, StatusCode,
    header::{HeaderMap, RETRY_AFTER},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_RETRIES: usize = 3;
const MAX_WAIT: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Wait {
    pub provider: Provider,
    pub retry_at_ms: u64,
    pub attempt: usize,
    pub max_retries: usize,
}

pub(crate) async fn send(
    provider: Provider,
    model: &str,
    template: RequestBuilder,
    project: Option<&Path>,
) -> Result<Response> {
    for attempt in 0..=MAX_RETRIES {
        let response = template
            .try_clone()
            .context("Cloud request cannot be retried")?
            .send()
            .await
            .with_context(|| format!("Call {} ({model})", provider.label()))?;
        let status = response.status();
        if status != StatusCode::TOO_MANY_REQUESTS {
            ensure!(
                status.is_success(),
                "{} ({model}) returned HTTP {status}",
                provider.label()
            );
            return Ok(response);
        }

        let now = SystemTime::now();
        let header_delay = header_delay(response.headers(), now);
        let error: Value = response.json().await.unwrap_or(Value::Null);
        let delay = header_delay
            .or_else(|| google_delay(&error))
            .unwrap_or_else(|| Duration::from_secs(5 * (1 << attempt)));
        if daily_quota(&error) {
            bail!(
                "{} ({model}) returned HTTP 429 and reported a daily or unavailable quota. Resume after the quota resets or choose another provider in Models.",
                provider.label()
            );
        }
        if delay > MAX_WAIT {
            bail!(
                "{} ({model}) returned HTTP 429 and requested a wait of about {} seconds. Resume later or switch providers in Models.",
                provider.label(),
                delay.as_secs().saturating_add(1)
            );
        }
        if attempt == MAX_RETRIES {
            bail!(
                "{} ({model}) is still rate limiting requests (HTTP 429). Wait and resume, or switch providers in Models.",
                provider.label()
            );
        }
        let delay = delay.max(Duration::from_secs(1));
        if let Some(project) = project {
            let path = project.join("progress.json");
            let mut progress: Progress = storage::load_or_default(&path)?;
            let until = SystemTime::now().checked_add(delay).unwrap_or(now);
            let timestamp = until
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            progress.rate_limit = Some(Wait {
                provider,
                retry_at_ms: u64::try_from(timestamp)?,
                attempt: attempt + 1,
                max_retries: MAX_RETRIES,
            });
            storage::save(&path, &progress)?;
        }
        tokio::time::sleep(delay).await;
    }
    unreachable!()
}

fn header_delay(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    if let Some(value) = headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
    {
        if let Ok(seconds) = value.parse::<u64>() {
            return Some(Duration::from_secs(seconds));
        }
        if let Ok(when) = httpdate::parse_http_date(value) {
            return Some(when.duration_since(now).unwrap_or_default());
        }
    }
    let reset = headers
        .get("x-ratelimit-reset")?
        .to_str()
        .ok()?
        .parse::<u64>()
        .ok()?;
    let elapsed = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    Some(Duration::from_millis(reset).saturating_sub(elapsed))
}

fn google_delay(error: &Value) -> Option<Duration> {
    details(error).find_map(|detail| {
        let value = detail["retryDelay"]
            .as_str()?
            .strip_suffix('s')?
            .parse::<f64>()
            .ok()?;
        Duration::try_from_secs_f64(value).ok()
    })
}

fn daily_quota(error: &Value) -> bool {
    details(error)
        .flat_map(|detail| detail["violations"].as_array().into_iter().flatten())
        .any(|rule| {
            let id = rule["quotaId"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            id.contains("perday")
                || id.contains("per_day")
                || rule["quotaValue"].as_str() == Some("0")
                || rule["quotaValue"].as_u64() == Some(0)
        })
}

fn details(error: &Value) -> impl Iterator<Item = &Value> {
    error
        .pointer("/error/details")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    #[test]
    fn reads_provider_retry_and_quota_details() {
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-reset", "1700000003500".parse().unwrap());
        assert_eq!(
            header_delay(&headers, now),
            Some(Duration::from_millis(3500))
        );
        let later = httpdate::fmt_http_date(now + Duration::from_secs(8));
        headers.insert(RETRY_AFTER, later.parse().unwrap());
        assert_eq!(header_delay(&headers, now), Some(Duration::from_secs(8)));
        let error = json!({"error":{"details":[
            {"retryDelay":"1.5s"},
            {"violations":[{"quotaId":"RequestsPerDay"}]}
        ]}});
        assert_eq!(google_delay(&error), Some(Duration::from_millis(1500)));
        assert!(daily_quota(&error));
    }

    #[tokio::test]
    async fn retries_429_and_records_progress() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        let directory = tempfile::tempdir()?;
        let progress_path = directory.path().join("progress.json");
        let server = std::thread::spawn(move || -> Result<()> {
            for response in [
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
            ] {
                let (mut stream, _) = listener.accept()?;
                let mut received = [0; 1024];
                let _ = stream.read(&mut received)?;
                stream.write_all(response.as_bytes())?;
            }
            Ok(())
        });
        let response = send(
            Provider::Gemini,
            "fixture",
            reqwest::Client::new().get(endpoint),
            Some(directory.path()),
        )
        .await?;
        assert_eq!(response.text().await?, "OK");
        let wait = storage::load::<Progress>(&progress_path)?
            .rate_limit
            .unwrap();
        assert_eq!(wait.provider.label(), "Gemini");
        assert_eq!((wait.attempt, wait.max_retries), (1, 3));
        server.join().unwrap()?;
        Ok(())
    }
}
