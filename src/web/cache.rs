use super::SearchConfig;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

pub struct Cache {
    pub path: PathBuf,
}
impl Cache {
    pub fn open(path: &Path) -> Result<Self, String> {
        let parent = path.parent().ok_or("Web cache has no parent")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
            use std::os::unix::fs::OpenOptionsExt;
            // Never follow a cache-file symlink to a local file.
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)
                .map_err(|e| e.to_string())?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                .map_err(|e| e.to_string())?;
        }
        let cache = Self { path: path.into() };
        let c = cache.connection()?;
        c.execute_batch("PRAGMA auto_vacuum=FULL; CREATE TABLE IF NOT EXISTS entries (key TEXT PRIMARY KEY, kind TEXT NOT NULL, stored INTEGER NOT NULL, value TEXT NOT NULL);")
            .map_err(|_|"Web cache is corrupt or inaccessible; move web-cache.sqlite3 aside to rebuild")?;
        Ok(cache)
    }
    fn connection(&self) -> Result<Connection, String> {
        let c = Connection::open(&self.path).map_err(|_| "Could not open web cache")?;
        c.busy_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        Ok(c)
    }
    pub fn get(&self, key: &str) -> Result<Option<(i64, Value)>, String> {
        let entry = self
            .connection()?
            .query_row(
                "SELECT stored,value FROM entries WHERE key=?1",
                [key],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|_| "Web cache read failed")?;
        Ok(entry.and_then(|(time, text)| serde_json::from_str(&text).ok().map(|v| (time, v))))
    }
    pub fn put(
        &self,
        key: &str,
        kind: &str,
        value: &Value,
        config: &SearchConfig,
    ) -> Result<(), String> {
        let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
        if text.len() > config.max_cache_bytes {
            return Err("Page exceeds total cache limit".into());
        }
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR REPLACE INTO entries VALUES (?1,?2,?3,?4)",
            params![key, kind, chrono::Utc::now().timestamp(), text],
        )
        .map_err(|_| "Web cache write failed")?;
        loop {
            let (count, bytes): (i64, i64) = tx
                .query_row(
                    "SELECT count(*),coalesce(sum(length(CAST(value AS BLOB))),0) FROM entries",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|e| e.to_string())?;
            if count <= config.max_cache_entries as i64 && bytes <= config.max_cache_bytes as i64 {
                break;
            }
            tx.execute("DELETE FROM entries WHERE key=(SELECT key FROM entries ORDER BY stored,rowid LIMIT 1)",[]).map_err(|e|e.to_string())?;
        }
        tx.commit().map_err(|_| "Web cache commit failed".into())
    }
}
