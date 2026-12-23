//! Read-only observer view of the society, scoped to one agent.
//! Everything is filtered by the viewer's current memberships; the caller
//! authenticates the viewer and supplies a read transaction for consistency.
//! Only the listed columns are read: digests, creators, statuses, memory,
//! history, invites, turn tokens and task results never leave the database.
use anyhow::Result;
use rusqlite::{params, Connection, Row, ToSql};
use serde_json::{json, Value};

/// Newest messages returned, across all of the viewer's rooms.
pub const MESSAGE_LIMIT: i64 = 500;

/// Rooms the viewer currently belongs to. `?1` is always the viewer.
const MINE: &str =
    "(SELECT room FROM members WHERE agent=?1 AND room NOT IN (SELECT room FROM archived_rooms))";

pub fn snapshot(db: &Connection, me: &str) -> Result<Value> {
    let rooms = rows(
        db,
        &format!(
            "SELECT r.name, coalesce(r.private,0)<>0,
             (SELECT json_group_array(agent) FROM
                (SELECT agent FROM members WHERE room=r.name ORDER BY agent))
             FROM rooms r WHERE r.name IN {MINE} ORDER BY r.name"
        ),
        params![me],
        |r| {
            Ok(json!({
                "name": r.get::<_, String>(0)?,
                "private": r.get::<_, bool>(1)?,
                "members": serde_json::from_str::<Value>(&r.get::<_, String>(2)?)?,
            }))
        },
    )?;

    // Senders are "visible" only through the messages actually returned, so
    // the agent list can never reveal more than the message list does.
    let agents = rows(
        db,
        &format!(
            "SELECT name,harness,a.role,coalesce(p.display,a.name),coalesce(p.role,a.role,'Agent') FROM agents a LEFT JOIN profiles p ON p.agent=a.name WHERE
             name IN (SELECT agent FROM agent_owners WHERE owner=?1 UNION SELECT agent FROM agent_participants WHERE human=?1)
             OR name IN (SELECT agent FROM members WHERE room IN {MINE})
             OR name IN (SELECT sender FROM (SELECT sender FROM messages
                WHERE room IN {MINE} ORDER BY id DESC LIMIT ?2))
             ORDER BY name"
        ),
        params![me, MESSAGE_LIMIT],
        |r| {
            Ok(json!({
                "name": r.get::<_, String>(0)?,
                "display": r.get::<_,String>(3)?,
                "title": r.get::<_,String>(4)?,
                "harness": r.get::<_, Option<String>>(1)?,
                "role": r.get::<_, Option<String>>(2)?,
            }))
        },
    )?;

    let messages = rows(
        db,
        &format!(
            "SELECT id,room,sender,body,sent FROM (SELECT id,room,sender,body,sent
             FROM messages WHERE room IN {MINE} ORDER BY id DESC LIMIT ?2)
             ORDER BY id"
        ),
        params![me, MESSAGE_LIMIT],
        |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "room": r.get::<_, Option<String>>(1)?,
                "sender": r.get::<_, Option<String>>(2)?,
                "body": r.get::<_, Option<String>>(3)?,
                "sent": r.get::<_, Option<String>>(4)?,
            }))
        },
    )?;

    // Same state rule as the board: a prerequisite counts once it has a result,
    // whichever room it lives in. Only its completion is consulted, not its text.
    let tasks = rows(
        db,
        &format!(
            "SELECT t.id,t.room,t.description,t.assignee,
             CASE WHEN t.result IS NOT NULL THEN 'done'
                  WHEN t.assignee IS NOT NULL THEN 'active'
                  WHEN count(p.id)>count(p.result) THEN 'blocked' ELSE 'ready' END
             FROM tasks t LEFT JOIN dependencies d ON t.id=d.task
             LEFT JOIN tasks p ON p.id=d.prerequisite
             WHERE t.room IN {MINE} GROUP BY t.id ORDER BY t.id"
        ),
        params![me],
        |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "room": r.get::<_, String>(1)?,
                "description": r.get::<_, String>(2)?,
                "assignee": r.get::<_, Option<String>>(3)?,
                "state": r.get::<_, String>(4)?,
            }))
        },
    )?;

    Ok(json!({
        "viewer": me,
        "rooms": rooms,
        "agents": agents,
        "messages": messages,
        "tasks": tasks,
    }))
}

fn rows(
    db: &Connection,
    sql: &str,
    args: &[&dyn ToSql],
    map: impl Fn(&Row<'_>) -> Result<Value>,
) -> Result<Value> {
    let mut stmt = db.prepare(sql)?;
    let mut query = stmt.query(args)?;
    let mut out = Vec::new();
    while let Some(r) = query.next()? {
        out.push(map(r)?);
    }
    Ok(Value::Array(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db
    }

    fn agent(db: &Connection, name: &str) {
        db.execute(
            "INSERT INTO agents VALUES(?1,?2,'mock',?3,'worker',?4)",
            params![
                name,
                format!("DIGEST-{name}"),
                format!("CREATOR-{name}"),
                format!("STATUS-{name}")
            ],
        )
        .unwrap();
    }

    fn room(db: &Connection, name: &str, private: bool, members: &[&str]) {
        db.execute(
            "INSERT INTO rooms VALUES(?,'owner',?)",
            params![name, private],
        )
        .unwrap();
        for member in members {
            db.execute("INSERT INTO members VALUES(?,?)", params![name, member])
                .unwrap();
        }
    }

    fn say(db: &Connection, room: &str, sender: &str, body: &str) {
        db.execute(
            "INSERT INTO messages(room,sender,body) VALUES(?,?,?)",
            params![room, sender, body],
        )
        .unwrap();
    }

    fn task(db: &Connection, room: &str, description: &str) -> i64 {
        db.execute(
            "INSERT INTO tasks(room,description,author) VALUES(?,?,'owner')",
            params![room, description],
        )
        .unwrap();
        db.last_insert_rowid()
    }

    fn names(list: &Value) -> Vec<&str> {
        let list = list.as_array().unwrap();
        list.iter().map(|v| v["name"].as_str().unwrap()).collect()
    }

    #[test]
    fn viewer_sees_only_joined_rooms_and_no_secrets() {
        let db = db();
        for name in ["alice", "bob", "carol", "dave", "erin"] {
            agent(&db, name);
        }
        room(&db, "den", true, &["alice", "bob"]);
        room(&db, "open", false, &["alice"]);
        room(&db, "plaza", false, &["dave"]); // public, but alice never joined
        room(&db, "vault", true, &["carol", "dave"]);

        say(&db, "den", "bob", "den-hello");
        say(&db, "open", "erin", "erin-was-here"); // erin has since left
        say(&db, "plaza", "dave", "PLAZA-TALK");
        say(&db, "vault", "carol", "VAULT-TALK");

        let done = task(&db, "den", "den-task");
        db.execute(
            "UPDATE tasks SET assignee='bob',result='RESULT-TEXT' WHERE id=?",
            [done],
        )
        .unwrap();
        let hidden = task(&db, "vault", "VAULT-TASK");
        db.execute("INSERT INTO turns VALUES(?,'TURN-TOKEN')", params![hidden])
            .unwrap();
        db.execute("INSERT INTO invites VALUES('vault','alice')", [])
            .unwrap();
        db.execute("INSERT INTO memory VALUES('alice','k','MEMORY-VALUE')", [])
            .unwrap();
        db.execute(
            "INSERT INTO history(agent,event,detail) VALUES('alice','e','HISTORY-DETAIL')",
            [],
        )
        .unwrap();

        let view = snapshot(&db, "alice").unwrap();
        assert_eq!(view["viewer"], "alice");
        assert_eq!(names(&view["rooms"]), ["den", "open"]);
        assert_eq!(view["rooms"][0]["private"], true);
        assert_eq!(view["rooms"][0]["members"], json!(["alice", "bob"]));
        assert_eq!(view["rooms"][1]["private"], false);
        // bob is a co-member; erin is only visible as a sender; carol and dave are neither.
        assert_eq!(names(&view["agents"]), ["alice", "bob", "erin"]);
        assert_eq!(
            view["agents"][0],
            json!({"name":"alice","harness":"mock","role":"worker","display":"alice","title":"worker"})
        );
        let bodies: Vec<_> = view["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["body"].as_str().unwrap())
            .collect();
        assert_eq!(bodies, ["den-hello", "erin-was-here"]);
        assert_eq!(
            view["tasks"],
            json!([{"id":done,"room":"den","description":"den-task",
                    "assignee":"bob","state":"done"}])
        );

        let text = view.to_string();
        for secret in [
            "DIGEST",
            "CREATOR",
            "STATUS",
            "RESULT-TEXT",
            "TURN-TOKEN",
            "MEMORY-VALUE",
            "HISTORY-DETAIL",
            "VAULT",
            "PLAZA",
            "vault",
            "plaza",
            "carol",
            "dave",
        ] {
            assert!(!text.contains(secret), "leaked {secret}: {text}");
        }

        // The same database from the other side, and from nobody's side.
        let other = snapshot(&db, "carol").unwrap();
        assert_eq!(names(&other["rooms"]), ["vault"]);
        assert_eq!(names(&other["agents"]), ["carol", "dave"]);
        let other = other.to_string();
        assert!(!other.contains("den-") && !other.contains("alice") && !other.contains("bob"));
        assert_eq!(
            snapshot(&db, "stranger").unwrap(),
            json!({"viewer":"stranger","rooms":[],"agents":[],"messages":[],"tasks":[]})
        );
    }

    #[test]
    fn newest_messages_ascend_and_task_states_follow_the_board() {
        let db = db();
        agent(&db, "alice");
        agent(&db, "ghost");
        room(&db, "open", false, &["alice"]);
        say(&db, "open", "ghost", "too old to show");
        for n in 0..MESSAGE_LIMIT + 5 {
            say(&db, "open", "alice", &format!("m{n}"));
        }

        let first = task(&db, "open", "first");
        let blocked = task(&db, "open", "needs first");
        db.execute("INSERT INTO dependencies VALUES(?,?)", [blocked, first])
            .unwrap();
        let active = task(&db, "open", "claimed");
        db.execute("UPDATE tasks SET assignee='alice' WHERE id=?", [active])
            .unwrap();

        let view = snapshot(&db, "alice").unwrap();
        let ids: Vec<i64> = view["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect();
        assert_eq!(ids.len() as i64, MESSAGE_LIMIT);
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(*ids.last().unwrap(), MESSAGE_LIMIT + 6);
        assert_eq!(view["messages"][0]["body"], "m5");
        assert!(view["messages"][0]["sent"].is_string());
        // A sender whose messages fell outside the window is no longer visible.
        assert_eq!(names(&view["agents"]), ["alice"]);

        let states = |view: &Value| -> Vec<String> {
            let tasks = view["tasks"].as_array().unwrap();
            tasks
                .iter()
                .map(|t| t["state"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(states(&view), ["ready", "blocked", "active"]);
        db.execute(
            "UPDATE tasks SET assignee='alice',result='ok' WHERE id=?",
            [first],
        )
        .unwrap();
        assert_eq!(
            states(&snapshot(&db, "alice").unwrap()),
            ["done", "ready", "active"]
        );
    }
}
