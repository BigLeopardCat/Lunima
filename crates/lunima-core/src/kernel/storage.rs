//! SQL adapters for the same task transitions. Each session owns its connection.
use crate::Result;
#[cfg(feature = "sqlite")]
use std::path::{Path, PathBuf};
#[cfg(feature = "postgres-store")]
use std::{cell::RefCell, sync::Arc};
use std::{error::Error, fmt, ops::Deref};

#[derive(Clone)]
pub enum Database {
    #[cfg(feature = "sqlite")]
    Sqlite(PathBuf),
    #[cfg(feature = "postgres-store")]
    Postgres(Arc<postgres::Config>),
}

impl Database {
    #[cfg(feature = "sqlite")]
    pub fn sqlite(path: impl AsRef<Path>) -> Self {
        Self::Sqlite(path.as_ref().to_owned())
    }

    #[cfg(feature = "postgres-store")]
    pub fn postgres(url: &str) -> Result<Self> {
        Ok(Self::Postgres(Arc::new(url.parse()?)))
    }

    pub(crate) fn connect(&self) -> Result<Db> {
        Ok(match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite(path) => {
                let conn = rusqlite::Connection::open(path)?;
                conn.busy_timeout(std::time::Duration::from_secs(5))?;
                conn.execute_batch("PRAGMA foreign_keys=ON")?;
                Db::Sqlite(conn)
            }
            #[cfg(feature = "postgres-store")]
            Self::Postgres(config) => {
                let tls =
                    postgres_native_tls::MakeTlsConnector::new(native_tls::TlsConnector::new()?);
                Db::Postgres(RefCell::new(config.connect(tls)?))
            }
        })
    }
}

pub(crate) struct OwnerLock {
    #[cfg(feature = "sqlite")]
    _file: Option<std::fs::File>,
}

pub(crate) enum Db {
    #[cfg(feature = "sqlite")]
    Sqlite(rusqlite::Connection),
    #[cfg(feature = "postgres-store")]
    Postgres(RefCell<postgres::Client>),
}

#[derive(Debug)]
pub(crate) struct StorageError(Box<dyn Error + Send + Sync>);
impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl Error for StorageError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&*self.0)
    }
}
fn storage_error(e: impl Error + Send + Sync + 'static) -> StorageError {
    StorageError(Box::new(e))
}

pub(crate) enum Value {
    Text(String),
    Number(i64),
    Null,
}
pub(crate) trait Bind {
    fn bind(&self) -> Value;
}
impl Bind for str {
    fn bind(&self) -> Value {
        Value::Text(self.to_owned())
    }
}
impl Bind for String {
    fn bind(&self) -> Value {
        self.as_str().bind()
    }
}
impl Bind for i64 {
    fn bind(&self) -> Value {
        Value::Number(*self)
    }
}
impl Bind for bool {
    fn bind(&self) -> Value {
        Value::Number(i64::from(*self))
    }
}
impl<T: Bind + ?Sized> Bind for &T {
    fn bind(&self) -> Value {
        (*self).bind()
    }
}
impl<T: Bind> Bind for Option<T> {
    fn bind(&self) -> Value {
        self.as_ref().map_or(Value::Null, Bind::bind)
    }
}
macro_rules! params { ($($v:expr),* $(,)?) => { &[$($crate::kernel::storage::Bind::bind(&$v)),*] }; }
pub(crate) use params;

pub(crate) struct Row(Vec<Value>);
pub(crate) trait Column: Sized {
    fn read(value: &Value) -> Option<Self>;
}
impl Column for String {
    fn read(v: &Value) -> Option<Self> {
        if let Value::Text(s) = v {
            Some(s.clone())
        } else {
            None
        }
    }
}
impl Column for i64 {
    fn read(v: &Value) -> Option<Self> {
        if let Value::Number(n) = v {
            Some(*n)
        } else {
            None
        }
    }
}
impl Column for bool {
    fn read(v: &Value) -> Option<Self> {
        i64::read(v).map(|n| n != 0)
    }
}
impl<T: Column> Column for Option<T> {
    fn read(v: &Value) -> Option<Self> {
        match v {
            Value::Null => Some(None),
            _ => T::read(v).map(Some),
        }
    }
}
impl Row {
    pub(crate) fn get<T: Column>(&self, index: usize) -> Result<T> {
        self.0
            .get(index)
            .and_then(T::read)
            .ok_or_else(|| StorageError(format!("unexpected SQL column {index}").into()).into())
    }
}

#[cfg(feature = "sqlite")]
impl rusqlite::ToSql for Value {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        use rusqlite::types::{ToSqlOutput, ValueRef};
        Ok(ToSqlOutput::Borrowed(match self {
            Self::Text(v) => ValueRef::Text(v.as_bytes()),
            Self::Number(n) => ValueRef::Integer(*n),
            Self::Null => ValueRef::Null,
        }))
    }
}

#[cfg(feature = "postgres-store")]
fn pg_params(args: &[Value]) -> Vec<(&(dyn postgres::types::ToSql + Sync), postgres::types::Type)> {
    use postgres::types::{ToSql, Type};
    args.iter()
        .map(|v| -> (&(dyn ToSql + Sync), Type) {
            match v {
                Value::Text(s) => (s, Type::TEXT),
                Value::Number(n) => (n, Type::INT8),
                Value::Null => (&None::<String>, Type::TEXT),
            }
        })
        .collect()
}

impl Db {
    pub(crate) fn clock_ms_sql(&self) -> &'static str {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite(_) => "CAST(unixepoch('subsec') * 1000 AS INTEGER)",
            #[cfg(feature = "postgres-store")]
            Self::Postgres(_) => "FLOOR(EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint",
        }
    }

    /// All sessions use the storage clock, including remote PG hosts.
    pub(crate) fn unix_time_ms(&self) -> Result<i64> {
        self.one(
            &format!("SELECT {}", self.clock_ms_sql()),
            params![],
            |row| row.get(0),
        )
    }

    pub(crate) fn scheduler_lock(&self, database: &Database) -> Result<OwnerLock> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite(_) => {
                #[allow(irrefutable_let_patterns)]
                let Database::Sqlite(path) = database else {
                    unreachable!()
                };
                let file = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(path.with_added_extension("scheduler.lock"))?;
                fs2::FileExt::try_lock_exclusive(&file)
                    .map_err(|_| "database already has a scheduler")?;
                Ok(OwnerLock { _file: Some(file) })
            }
            #[cfg(feature = "postgres-store")]
            Self::Postgres(client) => {
                let _ = database;
                let locked: bool = client
                    .borrow_mut()
                    .query_one("SELECT pg_try_advisory_lock(1280658765,1)", &[])?
                    .get(0);
                if !locked {
                    return Err("database already has a scheduler".into());
                }
                Ok(OwnerLock {
                    #[cfg(feature = "sqlite")]
                    _file: None,
                })
            }
        }
    }

    pub(crate) fn migrate(&mut self) -> Result<()> {
        #[cfg(feature = "sqlite")]
        #[allow(irrefutable_let_patterns)]
        if let Self::Sqlite(db) = self {
            db.execute_batch("PRAGMA journal_mode=WAL;")?;
        }
        let tx = self.write(None, Some("lunima-schema-v1"))?;
        let schema = include_str!("schema.sql");
        match &*tx {
            #[cfg(feature = "sqlite")]
            Self::Sqlite(db) => {
                db.execute_batch(schema)?;
                for (table, name, sql_type) in [
                    ("events", "occurred_at_ms", "BIGINT"),
                    ("events", "goal_version", "BIGINT"),
                    ("events", "operation", "TEXT"),
                    ("first_model_calls", "worker_started_at_ms", "BIGINT"),
                ] {
                    if !tx.exists(
                        "SELECT 1 FROM pragma_table_info(?1) WHERE name=?2",
                        params![table, name],
                    )? {
                        db.execute_batch(&format!(
                            "ALTER TABLE {table} ADD COLUMN {name} {sql_type}"
                        ))?;
                    }
                }
            }
            #[cfg(feature = "postgres-store")]
            Self::Postgres(db) => {
                let schema = schema.replace(
                    "/* insertion order */",
                    "rowid BIGINT GENERATED ALWAYS AS IDENTITY UNIQUE,",
                );
                let mut client = db.borrow_mut();
                client.batch_execute(&schema)?;
                client.batch_execute("ALTER TABLE events ADD COLUMN IF NOT EXISTS occurred_at_ms BIGINT,
                    ADD COLUMN IF NOT EXISTS goal_version BIGINT, ADD COLUMN IF NOT EXISTS operation TEXT")?;
                client.batch_execute("ALTER TABLE first_model_calls ADD COLUMN IF NOT EXISTS worker_started_at_ms BIGINT")?;
                client.batch_execute("CREATE INDEX IF NOT EXISTS tasks_ready_order ON tasks(rowid) WHERE state IN ('accepted','running')")?;
            }
        }
        tx.commit()
    }
    fn batch(&self, sql: &str) -> Result<()> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite(db) => db.execute_batch(sql).map_err(storage_error)?,
            #[cfg(feature = "postgres-store")]
            Self::Postgres(db) => db.borrow_mut().batch_execute(sql).map_err(storage_error)?,
        }
        Ok(())
    }
    pub(crate) fn execute(&self, sql: &str, args: &[Value]) -> Result<u64> {
        Ok(match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite(db) => db
                .execute(sql, rusqlite::params_from_iter(args))
                .map_err(storage_error)? as u64,
            #[cfg(feature = "postgres-store")]
            Self::Postgres(db) => db
                .borrow_mut()
                .execute_typed(&sql.replace('?', "$"), &pg_params(args))
                .map_err(storage_error)?,
        })
    }
    fn rows(&self, sql: &str, args: &[Value]) -> Result<Vec<Row>> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite(db) => {
                use rusqlite::types::ValueRef;
                let mut stmt = db.prepare_cached(sql).map_err(storage_error)?;
                let count = stmt.column_count();
                let rows = stmt
                    .query_map(rusqlite::params_from_iter(args), |row| {
                        (0..count)
                            .map(|i| {
                                Ok(match row.get_ref(i)? {
                                    ValueRef::Text(_) => Value::Text(row.get(i)?),
                                    ValueRef::Integer(v) => Value::Number(v),
                                    ValueRef::Null => Value::Null,
                                    other => {
                                        return Err(rusqlite::Error::InvalidColumnType(
                                            i,
                                            String::new(),
                                            other.data_type(),
                                        ));
                                    }
                                })
                            })
                            .collect::<rusqlite::Result<Vec<_>>>()
                            .map(Row)
                    })
                    .map_err(storage_error)?;
                Ok(rows
                    .collect::<rusqlite::Result<_>>()
                    .map_err(storage_error)?)
            }
            #[cfg(feature = "postgres-store")]
            Self::Postgres(db) => {
                use postgres::types::Type;
                let rows = db
                    .borrow_mut()
                    .query_typed(&sql.replace('?', "$"), &pg_params(args))
                    .map_err(storage_error)?;
                rows.into_iter()
                    .map(|r| {
                        let values = r
                            .columns()
                            .iter()
                            .enumerate()
                            .map(|(i, c)| -> Result<Value> {
                                Ok(match *c.type_() {
                                    Type::INT8 => r
                                        .try_get::<_, Option<i64>>(i)
                                        .map_err(storage_error)?
                                        .bind(),
                                    Type::INT4 => r
                                        .try_get::<_, Option<i32>>(i)
                                        .map_err(storage_error)?
                                        .map(i64::from)
                                        .bind(),
                                    Type::TEXT | Type::VARCHAR => r
                                        .try_get::<_, Option<String>>(i)
                                        .map_err(storage_error)?
                                        .bind(),
                                    _ => {
                                        return Err(StorageError(
                                            "unexpected PostgreSQL column type".into(),
                                        )
                                        .into());
                                    }
                                })
                            })
                            .collect::<Result<Vec<_>>>()?;
                        Ok(Row(values))
                    })
                    .collect()
            }
        }
    }
    pub(crate) fn all<T>(
        &self,
        sql: &str,
        args: &[Value],
        map: impl Fn(&Row) -> Result<T>,
    ) -> Result<Vec<T>> {
        self.rows(sql, args)?.iter().map(map).collect()
    }
    pub(crate) fn optional<T>(
        &self,
        sql: &str,
        args: &[Value],
        map: impl FnOnce(&Row) -> Result<T>,
    ) -> Result<Option<T>> {
        self.rows(sql, args)?.first().map(map).transpose()
    }
    pub(crate) fn one<T>(
        &self,
        sql: &str,
        args: &[Value],
        map: impl FnOnce(&Row) -> Result<T>,
    ) -> Result<T> {
        self.optional(sql, args, map)?
            .ok_or_else(|| crate::CommandError::NotFound.into())
    }
    pub(crate) fn exists(&self, sql: &str, args: &[Value]) -> Result<bool> {
        Ok(!self.rows(sql, args)?.is_empty())
    }
    pub(crate) fn read(&mut self) -> Result<Transaction<'_>> {
        self.batch(match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite(_) => "BEGIN",
            #[cfg(feature = "postgres-store")]
            Self::Postgres(_) => "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY",
        })?;
        Ok(Transaction {
            db: self,
            finished: false,
        })
    }
    pub(crate) fn write(
        &mut self,
        _task: Option<&str>,
        _command: Option<&str>,
    ) -> Result<Transaction<'_>> {
        self.batch(match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite(_) => "BEGIN IMMEDIATE",
            #[cfg(feature = "postgres-store")]
            Self::Postgres(_) => "BEGIN",
        })?;
        let tx = Transaction {
            db: self,
            finished: false,
        };
        #[cfg(feature = "postgres-store")]
        #[allow(irrefutable_let_patterns)]
        if let Self::Postgres(client) = &*tx
            && let Some(id) = _command
        {
            client
                .borrow_mut()
                .query(
                    "SELECT pg_advisory_xact_lock(hashtextextended($1,1))",
                    &[&id],
                )
                .map_err(storage_error)?;
        }
        if let Some(id) = _task {
            tx.lock_task(id)?;
        }
        Ok(tx)
    }
}

pub(crate) struct Transaction<'a> {
    db: &'a mut Db,
    finished: bool,
}
impl Deref for Transaction<'_> {
    type Target = Db;
    fn deref(&self) -> &Db {
        self.db
    }
}
impl Transaction<'_> {
    /// Serialize a second task's state checks with its controls in this transaction.
    pub(super) fn lock_task(&self, _id: &str) -> Result<()> {
        #[cfg(feature = "postgres-store")]
        #[allow(irrefutable_let_patterns)]
        if let Db::Postgres(client) = &*self.db {
            client
                .borrow_mut()
                .query("SELECT id FROM tasks WHERE id=$1 FOR UPDATE", &[&_id])
                .map_err(storage_error)?;
        }
        Ok(())
    }

    /// Policy readers share the lock for the principal. PostgreSQL's two-key lock namespace is
    /// separate from command deduplication. SQLite already holds its write transaction.
    pub(super) fn lock_approval_policy(
        &self,
        _ctx: &crate::TaskContext,
        _exclusive: bool,
    ) -> Result<()> {
        #[cfg(feature = "postgres-store")]
        #[allow(irrefutable_let_patterns)]
        if let Db::Postgres(client) = &*self.db {
            let scope = serde_json::to_string(&(&_ctx.tenant, &_ctx.subject))?;
            let sql = if _exclusive {
                "SELECT pg_advisory_xact_lock(1,hashtext($1))"
            } else {
                "SELECT pg_advisory_xact_lock_shared(1,hashtext($1))"
            };
            client
                .borrow_mut()
                .query(sql, &[&scope])
                .map_err(storage_error)?;
        }
        Ok(())
    }

    pub(crate) fn commit(mut self) -> Result<()> {
        self.db.batch("COMMIT")?;
        self.finished = true;
        Ok(())
    }
}
impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.db.batch("ROLLBACK");
        }
    }
}
