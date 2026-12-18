use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::error::{Result, TuicrError};
use crate::process::CommandStreams;

const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const MAX_COLLECTION_BYTES: usize = 64 * 1024 * 1024;
const MAX_PAGES: usize = 200;
const PAGE_SIZE: usize = 50;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RETRY_WAIT: Duration = Duration::from_secs(2);

pub(super) trait GcCommandRunner: Send + Sync {
    fn run(&self, args: &[&str], stdin: Option<&str>) -> Result<CommandStreams>;
}

struct SystemGcRunner;

impl GcCommandRunner for SystemGcRunner {
    fn run(&self, args: &[&str], stdin: Option<&str>) -> Result<CommandStreams> {
        let mut child = Command::new("gc")
            .args(args)
            .env("GC_HOST", "gitcode.com")
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    forge("GitCode CLI gc was not found on PATH. Install gc and run gc auth login.")
                } else {
                    forge("Could not start the GitCode CLI.")
                }
            })?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let writer = child.stdin.take().zip(stdin);
        std::thread::scope(|scope| {
            let stdout = scope.spawn(|| read_bounded(stdout, MAX_RESPONSE_BYTES));
            let stderr = scope.spawn(|| read_bounded(stderr, 32 * 1024));
            if let Some((mut pipe, payload)) = writer {
                scope.spawn(move || {
                    // A rejected request can close stdin without consuming the payload.
                    let _ = pipe.write_all(payload.as_bytes());
                });
            }

            let deadline = Instant::now() + COMMAND_TIMEOUT;
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(status.code()),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Ok(None) => break Err(forge("GitCode CLI request timed out.")),
                    Err(_) => break Err(forge("Could not wait for the GitCode CLI.")),
                }
            };
            if status.is_err() {
                let _ = child.kill();
                let _ = child.wait();
            }
            Ok(CommandStreams {
                status: status?,
                stdout: stdout.join().expect("stdout reader")?,
                stderr: stderr.join().expect("stderr reader")?,
            })
        })
    }
}

fn read_bounded(mut stream: impl Read, limit: usize) -> Result<String> {
    let mut bytes = Vec::new();
    (&mut stream)
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| forge("Could not read the GitCode CLI response."))?;
    if bytes.len() > limit {
        // Keep the child pipe open until completion. The timeout still
        // bounds the read, and bytes above the cap never enter memory.
        let _ = std::io::copy(&mut stream, &mut std::io::sink());
        return Err(TuicrError::ForgeLimit(
            "GitCode CLI response exceeded the size limit.".into(),
        ));
    }
    String::from_utf8(bytes).map_err(|_| forge("GitCode CLI response was not UTF-8."))
}

#[derive(Debug)]
pub(super) enum GcApiError {
    Rejected(u16),
    Uncertain(TuicrError),
}

impl GcApiError {
    pub(super) fn into_error(self) -> TuicrError {
        match self {
            Self::Rejected(401) => forge("GitCode login required. Run gc auth login."),
            Self::Rejected(403) => forge(
                "GitCode denied access (HTTP 403). Check your gc login and repository permissions.",
            ),
            Self::Rejected(429) => {
                forge("GitCode rate limit reached. Retry after the limit resets.")
            }
            Self::Rejected(status) => {
                TuicrError::Forge(format!("GitCode API returned HTTP {status}."))
            }
            Self::Uncertain(error) => error,
        }
    }
}

pub(super) struct GcApi {
    runner: Box<dyn GcCommandRunner>,
}

impl Default for GcApi {
    fn default() -> Self {
        Self {
            runner: Box::new(SystemGcRunner),
        }
    }
}

impl GcApi {
    #[cfg(test)]
    pub(super) fn with_runner(runner: impl GcCommandRunner + 'static) -> Self {
        Self {
            runner: Box::new(runner),
        }
    }

    pub(super) fn get<T: DeserializeOwned>(&self, endpoint: &str) -> Result<T> {
        let (body, _) = self.get_body(endpoint)?;
        decode(body)
    }

    pub(super) fn post<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        body: &impl Serialize,
    ) -> std::result::Result<T, GcApiError> {
        let body = self.write(endpoint, "POST", body)?;
        decode(body).map_err(GcApiError::Uncertain)
    }

    pub(super) fn put(
        &self,
        endpoint: &str,
        body: &impl Serialize,
    ) -> std::result::Result<(), GcApiError> {
        let body = self.write(endpoint, "PUT", body)?;
        if !body.trim().is_empty() {
            decode::<Value>(body).map_err(GcApiError::Uncertain)?;
        }
        Ok(())
    }

    pub(super) fn approve(
        &self,
        repository: &str,
        number: u64,
    ) -> std::result::Result<(), GcApiError> {
        let number = number.to_string();
        let response = self
            .runner
            .run(
                &[
                    "pr",
                    "review",
                    &number,
                    "-R",
                    repository,
                    "--approve",
                    "--json",
                    "--no-interactive",
                    "--no-update-check",
                ],
                None,
            )
            .map_err(GcApiError::Uncertain)?;
        // gc 0.19 wraps the typed HTTP error under the review action. Only
        // accept a status at that boundary, since the server body is free text.
        if response.status.is_some_and(|status| status != 0)
            && response.stderr.lines().next().is_some_and(|line| {
                line.strip_prefix("Error: ")
                    .unwrap_or(line)
                    .starts_with("failed to approve PR: HTTP 403:")
            })
        {
            return Err(GcApiError::Rejected(403));
        }
        // The CLI's JSON acknowledgement does not identify a revision or a
        // voter. The caller must read back the vote even if the command exits 0.
        response_body(&response)?;
        Ok(())
    }

    fn write(
        &self,
        endpoint: &str,
        method: &str,
        body: &impl Serialize,
    ) -> std::result::Result<String, GcApiError> {
        let json = serde_json::to_string(body)
            .map_err(|_| GcApiError::Uncertain(forge("Could not encode the GitCode request.")))?;
        let response = self
            .run(endpoint, Some((method, &json)))
            .map_err(GcApiError::Uncertain)?;
        let (body, _) = response_body(&response)?;
        Ok(body.to_owned())
    }

    pub(super) fn paged<T: DeserializeOwned>(&self, endpoint: &str) -> Result<Vec<T>> {
        self.collection(endpoint, None)
    }

    pub(super) fn collection<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        take: Option<usize>,
    ) -> Result<Vec<T>> {
        let separator = if endpoint.contains('?') { "&" } else { "?" };
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        let mut bytes = 0usize;
        let mut verified_total = None;
        for page in 1..=MAX_PAGES {
            let (body, total) = self.get_body(&format!(
                "{endpoint}{separator}page={page}&per_page={PAGE_SIZE}"
            ))?;
            if let Some(total) = total {
                if verified_total.is_some_and(|previous| previous != total) {
                    return Err(collection_limit());
                }
                verified_total = Some(total);
            }
            bytes += body.len();
            if bytes > MAX_COLLECTION_BYTES {
                return Err(collection_limit());
            }
            let values: Vec<Value> = decode(body)?;
            if values.is_empty() {
                if verified_total.is_some_and(|total| total != rows.len()) {
                    return Err(collection_limit());
                }
                return Ok(rows);
            }
            let mut hash = DefaultHasher::new();
            values.hash(&mut hash);
            if !seen.insert(hash.finish()) {
                return Err(TuicrError::ForgeLimit(
                    "GitCode returned a repeated page; the collection may be incomplete.".into(),
                ));
            }
            for value in values {
                rows.push(serde_json::from_value(value).map_err(|_| invalid_json())?);
            }
            if verified_total.is_some_and(|total| total < rows.len()) {
                return Err(collection_limit());
            }
            if verified_total == Some(rows.len()) || take.is_some_and(|take| rows.len() >= take) {
                return Ok(rows);
            }
        }
        Err(collection_limit())
    }

    fn run(&self, endpoint: &str, write: Option<(&str, &str)>) -> Result<CommandStreams> {
        let mut args = vec![
            "api",
            endpoint,
            "--no-interactive",
            "--no-update-check",
            "--include",
        ];
        if let Some((method, body)) = write {
            args.extend(["--method", method, "--input", "-"]);
            return self.runner.run(&args, Some(body));
        }
        self.runner.run(&args, None)
    }

    fn get_body(&self, endpoint: &str) -> Result<(String, Option<usize>)> {
        let response = self.run(endpoint, None)?;
        match response_body(&response) {
            Ok((body, headers)) => Ok((
                body.into(),
                header(headers, "x-total-count").and_then(|v| v.parse().ok()),
            )),
            Err(error) if matches!(error, GcApiError::Rejected(429 | 500 | 502 | 503 | 504)) => {
                let (_, headers, _) = split_http(&response);
                let wait = retry_wait(headers);
                if wait > MAX_RETRY_WAIT {
                    return Err(error.into_error());
                }
                std::thread::sleep(wait);
                let response = self.run(endpoint, None)?;
                let (body, headers) = response_body(&response).map_err(GcApiError::into_error)?;
                Ok((
                    body.into(),
                    header(headers, "x-total-count").and_then(|v| v.parse().ok()),
                ))
            }
            Err(error) => Err(error.into_error()),
        }
    }
}

fn retry_wait(headers: &str) -> Duration {
    let Some(value) = header(headers, "retry-after") else {
        if let Some(reset) =
            header(headers, "x-ratelimit-reset").and_then(|value| value.parse::<i64>().ok())
        {
            let seconds = reset.saturating_sub(chrono::Utc::now().timestamp());
            return Duration::from_secs(u64::try_from(seconds).unwrap_or_default());
        }
        return Duration::from_millis(250);
    };
    if let Ok(seconds) = value.parse() {
        return Duration::from_secs(seconds);
    }
    if let Ok(then) = chrono::DateTime::parse_from_rfc2822(value) {
        return (then.with_timezone(&chrono::Utc) - chrono::Utc::now())
            .to_std()
            .unwrap_or_default();
    }
    MAX_RETRY_WAIT + Duration::from_secs(1)
}

fn header<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

fn status_line(text: &str) -> Option<u16> {
    let mut words = text.lines().next()?.split_whitespace();
    words.next()?.starts_with("HTTP/").then_some(())?;
    words.next()?.parse().ok()
}

fn split_http(response: &CommandStreams) -> (Option<u16>, &str, &str) {
    if let Some(status) = status_line(&response.stdout) {
        let (headers, body) = response
            .stdout
            .split_once("\r\n\r\n")
            .or_else(|| response.stdout.split_once("\n\n"))
            .unwrap_or((&response.stdout, ""));
        return (Some(status), headers, body);
    }
    (
        status_line(&response.stderr),
        &response.stderr,
        &response.stdout,
    )
}

fn response_body(response: &CommandStreams) -> std::result::Result<(&str, &str), GcApiError> {
    let (http_status, headers, body) = split_http(response);
    if let Some(status) = http_status
        && !(200..300).contains(&status)
    {
        return Err(GcApiError::Rejected(status));
    }
    if response.status != Some(0) {
        let diagnostic = response.stderr.to_ascii_lowercase();
        let error = if diagnostic.contains("unknown flag") {
            forge("GitCode CLI flags are unsupported. Install gc 0.19.0 or a compatible version.")
        } else if diagnostic.contains("gc auth login")
            || diagnostic.contains("not logged in")
            || diagnostic.contains("not authenticated")
        {
            forge("GitCode login required. Run gc auth login.")
        } else {
            forge("GitCode CLI request failed. Check gc auth status and try again.")
        };
        return Err(GcApiError::Uncertain(error));
    }
    Ok((body, headers))
}

fn decode<T: DeserializeOwned>(body: String) -> Result<T> {
    let value: Value = serde_json::from_str(&body).map_err(|_| invalid_json())?;
    if value.get("error").is_some_and(|error| !error.is_null())
        || value
            .get("code")
            .and_then(|code| code.as_i64().or_else(|| code.as_str()?.parse().ok()))
            .is_some_and(|code| code != 0 && code != 200)
    {
        return Err(forge("GitCode API returned an application error."));
    }
    serde_json::from_value(value).map_err(|_| invalid_json())
}

fn invalid_json() -> TuicrError {
    forge("GitCode API returned an unexpected JSON response.")
}

fn collection_limit() -> TuicrError {
    TuicrError::ForgeLimit("GitCode collection exceeded its pagination or size limit.".into())
}

pub(super) fn forge(message: &str) -> TuicrError {
    TuicrError::Forge(message.into())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;

    struct FakeRunner {
        replies: Mutex<VecDeque<CommandStreams>>,
    }

    impl GcCommandRunner for FakeRunner {
        fn run(&self, args: &[&str], stdin: Option<&str>) -> Result<CommandStreams> {
            assert_eq!(args[0], "api");
            assert!(args.contains(&"--include"));
            if let Some(stdin) = stdin {
                assert!(args.ends_with(&["--method", "POST", "--input", "-"]));
                assert_eq!(
                    serde_json::from_str::<Value>(stdin).unwrap()["body"],
                    "text"
                );
            }
            Ok(self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected gc request"))
        }
    }

    fn fake(replies: impl IntoIterator<Item = CommandStreams>) -> GcApi {
        GcApi::with_runner(FakeRunner {
            replies: Mutex::new(replies.into_iter().collect()),
        })
    }

    fn http(status: u16, headers: &str, body: &str) -> CommandStreams {
        CommandStreams {
            stdout: format!("HTTP/2 {status}\r\n{headers}\r\n{body}"),
            stderr: String::new(),
            status: Some(if status < 300 { 0 } else { 1 }),
        }
    }

    #[test]
    fn reads_clamped_pages_and_stops_at_the_verified_total() {
        let api = fake([
            http(200, "X-Total-Count: 3\r\n", "[1]"),
            http(200, "", "[2]"),
            http(200, "", "[3]"),
        ]);
        assert_eq!(api.paged::<u32>("repos/o/r/pulls").unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn refuses_repeated_pages_and_missing_rows() {
        let repeated = fake([http(200, "", "[1]"), http(200, "", "[1]")]);
        assert!(matches!(
            repeated.paged::<u32>("repos/o/r/pulls"),
            Err(TuicrError::ForgeLimit(_))
        ));
        let short = fake([
            http(200, "X-Total-Count: 3\r\n", "[1]"),
            http(200, "", "[]"),
        ]);
        assert!(matches!(
            short.paged::<u32>("repos/o/r/pulls"),
            Err(TuicrError::ForgeLimit(_))
        ));
    }

    #[test]
    fn retries_rate_limited_reads_and_never_retries_writes() {
        let api = fake([
            http(429, "Retry-After: 0\r\n", "token"),
            http(200, "", "[1]"),
        ]);
        assert_eq!(api.get::<Vec<u32>>("repos/o/r/pulls").unwrap(), vec![1]);
        let api = fake([http(429, "Retry-After: 0\r\n", "token")]);
        assert!(matches!(
            api.post::<Value>("repos/o/r/pulls/1/comments", &json!({"body":"text"})),
            Err(GcApiError::Rejected(429)),
        ));
    }

    #[test]
    fn reports_redacted_provider_and_transport_errors() {
        let api = fake([http(
            403,
            "Authentication: token\r\n",
            r#"{"message":"secret"}"#,
        )]);
        let message = api.get::<Value>("user").unwrap_err().to_string();
        assert!(message.contains("403"));
        assert!(!message.contains("secret") && !message.contains("token"));

        let api = fake([CommandStreams {
            stdout: r#"{"message":"another secret"}"#.into(),
            stderr: "unknown flag: --no-interactive".into(),
            status: Some(1),
        }]);
        let message = api.get::<Value>("user").unwrap_err().to_string();
        assert!(message.contains("0.19.0") && !message.contains("secret"));
    }

    #[test]
    fn approval_runs_once_without_stdin_and_only_classifies_explicit_denials() {
        struct ReviewRunner(Mutex<Option<&'static str>>);

        impl GcCommandRunner for ReviewRunner {
            fn run(&self, args: &[&str], stdin: Option<&str>) -> Result<CommandStreams> {
                assert_eq!(
                    args,
                    [
                        "pr",
                        "review",
                        "7",
                        "-R",
                        "o/r",
                        "--approve",
                        "--json",
                        "--no-interactive",
                        "--no-update-check",
                    ]
                );
                assert!(stdin.is_none());
                Ok(CommandStreams {
                    stdout: String::new(),
                    stderr: self
                        .0
                        .lock()
                        .unwrap()
                        .take()
                        .expect("single attempt")
                        .into(),
                    status: Some(1),
                })
            }
        }

        for stderr in [
            "HTTP/2 403 Forbidden",
            "Error: failed to approve PR: HTTP 403: secret body",
        ] {
            let api = GcApi::with_runner(ReviewRunner(Mutex::new(Some(stderr))));
            assert!(matches!(
                api.approve("o/r", 7),
                Err(GcApiError::Rejected(403))
            ));
        }
        let api = GcApi::with_runner(ReviewRunner(Mutex::new(Some(
            "Error: failed to approve PR: HTTP 503: upstream message mentioned HTTP 403: secret",
        ))));
        let error = api.approve("o/r", 7).unwrap_err();
        assert!(matches!(error, GcApiError::Uncertain(_)));
        assert!(!error.into_error().to_string().contains("secret"));
    }
}
