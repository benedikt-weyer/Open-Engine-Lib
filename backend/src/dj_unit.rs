//! Following a DJ unit over StageLinQ (the `stagelinq` crate does the protocol): whether it
//! is on, the follower while it is, what it reports in the API's terms, and finding a deck's
//! track in a library by its path. `service/dj_unit.rs` serves it.

use std::sync::Mutex;

use open_engine_api::v1 as api;
use stagelinq::{Follower, Identity, Status};
use tokio::sync::watch;

use crate::library::Track;

/// Turns following on and off, and says what is followed.
pub struct DjUnit {
    follower: Mutex<Option<Follower>>,
    /// Changes whenever following is turned on or off, so watchers pick up the new follower.
    switched: watch::Sender<u64>,
}

impl Default for DjUnit {
    fn default() -> Self {
        Self {
            follower: Mutex::new(None),
            switched: watch::Sender::new(0),
        }
    }
}

impl DjUnit {
    /// Starts or stops following (doing nothing if it already is as asked). Must be called
    /// within the tokio runtime.
    pub fn set_enabled(&self, enabled: bool) {
        let mut follower = self.follower.lock().expect("follower lock");
        if enabled == follower.is_some() {
            return;
        }
        *follower = enabled.then(|| {
            Follower::start(Identity::new(
                "open-engine-lib",
                "Open Engine Lib",
                env!("CARGO_PKG_VERSION"),
            ))
        });
        self.switched.send_modify(|count| *count += 1);
    }

    /// Changes whenever following is turned on or off.
    pub fn switches(&self) -> watch::Receiver<u64> {
        self.switched.subscribe()
    }

    /// The follower's status, to wait for its changes; `None` while off.
    pub fn statuses(&self) -> Option<watch::Receiver<Status>> {
        self.follower
            .lock()
            .expect("follower lock")
            .as_ref()
            .map(Follower::watch)
    }

    /// The state now, as the API says it.
    pub fn snapshot(&self) -> api::StageLinqState {
        let follower = self.follower.lock().expect("follower lock");
        let Some(follower) = follower.as_ref() else {
            return api::StageLinqState {
                enabled: false,
                status: api::StageLinqStatus::Off as i32,
                unit: None,
                error: None,
            };
        };
        let mut error = follower.last_error();
        let (status, unit) = match follower.status() {
            Status::Searching => (api::StageLinqStatus::Searching, None),
            Status::Connecting { name, address } => (
                api::StageLinqStatus::Connecting,
                Some(api::StageLinqUnit {
                    name,
                    address: address.to_string(),
                    ..Default::default()
                }),
            ),
            Status::Connected(unit) => (api::StageLinqStatus::Connected, Some(unit_to_api(&unit))),
            Status::Failed(reason) => {
                error = Some(reason);
                (api::StageLinqStatus::Failed, None)
            }
        };
        api::StageLinqState {
            enabled: true,
            status: status as i32,
            unit,
            error,
        }
    }
}

fn unit_to_api(unit: &stagelinq::Unit) -> api::StageLinqUnit {
    api::StageLinqUnit {
        name: unit.name.clone(),
        software_name: unit.software_name.clone(),
        software_version: unit.software_version.clone(),
        address: unit.address.to_string(),
        decks: unit.decks.iter().map(deck_to_api).collect(),
    }
}

fn deck_to_api(deck: &stagelinq::Deck) -> api::StageLinqDeck {
    let (drive, drive_path) = stagelinq::split_network_path(&deck.network_path).unwrap_or_default();
    api::StageLinqDeck {
        number: u32::from(deck.number),
        loaded: deck.loaded,
        title: deck.title.clone(),
        artist: deck.artist.clone(),
        network_path: deck.network_path.clone(),
        drive: drive.to_owned(),
        drive_path: drive_path.to_owned(),
        playing: deck.playing,
        bpm: deck.bpm,
        track_bpm: deck.track_bpm,
        position_seconds: deck.position,
        speed: deck.speed,
        length_seconds: deck.length,
        beat: deck.beat,
        total_beats: deck.total_beats,
        fader: deck.fader,
        master: deck.master,
        key: deck.key,
    }
}

/// The folders and file of a path, without the `.` and `..` it starts with (a library's track
/// paths are relative to its `Engine Library` folder: `../Engine-Tracks/A/B.flac`).
fn components(path: &str) -> Vec<&str> {
    path.split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
        .collect()
}

/// How many parts at the end two paths have in common (file names compared exactly, as a
/// player does on its drives' file systems... except for case, which FAT and exFAT ignore).
fn common_tail(a: &[&str], b: &[&str]) -> usize {
    a.iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
        .count()
}

/// The track whose file is at `drive_path` (as a unit names it within its drive): the one
/// whose path ends the same way in the most parts, the file name at least. Streaming tracks
/// have no file and are left out.
pub fn find_track(tracks: &[Track], drive_path: &str) -> Option<usize> {
    let wanted = components(drive_path);
    if wanted.is_empty() {
        return None;
    }
    let mut best: Option<(usize, usize)> = None;
    for (index, track) in tracks.iter().enumerate() {
        if track.streaming {
            continue;
        }
        let common = common_tail(&components(&track.relative_path), &wanted);
        if common > 0 && best.is_none_or(|(_, most)| common > most) {
            best = Some((index, common));
        }
    }
    best.map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(relative_path: &str) -> Track {
        Track {
            relative_path: relative_path.to_owned(),
            ..Track::default()
        }
    }

    #[test]
    fn a_unit_path_finds_the_track_of_the_library() {
        let tracks = [
            track("../Engine-Tracks/Other/Album/1. Karla Blum - No Fear.flac"),
            track("../Engine-Tracks/Karla Blum/No Fear/1. Karla Blum - No Fear.flac"),
            track("../Engine-Tracks/Monika Kruse/Club Vibes/5. Latin Lovers.flac"),
        ];
        assert_eq!(
            find_track(
                &tracks,
                "Engine-Tracks/Karla Blum/No Fear/1. Karla Blum - No Fear.flac"
            ),
            Some(1),
            "the one with the most folders in common"
        );
        assert_eq!(
            find_track(
                &tracks,
                "Music/Monika Kruse/club vibes/5. LATIN LOVERS.flac"
            ),
            Some(2),
            "case is ignored, other folders further up don't matter"
        );
        assert_eq!(find_track(&tracks, "Engine-Tracks/Nobody/x.flac"), None);
        assert_eq!(find_track(&tracks, ""), None);
    }

    #[test]
    fn streaming_tracks_are_never_found() {
        let mut streaming = track("../Engine-Tracks/A/x.flac");
        streaming.streaming = true;
        assert_eq!(find_track(&[streaming], "Engine-Tracks/A/x.flac"), None);
    }

    #[test]
    fn off_until_turned_on() {
        let unit = DjUnit::default();
        let state = unit.snapshot();
        assert!(!state.enabled);
        assert_eq!(state.status(), api::StageLinqStatus::Off);
        assert!(unit.statuses().is_none());
    }
}
