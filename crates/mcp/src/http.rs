//! MCP "Streamable HTTP" transport (protocol revisions 2025-03-26 and later).
//!
//! One endpoint, `POST /mcp`, takes a JSON-RPC message (or, for 2025-03-26
//! clients, a batch) and answers with `application/json`; notifications and
//! responses get `202 Accepted`. The server never pushes messages, so there is
//! no SSE stream: `GET` and `DELETE` return `405`. It is stateless (no
//! `Mcp-Session-Id`), like the stdio server.
//!
//! Security, per the MCP spec for local servers:
//! - listens on loopback unless told otherwise, and refuses a non-loopback
//!   address without a bearer token;
//! - rejects `Host` and `Origin` headers that are not loopback names (blocks
//!   DNS-rebinding attacks from web pages) when bound to loopback;
//! - with a token, every request needs `Authorization: Bearer <token>`
//!   (compared in constant time).

use crate::{Handler, PROTOCOL_VERSIONS, parse_error};
use serde_json::Value;
use std::io::Read;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;

/// Largest accepted request body: a 5 MiB note, JSON-escaped, with room to spare.
const MAX_BODY: u64 = 16 * 1024 * 1024;
const ENDPOINT: &str = "/mcp";

#[derive(Debug, Clone, Default)]
pub struct HttpOptions {
    /// Required `Authorization: Bearer` token; `None` allows unauthenticated
    /// requests (loopback only).
    pub token: Option<String>,
    /// Worker threads handling requests.
    pub workers: usize,
}

/// A running HTTP server. Dropping it does not stop it; call [`HttpServer::stop`].
pub struct HttpServer {
    http: Arc<tiny_http::Server>,
    addr: SocketAddr,
    workers: Vec<std::thread::JoinHandle<()>>,
}

impl HttpServer {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The endpoint URL clients should use.
    pub fn url(&self) -> String {
        format!("http://{}{ENDPOINT}", self.addr)
    }

    /// Blocks until the server stops (it runs until the process ends or `stop`).
    pub fn join(self) {
        for w in self.workers {
            let _ = w.join();
        }
    }

    pub fn stop(self) {
        for _ in &self.workers {
            self.http.unblock();
        }
        self.join();
    }
}

/// Starts serving `server` on `addr` (for example `127.0.0.1:8765`; port 0
/// picks a free port).
pub fn serve<H: Handler + 'static>(
    server: Arc<H>,
    addr: &str,
    options: HttpOptions,
) -> Result<HttpServer, String> {
    let resolved: SocketAddr = addr
        .to_socket_addrs()
        .map_err(|e| format!("invalid --http address '{addr}': {e}"))?
        .next()
        .ok_or_else(|| format!("invalid --http address '{addr}'"))?;
    let loopback = resolved.ip().is_loopback();
    let token = options.token.filter(|t| !t.is_empty());
    if !loopback && token.is_none() {
        return Err(format!(
            "refusing to serve on non-loopback address {resolved} without a token (set RUSTNOTES_MCP_TOKEN)"
        ));
    }
    let http = tiny_http::Server::http(resolved)
        .map_err(|e| format!("cannot listen on {resolved}: {e}"))?;
    let addr = http
        .server_addr()
        .to_ip()
        .ok_or("server address is not an IP address")?;
    let http = Arc::new(http);
    let guard = Arc::new(Guard { token, loopback });
    let workers = (0..options.workers.max(1))
        .map(|i| {
            let (http, server, guard) = (http.clone(), server.clone(), guard.clone());
            std::thread::Builder::new()
                .name(format!("mcp-http-{i}"))
                .spawn(move || {
                    while let Ok(request) = http.recv() {
                        handle(server.as_ref(), &guard, request);
                    }
                })
                .expect("spawn HTTP worker")
        })
        .collect();
    Ok(HttpServer {
        http,
        addr,
        workers,
    })
}

struct Guard {
    token: Option<String>,
    loopback: bool,
}

fn header<'a>(request: &'a tiny_http::Request, name: &str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str())
}

fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map_or(host, |(h, port)| {
            if port.bytes().all(|b| b.is_ascii_digit()) {
                h
            } else {
                host
            }
        })
    };
    name.eq_ignore_ascii_case("localhost")
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Guard {
    /// Checks the request's origin, host and credentials.
    fn check(&self, request: &tiny_http::Request) -> Result<(), (u16, &'static str)> {
        if self.loopback {
            match header(request, "Host") {
                Some(h) if is_loopback_host(h) => {}
                _ => return Err((403, "Host is not a loopback address.")),
            }
        }
        if let Some(origin) = header(request, "Origin") {
            let host = origin
                .strip_prefix("http://")
                .or_else(|| origin.strip_prefix("https://"));
            let allowed = origin != "null" && host.is_some_and(is_loopback_host);
            if !allowed {
                return Err((403, "Origin not allowed."));
            }
        }
        if let Some(token) = &self.token {
            let given = header(request, "Authorization")
                .and_then(|v| {
                    v.strip_prefix("Bearer ")
                        .or_else(|| v.strip_prefix("bearer "))
                })
                .map(str::trim);
            if !given.is_some_and(|g| constant_time_eq(g.as_bytes(), token.as_bytes())) {
                return Err((401, "Missing or invalid bearer token."));
            }
        }
        Ok(())
    }
}

fn respond(request: tiny_http::Request, status: u16, body: Option<String>, extra: &[(&str, &str)]) {
    let mut response = match body {
        Some(b) => tiny_http::Response::from_string(b).boxed(),
        None => tiny_http::Response::empty(status).boxed(),
    }
    .with_status_code(status);
    let mut headers: Vec<(&str, &str)> = extra.to_vec();
    if response.data_length().unwrap_or(0) > 0 {
        headers.push(("Content-Type", "application/json"));
    }
    for (k, v) in headers {
        if let Ok(h) = tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()) {
            response.add_header(h);
        }
    }
    let _ = request.respond(response);
}

fn error_body(message: &str) -> String {
    serde_json::json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": message } })
        .to_string()
}

fn handle(server: &dyn Handler, guard: &Guard, mut request: tiny_http::Request) {
    if let Err((status, message)) = guard.check(&request) {
        let extra: &[(&str, &str)] = if status == 401 {
            &[("WWW-Authenticate", "Bearer")]
        } else {
            &[]
        };
        return respond(request, status, Some(error_body(message)), extra);
    }
    let path = request.url().split('?').next().unwrap_or("");
    if path != ENDPOINT {
        return respond(request, 404, Some(error_body("Not found; use /mcp.")), &[]);
    }
    if *request.method() != tiny_http::Method::Post {
        // No server-initiated stream and no sessions to delete.
        return respond(request, 405, None, &[("Allow", "POST")]);
    }
    if let Some(v) = header(&request, "MCP-Protocol-Version")
        && !PROTOCOL_VERSIONS.contains(&v)
    {
        return respond(
            request,
            400,
            Some(error_body("Unsupported MCP-Protocol-Version.")),
            &[],
        );
    }
    if let Some(accept) = header(&request, "Accept") {
        let ok = accept.split(',').any(|a| {
            let a = a.split(';').next().unwrap_or("").trim();
            a == "application/json" || a == "application/*" || a == "*/*"
        });
        if !ok {
            return respond(
                request,
                406,
                Some(error_body("Accept must allow application/json.")),
                &[],
            );
        }
    }
    if request.body_length().is_some_and(|n| n as u64 > MAX_BODY) {
        return respond(
            request,
            413,
            Some(error_body("Request body too large.")),
            &[],
        );
    }
    let mut body = Vec::new();
    if request
        .as_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut body)
        .is_err()
        || body.len() as u64 > MAX_BODY
    {
        return respond(
            request,
            413,
            Some(error_body("Request body too large.")),
            &[],
        );
    }
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return respond(request, 400, Some(parse_error().to_string()), &[]),
    };
    let reply = match &msg {
        Value::Array(batch) if !batch.is_empty() => {
            let replies: Vec<Value> = batch
                .iter()
                .filter_map(|m| server.handle_value(m))
                .collect();
            (!replies.is_empty()).then(|| Value::Array(replies))
        }
        Value::Object(_) => server.handle_value(&msg),
        _ => {
            return respond(request, 400, Some(error_body("Invalid Request")), &[]);
        }
    };
    match reply {
        Some(r) => respond(request, 200, Some(r.to_string()), &[]),
        None => respond(request, 202, None, &[]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Server;
    use std::io::Write;
    use std::net::TcpStream;

    fn fixture_server() -> (tempfile::TempDir, Arc<Server>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("v");
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        std::fs::write(root.join("Note.md"), "hello #tag").unwrap();
        let server = Server::new(vec![("v".into(), root)]).unwrap();
        (dir, Arc::new(server))
    }

    /// A minimal HTTP/1.1 client: returns (status, headers, body).
    fn send(
        addr: SocketAddr,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (u16, String, String) {
        let mut s = TcpStream::connect(addr).unwrap();
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        if !headers.iter().any(|(k, _)| *k == "Host") {
            req.push_str(&format!("Host: {addr}\r\n"));
        }
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(body);
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head.to_string(), body.to_string())
    }

    const JSON: (&str, &str) = ("Content-Type", "application/json");
    const ACCEPT: (&str, &str) = ("Accept", "application/json, text/event-stream");

    #[test]
    fn serves_mcp_over_http() {
        let (_dir, server) = fixture_server();
        let http = serve(server, "127.0.0.1:0", HttpOptions::default()).unwrap();
        let addr = http.local_addr();
        assert!(http.url().ends_with("/mcp"));

        let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
        let (status, head, body) = send(addr, "POST", "/mcp", &[JSON, ACCEPT], init);
        assert_eq!(status, 200);
        assert!(
            head.to_lowercase()
                .contains("content-type: application/json")
        );
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["result"]["protocolVersion"], "2025-06-18");

        let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        let (status, _, body) = send(addr, "POST", "/mcp", &[JSON, ACCEPT], note);
        assert_eq!((status, body.as_str()), (202, ""));

        let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"obsidian_search_vault","arguments":{"vault":"v","query":"tag","mode":"tag"}}}"#;
        let version = ("MCP-Protocol-Version", "2025-06-18");
        let (status, _, body) = send(addr, "POST", "/mcp", &[JSON, ACCEPT, version], call);
        assert_eq!(status, 200);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["result"]["structuredContent"]["data"]["count"], 1);

        // Batches (2025-03-26) answer every request in the batch.
        let batch = format!("[{call},{note}]");
        let (_, _, body) = send(addr, "POST", "/mcp", &[JSON, ACCEPT], &batch);
        assert_eq!(
            serde_json::from_str::<Value>(&body)
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );

        assert_eq!(send(addr, "GET", "/mcp", &[ACCEPT], "").0, 405);
        assert_eq!(send(addr, "POST", "/other", &[JSON], init).0, 404);
        assert_eq!(send(addr, "POST", "/mcp", &[JSON], "{not json").0, 400);
        let bad_version = ("MCP-Protocol-Version", "1999-01-01");
        assert_eq!(
            send(addr, "POST", "/mcp", &[JSON, bad_version], call).0,
            400
        );
        assert_eq!(
            send(addr, "POST", "/mcp", &[("Accept", "text/html")], call).0,
            406
        );
        http.stop();
    }

    #[test]
    fn blocks_dns_rebinding_and_foreign_origins() {
        let (_dir, server) = fixture_server();
        let http = serve(server, "127.0.0.1:0", HttpOptions::default()).unwrap();
        let addr = http.local_addr();
        let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        let evil_host = ("Host", "attacker.example:80");
        assert_eq!(send(addr, "POST", "/mcp", &[JSON, evil_host], ping).0, 403);
        let evil_origin = ("Origin", "https://attacker.example");
        assert_eq!(
            send(addr, "POST", "/mcp", &[JSON, evil_origin], ping).0,
            403
        );
        assert_eq!(
            send(addr, "POST", "/mcp", &[JSON, ("Origin", "null")], ping).0,
            403
        );
        let local_origin = ("Origin", "http://localhost:3000");
        assert_eq!(
            send(addr, "POST", "/mcp", &[JSON, local_origin], ping).0,
            200
        );
        let named_host = ("Host", "localhost:1234");
        assert_eq!(send(addr, "POST", "/mcp", &[JSON, named_host], ping).0, 200);
        http.stop();
    }

    #[test]
    fn requires_the_token_when_set() {
        let (_dir, server) = fixture_server();
        let options = HttpOptions {
            token: Some("s3cret".into()),
            workers: 2,
        };
        let http = serve(server.clone(), "127.0.0.1:0", options).unwrap();
        let addr = http.local_addr();
        let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        let (status, head, _) = send(addr, "POST", "/mcp", &[JSON], ping);
        assert_eq!(status, 401);
        assert!(head.contains("WWW-Authenticate: Bearer"));
        let wrong = ("Authorization", "Bearer nope");
        assert_eq!(send(addr, "POST", "/mcp", &[JSON, wrong], ping).0, 401);
        let right = ("Authorization", "Bearer s3cret");
        assert_eq!(send(addr, "POST", "/mcp", &[JSON, right], ping).0, 200);
        http.stop();

        // Without a token, only loopback addresses are allowed.
        let err = serve(server, "0.0.0.0:0", HttpOptions::default())
            .err()
            .unwrap();
        assert!(err.contains("without a token"));
    }

    #[test]
    fn loopback_host_names() {
        for ok in [
            "localhost",
            "LOCALHOST:80",
            "127.0.0.1:9",
            "[::1]:8080",
            "[::1]",
            "127.0.0.2",
        ] {
            assert!(is_loopback_host(ok), "{ok}");
        }
        for bad in [
            "example.com",
            "localhost.evil.com",
            "10.0.0.1:80",
            "",
            "[::2]",
        ] {
            assert!(!is_loopback_host(bad), "{bad}");
        }
    }
}
