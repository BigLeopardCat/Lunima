use lunima_local::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use std::{fs, path::Path, time::Duration};
use uuid::Uuid;

pub(super) struct Vault(Connection);

#[cfg(feature = "qq-plugin")]
pub(super) fn protect_bytes(bytes: &[u8]) -> Result<Vec<u8>> {
    crypt(bytes, true)
}

#[cfg(feature = "qq-plugin")]
pub(super) fn read_protected_bytes(bytes: &[u8]) -> Result<Vec<u8>> {
    crypt(bytes, false)
}

impl Vault {
    pub fn open(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        let db = Connection::open(root.join("connections.sqlite"))?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS secrets (
            name TEXT PRIMARY KEY, revision TEXT NOT NULL, content BLOB NOT NULL)",
        )?;
        Ok(Self(db))
    }

    pub fn load<T: DeserializeOwned>(&self, name: &str) -> Result<Option<(String, T)>> {
        let row: Option<(String, Vec<u8>)> = self
            .0
            .query_row(
                "SELECT revision,content FROM secrets WHERE name=?1",
                [name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(revision, bytes)| Ok((revision, serde_json::from_slice(&crypt(&bytes, false)?)?)))
            .transpose()
    }

    pub fn get<T: DeserializeOwned>(&self, name: &str) -> Result<(String, T)> {
        self.load(name)?.ok_or_else(|| "请先配置此连接。".into())
    }

    pub fn save(&self, name: &str, value: &impl Serialize) -> Result<()> {
        self.0.execute(
            "INSERT INTO secrets VALUES(?1,?2,?3) ON CONFLICT(name)
            DO UPDATE SET revision=excluded.revision,content=excluded.content",
            params![
                name,
                Uuid::new_v4().to_string(),
                crypt(&serde_json::to_vec(value)?, true)?
            ],
        )?;
        Ok(())
    }

    /// Insert only when another session has not created this connection.
    pub fn insert(&self, name: &str, value: &impl Serialize) -> Result<()> {
        if self.0.execute(
            "INSERT INTO secrets VALUES(?1,?2,?3) ON CONFLICT(name) DO NOTHING",
            params![
                name,
                Uuid::new_v4().to_string(),
                crypt(&serde_json::to_vec(value)?, true)?
            ],
        )? == 0
        {
            return Err("连接已更改，请重试。".into());
        }
        Ok(())
    }

    pub fn update(&self, name: &str, previous: &str, value: &impl Serialize) -> Result<String> {
        let revision = Uuid::new_v4().to_string();
        if self.0.execute(
            "UPDATE secrets SET revision=?3,content=?4 WHERE name=?1 AND revision=?2",
            params![
                name,
                previous,
                revision,
                crypt(&serde_json::to_vec(value)?, true)?
            ],
        )? != 1
        {
            return Err("连接已更改，请重新打开设置。".into());
        }
        Ok(revision)
    }

    pub fn remove(&self, name: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM secrets WHERE name=?1", [name])?;
        Ok(())
    }

    #[cfg(feature = "qq-plugin")]
    pub fn remove_qq(&self, uninstall: bool) -> Result<()> {
        self.0.execute(
            "DELETE FROM secrets WHERE name='qq' OR (?1 AND name='qq_plugin_installed')",
            [uninstall],
        )?;
        Ok(())
    }

    pub fn begin_gmail_consent(&self) -> Result<String> {
        let attempt = Uuid::new_v4().to_string();
        self.0.execute(
            "INSERT INTO secrets VALUES('gmail_consent',?1,X'') ON CONFLICT(name)
            DO UPDATE SET revision=excluded.revision",
            [&attempt],
        )?;
        Ok(attempt)
    }

    pub fn end_gmail_consent(
        &self,
        attempt: &str,
        revision: Option<&str>,
        config: Option<&impl Serialize>,
    ) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        let current = tx.execute(
            "DELETE FROM secrets WHERE name='gmail_consent' AND revision=?1",
            [attempt],
        )?;
        if let Some(config) = config {
            if current == 0 {
                return Err("该次 Google 登录已经取消或被替换。".into());
            }
            match revision {
                Some(previous) => {
                    self.update("gmail", previous, config)?;
                }
                None => self.insert("gmail", config)?,
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn model_ids(&self) -> Result<Vec<String>> {
        let mut query = self.0.prepare(
            "SELECT substr(name,7) FROM secrets WHERE name GLOB 'model.*' ORDER BY rowid",
        )?;
        Ok(query
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn claim_preview(&self, preview_revision: &str, account_revision: &str) -> Result<()> {
        if self.0.execute(
            "DELETE FROM secrets WHERE name='mail_preview' AND revision=?1
            AND EXISTS (SELECT 1 FROM secrets WHERE name='gmail' AND revision=?2)",
            params![preview_revision, account_revision],
        )? != 1
        {
            return Err("预览已使用或账号已更改，请核对当前状态。".into());
        }
        Ok(())
    }
}

#[cfg(windows)]
fn crypt(bytes: &[u8], protect: bool) -> Result<Vec<u8>> {
    use std::{
        ptr::{null, null_mut},
        slice,
    };
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // DPAPI reads the input slice and allocates the result with LocalAlloc. Without
    // the machine flag, only the current Windows user can decrypt this record.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let data = slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(data)
    }
}

#[cfg(not(windows))]
fn crypt(_: &[u8], _: bool) -> Result<Vec<u8>> {
    Err("此版本的连接凭据存储支持 Windows。".into())
}
