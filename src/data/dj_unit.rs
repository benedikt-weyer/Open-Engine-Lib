//! The DJ unit followed over StageLinQ ("Control software from controller"), as the UI shows
//! it. The backend finds the unit and follows it (`StageLinqService`); this keeps what it
//! reported last, runs a clock per deck between the reports (as `clock.rs` does for the
//! player), and remembers which track of the shown library each deck's file is.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use open_engine_api::v1::{StageLinqDeck, StageLinqState, StageLinqStatus};

use crate::clock::Clock;

/// The most decks a unit has.
pub const DECKS: usize = 4;

/// Whether the track on a deck is in the shown library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup {
    /// The backend is being asked.
    Pending,
    Found(u32),
    /// The library has no track with that file.
    Missing,
}

#[derive(Debug)]
pub struct DjUnit {
    /// What the backend said last. `None` until it has said anything.
    state: Option<StageLinqState>,
    /// Why the backend can't be asked about the unit.
    pub error: Option<String>,
    /// The playhead of each deck, running on between the reports.
    clocks: [Clock; DECKS],
    /// The tracks found for the decks' files, by library id and the file's path on its drive.
    tracks: HashMap<(u64, String), Lookup>,
}

impl Default for DjUnit {
    fn default() -> Self {
        Self {
            state: None,
            error: None,
            clocks: [Clock::new(Instant::now()); DECKS],
            tracks: HashMap::new(),
        }
    }
}

impl DjUnit {
    /// Takes the state the backend reported.
    pub fn update(&mut self, state: StageLinqState, now: Instant) {
        if let Some(unit) = &state.unit {
            for deck in &unit.decks {
                let Some(clock) = deck_index(deck.number).map(|index| &mut self.clocks[index])
                else {
                    continue;
                };
                let rate = if deck.speed > 0.0 { deck.speed } else { 1.0 };
                clock.report_at_rate(deck.position_seconds, deck.playing, rate, now);
            }
        }
        self.state = Some(state);
        self.error = None;
    }

    pub fn status(&self) -> StageLinqStatus {
        self.state
            .as_ref()
            .map_or(StageLinqStatus::Off, StageLinqState::status)
    }

    /// The unit's name while connected (or connecting).
    pub fn unit_name(&self) -> Option<&str> {
        self.state
            .as_ref()?
            .unit
            .as_ref()
            .map(|unit| unit.name.as_str())
    }

    /// Why the unit can't be followed or was lost, as the backend or the connection says.
    pub fn problem(&self) -> Option<&str> {
        self.error
            .as_deref()
            .or_else(|| self.state.as_ref()?.error.as_deref())
    }

    /// Deck `number` (1 to 4) of the connected unit.
    pub fn deck(&self, number: u8) -> Option<&StageLinqDeck> {
        if self.status() != StageLinqStatus::Connected {
            return None;
        }
        self.state
            .as_ref()?
            .unit
            .as_ref()?
            .decks
            .iter()
            .find(|deck| deck.number == u32::from(number))
    }

    /// The clock of deck `number`'s playhead.
    pub fn clock(&self, number: u8) -> Clock {
        deck_index(u32::from(number)).map_or(Clock::new(Instant::now()), |index| self.clocks[index])
    }

    /// What is known of the track on deck `number` in the library `library`: `None` while no
    /// track is loaded (or its file can't be named) or it has not been asked about yet.
    pub fn track(&self, library: u64, number: u8) -> Option<Lookup> {
        let deck = self.deck(number).filter(|deck| deck.loaded)?;
        self.tracks
            .get(&(library, deck.drive_path.clone()))
            .copied()
    }

    /// The files of the loaded decks that have not been looked up in `library` yet; they
    /// count as being looked up from now on.
    pub fn claim_lookups(&mut self, library: u64) -> Vec<String> {
        let wanted: HashSet<String> = (1..=DECKS as u8)
            .filter_map(|number| self.deck(number))
            .filter(|deck| deck.loaded && !deck.drive_path.is_empty())
            .map(|deck| deck.drive_path.clone())
            .collect();
        let mut paths: Vec<String> = wanted
            .into_iter()
            .filter(|path| !self.tracks.contains_key(&(library, path.clone())))
            .collect();
        paths.sort();
        for path in &paths {
            self.tracks.insert((library, path.clone()), Lookup::Pending);
        }
        paths
    }

    /// Takes what the backend found for the paths `asked`: the track id for each path (`None`:
    /// the library has none), or `None` if it could not be asked (they are asked again later).
    pub fn found(
        &mut self,
        library: u64,
        asked: &[String],
        answer: Option<Vec<(String, Option<u32>)>>,
    ) {
        match answer {
            Some(found) => {
                for (path, id) in found {
                    let lookup = id.map_or(Lookup::Missing, Lookup::Found);
                    self.tracks.insert((library, path), lookup);
                }
            }
            None => {
                for path in asked {
                    self.tracks.remove(&(library, path.clone()));
                }
            }
        }
    }

    /// Forgets the tracks found (the library was read again, so its ids may mean other tracks).
    pub fn forget_tracks(&mut self) {
        self.tracks.clear();
    }
}

fn deck_index(number: u32) -> Option<usize> {
    let index = usize::try_from(number).ok()?.checked_sub(1)?;
    (index < DECKS).then_some(index)
}

#[cfg(test)]
mod tests {
    use open_engine_api::v1::StageLinqUnit;

    use super::*;

    fn connected(decks: Vec<StageLinqDeck>) -> StageLinqState {
        StageLinqState {
            enabled: true,
            status: StageLinqStatus::Connected as i32,
            unit: Some(StageLinqUnit {
                name: "scx4".into(),
                decks,
                ..Default::default()
            }),
            error: None,
        }
    }

    fn deck(number: u32, path: &str) -> StageLinqDeck {
        StageLinqDeck {
            number,
            loaded: !path.is_empty(),
            drive_path: path.into(),
            position_seconds: 30.0,
            playing: true,
            speed: 1.0,
            ..Default::default()
        }
    }

    #[test]
    fn looks_up_each_file_once_per_library() {
        let mut unit = DjUnit::default();
        unit.update(
            connected(vec![
                deck(1, "Engine-Tracks/a.flac"),
                deck(2, ""),
                deck(3, "Engine-Tracks/a.flac"),
            ]),
            Instant::now(),
        );
        assert_eq!(unit.claim_lookups(1), ["Engine-Tracks/a.flac"]);
        assert!(unit.claim_lookups(1).is_empty(), "asked already");
        assert_eq!(unit.track(1, 1), Some(Lookup::Pending));
        assert_eq!(unit.track(1, 2), None, "nothing loaded");

        unit.found(1, &[], Some(vec![("Engine-Tracks/a.flac".into(), Some(7))]));
        assert_eq!(unit.track(1, 1), Some(Lookup::Found(7)));
        assert_eq!(unit.track(1, 3), Some(Lookup::Found(7)));
        assert_eq!(
            unit.claim_lookups(2),
            ["Engine-Tracks/a.flac"],
            "another library"
        );

        unit.found(2, &["Engine-Tracks/a.flac".into()], None);
        assert_eq!(unit.track(2, 1), None, "asked again later");
        unit.forget_tracks();
        assert_eq!(unit.track(1, 1), None);
    }

    #[test]
    fn the_decks_clocks_follow_the_reports() {
        let mut unit = DjUnit::default();
        let now = Instant::now();
        unit.update(connected(vec![deck(2, "x.flac")]), now);
        let later = now + std::time::Duration::from_millis(500);
        assert!((unit.clock(2).position(later, 300.0) - 30.5).abs() < 1e-6);
        assert_eq!(unit.clock(1).position(later, 300.0), 0.0, "untouched");
    }

    #[test]
    fn decks_are_only_there_while_connected() {
        let mut unit = DjUnit::default();
        assert_eq!(unit.status(), StageLinqStatus::Off);
        let mut state = connected(vec![deck(1, "x.flac")]);
        state.status = StageLinqStatus::Connecting as i32;
        unit.update(state, Instant::now());
        assert!(unit.deck(1).is_none());
        assert_eq!(unit.unit_name(), Some("scx4"));
    }
}
