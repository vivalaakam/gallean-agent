use std::sync::Mutex;

use crate::memory::SessionMemory;
use crate::protocol::{LogLine, LogSource};

const MAX_ENTRIES: usize = 2000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameLogEntry {
    pub sequence: u64,
    pub source: LogSource,
    pub text: String,
}

/// Log lines received from the game, kept for the window and persisted per play session.
pub struct GameLog {
    state: Mutex<State>,
}

struct State {
    memory: Option<SessionMemory>,
    play_id: Option<String>,
    entries: Vec<GameLogEntry>,
    last_sequence: u64,
}

impl GameLog {
    pub fn open() -> Self {
        Self::with_memory(SessionMemory::open_default().ok())
    }

    pub fn detached() -> Self {
        Self::with_memory(None)
    }

    fn with_memory(memory: Option<SessionMemory>) -> Self {
        Self {
            state: Mutex::new(State {
                memory,
                play_id: None,
                entries: Vec::new(),
                last_sequence: 0,
            }),
        }
    }

    pub fn record(&self, play_id: Option<&str>, lines: &[LogLine]) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(id) = play_id {
            if state.play_id.as_deref() != Some(id) {
                state.play_id = Some(id.to_owned());
                state.last_sequence = 0;
                state.entries.clear();
            }
        }
        for line in lines {
            if line.sequence <= state.last_sequence {
                continue;
            }
            state.last_sequence = line.sequence;
            state.entries.push(GameLogEntry {
                sequence: line.sequence,
                source: line.source,
                text: line.text.clone(),
            });
            if let (Some(memory), Some(id)) = (&state.memory, state.play_id.as_deref()) {
                if let Err(error) =
                    memory.record_log(id, line.sequence, line.source.as_str(), &line.text)
                {
                    tracing::warn!(%error, "could not store game log");
                }
            }
        }
        if state.entries.len() > MAX_ENTRIES {
            let excess = state.entries.len() - MAX_ENTRIES;
            state.entries.drain(..excess);
        }
    }

    pub fn entries(&self) -> Vec<GameLogEntry> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .clone()
    }

    #[cfg(test)]
    pub fn last_sequence(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_sequence
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_new_lines_and_resets_for_another_play() {
        let log = GameLog::detached();
        let line = |sequence, source, text: &str| LogLine {
            sequence,
            source,
            text: text.into(),
        };
        log.record(
            Some("play-a"),
            &[
                line(1, LogSource::World, "first"),
                line(2, LogSource::Battle, "second"),
            ],
        );
        log.record(
            Some("play-a"),
            &[
                line(2, LogSource::Battle, "second"),
                line(3, LogSource::World, "third"),
            ],
        );
        assert_eq!(
            log.entries()
                .into_iter()
                .map(|entry| (entry.source, entry.text))
                .collect::<Vec<_>>(),
            vec![
                (LogSource::World, "first".into()),
                (LogSource::Battle, "second".into()),
                (LogSource::World, "third".into()),
            ]
        );
        assert_eq!(log.last_sequence(), 3);

        log.record(Some("play-b"), &[line(1, LogSource::Battle, "other")]);
        assert_eq!(
            log.entries()
                .into_iter()
                .map(|entry| (entry.source, entry.text))
                .collect::<Vec<_>>(),
            vec![(LogSource::Battle, "other".into())]
        );
    }
}
