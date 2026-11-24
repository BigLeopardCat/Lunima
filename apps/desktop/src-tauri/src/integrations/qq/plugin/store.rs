use super::{Kind, Scope, groups};
use crate::integrations::now;
use lunima_local::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
use uuid::Uuid;

const MAX_TARGETS: i64 = 100;
const MAX_PENDING: i64 = 512;
const MAX_PER_TARGET: i64 = 12;

pub(super) struct Store(Connection);

pub(super) struct Status {
    pub state: String,
    pub detail: Option<String>,
    pub updated_at: u64,
}

pub(super) struct Job {
    pub number: i64,
    pub app: String,
    pub scope: Scope,
    pub message: String,
    pub text: Option<String>,
    pub media: Option<Vec<u8>>,
    pub task: Option<String>,
    pub expires_at: u64,
}

pub(super) struct Incoming<'a> {
    pub app: &'a str,
    pub scope: &'a Scope,
    pub message: &'a str,
    pub epoch: Uuid,
    pub owner_config: Option<&'a super::Config>,
    pub text: Option<&'a str>,
    pub archive_text: Option<&'a str>,
    pub timestamp: Option<&'a str>,
    pub media: Option<&'a [u8]>,
    pub expires_at: u64,
    pub ignored_reason: &'static str,
}

#[derive(Serialize)]
pub(super) struct PrivateEventStatus {
    state: String,
    received_at: u64,
}

#[derive(Serialize)]
pub(super) struct EventSource {
    pub kind: &'static str,
    pub id: String,
}

#[derive(Serialize)]
pub(super) struct RecentEvent {
    kind: String,
    event_id: Option<String>,
    source: Option<StoredSource>,
    received_at: u64,
}

#[derive(Serialize)]
struct StoredSource {
    kind: String,
    id: String,
}

pub(super) struct ReplyPart {
    pub sequence: u32,
    pub content: String,
}

const JOB_FIELDS: &str =
    "j.rowid,j.app,j.kind,j.target,j.message,j.text,j.media,j.task,j.expires_at";

pub(super) fn kind(row: &Row<'_>, index: usize) -> rusqlite::Result<Kind> {
    let value = row.get_ref(index)?.as_str()?;
    match value {
        "c2c" => Ok(Kind::C2c),
        "group" => Ok(Kind::Group),
        "channel" => Ok(Kind::Channel),
        "guild_direct" => Ok(Kind::GuildDirect),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        let mut db = Connection::open(root.join("qq-plugin.sqlite"))?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS gateway (
            id INTEGER PRIMARY KEY CHECK(id=1), epoch TEXT NOT NULL, state TEXT NOT NULL,
            detail TEXT, updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS gateway_session (
            id INTEGER PRIMARY KEY CHECK(id=1), epoch TEXT NOT NULL, value BLOB NOT NULL
        );
        CREATE TABLE IF NOT EXISTS private_event_status (
            id INTEGER PRIMARY KEY CHECK(id=1), epoch TEXT NOT NULL, state TEXT NOT NULL, received_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS targets (
            app TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL, seen INTEGER NOT NULL,
            PRIMARY KEY(app,kind,target)
        );
        CREATE TABLE IF NOT EXISTS jobs (
            app TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL, event_key BLOB NOT NULL, message TEXT,
            epoch TEXT NOT NULL, text TEXT, media BLOB, task TEXT, expires_at INTEGER NOT NULL,
            state TEXT NOT NULL, UNIQUE(app,kind,target,event_key)
        );
        CREATE TABLE IF NOT EXISTS parts (
            job INTEGER NOT NULL, sequence INTEGER NOT NULL, content TEXT, state TEXT NOT NULL, receipt TEXT,
            PRIMARY KEY(job,sequence)
        );
        CREATE TABLE IF NOT EXISTS events (
            app TEXT NOT NULL, kind TEXT NOT NULL, event_id TEXT, source_kind TEXT, source_id TEXT, received_at INTEGER NOT NULL,
            UNIQUE(app,kind,event_id)
        );
        CREATE INDEX IF NOT EXISTS qq_pending ON jobs (epoch,app,kind,target)
            WHERE state IN ('queued','sending');")?;
        super::findings::initialize(&db)?;
        super::mailbox::initialize(&db)?;
        groups::initialize(&mut db)?;
        Ok(Self(db))
    }

    pub(super) fn connection(&self) -> &Connection {
        &self.0
    }

    pub fn status(&self, epoch: Uuid) -> Result<Option<Status>> {
        Ok(self
            .0
            .query_row(
                "SELECT state,detail,updated_at FROM gateway WHERE epoch=?1",
                [epoch.to_string()],
                |row| {
                    Ok(Status {
                        state: row.get(0)?,
                        detail: row.get(1)?,
                        updated_at: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn set_status(&self, epoch: Uuid, state: &str, detail: Option<&str>) -> Result<()> {
        self.0.execute("INSERT INTO gateway VALUES (1,?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET
            epoch=excluded.epoch,state=excluded.state,detail=excluded.detail,updated_at=excluded.updated_at",
            params![epoch.to_string(), state, detail, now()])?;
        Ok(())
    }

    pub fn touch_status(&self, epoch: Uuid) -> Result<()> {
        self.0.execute(
            "UPDATE gateway SET updated_at=?2 WHERE epoch=?1",
            params![epoch.to_string(), now()],
        )?;
        Ok(())
    }

    pub fn last_private_event(&self, app: &str, epoch: Uuid) -> Result<Option<PrivateEventStatus>> {
        let current = self
            .0
            .query_row(
                "SELECT state,received_at FROM private_event_status WHERE epoch=?1",
                [epoch.to_string()],
                |r| {
                    Ok(PrivateEventStatus {
                        state: r.get(0)?,
                        received_at: r.get(1)?,
                    })
                },
            )
            .optional()?;
        if current.is_some() {
            return Ok(current);
        }
        // v0.6.0 retained a deduplication record only for ignored private events.
        // This timestamp is reconstructed from its fixed five-minute reply window.
        Ok(self.0.query_row("SELECT expires_at FROM jobs WHERE app=?1 AND epoch=?2 AND kind='c2c' AND state='ignored'
            ORDER BY rowid DESC LIMIT 1", params![app,epoch.to_string()], |r| Ok(PrivateEventStatus {
                state: "legacy_ignored".into(), received_at: r.get::<_, u64>(0)?.saturating_sub(5*60),
            })).optional()?)
    }

    pub fn private_event(&self, epoch: Uuid, state: &str) -> Result<()> {
        write_private_event(&self.0, &epoch.to_string(), state)
    }

    pub fn session(&self, epoch: Uuid) -> Result<Option<Vec<u8>>> {
        Ok(self
            .0
            .query_row(
                "SELECT value FROM gateway_session WHERE epoch=?1",
                [epoch.to_string()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn checkpoint(&self, epoch: Uuid, session: Option<&[u8]>) -> Result<()> {
        if let Some(session) = session {
            self.0.execute(
                "INSERT INTO gateway_session VALUES (1,?1,?2) ON CONFLICT(id) DO UPDATE SET
                epoch=excluded.epoch,value=excluded.value",
                params![epoch.to_string(), session],
            )?;
        } else {
            self.0.execute(
                "DELETE FROM gateway_session WHERE epoch=?1",
                [epoch.to_string()],
            )?;
        }
        Ok(())
    }

    pub fn retire_sessions(&self, current: Uuid) -> Result<()> {
        self.0.execute(
            "DELETE FROM gateway_session WHERE epoch<>?1",
            [current.to_string()],
        )?;
        Ok(())
    }

    pub fn targets(&self, app: &str) -> Result<Vec<Scope>> {
        let mut query = self.0.prepare(
            "SELECT kind,target FROM targets WHERE app=?1 ORDER BY seen DESC,rowid DESC LIMIT ?2",
        )?;
        Ok(query
            .query_map(params![app, MAX_TARGETS], |r| {
                Ok(Scope {
                    kind: kind(r, 0)?,
                    id: r.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn clear_discovery(&self, app: &str) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute("DELETE FROM targets WHERE app=?1", [app])?;
        tx.execute("DELETE FROM events WHERE app=?1", [app])?;
        tx.execute("DELETE FROM group_observations WHERE app=?1", [app])?;
        tx.execute("DELETE FROM group_departures WHERE app=?1", [app])?;
        tx.execute("DELETE FROM group_untimed_events WHERE app=?1", [app])?;
        tx.execute("DELETE FROM group_mention_status", [])?;
        tx.execute("DELETE FROM private_event_status", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn events(&self, app: &str) -> Result<Vec<RecentEvent>> {
        let mut query = self.0.prepare(
            "SELECT kind,event_id,source_kind,source_id,received_at FROM events
            WHERE app=?1 ORDER BY rowid DESC LIMIT 20",
        )?;
        Ok(query
            .query_map([app], |r| {
                let source = match (
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ) {
                    (Some(kind), Some(id)) => Some(StoredSource { kind, id }),
                    _ => None,
                };
                Ok(RecentEvent {
                    kind: r.get(0)?,
                    event_id: r.get(1)?,
                    source,
                    received_at: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn record_event(
        &self,
        config: &super::Config,
        kind: &str,
        id: Option<&str>,
        source: Option<EventSource>,
        timestamp: Option<i64>,
    ) -> Result<()> {
        let app = &config.app_id;
        let tx = self.0.unchecked_transaction()?;
        let inserted = tx.execute("INSERT INTO events VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(app,kind,event_id) DO NOTHING",
            params![app,kind,id,source.as_ref().map(|s| s.kind),source.as_ref().map(|s| &s.id),now()])?;
        if inserted != 0
            && matches!(kind, "GROUP_ADD_ROBOT" | "GROUP_DEL_ROBOT")
            && let Some(group) = &source
            && group.kind == "group"
            && groups::observe(&tx, app, &group.id, kind, timestamp, id)?
        {
            if kind == "GROUP_DEL_ROBOT" {
                super::findings::discard_group(&tx, app, &group.id)?;
                tx.execute(
                    "DELETE FROM targets WHERE app=?1 AND kind='group' AND target=?2",
                    params![app, group.id],
                )?;
            } else {
                record_target(&tx, app, "group", &group.id)?;
                let scope = Scope {
                    kind: Kind::Group,
                    id: group.id.clone(),
                };
                // A blanket mention grant covers addressed messages. Lifecycle observations
                // use only explicit group grants and a stable gateway event ID.
                if let Some(id) = id
                    && config.scopes.contains(&scope)
                {
                    super::findings::enqueue(
                        &tx,
                        config,
                        &scope,
                        "group_join",
                        id,
                        "QQ群平台事件：机器人已加入此群。",
                    )?;
                }
            }
        }
        tx.execute("DELETE FROM events WHERE rowid IN (SELECT rowid FROM events WHERE app=?1 ORDER BY rowid DESC LIMIT -1 OFFSET 20)", [app])?;
        tx.commit()?;
        Ok(())
    }

    /// Durable acceptance precedes the gateway's resume cursor. Unapproved events
    /// retain only the address for local discovery. Approval never replays them.
    pub fn observe(&self, incoming: Incoming<'_>) -> Result<(Option<i64>, &'static str)> {
        let Incoming {
            app,
            scope,
            message,
            epoch,
            owner_config,
            text,
            archive_text,
            timestamp,
            media,
            expires_at,
            ignored_reason,
        } = incoming;
        let tx = rusqlite::Transaction::new_unchecked(
            &self.0,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let epoch = epoch.to_string();
        let (time, admitted) = if scope.kind == Kind::Group {
            let time = tx.query_row("SELECT unixepoch(?1)", [timestamp], |r| {
                r.get::<_, Option<i64>>(0)
            })?;
            (time, groups::admits_mention(&tx, app, &scope.id, time)?)
        } else {
            (None, true)
        };
        let state = if !admitted || text.is_none() {
            "ignored"
        } else if tx.query_row(
            "SELECT COUNT(*) FROM jobs WHERE epoch=?1 AND state IN ('queued','sending')",
            [&epoch],
            |r| r.get::<_, i64>(0),
        )? >= MAX_PENDING
            || tx.query_row(
                "SELECT COUNT(*) FROM jobs WHERE epoch=?1 AND app=?2 AND kind=?3 AND target=?4
                AND state IN ('queued','sending')",
                params![epoch, app, scope.kind.key(), scope.id],
                |r| r.get::<_, i64>(0),
            )? >= MAX_PER_TARGET
        {
            "overflow"
        } else {
            "queued"
        };
        // Keep a compact deduplication record even for an ignored or expired event.
        // No author identity or message content is stored for an unapproved address.
        let event_key = Sha256::digest(message.as_bytes());
        let queued = state == "queued";
        let recorded = tx.execute("INSERT INTO jobs (app,kind,target,event_key,message,epoch,text,media,expires_at,state)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(app,kind,target,event_key) DO NOTHING",
            params![app,scope.kind.key(),scope.id,event_key.as_slice(),queued.then_some(message),epoch,
                text.filter(|_|queued),media.filter(|_|queued),expires_at,state])?;
        let job = (recorded != 0).then(|| tx.last_insert_rowid());
        if recorded != 0
            && admitted
            && let (Some(config), Some(text)) = (owner_config, text)
        {
            super::findings::enqueue(&tx, config, scope, "message", message, text)?;
        }
        if recorded != 0 && admitted {
            let discover = if scope.kind == Kind::Group {
                groups::observe(&tx, app, &scope.id, "GROUP_AT_MESSAGE_CREATE", time, None)?
            } else {
                true
            };
            if discover {
                record_target(&tx, app, scope.kind.key(), &scope.id)?;
            }
        }
        if recorded != 0
            && admitted
            && let Some(archive_text) = archive_text
        {
            super::mailbox::record(&tx, app, scope, event_key.as_slice(), archive_text, now())?;
        }
        let diagnostic = if recorded == 0 {
            "duplicate"
        } else if !admitted {
            "group_departed"
        } else if queued {
            "queued"
        } else if state == "overflow" {
            "queue_full"
        } else {
            ignored_reason
        };
        if scope.kind == Kind::C2c {
            write_private_event(&tx, &epoch, diagnostic)?;
        } else if scope.kind == Kind::Group {
            groups::mention_status(&tx, &epoch, diagnostic)?;
        }
        tx.commit()?;
        Ok((job, diagnostic))
    }

    fn jobs(&self, query: &str, epoch: Uuid) -> Result<Vec<Job>> {
        let mut statement = self.0.prepare(query)?;
        Ok(statement
            .query_map([epoch.to_string()], |r| {
                Ok(Job {
                    number: r.get(0)?,
                    app: r.get(1)?,
                    scope: Scope {
                        kind: kind(r, 2)?,
                        id: r.get(3)?,
                    },
                    message: r.get(4)?,
                    text: r.get(5)?,
                    media: r.get(6)?,
                    task: r.get(7)?,
                    expires_at: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn reply_eligible(&self, job: &Job) -> Result<bool> {
        Ok(job.scope.kind != Kind::Group
            || self.0.query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs j WHERE j.rowid=?1 AND j.expires_at>0
             AND NOT EXISTS(SELECT 1 FROM group_observations g WHERE g.app=j.app
                 AND g.target=j.target AND g.event='GROUP_DEL_ROBOT'))",
                [job.number],
                |r| r.get(0),
            )?)
    }

    pub fn pending(&self, epoch: Uuid) -> Result<Vec<Job>> {
        self.jobs(&format!("SELECT {JOB_FIELDS} FROM jobs j
            WHERE j.epoch=?1 AND j.state='queued' AND NOT EXISTS (SELECT 1 FROM jobs earlier
                WHERE earlier.epoch=j.epoch AND earlier.app=j.app AND earlier.kind=j.kind AND earlier.target=j.target
                AND earlier.rowid<j.rowid AND earlier.state IN ('queued','sending'))
            ORDER BY j.rowid"), epoch)
    }

    pub fn stale(&self, epoch: Uuid) -> Result<Vec<Job>> {
        self.jobs(
            &format!(
                "SELECT {JOB_FIELDS} FROM jobs j
            WHERE epoch<>?1 AND state='queued' ORDER BY rowid LIMIT 64"
            ),
            epoch,
        )
    }

    pub fn submitted(&self, number: i64, task: &str) -> Result<()> {
        self.0.execute(
            "UPDATE jobs SET task=?2,text=NULL,media=NULL WHERE rowid=?1 AND state='queued'",
            params![number, task],
        )?;
        Ok(())
    }

    pub fn begin_reply(&self, number: i64, parts: &[String]) -> Result<bool> {
        let tx = self.0.unchecked_transaction()?;
        if tx.execute(
            "UPDATE jobs SET state='sending' WHERE rowid=?1 AND state='queued'",
            [number],
        )? != 1
        {
            return Ok(false);
        }
        let planned = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM parts WHERE job=?1)",
            [number],
            |r| r.get::<_, bool>(0),
        )?;
        if !planned {
            for (index, part) in parts.iter().enumerate() {
                tx.execute(
                    "INSERT INTO parts VALUES (?1,?2,?3,'queued',NULL)",
                    params![number, index + 1, part],
                )?;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn claim_part(&self, number: i64) -> Result<Option<ReplyPart>> {
        let tx = self.0.unchecked_transaction()?;
        let part = tx.query_row("SELECT sequence,content FROM parts WHERE job=?1 AND state='queued' ORDER BY sequence LIMIT 1",
            [number], |r| Ok(ReplyPart { sequence: r.get(0)?, content: r.get(1)? })).optional()?;
        if let Some(part) = &part {
            tx.execute(
                "UPDATE parts SET state='sending' WHERE job=?1 AND sequence=?2",
                params![number, part.sequence],
            )?;
        }
        tx.commit()?;
        Ok(part)
    }

    pub fn finish_part(
        &self,
        number: i64,
        sequence: u32,
        state: &str,
        receipt: Option<&str>,
    ) -> Result<()> {
        self.0.execute("UPDATE parts SET state=?3,receipt=?4,content=NULL WHERE job=?1 AND sequence=?2 AND state='sending'",
            params![number,sequence,state,receipt])?;
        Ok(())
    }

    pub fn finish(&self, number: i64, state: &str) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute("UPDATE jobs SET state=?2,message=NULL,text=NULL,media=NULL WHERE rowid=?1 AND state IN ('queued','sending')", params![number,state])?;
        tx.execute(
            "UPDATE parts SET state=?2,content=NULL WHERE job=?1 AND state IN ('queued','sending')",
            params![number, state],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn recover_dispatches(&self) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute(
            "UPDATE parts SET state='unknown',content=NULL WHERE state='sending'",
            [],
        )?;
        tx.execute(
            "UPDATE jobs SET state='queued' WHERE state='sending' AND NOT EXISTS (
            SELECT 1 FROM parts WHERE job=jobs.rowid AND state NOT IN ('queued','sent'))",
            [],
        )?;
        tx.execute(
            "UPDATE parts SET state='abandoned',content=NULL WHERE state='queued' AND EXISTS (
            SELECT 1 FROM jobs WHERE rowid=parts.job AND state='sending')",
            [],
        )?;
        tx.execute("UPDATE jobs SET state='unknown',message=NULL,text=NULL,media=NULL WHERE state='sending'", [])?;
        tx.commit()?;
        Ok(())
    }
}

fn write_private_event(db: &Connection, epoch: &str, state: &str) -> Result<()> {
    db.execute(
        "INSERT INTO private_event_status VALUES (1,?1,?2,?3) ON CONFLICT(id) DO UPDATE SET
        epoch=excluded.epoch,state=excluded.state,received_at=excluded.received_at",
        params![epoch, state, now()],
    )?;
    Ok(())
}

fn record_target(tx: &Connection, app: &str, kind: &str, id: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO targets VALUES (?1,?2,?3,?4) ON CONFLICT(app,kind,target)
            DO UPDATE SET seen=excluded.seen",
        params![app, kind, id, now()],
    )?;
    tx.execute(
        "DELETE FROM targets WHERE rowid IN (SELECT rowid FROM targets WHERE app=?1
            ORDER BY seen DESC,rowid DESC LIMIT -1 OFFSET ?2)",
        params![app, MAX_TARGETS],
    )?;
    Ok(())
}
