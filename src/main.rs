mod access;
mod chat;
mod live;
mod mentions;
mod mirror;
mod observe;
mod snapshot;
mod spawn;
use society::{collaborate, Work};

use anyhow::{ensure, Context, Result};
use clap::{Args, Parser, Subcommand};
use rusqlite::{params, types::ValueRef, Connection, Params, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

#[derive(Parser)]
#[command(about = "Local collaboration channel for shell-capable agents")]
struct Cli {
    #[arg(long)]
    home: Option<PathBuf>,
    #[arg(long)]
    identity: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Cursor {
    #[arg(long, default_value_t = 0)]
    after: i64,
    #[arg(long, default_value_t = 0.0)]
    wait: f64,
}

#[derive(Subcommand)]
enum Command {
    Register {
        name: String,
        harness: String,
    },
    Agents,
    Task {
        room: String,
        description: String,
        #[arg(long, value_delimiter = ',')]
        requires: Vec<i64>,
    },
    Board {
        room: String,
    },
    Claim {
        room: String,
        id: Option<i64>,
    },
    Release {
        room: String,
        id: i64,
    },
    Finish {
        room: String,
        id: i64,
        result: String,
    },
    /// Run one ready task using the current identity's harness.
    Turn {
        room: String,
        id: i64,
    },
    /// Follow an explicit task list and run each ready task once.
    Queue {
        room: String,
        #[arg(required = true)]
        ids: Vec<i64>,
        /// Maximum idle seconds between tasks.
        #[arg(long, default_value_t = 300)]
        wait: u64,
    },
    /// Observe rooms joined by the current identity over loopback.
    Observe {
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
    /// Serve interactive chat as a human, with explicitly authorized peer identities.
    Chat {
        #[arg(long, default_value_t = 42818)]
        port: u16,
        #[arg(long, required = true)]
        peer: Vec<PathBuf>,
    },
    /// Give this identity a public display name and a job title.
    Profile {
        display: String,
        role: String,
    },
    /// Bind this Codex identity to a human in one room.
    Link {
        room: String,
        human: String,
        thread: String,
    },
    /// Publish one reply to a question routed to this Codex thread.
    Answer {
        job: i64,
        body: String,
    },
    /// Send a private message. --reply requests one response from a connected agent.
    Dm {
        peer: String,
        body: String,
        #[arg(long)]
        reply: bool,
    },
    Spawn(spawn::Launch),
    /// Grant or revoke a registered human’s communication access.
    Access {
        agent: String,
        human: String,
        #[arg(long)]
        revoke: bool,
    },
    Rooms,
    Create {
        room: String,
        #[arg(long)]
        private: bool,
        #[arg(long)]
        parent: Option<String>,
    },
    Invite {
        room: String,
        name: String,
    },
    Share {
        room: String,
        id: i64,
    },
    Join {
        room: String,
    },
    Leave {
        room: String,
    },
    Members {
        room: String,
    },
    Send {
        room: String,
        text: String,
    },
    Read {
        room: String,
        #[command(flatten)]
        cursor: Cursor,
    },
    History(Cursor),
    Remember {
        key: String,
        value: String,
    },
    Recall,
    #[command(hide = true)]
    Worker {
        name: String,
    },
}

fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

fn log(db: &Connection, me: &str, event: &str, detail: &str) -> Result<()> {
    db.execute(
        "INSERT INTO history(agent,event,detail) VALUES(?,?,?)",
        [me, event, detail],
    )?;
    Ok(())
}

fn register(
    db: &Connection,
    path: &Path,
    name: &str,
    harness: &str,
    creator: Option<&str>,
    role: &str,
) -> Result<()> {
    let token =
        format!("{:032x}", rand::random::<u128>()) + &format!("{:032x}", rand::random::<u128>());
    let status = if creator.is_some() {
        "starting"
    } else {
        "external"
    };
    db.execute(
        "INSERT INTO agents VALUES(?,?,?,?,?,?)",
        params![name, digest(&token), harness, creator, role, status],
    )?;
    log(db, name, "registered", harness)?;
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)?
        .write_all(token.as_bytes())?;
    Ok(())
}

fn rows(db: &Connection, sql: &str, args: impl Params) -> Result<Value> {
    let mut stmt = db.prepare(sql)?;
    let mut query = stmt.query(args)?;
    let mut result = Vec::new();
    while let Some(row) = query.next()? {
        let mut obj = json!({});
        for (i, name) in row.as_ref().column_names().iter().enumerate() {
            obj[*name] = match row.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => json!(n),
                ValueRef::Text(s) => json!(std::str::from_utf8(s)?),
                _ => anyhow::bail!("unexpected column type"),
            };
        }
        result.push(obj);
    }
    Ok(Value::Array(result))
}

fn execute(db: &rusqlite::Transaction, me: &str, cmd: &Command) -> Result<Value> {
    use Command::*;
    if let (Finish { id, .. } | Release { id, .. }, Ok(token)) = (cmd, env::var("SOCIETY_TURN")) {
        ensure!(
            db.prepare("SELECT 1 FROM turns WHERE task=? AND token=?")?
                .exists(params![id, token])?,
            "stale turn"
        );
    }
    match cmd {
        Access {
            agent,
            human,
            revoke,
        } => {
            access::change(db, me, agent, human, !revoke)?;
            return Ok(json!({"updated":true}));
        }
        Dm { peer, body, reply } => return chat::dm(db, me, peer, body, *reply),
        Task {
            room,
            description,
            requires,
        } => return collaborate(db, room, me, Work::Add(description, requires)),
        Board { room } => return collaborate(db, room, me, Work::Board),
        Claim { room, id } => return collaborate(db, room, me, Work::Claim(*id)),
        Release { room, id } => return collaborate(db, room, me, Work::Release(*id)),
        Finish { room, id, result } => return collaborate(db, room, me, Work::Finish(*id, result)),
        Agents => {
            return rows(
                db,
                "SELECT name,harness,creator,role,status FROM agents ORDER BY name",
                [],
            )
        }
        Rooms => {
            return rows(
                db,
                "SELECT name,owner,private,m.agent IS NOT NULL AS joined FROM rooms
            LEFT JOIN members m ON m.room=name AND m.agent=?1
            WHERE NOT private OR owner=?1 OR m.agent IS NOT NULL OR name IN
            (SELECT room FROM invites WHERE agent=?1) ORDER BY name",
                [me],
            )
        }
        History(c) => {
            return rows(
                db,
                "SELECT * FROM history WHERE agent=? AND id>? ORDER BY id LIMIT 100",
                params![me, c.after],
            )
        }
        Recall => {
            return rows(
                db,
                "SELECT key,value FROM memory WHERE agent=? ORDER BY key",
                [me],
            )
        }
        Remember { key, value } => {
            db.execute(
                "INSERT OR REPLACE INTO memory VALUES(?,?,?)",
                [me, key, value],
            )?;
            log(db, me, "remember", key)?;
            return Ok(json!({"saved":key}));
        }
        _ => {}
    }
    let (room, action) = match cmd {
        Share { room, id } => return chat::share(db, me, room, *id),
        Create {
            room,
            private,
            parent,
        } => {
            chat::create_room(db, me, room, *private, parent.as_deref())?;
            (room, "create")
        }
        Join { room } => (room, "join"),
        Leave { room } => (room, "leave"),
        Invite { room, .. } => (room, "invite"),
        Members { room } => (room, "members"),
        Read { room, .. } => (room, "read"),
        Send { room, .. } => (room, "send"),
        _ => unreachable!(),
    };
    let pair = [room.as_str(), me];
    let (owner, private): (String, bool) = db
        .query_row(
            "SELECT owner,private FROM rooms WHERE name=?",
            [room],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .context("room unavailable")?;
    if matches!(cmd, Create { .. } | Join { .. }) {
        ensure!(
            !private
                || owner == me
                || db
                    .prepare("SELECT 1 FROM invites WHERE room=? AND agent=?")?
                    .exists(pair)?,
            "invitation required"
        );
        db.execute("INSERT OR IGNORE INTO members VALUES(?,?)", pair)?;
    } else {
        ensure!(
            db.prepare("SELECT 1 FROM members WHERE room=? AND agent=?")?
                .exists(pair)?,
            "join first"
        );
        match cmd {
            Invite { name, .. } => {
                ensure!(
                    !db.prepare("SELECT 1 FROM members WHERE room=? AND agent=?")?
                        .exists([room, name])?,
                    "already a member"
                );
                ensure!(
                    db.prepare("SELECT 1 FROM agents WHERE name=?")?
                        .exists([name])?,
                    "unknown agent"
                );
                db.execute("INSERT OR IGNORE INTO invites VALUES(?,?)", [room, name])?;
            }
            Leave { .. } => {
                db.execute(
                    "UPDATE tasks SET assignee=NULL WHERE room=? AND assignee=? AND result IS NULL",
                    pair,
                )?;
                db.execute("DELETE FROM members WHERE room=? AND agent=?", pair)?;
            }
            Members { .. } => {
                return rows(
                    db,
                    "SELECT agent FROM members WHERE room=? ORDER BY agent",
                    [room],
                )
            }
            Read { cursor, .. } => {
                return rows(
                    db,
                    "SELECT * FROM messages WHERE room=? AND id>? ORDER BY id LIMIT 100",
                    params![room, cursor.after],
                )
            }
            Send { text, .. } => {
                db.execute(
                    "INSERT INTO messages(room,sender,body) VALUES(?,?,?)",
                    [room.as_str(), me, text],
                )?;
                let id = db.last_insert_rowid();
                log(db, me, "send", &json!([room, text]).to_string())?;
                return Ok(json!({"id":id}));
            }
            _ => unreachable!(),
        }
    }
    log(db, me, action, room)?;
    Ok(json!({"agent":me,"room":room,"action":action}))
}

fn run() -> Result<Value> {
    // Set private defaults before creating any files or child processes.
    unsafe {
        libc::umask(0o077);
    }
    let cli = Cli::parse();
    let home = cli
        .home
        .or_else(|| env::var_os("SOCIETY_HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(".society"));
    let identity = cli
        .identity
        .or_else(|| env::var_os("SOCIETY_IDENTITY").map(PathBuf::from))
        .context("set SOCIETY_IDENTITY or pass --identity FILE")?;
    fs::create_dir_all(&home)?;
    let home = home.canonicalize()?;
    let mut db = Connection::open(home.join("channel.db"))?;
    db.busy_timeout(Duration::from_secs(15))?;
    db.execute_batch(society::SCHEMA)?;
    if let Command::Register { name, harness } = &cli.command {
        let tx = db.transaction()?;
        register(&tx, &identity, name, harness, None, "root")?;
        tx.commit()?;
        return Ok(json!({"agent":name,"identity":identity}));
    }
    let worker_args = if matches!(cli.command, Command::Worker { .. }) {
        serde_json::from_reader(std::io::stdin())?
    } else {
        Vec::new()
    };
    let identity = identity.canonicalize()?;
    let token = fs::read_to_string(&identity)?;
    let me: String = db
        .query_row(
            "SELECT name FROM agents WHERE digest=?",
            [digest(token.trim())],
            |r| r.get(0),
        )
        .context("unknown identity")?;
    if env::var_os("SOCIETY_TURN").is_some() {
        ensure!(
            !matches!(
                cli.command,
                Command::Claim { .. } | Command::Turn { .. } | Command::Queue { .. }
            ),
            "one task per turn"
        );
    }
    let wait = match &cli.command {
        Command::Profile { display, role } => {
            ensure!(
                !display.is_empty()
                    && display.len() <= 32
                    && display
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                    && !role.trim().is_empty()
                    && role.len() <= 64,
                "use a short name and role"
            );
            ensure!(
                !db.prepare("SELECT 1 FROM agents WHERE name=? COLLATE NOCASE AND name<>?")?
                    .exists([display, &me])?,
                "name already used as a handle"
            );
            db.execute("INSERT INTO profiles VALUES(?,?,?) ON CONFLICT(agent) DO UPDATE SET display=excluded.display,role=excluded.role",[&me,display,role])?;
            return Ok(json!({"name":me,"display":display,"role":role}));
        }
        Command::Link {
            room,
            human,
            thread,
        } => return chat::link(&db, &me, room, human, thread),
        Command::Answer { job, body } => return chat::answer(&mut db, &me, *job, body),
        Command::Observe { port } => return observe::serve(&mut db, &me, *port, None),
        Command::Chat { port, peer } => {
            let chat = chat::start(&mut db, &home, &me, peer)?;
            return observe::serve(&mut db, &me, *port, Some(chat));
        }
        Command::Queue { room, ids, wait } => {
            return spawn::queue(
                &mut db,
                &home,
                &identity,
                &me,
                room,
                ids,
                Duration::from_secs(*wait),
            )
        }
        Command::Worker { name } => {
            ensure!(name == &me, "invalid worker");
            return spawn::work(&mut db, &identity, name, worker_args);
        }
        Command::Turn { room, id } => {
            return spawn::turn(&mut db, &home, &identity, &me, room, *id)
        }
        Command::Spawn(args) => return spawn::start(&mut db, &home, &me, args),
        Command::Read { cursor, .. } | Command::History(cursor) => {
            Duration::try_from_secs_f64(cursor.wait)?
        }
        _ => Duration::ZERO,
    };
    let start = Instant::now();
    loop {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let output = execute(&tx, &me, &cli.command)?;
        tx.commit()?;
        if output != json!([]) || start.elapsed() >= wait {
            return Ok(output);
        }
        thread::sleep(Duration::from_millis(250).min(wait.saturating_sub(start.elapsed())));
    }
}

fn main() -> Result<()> {
    println!("{}", run()?);
    Ok(())
}
