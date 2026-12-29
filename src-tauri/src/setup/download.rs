//! Downloading one file over the internet, for the Windows driver.

use reqwest::{redirect, Client, StatusCode, Url};
use std::fs::{self, File};
use std::future;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest wait for more data
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("The download was cancelled.")]
    Cancelled,
    #[error("The download leads to an address that bootCAN doesn't trust, so it was stopped.")]
    NotAllowed,
    #[error("The website answered with error {0}. Try again later.")]
    Status(u16),
    #[error("The download failed. Check the internet connection and try again. ({0})")]
    Network(String),
    #[error("Could not save the download: {0}")]
    File(#[from] io::Error),
}

impl From<reqwest::Error> for DownloadError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_redirect() {
            return Self::NotAllowed;
        }
        // Only the innermost error says what really happened.
        let mut cause: &dyn std::error::Error = &error;
        while let Some(source) = cause.source() {
            cause = source;
        }
        Self::Network(cause.to_string())
    }
}

/// Downloads `url` to `dest`. Every address on the way has to be `allowed`.
/// `dest` only appears once the download is complete. `progress` gets the bytes
/// received so far and the total, if the website tells it.
pub async fn fetch(
    url: &str,
    allowed: fn(&Url) -> bool,
    dest: &Path,
    progress: impl Fn(u64, Option<u64>),
    cancel: watch::Receiver<bool>,
) -> Result<(), DownloadError> {
    let part = dest.with_extension("part");
    let result = tokio::select! {
        biased;
        _ = cancelled(cancel) => Err(DownloadError::Cancelled),
        result = download(url, allowed, &part, progress) => result,
    };
    let result = result.and_then(|()| Ok(fs::rename(&part, dest)?));
    if result.is_err() {
        if let Err(e) = fs::remove_file(&part) {
            if e.kind() != io::ErrorKind::NotFound {
                log::warn!("Could not remove {}: {}", part.display(), e);
            }
        }
    }
    result
}

/// Never ends if the download can no longer be cancelled.
async fn cancelled(mut cancel: watch::Receiver<bool>) {
    if cancel.wait_for(|cancel| *cancel).await.is_err() {
        future::pending::<()>().await;
    }
}

/// Writes with blocking calls on purpose: an asynchronous write could still be
/// using the file after a cancel. The pieces are small.
async fn download(
    url: &str,
    allowed: fn(&Url) -> bool,
    dest: &Path,
    progress: impl Fn(u64, Option<u64>),
) -> Result<(), DownloadError> {
    let url = Url::parse(url).map_err(|_| DownloadError::NotAllowed)?;
    if !allowed(&url) {
        return Err(DownloadError::NotAllowed);
    }
    let redirects = redirect::Policy::custom(move |attempt| {
        if !allowed(attempt.url()) {
            attempt.error("address not allowed")
        } else if attempt.previous().len() > MAX_REDIRECTS {
            attempt.stop()
        } else {
            attempt.follow()
        }
    });
    let client = Client::builder()
        .redirect(redirects)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()?;

    let mut response = client.get(url).send().await?;
    if response.status() != StatusCode::OK {
        return Err(DownloadError::Status(response.status().as_u16()));
    }
    let total = response.content_length();
    let mut file = File::create(dest)?;
    let mut received = 0;
    progress(received, total);
    let mut last_progress = Instant::now();
    while let Some(chunk) = response.chunk().await? {
        file.write_all(&chunk)?;
        received += chunk.len() as u64;
        if last_progress.elapsed() >= PROGRESS_INTERVAL {
            progress(received, total);
            last_progress = Instant::now();
        }
    }
    progress(received, total);
    Ok(())
}

/// A web server on this computer that stands in for PEAK's.
#[cfg(test)]
pub mod test_server {
    use reqwest::Url;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Clone)]
    pub enum Reply {
        File(Vec<u8>),
        /// Sends half, then closes the connection.
        CutOff(Vec<u8>),
        /// Sends half, then nothing more.
        Stall(Vec<u8>),
        Redirect(String),
        NotFound,
    }

    /// Answers each request by its path. Returns the address, without a slash
    /// at the end.
    pub async fn start(reply: impl Fn(&str) -> Reply + Send + Sync + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let reply = Arc::new(reply);
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let reply = reply.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(stream.read_u8().await.unwrap());
                    }
                    let request = String::from_utf8(request).unwrap();
                    let reply = reply(request.split(' ').nth(1).unwrap());
                    let head = match &reply {
                        Reply::File(body) | Reply::CutOff(body) | Reply::Stall(body) => {
                            format!("200 OK\r\nContent-Length: {}", body.len())
                        }
                        Reply::Redirect(to) => {
                            format!("302 Found\r\nLocation: {}\r\nContent-Length: 0", to)
                        }
                        Reply::NotFound => "404 Not Found\r\nContent-Length: 0".to_string(),
                    };
                    let head = format!("HTTP/1.1 {}\r\nConnection: close\r\n\r\n", head);
                    // The client may have gone away already.
                    let _ = stream.write_all(head.as_bytes()).await;
                    match reply {
                        Reply::File(body) => {
                            let _ = stream.write_all(&body).await;
                        }
                        Reply::CutOff(body) => {
                            let _ = stream.write_all(&body[..body.len() / 2]).await;
                        }
                        Reply::Stall(body) => {
                            let _ = stream.write_all(&body[..body.len() / 2]).await;
                            std::future::pending::<()>().await;
                        }
                        Reply::Redirect(_) | Reply::NotFound => {}
                    }
                });
            }
        });
        address
    }

    /// This computer, except under `/forbidden`
    pub fn allowed(url: &Url) -> bool {
        url.host_str() == Some("127.0.0.1") && !url.path().starts_with("/forbidden")
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{allowed, start, Reply};
    use super::*;
    use parking_lot::Mutex;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;

    struct Target {
        dir: TempDir,
        dest: PathBuf,
    }

    impl Target {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let dest = dir.path().join("driver.zip");
            Self { dir, dest }
        }

        fn is_empty(&self) -> bool {
            fs::read_dir(self.dir.path()).unwrap().next().is_none()
        }

        async fn fetch(&self, url: &str) -> Result<(), DownloadError> {
            let (_cancel, cancelled) = watch::channel(false);
            fetch(url, allowed, &self.dest, |_, _| {}, cancelled).await
        }
    }

    fn body() -> Vec<u8> {
        (0..300_000u32).map(|i| i as u8).collect()
    }

    #[tokio::test]
    async fn downloads_with_progress() {
        let url = start(|path| match path {
            "/quick" => Reply::Redirect("/file.zip".to_string()),
            _ => Reply::File(body()),
        })
        .await;
        let target = Target::new();
        let progress = Mutex::new(Vec::new());
        let (_cancel, cancelled) = watch::channel(false);
        fetch(
            &format!("{}/quick", url),
            allowed,
            &target.dest,
            |received, total| progress.lock().push((received, total)),
            cancelled,
        )
        .await
        .unwrap();

        assert_eq!(fs::read(&target.dest).unwrap(), body());
        let progress = progress.into_inner();
        assert_eq!(progress.first(), Some(&(0, Some(300_000))));
        assert_eq!(progress.last(), Some(&(300_000, Some(300_000))));
        assert!(progress.is_sorted());
    }

    #[tokio::test]
    async fn cut_off_download_leaves_nothing_and_can_be_repeated() {
        let requests = AtomicUsize::new(0);
        let url = start(move |_| match requests.fetch_add(1, Ordering::Relaxed) {
            0 => Reply::CutOff(body()),
            _ => Reply::File(body()),
        })
        .await;
        let target = Target::new();

        let error = target.fetch(&url).await.unwrap_err();
        assert!(matches!(error, DownloadError::Network(_)), "{:?}", error);
        assert!(target.is_empty());

        target.fetch(&url).await.unwrap();
        assert_eq!(fs::read(&target.dest).unwrap(), body());
    }

    #[tokio::test]
    async fn cancel_leaves_nothing() {
        let url = start(|_| Reply::Stall(body())).await;
        let target = Target::new();
        let (cancel, cancelled) = watch::channel(false);
        let (result, ()) = tokio::join!(
            fetch(&url, allowed, &target.dest, |_, _| {}, cancelled),
            async {
                while target.is_empty() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                cancel.send_replace(true);
            }
        );
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert!(target.is_empty());
    }

    #[tokio::test]
    async fn refuses_addresses_that_are_not_allowed() {
        let asked_for_forbidden = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = asked_for_forbidden.clone();
        let url = start(move |path| match path {
            "/start" => Reply::Redirect("/forbidden/file.zip".to_string()),
            "/loop" => Reply::Redirect("/loop".to_string()),
            "/missing" => Reply::NotFound,
            _ => {
                counter.fetch_add(1, Ordering::Relaxed);
                Reply::File(body())
            }
        })
        .await;
        let target = Target::new();

        for path in ["/start", "/forbidden/file.zip"] {
            let result = target.fetch(&format!("{}{}", url, path)).await;
            assert!(matches!(result, Err(DownloadError::NotAllowed)));
        }
        assert_eq!(asked_for_forbidden.load(Ordering::Relaxed), 0);

        let result = target.fetch(&format!("{}/loop", url)).await;
        assert!(matches!(result, Err(DownloadError::Status(302))));
        let result = target.fetch(&format!("{}/missing", url)).await;
        assert!(matches!(result, Err(DownloadError::Status(404))));
        assert!(target.is_empty());
    }
}
