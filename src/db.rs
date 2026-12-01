//! SQLite index. Request handlers read through a small connection pool;
//! the scanner owns the only writer.

use rusqlite::{Connection, OpenFlags};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

/// Bump when the scanner's output changes so every series is rebuilt once.
pub const SCHEMA_VERSION: i32 = 4;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS series(
  id TEXT PRIMARY KEY,
  dir TEXT NOT NULL UNIQUE,
  sort_key TEXT NOT NULL,
  search TEXT NOT NULL,
  created INTEGER NOT NULL,
  last_modified INTEGER NOT NULL,
  sig TEXT NOT NULL,
  dto TEXT NOT NULL
);
-- `search` rides along so title search reads the index, not every row.
CREATE INDEX IF NOT EXISTS series_sort ON series(sort_key, id, search);
CREATE INDEX IF NOT EXISTS series_created ON series(created, id);
CREATE INDEX IF NOT EXISTS series_modified ON series(last_modified, id);
CREATE TABLE IF NOT EXISTS books(
  id TEXT PRIMARY KEY,
  series_id TEXT NOT NULL,
  file TEXT NOT NULL,
  size INTEGER NOT NULL,
  mtime INTEGER NOT NULL,
  created INTEGER NOT NULL,
  last_modified INTEGER NOT NULL,
  number_sort REAL NOT NULL,
  info TEXT NOT NULL,
  dto TEXT NOT NULL,
  pages BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS books_series ON books(series_id, number_sort, id);
CREATE TABLE IF NOT EXISTS thumbs(
  series_id TEXT PRIMARY KEY,
  src TEXT NOT NULL,
  etag TEXT NOT NULL,
  jpeg BLOB NOT NULL
);
";

pub fn open_writer(path: &Path) -> io::Result<Connection> {
    open(path).map_err(io::Error::other)
}

fn open(path: &Path) -> Result<Connection, Box<dyn std::error::Error + Send + Sync>> {
    let mut conn = Connection::open(path)?;
    let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version != SCHEMA_VERSION {
        // The index is derived data: start a fresh file instead of migrating, so new
        // settings such as the page size apply too. Only happens before readers open it.
        drop(conn);
        // Sidecars first: a stale WAL or journal must never be replayed into the file
        // this loop is about to create.
        for suffix in ["-wal", "-shm", "-journal", ""] {
            let mut p = path.as_os_str().to_owned();
            p.push(suffix);
            match std::fs::remove_file(&p) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        conn = Connection::open(path)?;
        // Book rows are ~2 KB; 16 KiB pages avoid leaving half of every 4 KiB page empty.
        conn.pragma_update(None, "page_size", 16384)?;
    }
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.execute_batch(SCHEMA)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(conn)
}

/// Read-only connections for request handlers. Queries run on the blocking pool so a
/// slow disk never stalls the async workers; `MAX_READERS` bounds connections and threads.
pub struct Pool {
    path: PathBuf,
    idle: Mutex<Vec<Connection>>,
    slots: Arc<Semaphore>,
}

const MAX_READERS: usize = 8;

impl Pool {
    pub fn new(path: PathBuf) -> Arc<Self> {
        Arc::new(Self { path, idle: Mutex::new(Vec::new()), slots: Arc::new(Semaphore::new(MAX_READERS)) })
    }

    /// Runs `f` on a pooled connection off the async workers.
    pub async fn run<T, F>(self: &Arc<Self>, f: F) -> io::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        // The slot moves into the blocking task: a request cancelled while its query
        // runs must not free a slot, or the pool could open more than MAX_READERS.
        let slot = self.slots.clone().acquire_owned().await.map_err(io::Error::other)?;
        let pool = self.clone();
        tokio::task::spawn_blocking(move || {
            let out = pool.read(f);
            drop(slot);
            out
        })
        .await?
        .map_err(io::Error::other)
    }

    fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        let conn = self.idle.lock().unwrap().pop();
        let conn = match conn {
            Some(c) => c,
            None => {
                let c = Connection::open_with_flags(
                    &self.path,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                c.set_prepared_statement_cache_capacity(32);
                c
            }
        };
        let out = f(&conn);
        self.idle.lock().unwrap().push(conn);
        out
    }
}
