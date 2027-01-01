use anyhow::{Context, Result, ensure};
use http::Uri;
use rustls::{ClientConfig, ClientConnection, RootCertStore};
use std::{
    io::{self, Read, Write},
    pin::Pin,
    sync::Arc,
    task::{Context as TaskContext, Poll, ready},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
};

#[derive(Debug)]
pub struct TlsError(pub anyhow::Error);

impl std::fmt::Display for TlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TLS error: {}", self.0)
    }
}
impl std::error::Error for TlsError {}

pub fn platform_roots() -> Result<RootCertStore> {
    let mut roots = RootCertStore::empty();
    let certs = rustls_native_certs::load_native_certs();
    if let Some(error) = certs.errors.into_iter().next() {
        return Err(TlsError(error.into()).into());
    }
    roots.add_parsable_certificates(certs.certs);
    if roots.is_empty() {
        return Err(TlsError(anyhow::anyhow!("no trusted platform certificates")).into());
    }
    Ok(roots)
}

pub(crate) fn config(roots: &RootCertStore) -> Result<ClientConfig> {
    Ok(
        ClientConfig::builder_with_provider(web_transport_quinn::crypto::default_provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| TlsError(e.into()))?
            .with_root_certificates(roots.clone())
            .with_no_client_auth(),
    )
}

pub(crate) fn endpoint(uri: &Uri, scheme: &str, path: &str) -> Result<Uri> {
    ensure!(
        uri.scheme_str() == Some("https"),
        "instance URL must use HTTPS"
    );
    let authority = uri.authority().context("missing instance authority")?;
    ensure!(
        !authority.as_str().contains('@'),
        "invalid instance authority"
    );
    Ok(Uri::builder()
        .scheme(scheme)
        .authority(authority.clone())
        .path_and_query(path)
        .build()?)
}

// Adapt Rustls' synchronous record I/O to Tokio readiness without blocking.
pub struct TlsStream {
    socket: TcpStream,
    connection: ClientConnection,
}

struct ReadSocket<'a, 'b> {
    socket: &'a TcpStream,
    cx: &'a mut TaskContext<'b>,
}
impl Read for ReadSocket<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.socket.poll_read_ready(self.cx) {
                Poll::Pending => return Err(io::ErrorKind::WouldBlock.into()),
                Poll::Ready(result) => result?,
            }
            match self.socket.try_read(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                result => return result,
            }
        }
    }
}
struct WriteSocket<'a, 'b> {
    socket: &'a TcpStream,
    cx: &'a mut TaskContext<'b>,
}
impl Write for WriteSocket<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            match self.socket.poll_write_ready(self.cx) {
                Poll::Pending => return Err(io::ErrorKind::WouldBlock.into()),
                Poll::Ready(result) => result?,
            }
            match self.socket.try_write(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                result => return result,
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl TlsStream {
    pub(crate) async fn connect(uri: &Uri, roots: &RootCertStore) -> Result<Self> {
        let host = uri
            .host()
            .context("missing TLS host")?
            .trim_matches(['[', ']']);
        let name = rustls::pki_types::ServerName::try_from(host.to_owned())
            .map_err(|e| TlsError(e.into()))?;
        let socket = TcpStream::connect((host, uri.port_u16().unwrap_or(443))).await?;
        let connection = ClientConnection::new(Arc::new(config(roots)?), name)
            .map_err(|e| TlsError(e.into()))?;
        let mut stream = Self { socket, connection };
        std::future::poll_fn(|cx| {
            while stream.connection.is_handshaking() {
                ready!(stream.flush_records(cx))?;
                if stream.connection.is_handshaking() {
                    ready!(stream.read_records(cx))?;
                }
            }
            stream.flush_records(cx)
        })
        .await
        .map_err(|e| {
            if e.get_ref().is_some_and(|e| e.is::<rustls::Error>()) {
                anyhow::Error::new(TlsError(e.into()))
            } else {
                e.into()
            }
        })?;
        Ok(stream)
    }

    fn flush_records(&mut self, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        while self.connection.wants_write() {
            match self.connection.write_tls(&mut WriteSocket {
                socket: &self.socket,
                cx,
            }) {
                Ok(0) => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Poll::Pending,
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
        Poll::Ready(Ok(()))
    }

    fn read_records(&mut self, cx: &mut TaskContext<'_>) -> Poll<io::Result<usize>> {
        match self.connection.read_tls(&mut ReadSocket {
            socket: &self.socket,
            cx,
        }) {
            Ok(n) => {
                if n == 0 && self.connection.is_handshaking() {
                    return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
                }
                self.connection
                    .process_new_packets()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                Poll::Ready(Ok(n))
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Poll::Pending,
            Err(e) => Poll::Ready(Err(e)),
        }
    }
}

impl AsyncRead for TlsStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            match self.connection.reader().read(buf.initialize_unfilled()) {
                Ok(n) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
            ready!(self.flush_records(cx))?;
            ready!(self.read_records(cx))?;
        }
    }
}
impl AsyncWrite for TlsStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        ready!(self.flush_records(cx))?;
        Poll::Ready(self.connection.writer().write(buf))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        self.flush_records(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        self.connection.send_close_notify();
        ready!(self.flush_records(cx))?;
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}
