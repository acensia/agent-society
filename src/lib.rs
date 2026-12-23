//! Shared work for trusted local harnesses. The caller authenticates the agent.
//! Each operation runs inside the caller's transaction.
use anyhow::{ensure, Result};
use rusqlite::{params, Transaction};
use serde_json::{json, Value};

pub const SCHEMA: &str = include_str!("schema.sql");

pub enum Work<'a> {
    Add(&'a str, &'a [i64]),
    Board,
    Claim(Option<i64>),
    Release(i64),
    Finish(i64, &'a str),
}

pub fn collaborate(tx: &Transaction, room: &str, agent: &str, work: Work<'_>) -> Result<Value> {
    ensure!(
        tx.prepare("SELECT 1 FROM members WHERE room=? AND agent=?")?
            .exists([room, agent])?,
        "join first"
    );
    let (id, event) = match work {
        Work::Board => return board(tx, room),
        Work::Add(description, deps) => {
            ensure!(!description.trim().is_empty(), "empty task");
            // Edges only point to existing tasks, preventing cycles.
            for dep in deps {
                ensure!(
                    tx.prepare("SELECT 1 FROM tasks WHERE room=? AND id=?")?
                        .exists(params![room, dep])?,
                    "unknown prerequisite"
                );
            }
            tx.execute(
                "INSERT INTO tasks(room,description,author) VALUES(?,?,?)",
                [room, description, agent],
            )?;
            let id = tx.last_insert_rowid();
            for dep in deps {
                tx.execute(
                    "INSERT OR IGNORE INTO dependencies VALUES(?,?)",
                    params![id, dep],
                )?;
            }
            (id, format!("added task #{id}: {description}"))
        }
        Work::Claim(wanted) => {
            let id: i64 = tx
                .query_row(
                    "UPDATE tasks SET assignee=?1 WHERE id=(
                SELECT t.id FROM tasks t WHERE t.room=?2 AND (?3 IS NULL OR t.id=?3)
                AND t.assignee IS NULL AND t.result IS NULL AND NOT EXISTS (
                    SELECT 1 FROM dependencies d JOIN tasks p ON p.id=d.prerequisite
                    WHERE d.task=t.id AND p.result IS NULL)
                ORDER BY t.id LIMIT 1) RETURNING id",
                    params![agent, room, wanted],
                    |r| r.get(0),
                )
                .map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => {
                        anyhow::anyhow!("no matching ready task")
                    }
                    other => other.into(),
                })?;
            (id, format!("claimed task #{id}"))
        }
        Work::Release(id) => {
            ensure!(tx.execute("UPDATE tasks SET assignee=NULL WHERE room=? AND id=? AND assignee=? AND result IS NULL",params![room,id,agent])?==1,"not your active task");
            (id, format!("released task #{id}"))
        }
        Work::Finish(id, result) => {
            ensure!(!result.trim().is_empty(), "empty result");
            ensure!(tx.execute("UPDATE tasks SET result=? WHERE room=? AND id=? AND assignee=? AND result IS NULL",params![result,room,id,agent])?==1,"not your active task");
            (id, format!("completed task #{id}: {result}"))
        }
    };
    tx.execute(
        "INSERT INTO messages(room,sender,body) VALUES(?,?,?)",
        [room, agent, &event],
    )?;
    tx.execute(
        "INSERT INTO history(agent,event,detail) VALUES(?,'task',?)",
        [agent, &json!([room, event]).to_string()],
    )?;
    Ok(json!({"id":id,"event":event}))
}

fn board(tx: &Transaction, room: &str) -> Result<Value> {
    let mut stmt = tx.prepare(
        "SELECT t.id,t.description,t.author,t.assignee,t.result,
        CASE WHEN t.result IS NOT NULL THEN 'done'
             WHEN t.assignee IS NOT NULL THEN 'active'
             WHEN count(p.id)>count(p.result) THEN 'blocked' ELSE 'ready' END,
        coalesce(json_group_array(p.id) FILTER (WHERE p.id IS NOT NULL),'[]')
        FROM tasks t LEFT JOIN dependencies d ON t.id=d.task
        LEFT JOIN tasks p ON p.id=d.prerequisite WHERE t.room=? GROUP BY t.id ORDER BY t.id",
    )?;
    let mut query = stmt.query([room])?;
    let mut tasks = Vec::new();
    while let Some(r) = query.next()? {
        tasks.push(
            json!({"id":r.get::<_,i64>(0)?,"description":r.get::<_,String>(1)?,
            "author":r.get::<_,String>(2)?,"assignee":r.get::<_,Option<String>>(3)?,
            "result":r.get::<_,Option<String>>(4)?,"state":r.get::<_,String>(5)?,
            "requires":serde_json::from_str::<Value>(&r.get::<_,String>(6)?)?}),
        );
    }
    Ok(Value::Array(tasks))
}
