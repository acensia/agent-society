// Transient public output only. A stream is scoped to one authorized room.
use anyhow::{ensure, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Write,
    net::TcpStream,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{LazyLock, Mutex},
    thread,
    time::Duration,
};

type Streams = HashMap<(String, String), String>;
static LIVE: LazyLock<Mutex<Streams>> = LazyLock::new(Default::default);
pub fn set(room: &str, agent: &str, text: &str) {
    let mut map = LIVE.lock().unwrap();
    let k = (room.to_owned(), agent.to_owned());
    if text.is_empty() {
        map.remove(&k);
    } else if text.len() < 131072 {
        map.insert(k, text.into());
    }
}

pub fn serve(mut socket: TcpStream, path: PathBuf, me: String, room: String) {
    thread::spawn(move || -> Result<()> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut member = db.prepare("SELECT 1 FROM members WHERE room=? AND agent=?")?;
        ensure!(member.exists([&room, &me])?, "not a member");
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
        let mut last = String::new();
        for n in 0..600 {
            let data: Vec<_> = LIVE
                .lock()
                .unwrap()
                .iter()
                .filter(|((r, _), _)| r == &room)
                .map(|((_, a), s)| json!({"agent":a,"text":s}))
                .collect();
            let next = json!(data).to_string();
            if next != last || n % 100 == 0 {
                ensure!(member.exists([&room, &me])?, "not a member");
                write!(socket, "data: {next}\n\n")?;
                last = next;
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    });
}

pub fn start(db: &Connection, me: &str, key: &str) -> Result<()> {
    let mut stmt=db.prepare("SELECT d.thread,d.room,l.agent,d.native FROM dm_mirror d JOIN session_links l USING(thread,room) JOIN direct_rooms r USING(room) WHERE l.human=? AND ((r.first=l.agent AND r.second=l.human) OR (r.second=l.agent AND r.first=l.human))")?;
    for row in stmt.query_map([me], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, bool>(3)?,
        ))
    })? {
        let (id, room, agent, mut native) = row?;
        let secret = key.to_owned();
        thread::spawn(move || loop {
            let _ = listen(&id, &room, &agent, &secret, native);
            native = false;
            set(&room, &agent, "");
            thread::sleep(Duration::from_secs(5));
        });
    }
    Ok(())
}

fn listen(id: &str, room: &str, agent: &str, key: &str, mut allowed: bool) -> Result<()> {
    let stream = UnixStream::connect(
        PathBuf::from(std::env::var("HOME")?)
            .join(".codex/app-server-control/app-server-control.sock"),
    )?;
    let (mut ws, _) = tungstenite::client("ws://localhost/", stream)?;
    let mut output = String::new();
    let mut item = String::new();

    ws.send(json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"society","version":"1"},"capabilities":{"experimentalApi":true}}}).to_string().into())?;
    loop {
        let frame = ws.read()?;
        if !frame.is_text() {
            continue;
        }
        let e: Value = serde_json::from_str(frame.to_text()?)?;
        let p = &e["params"];
        if e["id"] == 1 {
            ws.send(
                json!({"id":2,"method":"thread/loaded/list","params":{}})
                    .to_string()
                    .into(),
            )?;
        } else if e["id"] == 2 {
            ensure!(
                e["result"]["data"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v == id)),
                "session inactive"
            );
            ws.send(json!({"id":3,"method":"thread/resume","params":{"threadId":id,"excludeTurns":true}}).to_string().into())?;
        } else if e["id"] == 3 {
            ensure!(e["error"].is_null(), "attach failed");
        }
        if p["threadId"] != id {
            continue;
        }
        match e["method"].as_str().unwrap_or_default() {
            "turn/started" | "turn/completed" => {
                allowed = false;
                output.clear();
                set(room, agent, "");
            }
            "item/started" if p["item"]["type"] == "userMessage" => {
                let text = p["item"]["content"][0]["text"].as_str().unwrap_or("");
                allowed = !text.starts_with("[Agent Society")
                    || text.starts_with(&format!("[Agent Society · #{room} ·"));
            }
            "item/started" if allowed && p["item"]["type"] == "commandExecution" => {
                set(room, agent, "도구 실행 중…")
            }
            "item/agentMessage/delta" if allowed => {
                let Some(i) = p["itemId"].as_str() else {
                    continue;
                };
                if item != i {
                    output.clear();
                    item = i.into();
                }
                if output.len() < 131072 {
                    output.push_str(p["delta"].as_str().unwrap_or(""));
                }
                set(room, agent, &output.replace(key, "[redacted]"));
            }
            _ => {}
        }
    }
}

pub fn claude(e: &Value, text: &mut String) {
    let event = &e["event"];
    if e["type"] != "stream_event" {
        return;
    }
    match event["type"].as_str() {
        Some("content_block_start") if event["content_block"]["type"] == "tool_use" => {
            *text = "도구 실행 중…".into()
        }
        Some("content_block_start") if event["content_block"]["type"] == "text" => text.clear(),
        Some("content_block_delta")
            if event["delta"]["type"] == "text_delta" && text.len() < 131072 =>
        {
            text.push_str(event["delta"]["text"].as_str().unwrap_or(""))
        }
        _ => {}
    }
}

#[test]
fn claude_only_exposes_public_text() {
    let mut text = String::new();
    for kind in ["thinking_delta", "input_json_delta", "text_delta"] {
        claude(
            &json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":kind,"text":"hello"}}}),
            &mut text,
        );
    }
    assert_eq!(text, "hello");
}
