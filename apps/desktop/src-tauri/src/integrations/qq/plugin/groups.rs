use super::{Kind, Scope, store::Store};
use crate::integrations::now;
use lunima_local::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) fn initialize(db: &mut Connection) -> Result<()> {
    let migrated: bool = db.query_row(
        "SELECT COUNT(*)=2 FROM sqlite_schema WHERE type='table' AND name IN ('group_observations','group_departures')",
        [], |row| row.get(0))?;
    if migrated {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS group_departures (
        app TEXT NOT NULL,target TEXT NOT NULL,event_time INTEGER,PRIMARY KEY(app,target)
    );
    CREATE TABLE IF NOT EXISTS group_untimed_events (
        app TEXT NOT NULL,target TEXT NOT NULL,event TEXT NOT NULL,event_id TEXT NOT NULL,PRIMARY KEY(app,target,event,event_id)
    );
    CREATE TABLE IF NOT EXISTS group_observations (
        app TEXT NOT NULL, target TEXT NOT NULL, event TEXT NOT NULL,
        event_time INTEGER, received_at INTEGER NOT NULL, PRIMARY KEY(app,target)
    );
    CREATE TABLE IF NOT EXISTS group_mention_status (
        id INTEGER PRIMARY KEY CHECK(id=1), epoch TEXT NOT NULL, state TEXT NOT NULL, received_at INTEGER NOT NULL
    );")?;
    // Only a retained mention target establishes that group discovery was enabled
    // in an older install. The shared C2C intent could also deliver unsolicited
    // lifecycle events. Preserve the latest evidence for each eligible group.
    tx.execute_batch("WITH receipts AS (
        SELECT app,target,'retained_group_mention' AS event,seen AS received_at,0 AS ordinal
        FROM targets WHERE kind='group'
        UNION ALL SELECT e.app,e.source_id,e.kind,e.received_at,e.rowid FROM events e
        JOIN targets t ON t.app=e.app AND t.kind='group' AND t.target=e.source_id
        WHERE e.source_kind='group' AND e.kind IN ('GROUP_ADD_ROBOT','GROUP_DEL_ROBOT')
    ), ranked AS (
        SELECT *,row_number() OVER (PARTITION BY app,target ORDER BY received_at DESC,ordinal DESC) AS rank FROM receipts
    )
    INSERT OR IGNORE INTO group_observations (app,target,event,received_at)
    SELECT app,target,event,received_at FROM ranked WHERE rank=1;
    INSERT OR IGNORE INTO group_departures SELECT app,target,event_time FROM group_observations WHERE event='GROUP_DEL_ROBOT';
    INSERT OR IGNORE INTO group_untimed_events SELECT e.app,e.source_id,e.kind,e.event_id FROM events e
        JOIN group_observations g ON g.app=e.app AND g.target=e.source_id WHERE e.source_kind='group'
        AND e.kind IN ('GROUP_ADD_ROBOT','GROUP_DEL_ROBOT') AND e.event_id IS NOT NULL;
    UPDATE jobs SET expires_at=0 WHERE kind='group' AND state IN ('queued','sending')
        AND EXISTS (SELECT 1 FROM group_departures d WHERE d.app=jobs.app AND d.target=jobs.target);
    DELETE FROM targets WHERE kind='group' AND EXISTS (
        SELECT 1 FROM group_observations g WHERE g.app=targets.app AND g.target=targets.target AND g.event='GROUP_DEL_ROBOT'
    );")?;
    tx.commit()?;
    Ok(())
}

// Updates run inside the transaction that accepts the incoming gateway event.
pub(super) fn observe(
    db: &Connection,
    app: &str,
    id: &str,
    event: &str,
    event_time: Option<i64>,
    event_id: Option<&str>,
) -> Result<bool> {
    const LEFT: &str = "GROUP_DEL_ROBOT";
    const JOINED: &str = "GROUP_ADD_ROBOT";
    if event_time.is_none()
        && matches!(event, LEFT | JOINED)
        && let Some(key) = event_id
        && db.execute(
            "INSERT OR IGNORE INTO group_untimed_events VALUES (?1,?2,?3,?4)",
            params![app, id, event, key],
        )? == 0
    {
        return Ok(false);
    }
    let previous = db
        .query_row(
            "SELECT event,event_time FROM group_observations WHERE app=?1 AND target=?2",
            params![app, id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)),
        )
        .optional()?;
    if let Some((prior, time)) = previous {
        if event_time.zip(time).is_some_and(|(new, old)| new < old) {
            return Ok(false);
        }
        if prior == LEFT && event != LEFT {
            let later = event_time.zip(time).is_some_and(|(new, old)| new > old);
            let fresh_join =
                event == JOINED && time.is_none() && event_time.is_none() && event_id.is_some();
            if !later && !fresh_join {
                return Ok(false);
            }
        }
    }
    db.execute("INSERT INTO group_observations (app,target,event,event_time,received_at)
        VALUES (?1,?2,?3,?4,?5) ON CONFLICT(app,target) DO UPDATE SET event=excluded.event,
        event_time=CASE WHEN excluded.event='GROUP_DEL_ROBOT' THEN excluded.event_time
        ELSE COALESCE(excluded.event_time,group_observations.event_time) END,received_at=excluded.received_at",
        params![app,id,event,event_time,now()])?;
    if event == LEFT {
        db.execute(
            "INSERT INTO group_departures VALUES (?1,?2,?3) ON CONFLICT(app,target) DO UPDATE SET
            event_time=COALESCE(excluded.event_time,group_departures.event_time)",
            params![app, id, event_time],
        )?;
        // A rejoin cannot reauthorize an outbound reply admitted before this departure.
        db.execute(
            "UPDATE jobs SET expires_at=0 WHERE app=?1 AND kind='group' AND target=?2
            AND state IN ('queued','sending')",
            params![app, id],
        )?;
    }
    Ok(true)
}

pub(super) fn admits_mention(
    db: &Connection,
    app: &str,
    id: &str,
    time: Option<i64>,
) -> Result<bool> {
    // A later message can establish presence after a timestamped departure. During
    // uninterrupted membership, an older message can be admitted without replacing
    // the directory's newer observation. A known departure also fences old messages after rejoin.
    Ok(db.query_row("SELECT NOT EXISTS(SELECT 1 FROM group_observations
        WHERE app=?1 AND target=?2 AND event='GROUP_DEL_ROBOT'
        AND (event_time IS NULL OR ?3 IS NULL OR ?3<=event_time))
        AND NOT EXISTS(SELECT 1 FROM group_departures WHERE app=?1 AND target=?2 AND ?3<=event_time)",
        params![app,id,time], |r| r.get(0))?)
}

pub(super) fn mention_status(db: &Connection, epoch: &str, state: &str) -> Result<()> {
    db.execute(
        "INSERT INTO group_mention_status VALUES (1,?1,?2,?3) ON CONFLICT(id) DO UPDATE SET
        epoch=excluded.epoch,state=excluded.state,received_at=excluded.received_at",
        params![epoch, state, now()],
    )?;
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Page {
    after: Option<String>,
}

impl Page {
    pub(super) fn parse(value: &Value) -> Result<Self> {
        let page: Self = serde_json::from_value(value.clone())?;
        if page.after.as_ref().is_some_and(|id| {
            !Scope {
                kind: Kind::Group,
                id: id.clone(),
            }
            .valid()
        }) {
            return Err("请使用上一页返回的 next_after 群 ID。".into());
        }
        Ok(page)
    }
}

impl Store {
    pub(super) fn last_group_mention(&self, epoch: uuid::Uuid) -> Result<Option<Value>> {
        Ok(self
            .connection()
            .query_row(
                "SELECT state,received_at FROM group_mention_status WHERE epoch=?1",
                [epoch.to_string()],
                |row| {
                    Ok(json!({"state":row.get::<_,String>(0)?,"received_at":row.get::<_,u64>(1)?}))
                },
            )
            .optional()?)
    }

    pub(super) fn observed_groups(&self, app: &str, page: Page, subscribed: bool) -> Result<Value> {
        let mut groups = Vec::new();
        let mut next_after = None;
        if subscribed {
            let mut statement = self.connection().prepare(
                "SELECT target,event,received_at FROM group_observations
                 WHERE app=?1 AND target>?2 AND event<>'GROUP_DEL_ROBOT' ORDER BY target LIMIT 7",
            )?;
            let mut rows = statement.query(params![app, page.after.as_deref().unwrap_or("")])?;
            while let Some(row) = rows.next()? {
                if groups.len() == 6 {
                    next_after = groups
                        .last()
                        .and_then(|g: &Value| g["group_openid"].as_str())
                        .map(str::to_owned);
                    break;
                }
                groups.push(json!({"group_openid":row.get::<_,String>(0)?,"evidence":row.get::<_,String>(1)?,
                    "received_at":row.get::<_,u64>(2)?}));
            }
        }
        Ok(
            json!({"coverage":"locally_observed_events_only","complete_platform_roster":false,
            "group_subscription_enabled":subscribed,"groups":groups,"next_after":next_after}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_group_evidence_migrates_once_and_pages_only_the_bound_account() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let store = Store::open(workspace.path())?;
        let db = store.connection();
        // Recreate the preceding plugin schema and its retained discovery evidence.
        db.execute_batch("DROP TABLE group_observations; DROP TABLE group_mention_status;
            INSERT INTO targets VALUES ('bot','c2c','private_contact',10),('other_app','group','other_group',10);
            INSERT INTO events VALUES ('bot','GROUP_DEL_ROBOT','left','group','group_1',11),
                ('bot','GROUP_ADD_ROBOT','never_subscribed','group','outside',12);")?;
        for index in 0..9 {
            db.execute(
                "INSERT INTO targets VALUES ('bot','group',?1,10)",
                [format!("group_{index}")],
            )?;
        }
        drop(store);
        let store = Store::open(workspace.path())?;
        store.connection().execute("DELETE FROM events", [])?;
        let first = store.observed_groups("bot", Page::default(), true)?;
        assert_eq!(first["groups"].as_array().unwrap().len(), 6);
        assert_eq!(first["groups"][0]["group_openid"], "group_0");
        assert_eq!(first["groups"][0]["evidence"], "retained_group_mention");
        assert_eq!(first["next_after"], "group_6");
        let second = store.observed_groups(
            "bot",
            Page::parse(&json!({"after":first["next_after"]}))?,
            true,
        )?;
        assert_eq!(second["groups"].as_array().unwrap().len(), 2);
        assert_eq!(second["groups"][1]["group_openid"], "group_8");
        assert!(second["next_after"].is_null());
        assert!(Page::parse(&json!({"after":"../../another_app"})).is_err());
        Ok(())
    }
}
