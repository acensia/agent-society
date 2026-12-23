use anyhow::{ensure, Result};
use rusqlite::{Connection, Transaction};
use serde_json::{json, Value};

pub fn allowed(db: &Connection, a: &str, b: &str) -> Result<bool> {
    Ok(!db
        .prepare(
            "SELECT 1 FROM denied_pairs WHERE (human=?1 AND agent=?2) OR (human=?2 AND agent=?1)",
        )?
        .exists([a, b])?)
}

pub fn editor(db: &Connection, human: &str, agent: &str) -> Result<bool> {
    Ok(!db
        .prepare("SELECT 1 FROM agent_owners WHERE agent=? AND owner<>?")?
        .exists([agent, human])?)
}

pub fn change(tx: &Transaction, me: &str, agent: &str, human: &str, grant: bool) -> Result<()> {
    ensure!(
        tx.prepare("SELECT 1 FROM agent_owners WHERE agent=? AND owner=?")?
            .exists([agent, me])?,
        "only the owner can manage participants"
    );
    ensure!(
        human != me
            && tx
                .prepare("SELECT 1 FROM agents WHERE name=? AND harness='human'")?
                .exists([human])?,
        "select another registered human"
    );
    if grant {
        tx.execute(
            "INSERT OR IGNORE INTO agent_participants VALUES(?,?)",
            [agent, human],
        )?;
        tx.execute("INSERT OR IGNORE INTO members SELECT room,?2 FROM direct_rooms WHERE (first=?1 AND second=?2) OR (first=?2 AND second=?1)",[agent,human])?;
    } else {
        ensure!(!tx.prepare("SELECT 1 FROM members a JOIN members h USING(room) WHERE a.agent=? AND h.agent=? AND room NOT IN (SELECT room FROM direct_rooms) AND room NOT IN (SELECT room FROM archived_rooms)")?.exists([agent,human])?,"leave shared channels before revoking access");
        tx.execute(
            "DELETE FROM agent_participants WHERE agent=? AND human=?",
            [agent, human],
        )?;
        tx.execute("DELETE FROM members WHERE agent=?2 AND room IN (SELECT room FROM direct_rooms WHERE (first=?1 AND second=?2) OR (first=?2 AND second=?1))",[agent,human])?;
    }
    Ok(())
}

pub fn annotate(db: &Connection, me: &str, data: &mut Value) -> Result<()> {
    let Some(agents) = data["agents"].as_array_mut() else {
        return Ok(());
    };
    for a in agents {
        let Some(name) = a["name"].as_str().map(str::to_owned) else {
            continue;
        };
        let owners = db
            .prepare("SELECT owner FROM agent_owners WHERE agent=?")?
            .query_map([&name], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if let Some(owner) = owners.first() {
            a["owner"] = json!(owner);
            if owner == me {
                a["participants"] = json!(db
                    .prepare("SELECT human FROM agent_participants WHERE agent=? ORDER BY human")?
                    .query_map([&name], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?);
            }
        }
    }
    Ok(())
}

#[test]
fn owner_participant_and_peer_boundaries() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(society::SCHEMA)?;
    db.execute_batch("INSERT INTO agents(name,harness) VALUES('alice','human'),('bob','human');
 INSERT INTO agents(name,harness,creator) VALUES('atlas','codex','alice'),('iris','claude','atlas');")?;
    let tx = db.transaction()?;
    assert!(allowed(&tx, "alice", "atlas")?);
    assert!(allowed(&tx, "atlas", "iris")?);
    assert!(!allowed(&tx, "bob", "iris")?);
    assert!(crate::chat::direct(&tx, "bob", "atlas").is_err());
    assert!(change(&tx, "bob", "atlas", "bob", true).is_err());
    change(&tx, "alice", "atlas", "bob", true)?;
    assert!(!editor(&tx, "bob", "atlas")?);
    let room = crate::chat::direct(&tx, "bob", "atlas")?;
    assert!(tx
        .execute("INSERT INTO members VALUES(?,'iris')", [&room])
        .is_err());
    change(&tx, "alice", "atlas", "bob", false)?;
    assert!(!tx
        .prepare("SELECT 1 FROM members WHERE room=? AND agent='bob'")?
        .exists([&room])?);
    assert!(crate::chat::direct(&tx, "bob", "atlas").is_err());
    change(&tx, "alice", "atlas", "bob", true)?;
    assert_eq!(crate::chat::direct(&tx, "bob", "atlas")?, room);
    Ok(())
}

// Read-only pair inspection. Never grant the observer membership or include these
// messages in the general snapshot, prompts or live feed.
pub fn conversation(db: &Connection, me: &str, a: &str, b: &str, before: i64) -> Result<Value> {
    ensure!(
        a != b
            && db
                .prepare("SELECT 1 FROM agents WHERE name=? AND harness='human'")?
                .exists([me])?,
        "invalid viewer"
    );
    for name in [a, b] {
        ensure!(db.prepare("SELECT 1 FROM agent_owners o JOIN agents a ON a.name=o.agent WHERE o.agent=? AND o.owner=? AND a.harness<>'human'")?.exists([name,me])?,"both agents must be yours");
    }
    let (first, second) = if a < b { (a, b) } else { (b, a) };
    let mut stmt=db.prepare("SELECT m.id,m.sender,m.body,m.sent FROM direct_rooms d JOIN messages m ON m.room=d.room WHERE d.first=?1 AND d.second=?2 AND m.sender IN (?1,?2) AND m.id<?3 ORDER BY m.id DESC LIMIT 51")?;
    let mut rows=stmt.query_map(rusqlite::params![first,second,before],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"sender":r.get::<_,String>(1)?,"body":r.get::<_,String>(2)?,"sent":r.get::<_,String>(3)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let more = rows.len() > 50;
    rows.truncate(50);
    rows.reverse();
    Ok(json!({"messages":rows,"more":more}))
}

#[test]
fn conversation_requires_both_owners_and_excludes_human_dms() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(society::SCHEMA)?;
    db.execute_batch("INSERT INTO agents(name,harness) VALUES('owner','human'),('guest','human');
 INSERT INTO agents(name,harness,creator) VALUES('a','codex','owner'),('b','claude','owner'),('c','codex','guest');")?;
    let tx = db.transaction()?;
    change(&tx, "owner", "a", "guest", true)?;
    change(&tx, "owner", "b", "guest", true)?;
    crate::chat::dm(&tx, "a", "b", "pair", false)?;
    crate::chat::dm(&tx, "owner", "a", "private", false)?;
    let page = conversation(&tx, "owner", "b", "a", i64::MAX)?;
    assert_eq!(page["messages"].as_array().unwrap().len(), 1);
    assert_eq!(page["messages"][0]["body"], "pair");
    assert!(conversation(&tx, "guest", "a", "b", i64::MAX).is_err());
    assert!(conversation(&tx, "owner", "a", "c", i64::MAX).is_err());
    assert!(conversation(&tx, "owner", "a", "owner", i64::MAX).is_err());
    Ok(())
}
