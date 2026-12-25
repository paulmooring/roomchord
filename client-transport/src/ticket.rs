pub use crate::tls::TlsError;
use crate::tls::{TlsStream, endpoint, platform_roots};
use anyhow::{Context, Result, ensure};
use http::Uri;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub struct ConnectTicket {
    pub ticket: String,
    pub instance_url: Uri,
    pub expires_in_secs: Option<u64>,
}

#[derive(Deserialize)]
struct TicketResponse {
    ticket: String,
    #[serde(default, alias = "expires_in_secs")]
    expires_in: Option<u64>,
}

pub async fn fetch_ticket(instance_url: &Uri, token: &str) -> Result<ConnectTicket> {
    let roots = platform_roots()?;
    fetch_with_roots(instance_url, token, &roots).await
}

pub(crate) async fn fetch_with_roots(
    instance_url: &Uri,
    token: &str,
    roots: &rustls::RootCertStore,
) -> Result<ConnectTicket> {
    let uri = endpoint(instance_url, "https", "/api/v1/auth/connect-ticket")?;
    let authorization = http::HeaderValue::from_str(&format!("Bearer {token}"))?;
    let mut stream = TlsStream::connect(&uri, roots).await?;
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: {}\r\nX-Roomchord-Client: native\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
        uri.path(),
        uri.authority().unwrap(),
        authorization.to_str()?
    );
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;
    let mut reader = BufReader::new(stream);
    let mut headers = Vec::new();
    loop {
        let mut line = Vec::new();
        ensure!(
            (&mut reader)
                .take(32769 - headers.len() as u64)
                .read_until(b'\n', &mut line)
                .await?
                > 0,
            "incomplete HTTP response"
        );
        ensure!(
            headers.len() + line.len() <= 32768,
            "HTTP headers too large"
        );
        if line == b"\r\n" {
            break;
        }
        headers.extend(line);
    }
    let headers = std::str::from_utf8(&headers)?;
    let mut lines = headers.lines();
    let status: u16 = lines
        .next()
        .context("missing HTTP status")?
        .split_whitespace()
        .nth(1)
        .context("missing HTTP status code")?
        .parse()?;
    ensure!(
        (200..300).contains(&status),
        "connect-ticket HTTP status {status}"
    );
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        let (key, value) = line.split_once(':').context("invalid HTTP header")?;
        if key.eq_ignore_ascii_case("content-length") {
            let parsed = value.trim().parse::<usize>()?;
            ensure!(
                length.is_none_or(|length| length == parsed),
                "conflicting HTTP content lengths"
            );
            length = Some(parsed);
        }
        if key.eq_ignore_ascii_case("transfer-encoding") {
            ensure!(
                value.trim().eq_ignore_ascii_case("chunked"),
                "unsupported HTTP transfer encoding"
            );
            chunked = true;
        }
    }
    const LIMIT: usize = 65536;
    let mut body = Vec::new();
    if chunked {
        loop {
            let mut line = String::new();
            (&mut reader).take(1025).read_line(&mut line).await?;
            ensure!(
                line.len() <= 1024 && line.ends_with("\r\n"),
                "invalid HTTP chunk header"
            );
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)?;
            if size == 0 {
                break;
            }
            ensure!(size <= LIMIT - body.len(), "ticket response too large");
            let offset = body.len();
            body.resize(offset + size, 0);
            reader.read_exact(&mut body[offset..]).await?;
            let mut end = [0; 2];
            reader.read_exact(&mut end).await?;
            ensure!(end == *b"\r\n", "invalid HTTP chunk");
        }
    } else if let Some(length) = length {
        ensure!(length <= LIMIT, "ticket response too large");
        body.resize(length, 0);
        reader.read_exact(&mut body).await?;
    } else {
        reader
            .take((LIMIT + 1) as u64)
            .read_to_end(&mut body)
            .await?;
        ensure!(body.len() <= LIMIT, "ticket response too large");
    }
    let response: TicketResponse = serde_json::from_slice(&body)?;
    ensure!(!response.ticket.is_empty(), "empty connect ticket");
    Ok(ConnectTicket {
        ticket: response.ticket,
        instance_url: instance_url.clone(),
        expires_in_secs: response.expires_in,
    })
}
