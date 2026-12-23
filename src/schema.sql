CREATE TABLE IF NOT EXISTS agents(
 name TEXT PRIMARY KEY, digest TEXT UNIQUE, harness TEXT, creator TEXT,
 role TEXT, status TEXT);
CREATE TABLE IF NOT EXISTS rooms(name TEXT PRIMARY KEY, owner TEXT, private INTEGER);
CREATE TABLE IF NOT EXISTS invites(room TEXT, agent TEXT, PRIMARY KEY(room,agent));
CREATE TABLE IF NOT EXISTS members(room TEXT, agent TEXT, PRIMARY KEY(room,agent));
CREATE TABLE IF NOT EXISTS messages(
 id INTEGER PRIMARY KEY, room TEXT, sender TEXT, body TEXT,
 sent TEXT DEFAULT CURRENT_TIMESTAMP);
CREATE INDEX IF NOT EXISTS timeline ON messages(room,id);
CREATE TABLE IF NOT EXISTS history(
 id INTEGER PRIMARY KEY, agent TEXT, event TEXT, detail TEXT,
 created TEXT DEFAULT CURRENT_TIMESTAMP);
CREATE TABLE IF NOT EXISTS memory(agent TEXT, key TEXT, value TEXT, PRIMARY KEY(agent,key));
CREATE TABLE IF NOT EXISTS tasks(
 id INTEGER PRIMARY KEY, room TEXT NOT NULL, description TEXT NOT NULL,
 author TEXT NOT NULL, assignee TEXT, result TEXT);
CREATE INDEX IF NOT EXISTS room_tasks ON tasks(room,id);
CREATE TABLE IF NOT EXISTS dependencies(
 task INTEGER, prerequisite INTEGER, PRIMARY KEY(task,prerequisite));

-- A foreground turn owns one claim, even if its identity is reused.
CREATE TABLE IF NOT EXISTS turns(task INTEGER PRIMARY KEY, token TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS clear_turn AFTER UPDATE OF assignee ON tasks
BEGIN
    DELETE FROM turns WHERE task=NEW.id;
END;

-- Only authenticated human posts create jobs. Agent replies never trigger jobs.
CREATE TABLE IF NOT EXISTS chat_posts(
 request TEXT PRIMARY KEY, message INTEGER UNIQUE NOT NULL, mode TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS chat_jobs(
 id INTEGER PRIMARY KEY, message INTEGER NOT NULL, agent TEXT NOT NULL,
 kind TEXT NOT NULL, task INTEGER, state TEXT NOT NULL DEFAULT 'queued',
 response INTEGER, UNIQUE(message,agent));
CREATE INDEX IF NOT EXISTS pending_chat ON chat_jobs(state,id);

CREATE TABLE IF NOT EXISTS profiles(
 agent TEXT PRIMARY KEY, display TEXT NOT NULL COLLATE NOCASE UNIQUE, role TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS session_links(
 room TEXT NOT NULL, agent TEXT NOT NULL, human TEXT NOT NULL, thread TEXT NOT NULL,
 PRIMARY KEY(room,agent,human));
CREATE TABLE IF NOT EXISTS session_requests(
 job INTEGER PRIMARY KEY, thread TEXT NOT NULL, sent INTEGER NOT NULL);

-- Two-party conversations reuse the message log but cannot acquire a third member.
CREATE TABLE IF NOT EXISTS direct_rooms(
 room TEXT PRIMARY KEY, first TEXT NOT NULL, second TEXT NOT NULL,
 UNIQUE(first,second), CHECK(first<second));
CREATE TRIGGER IF NOT EXISTS direct_members BEFORE INSERT ON members
 WHEN EXISTS(SELECT 1 FROM direct_rooms WHERE room=NEW.room AND NEW.agent NOT IN (first,second))
 BEGIN SELECT RAISE(ABORT,'direct conversation has only two participants'); END;
CREATE TRIGGER IF NOT EXISTS direct_invites BEFORE INSERT ON invites
 WHEN EXISTS(SELECT 1 FROM direct_rooms WHERE room=NEW.room)
 BEGIN SELECT RAISE(ABORT,'cannot invite to a direct conversation'); END;
-- Parentage is assigned only on creation. No membership or policy inheritance.
CREATE TABLE IF NOT EXISTS channel_parents(
 child TEXT PRIMARY KEY,parent TEXT NOT NULL,CHECK(child<>parent));
CREATE TABLE IF NOT EXISTS channel_policy(
 room TEXT, human TEXT, ambient INTEGER NOT NULL, editor TEXT,
 PRIMARY KEY(room,human));
CREATE TABLE IF NOT EXISTS work_candidates(job INTEGER PRIMARY KEY);

CREATE TABLE IF NOT EXISTS dm_mirror(
 thread TEXT PRIMARY KEY, room TEXT NOT NULL, path TEXT NOT NULL,
 offset INTEGER NOT NULL, native INTEGER NOT NULL DEFAULT 0);

CREATE TABLE IF NOT EXISTS archived_rooms(room TEXT PRIMARY KEY REFERENCES rooms(name));
CREATE TRIGGER IF NOT EXISTS archived_no_posts BEFORE INSERT ON messages
WHEN EXISTS(SELECT 1 FROM archived_rooms WHERE room=NEW.room)
BEGIN SELECT RAISE(ABORT,'channel archived'); END;
CREATE TRIGGER IF NOT EXISTS archived_no_join BEFORE INSERT ON members
WHEN EXISTS(SELECT 1 FROM archived_rooms WHERE room=NEW.room)
BEGIN SELECT RAISE(ABORT,'channel archived'); END;
CREATE TABLE IF NOT EXISTS project_agents(project TEXT, agent TEXT, PRIMARY KEY(project,agent));

CREATE TABLE IF NOT EXISTS mirror_sources(
 message INTEGER PRIMARY KEY, thread TEXT NOT NULL, path TEXT NOT NULL,
 start INTEGER NOT NULL, UNIQUE(thread,path,start));

CREATE TABLE IF NOT EXISTS agent_owners(
 agent TEXT PRIMARY KEY REFERENCES agents(name), owner TEXT NOT NULL REFERENCES agents(name));
CREATE TABLE IF NOT EXISTS agent_participants(
 agent TEXT REFERENCES agent_owners(agent), human TEXT REFERENCES agents(name),
 PRIMARY KEY(agent,human));
CREATE VIEW IF NOT EXISTS denied_pairs AS
 SELECT o.agent,h.name AS human FROM agent_owners o CROSS JOIN agents h
 WHERE h.harness='human' AND h.name<>o.owner
 AND NOT EXISTS(SELECT 1 FROM agent_participants p WHERE p.agent=o.agent AND p.human=h.name);
CREATE TRIGGER IF NOT EXISTS inherit_owner AFTER INSERT ON agents
WHEN NEW.creator IS NOT NULL AND NEW.harness<>'human'
BEGIN
 INSERT INTO agent_owners SELECT NEW.name,name FROM agents WHERE name=NEW.creator AND harness='human'
 UNION SELECT NEW.name,owner FROM agent_owners WHERE agent=NEW.creator;
END;
CREATE TRIGGER IF NOT EXISTS check_member_access BEFORE INSERT ON members
WHEN EXISTS(SELECT 1 FROM denied_pairs d JOIN members m ON m.room=NEW.room
 WHERE (d.human=NEW.agent AND d.agent=m.agent) OR (d.agent=NEW.agent AND d.human=m.agent))
BEGIN SELECT RAISE(ABORT,'agent participation requires owner approval'); END;
CREATE TRIGGER IF NOT EXISTS check_post_access BEFORE INSERT ON messages
WHEN EXISTS(SELECT 1 FROM denied_pairs d JOIN members m ON m.room=NEW.room
 WHERE (d.human=NEW.sender AND d.agent=m.agent) OR (d.agent=NEW.sender AND d.human=m.agent))
BEGIN SELECT RAISE(ABORT,'agent participation requires owner approval'); END;

CREATE TRIGGER IF NOT EXISTS direct_leave_v2 BEFORE DELETE ON members
 WHEN EXISTS(SELECT 1 FROM direct_rooms WHERE room=OLD.room)
 AND NOT EXISTS(SELECT 1 FROM denied_pairs d JOIN members m ON m.agent=d.agent
 WHERE m.room=OLD.room AND d.human=OLD.agent)
 BEGIN SELECT RAISE(ABORT,'direct conversation has fixed participants'); END;
DROP TRIGGER IF EXISTS direct_leave;
