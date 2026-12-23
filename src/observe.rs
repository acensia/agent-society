//! Loopback dashboard with optional human chat. The fragment stays out of HTTP request logs.
use anyhow::{ensure, Result};
use rusqlite::Connection;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};

pub fn serve(
    db: &mut Connection,
    me: &str,
    port: u16,
    chat: Option<crate::chat::Chat>,
) -> Result<Value> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let host = listener.local_addr()?.to_string();
    let key = chat
        .as_ref()
        .map(|c| c.key.clone())
        .unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));
    if chat.is_none() {
        db.pragma_update(None, "query_only", true)?;
    }
    println!("http://{host}/#{key}");
    std::io::stdout().flush()?;
    for stream in listener.incoming() {
        if let Err(error) = respond(stream?, db, me, &host, &key, chat.as_ref()) {
            eprintln!("Observer request: {error}");
        }
    }
    unreachable!()
}

fn respond(
    mut stream: TcpStream,
    db: &mut Connection,
    me: &str,
    host: &str,
    key: &str,
    chat: Option<&crate::chat::Chat>,
) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut reader = BufReader::new((&stream).take(65536));
    let mut request = String::new();
    if reader.read_line(&mut request)? == 0 {
        return Ok(());
    }
    let request = request.trim_end();
    let (mut auth, mut json) = (false, false);
    let mut length = None;
    let mut authority = None;
    let mut source = None;
    let mut login = None;
    loop {
        let mut line = String::new();
        ensure!(reader.read_line(&mut line)? > 0, "incomplete request");
        if line == "\r\n" {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| anyhow::anyhow!("invalid header"))?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "host" => ensure!(
                authority.replace(value.to_owned()).is_none(),
                "duplicate host"
            ),
            "tailscale-user-login" => {
                ensure!(login.replace(value.to_owned()).is_none(), "duplicate login")
            }
            "authorization" => auth = value == format!("Bearer {key}"),
            "origin" => ensure!(
                source.replace(value.to_owned()).is_none(),
                "duplicate origin"
            ),
            "content-type" => json = value == "application/json",
            "content-length" => {
                ensure!(length.is_none(), "duplicate length");
                length = Some(value.parse::<usize>()?);
            }
            "transfer-encoding" => anyhow::bail!("unsupported encoding"),
            _ => {}
        }
    }
    let remote = chat.and_then(|_| std::env::var("SOCIETY_SERVE").ok());
    let expected = expected_origin(
        host,
        authority.as_deref(),
        login.as_deref(),
        remote.as_deref(),
    )?;
    let origin = source.as_ref() == Some(&expected);
    if auth && chat.is_some() {
        if let Some(room) = request
            .strip_prefix("GET /events/")
            .and_then(|r| r.strip_suffix(" HTTP/1.1"))
        {
            crate::live::serve(stream, db.path().unwrap().into(), me.into(), room.into());
            return Ok(());
        }
    }
    let nonce = format!("{:032x}", rand::random::<u128>());
    let (status, mime, body) = match request {
        "GET / HTTP/1.1" => (
            "200 OK",
            "text/html",
            include_str!("observer.html")
                .replace("<script>", &format!("<script nonce=\"{nonce}\">"))
                .replace("/*vendor*/", include_str!("vendor/markdown-it.min.js")),
        ),
        "GET /snapshot HTTP/1.1" if auth => {
            let tx = db.transaction()?;
            let mut data = crate::snapshot::snapshot(&tx, me)?;
            if let Some(c) = chat {
                crate::chat::annotate(&tx, c, me, &mut data)?;
            }
            tx.commit()?;
            ("200 OK", "application/json", data.to_string())
        }
        "POST /messages HTTP/1.1"
        | "POST /edge HTTP/1.1"
        | "POST /access HTTP/1.1"
        | "POST /direct HTTP/1.1"
        | "POST /channel HTTP/1.1"
        | "POST /invite HTTP/1.1"
        | "POST /policy HTTP/1.1"
        | "POST /share HTTP/1.1"
            if auth && origin && json && chat.is_some() =>
        {
            let n = length.unwrap_or(0);
            ensure!((1..=49152).contains(&n), "bad request size");
            let mut bytes = vec![0; n];
            reader.read_exact(&mut bytes)?;
            let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let chat = chat.unwrap();
            let result = if request == "POST /messages HTTP/1.1" {
                crate::chat::post(db, chat, me, &value)
            } else {
                crate::chat::channels(db, chat, me, request, &value)
            };
            match result {
                Ok(result) => ("200 OK", "application/json", result.to_string()),
                Err(e) => (
                    "400 Bad Request",
                    "application/json",
                    serde_json::json!({"error":e.to_string()}).to_string(),
                ),
            }
        }
        _ => ("404 Not Found", "text/plain", "Not found".to_owned()),
    };
    write!(stream,"HTTP/1.1 {status}\r\nContent-Type: {mime}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'\r\nConnection: close\r\n\r\n{body}",body.len())?;
    Ok(())
}

fn expected_origin(
    local: &str,
    host: Option<&str>,
    login: Option<&str>,
    config: Option<&str>,
) -> Result<String> {
    if host == Some(local) && login.is_none() {
        return Ok(format!("http://{local}"));
    }
    let (domain, owner) = config
        .and_then(|s| s.split_once(' '))
        .ok_or_else(|| anyhow::anyhow!("remote access disabled"))?;
    ensure!(
        domain.ends_with(".ts.net")
            && host == Some(domain)
            && !owner.is_empty()
            && login == Some(owner),
        "invalid remote identity"
    );
    Ok(format!("https://{domain}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn serve_requires_exact_device_and_owner() {
        let local = "127.0.0.1:42818";
        let config = Some("mac.example.ts.net me");
        let host = Some("mac.example.ts.net");
        assert_eq!(
            expected_origin(local, host, Some("me"), config).unwrap(),
            "https://mac.example.ts.net"
        );
        assert!(expected_origin(local, host, None, config).is_err());
        assert!(expected_origin(local, host, Some("other"), config).is_err());
        assert!(expected_origin(local, host, Some("me"), None).is_err());
        assert!(expected_origin(local, Some(local), Some("me"), config).is_err());
        assert!(expected_origin(local, Some("other.ts.net"), Some("me"), config).is_err());
    }
}
