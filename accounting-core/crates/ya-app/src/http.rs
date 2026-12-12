//! A minimal HTTP/1.1 server over `std::net`, for one local user.
//!
//! - Binds 127.0.0.1 only. There is no option to bind another address.
//! - One connection at a time, `Connection: close`, `Content-Length`
//!   bodies only (no chunked uploads), bodies capped at [`MAX_BODY`].
//! - Requests are not logged. Nothing here makes an outbound connection.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::time::Duration;

pub const MAX_HEADER: usize = 64 * 1024;
pub const MAX_BODY: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn html(status: u16, body: String) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            body: body.into_bytes(),
        }
    }

    pub fn json(status: u16, body: String) -> Self {
        Self {
            status,
            headers: vec![(
                "Content-Type".into(),
                "application/json; charset=utf-8".into(),
            )],
            body: body.into_bytes(),
        }
    }

    pub fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), "text/plain; charset=utf-8".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    pub fn redirect(location: &str) -> Self {
        Self {
            status: 303,
            headers: vec![("Location".into(), location.to_string())],
            body: Vec::new(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        303 => "See Other",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    Closed,
    Bad,
    TooLarge,
    LengthRequired,
}

pub fn read_request(stream: impl Read) -> Result<Request, ReadError> {
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    loop {
        let mut line = Vec::new();
        let read = reader
            .by_ref()
            .take((MAX_HEADER + 1 - head.len().min(MAX_HEADER)) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| ReadError::Bad)?;
        if read == 0 {
            return Err(if head.is_empty() {
                ReadError::Closed
            } else {
                ReadError::Bad
            });
        }
        head.extend_from_slice(&line);
        if head.len() > MAX_HEADER {
            return Err(ReadError::TooLarge);
        }
        if line == b"\r\n" || line == b"\n" {
            break;
        }
    }
    let head = std::str::from_utf8(&head).map_err(|_| ReadError::Bad)?;
    let mut lines = head.lines();
    let first = lines.next().ok_or(ReadError::Bad)?;
    let mut fields = first.split_whitespace();
    let method = fields.next().ok_or(ReadError::Bad)?.to_string();
    let target = fields.next().ok_or(ReadError::Bad)?;
    if !target.starts_with('/') {
        return Err(ReadError::Bad);
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (key, value) = line.split_once(':').ok_or(ReadError::Bad)?;
        headers.push((key.trim().to_string(), value.trim().to_string()));
    }
    let mut request = Request {
        method,
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body: Vec::new(),
    };
    if request
        .header("transfer-encoding")
        .is_some_and(|value| !value.eq_ignore_ascii_case("identity"))
    {
        return Err(ReadError::LengthRequired);
    }
    let length = match request.header("content-length") {
        Some(value) => value.parse::<usize>().map_err(|_| ReadError::Bad)?,
        None => 0,
    };
    if length > MAX_BODY {
        return Err(ReadError::TooLarge);
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).map_err(|_| ReadError::Bad)?;
    request.body = body;
    Ok(request)
}

pub fn write_response(mut stream: impl Write, response: &Response) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n",
        response.status,
        reason(response.status)
    );
    for (key, value) in &response.headers {
        head.push_str(&format!("{key}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\
Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: same-origin\r\n\
Content-Security-Policy: default-src 'none'; style-src 'self'; img-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'\r\n\r\n",
        response.body.len()
    ));
    stream.write_all(head.as_bytes())?;
    stream.write_all(&response.body)?;
    stream.flush()
}

/// Bind 127.0.0.1:`port` (0 picks a free port).
pub fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
}

fn handle_connection(stream: TcpStream, handler: &mut dyn FnMut(&Request) -> Response) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let response = match read_request(&stream) {
        Ok(request) => handler(&request),
        Err(ReadError::Closed) => return,
        Err(ReadError::TooLarge) => Response::text(413, "request too large"),
        Err(ReadError::LengthRequired) => Response::text(411, "send a Content-Length body"),
        Err(ReadError::Bad) => Response::text(400, "bad request"),
    };
    let _ = write_response(&stream, &response);
}

/// Serve until the process exits. Only loopback peers are answered.
pub fn serve(listener: TcpListener, mut handler: impl FnMut(&Request) -> Response) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if !stream.peer_addr().is_ok_and(|addr| addr.ip().is_loopback()) {
            continue;
        }
        handle_connection(stream, &mut handler);
    }
}
