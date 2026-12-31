//! Whether an app's address answers. The daemon asks from outside any sandbox, so it only ever connects to this Mac: the
//! configuration allows no other host (`config/model/tables/project_apps.rs`), and a name is never looked up.

use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

/// How often it's asked.
const EVERY: Duration = Duration::from_millis(250);
/// How long one answer may take: a dev server's first page is often built while it's asked for.
const ANSWER: Duration = Duration::from_secs(10);

/// Resolves once `url` answers with anything but a server error. Never when it isn't an address.
pub async fn answers(url: &str) {
    let Some(client) = client(url) else {
        return std::future::pending().await;
    };
    loop {
        if let Ok(response) = client.get(url).send().await
            && !response.status().is_server_error()
        {
            return;
        }
        tokio::time::sleep(EVERY).await;
    }
}

fn client(url: &str) -> Option<reqwest::Client> {
    let url = reqwest::Url::parse(url).ok()?;
    let here = [
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
    ];
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        // A dev server's own certificate: the connection never leaves this Mac.
        .danger_accept_invalid_certs(true)
        .resolve_to_addrs(url.host_str()?, &here)
        .timeout(ANSWER)
        .build()
        .inspect_err(|e| crate::log!("project apps: can't ask whether an app is ready: {e}"))
        .ok()
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// Answers each request with the next status, on a name that only exists on this Mac.
    #[tokio::test]
    async fn ready_once_it_answers_without_a_server_error() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let served = tokio::spawn(async move {
            for status in ["503 Starting", "302 Found\r\nlocation: http://example.com/"] {
                let (mut stream, _) = server.accept().await.unwrap();
                let _ = stream.read(&mut [0; 1024]).await;
                let answer = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        tokio::time::timeout(
            Duration::from_secs(10),
            answers(&format!("http://app.localhost:{port}/")),
        )
        .await
        .unwrap();
        served.await.unwrap();
    }
}
