use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("could not open the memory database: {0}")]
    Open(#[from] rusqlite::Error),
    #[error("could not create the memory directory: {0}")]
    Directory(#[from] std::io::Error),
}

pub struct SessionMemory {
    connection: Connection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnNote {
    pub turn: i32,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogNote {
    pub sequence: u64,
    pub source: String,
    pub line: String,
}

impl SessionMemory {
    pub fn open_default() -> Result<Self, MemoryError> {
        let path = default_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(Self::open(&path)?)
    }

    pub fn open(path: &Path) -> Result<Self, rusqlite::Error> {
        let connection = Connection::open(path)?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS turns (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                play_id TEXT NOT NULL,
                game_turn INTEGER NOT NULL,
                inputs TEXT NOT NULL,
                action TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS turns_by_play ON turns(play_id, id);
            CREATE TABLE IF NOT EXISTS logs (
                play_id TEXT NOT NULL,
                sequence INTEGER NOT NULL,
                source TEXT NOT NULL DEFAULT 'world',
                line TEXT NOT NULL,
                PRIMARY KEY (play_id, sequence)
            );
            CREATE INDEX IF NOT EXISTS logs_by_play ON logs(play_id, sequence);",
        )?;
        if !has_column(&connection, "logs", "source")? {
            connection.execute_batch(
                "ALTER TABLE logs ADD COLUMN source TEXT NOT NULL DEFAULT 'world';",
            )?;
        }
        Ok(Self { connection })
    }

    pub fn record(
        &self,
        play_id: &str,
        turn: i32,
        inputs: &str,
        action: &str,
    ) -> Result<(), rusqlite::Error> {
        self.connection.execute(
            "INSERT INTO turns (play_id, game_turn, inputs, action) VALUES (?1, ?2, ?3, ?4)",
            params![play_id, turn, inputs, action],
        )?;
        Ok(())
    }

    /// Newest turns first, then reversed so the caller reads them in play order.
    pub fn recent(&self, play_id: &str, limit: usize) -> Result<Vec<TurnNote>, rusqlite::Error> {
        let mut statement = self.connection.prepare(
            "SELECT game_turn, action FROM turns WHERE play_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let mut notes = Vec::new();
        let mut rows = statement.query(params![play_id, limit as i64])?;
        while let Some(row) = rows.next()? {
            notes.push(TurnNote {
                turn: row.get(0)?,
                action: row.get(1)?,
            });
        }
        notes.reverse();
        Ok(notes)
    }

    /// Store one game log line for a play session; repeated sequences are ignored.
    pub fn record_log(
        &self,
        play_id: &str,
        sequence: u64,
        source: &str,
        line: &str,
    ) -> Result<(), rusqlite::Error> {
        self.connection.execute(
            "INSERT OR IGNORE INTO logs (play_id, sequence, source, line) VALUES (?1, ?2, ?3, ?4)",
            params![play_id, sequence as i64, source, line],
        )?;
        Ok(())
    }

    /// Stored game log lines in sequence order.
    pub fn recent_logs(
        &self,
        play_id: &str,
        limit: usize,
    ) -> Result<Vec<LogNote>, rusqlite::Error> {
        let mut statement = self.connection.prepare(
            "SELECT sequence, source, line FROM logs WHERE play_id = ?1 ORDER BY sequence DESC LIMIT ?2",
        )?;
        let mut notes = Vec::new();
        let mut rows = statement.query(params![play_id, limit as i64])?;
        while let Some(row) = rows.next()? {
            notes.push(LogNote {
                sequence: row.get::<_, i64>(0)? as u64,
                source: row.get(1)?,
                line: row.get(2)?,
            });
        }
        notes.reverse();
        Ok(notes)
    }

    pub fn inputs(&self, play_id: &str, action: &str) -> Result<Option<String>, rusqlite::Error> {
        self.connection
            .query_row(
                "SELECT inputs FROM turns WHERE play_id = ?1 AND action = ?2 ORDER BY id DESC LIMIT 1",
                params![play_id, action],
                |row| row.get(0),
            )
            .optional()
    }
}

fn has_column(connection: &Connection, table: &str, column: &str) -> Result<bool, rusqlite::Error> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn default_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(home) = home {
        if cfg!(target_os = "macos") {
            return home.join("Library/Application Support/gallean-agent/memory.sqlite");
        }
        return home.join(".local/share/gallean-agent/memory.sqlite");
    }
    PathBuf::from("gallean-agent-memory.sqlite")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_a_turn_for_one_play_and_keeps_another_separate() {
        let path = std::env::temp_dir().join(format!(
            "gallean-agent-memory-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let memory = SessionMemory::open(&path).unwrap();
        memory
            .record("play-a", 2, "gold 3\nActions:\n0. end turn", "0. end turn")
            .unwrap();
        memory
            .record(
                "play-a",
                3,
                "gold 4\nActions:\n1. move s to 6,7",
                "1. move s to 6,7",
            )
            .unwrap();
        memory.record("play-b", 9, "other", "0. quicksave").unwrap();

        let notes = memory.recent("play-a", 10).unwrap();
        assert_eq!(
            notes,
            vec![
                TurnNote {
                    turn: 2,
                    action: "0. end turn".into(),
                },
                TurnNote {
                    turn: 3,
                    action: "1. move s to 6,7".into(),
                },
            ]
        );
        assert_eq!(
            memory
                .inputs("play-a", "1. move s to 6,7")
                .unwrap()
                .as_deref(),
            Some("gold 4\nActions:\n1. move s to 6,7")
        );
        assert_eq!(memory.recent("play-b", 10).unwrap().len(), 1);

        memory
            .record_log("play-a", 1, "world", "WorldTurnEndedEvent")
            .unwrap();
        memory
            .record_log("play-a", 2, "battle", "WorldStackMovedEvent")
            .unwrap();
        memory
            .record_log("play-a", 2, "battle", "duplicate")
            .unwrap();
        memory.record_log("play-b", 1, "world", "other").unwrap();
        assert_eq!(
            memory.recent_logs("play-a", 10).unwrap(),
            vec![
                LogNote {
                    sequence: 1,
                    source: "world".into(),
                    line: "WorldTurnEndedEvent".into(),
                },
                LogNote {
                    sequence: 2,
                    source: "battle".into(),
                    line: "WorldStackMovedEvent".into(),
                },
            ]
        );
        assert_eq!(memory.recent_logs("play-b", 10).unwrap().len(), 1);

        drop(memory);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn adds_the_log_source_column_to_an_existing_database() {
        let path = std::env::temp_dir().join(format!(
            "gallean-agent-logs-migration-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE logs (
                        play_id TEXT NOT NULL,
                        sequence INTEGER NOT NULL,
                        line TEXT NOT NULL,
                        PRIMARY KEY (play_id, sequence)
                    );",
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO logs (play_id, sequence, line) VALUES ('play-a', 1, 'old')",
                    [],
                )
                .unwrap();
        }
        let memory = SessionMemory::open(&path).unwrap();
        memory.record_log("play-a", 2, "battle", "new").unwrap();
        assert_eq!(
            memory.recent_logs("play-a", 10).unwrap(),
            vec![
                LogNote {
                    sequence: 1,
                    source: "world".into(),
                    line: "old".into(),
                },
                LogNote {
                    sequence: 2,
                    source: "battle".into(),
                    line: "new".into(),
                },
            ]
        );
        drop(memory);
        let _ = std::fs::remove_file(path);
    }
}
