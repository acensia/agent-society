// Only an explicitly configured native transcript may feed a linked two-person DM.
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::{
    fs::File,
    io::{BufRead, BufReader, Seek, SeekFrom},
};

fn message<'a>(item: &'a Value, native: &mut bool) -> Option<&'a str> {
    let p = &item["payload"];
    if item["type"] != "response_item" || p["type"] != "message" {
        return None;
    }
    let body = p["content"][0]["text"].as_str()?;
    if p["role"] == "user" {
        *native = !body.trim_start().starts_with('<')
            && !body.trim_start().starts_with("[Agent Society")
            && p["content"][0]["type"] == "input_text";
        return native.then_some(body);
    }
    if p["role"] == "assistant"
        && p["phase"] == "final_answer"
        && std::mem::take(native)
        && p["content"][0]["type"] == "output_text"
    {
        return Some(body);
    }
    None
}

fn active_path(thread: &str) -> Result<String> {
    let root = std::env::var_os("CODEX_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".codex")
        });
    let state = Connection::open_with_flags(
        root.join("state_5.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    Ok(state.query_row(
        "SELECT rollout_path FROM threads WHERE id=?",
        [thread],
        |r| r.get(0),
    )?)
}

fn switch(
    db: &mut Connection,
    thread: &str,
    room: &str,
    old: &str,
    new: &str,
    offset: u64,
) -> Result<()> {
    let line = BufReader::new(File::open(new)?)
        .lines()
        .next()
        .ok_or_else(|| anyhow::anyhow!("empty rollout"))??;
    let meta: Value = serde_json::from_str(&line)?;
    let p = &meta["payload"];
    let base = &p["history_base"];
    anyhow::ensure!(
        meta["type"] == "session_meta" && p["id"] == thread && base["thread_id"] == thread,
        "unrelated rollout"
    );
    let cutoff = base["end_byte_offset"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("missing branch boundary"))?;
    anyhow::ensure!(
        cutoff <= File::open(old)?.metadata()?.len(),
        "invalid branch boundary"
    );
    let tx = db.transaction()?;
    if tx.execute("UPDATE dm_mirror SET path=?,offset=0,native=0 WHERE room=? AND thread=? AND path=? AND offset=? AND EXISTS(SELECT 1 FROM session_links WHERE thread=? AND room=?)",params![new,room,thread,old,offset,thread,room])?==1{
        tx.execute("DELETE FROM messages WHERE room=? AND id IN (SELECT message FROM mirror_sources WHERE thread=? AND path=? AND start>=?)",params![room,thread,old,cutoff])?;
        tx.execute("DELETE FROM mirror_sources WHERE thread=? AND path=? AND start>=?",params![thread,old,cutoff])?;
    }
    tx.commit()?;
    Ok(())
}

pub fn poll(db: &mut Connection, human: &str, key: &str) -> Result<()> {
    let Some((thread, room, path, offset, mut native, agent)) = db
        .query_row(
            "SELECT d.thread,d.room,d.path,d.offset,d.native,l.agent FROM dm_mirror d
 JOIN session_links l ON l.thread=d.thread AND l.room=d.room
 JOIN direct_rooms r ON r.room=d.room WHERE l.human=?1 AND
 ((r.first=l.agent AND r.second=?1) OR (r.first=?1 AND r.second=l.agent))",
            [human],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u64>(3)?,
                    r.get::<_, bool>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(());
    };
    if let Ok(active) = active_path(&thread) {
        if active != path {
            return switch(db, &thread, &room, &path, &active, offset);
        }
    }
    let mut file = BufReader::new(File::open(&path)?);
    if file.get_ref().metadata()?.len() <= offset {
        return Ok(());
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut end = offset;
    let mut messages = vec![];
    for _ in 0..128 {
        let mut line = String::new();
        let n = file.read_line(&mut line)?;
        if !line.ends_with('\n') {
            break;
        }
        let item: Value = serde_json::from_str(&line)?;
        if let Some(body) = message(&item, &mut native) {
            let sender = if item["payload"]["role"] == "user" {
                human
            } else {
                &agent
            };
            messages.push((
                end,
                sender,
                body.replace(key, "[redacted]"),
                item["timestamp"].as_str().unwrap_or("").to_owned(),
            ));
        }
        end += n as u64;
    }
    let tx = db.transaction()?;
    if tx.execute(
        "UPDATE dm_mirror SET offset=?,native=? WHERE thread=? AND offset=? AND room=? AND path=?
         AND EXISTS(SELECT 1 FROM session_links WHERE thread=dm_mirror.thread AND room=dm_mirror.room AND human=? AND agent=?)",
        params![end,native,thread,offset,room,path,human,agent])?==1 {
        for (start,sender,body,time) in messages{
            if tx.prepare("SELECT 1 FROM mirror_sources WHERE thread=? AND path=? AND start=?")?.exists(params![thread,path,start])?{continue}
            tx.execute("INSERT INTO messages(room,sender,body,sent) VALUES(?,?,?,coalesce(datetime(?),CURRENT_TIMESTAMP))",params![room,sender,body,time])?;
            tx.execute("INSERT INTO mirror_sources VALUES(?,?,?,?)",params![tx.last_insert_rowid(),thread,path,start])?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[test]
fn skip_routed_turns_and_internal_items() {
    use serde_json::json;
    let mut native = false;
    let user = |text: &str| json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}});
    let reply = |phase: &str| json!({"type":"response_item","payload":{"type":"message","role":"assistant","phase":phase,"content":[{"type":"output_text","text":"reply"}]}});
    assert_eq!(
        message(&user("[Agent Society · #bootstrap"), &mut native),
        None
    );
    assert_eq!(message(&reply("final_answer"), &mut native), None);
    assert_eq!(message(&user("안녕"), &mut native), Some("안녕"));
    assert_eq!(message(&reply("commentary"), &mut native), None);
    assert_eq!(message(&reply("final_answer"), &mut native), Some("reply"));
}

#[test]
fn branch_preserves_web_dm_and_shared_prefix() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(society::SCHEMA)?;
    let dir = tempfile::tempdir()?;
    let old = dir.path().join("old");
    let new = dir.path().join("new");
    std::fs::write(&old, "123456789")?;
    std::fs::write(
        &new,
        r#"{"type":"session_meta","payload":{"id":"t","history_base":{"thread_id":"t","end_byte_offset":5}}}"#,
    )?;
    let old = old.to_str().unwrap();
    let new = new.to_str().unwrap();
    db.execute("INSERT INTO dm_mirror VALUES('t','dm',?,9,1)", [old])?;
    db.execute_batch(
        "INSERT INTO session_links VALUES('dm','a','you','t');
 INSERT INTO messages(id,room,body) VALUES(1,'dm','prefix'),(2,'dm','cancelled'),(3,'dm','web');",
    )?;
    db.execute(
        "INSERT INTO mirror_sources VALUES(1,'t',?1,1),(2,'t',?1,5)",
        [old],
    )?;
    switch(&mut db, "t", "dm", old, new, 9)?;
    assert_eq!(
        db.query_row("SELECT group_concat(body) FROM messages", [], |r| r
            .get::<_, String>(0))?,
        "prefix,web"
    );
    assert_eq!(
        db.query_row("SELECT offset+native FROM dm_mirror", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}
