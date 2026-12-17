//! The tools for a DJ unit on the network (an SC LIVE 4, a Prime player), which the backend
//! follows over StageLinQ: connecting to it, what its decks do, letting it go.

use std::time::Duration;

use open_engine_api::v1::{
    FindTracksByPathRequest, GetStageLinqStateRequest, SetStageLinqEnabledRequest, StageLinqDeck,
    StageLinqState, StageLinqStatus,
};
use serde_json::{Map, Value, json};

use super::{Args, Outcome, Session, brief, list_tracks, minutes, round1};

/// How long `connect_dj_unit` waits for a unit to be connected.
const CONNECT_WAIT: Duration = Duration::from_secs(8);

impl Session {
    pub(super) async fn connect_dj_unit(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.backend().await?.stage_linq();
        let mut state = client
            .set_enabled(SetStageLinqEnabledRequest { enabled: true })
            .await?
            .into_inner();
        // A unit answers within a second or two of being heard.
        let deadline = tokio::time::Instant::now() + CONNECT_WAIT;
        while state.status() != StageLinqStatus::Connected && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(250)).await;
            state = client
                .get_state(GetStageLinqStateRequest {})
                .await?
                .into_inner();
        }
        self.describe_dj_unit(args, state).await
    }

    pub(super) async fn dj_unit_status(&mut self, args: &Args<'_>) -> Outcome {
        let state = self
            .backend()
            .await?
            .stage_linq()
            .get_state(GetStageLinqStateRequest {})
            .await?
            .into_inner();
        self.describe_dj_unit(args, state).await
    }

    pub(super) async fn disconnect_dj_unit(&mut self, args: &Args<'_>) -> Outcome {
        let state = self
            .backend()
            .await?
            .stage_linq()
            .set_enabled(SetStageLinqEnabledRequest { enabled: false })
            .await?
            .into_inner();
        self.describe_dj_unit(args, state).await
    }

    /// The state as an answer: the unit and its decks, each loaded deck with its track in the
    /// open library (the one `library_id` names, else the one opened last) if one is open.
    async fn describe_dj_unit(&mut self, args: &Args<'_>, state: StageLinqState) -> Outcome {
        let mut answer = Map::new();
        let status = match state.status() {
            StageLinqStatus::Off | StageLinqStatus::Unspecified => "off",
            StageLinqStatus::Searching => "searching",
            StageLinqStatus::Connecting => "connecting",
            StageLinqStatus::Connected => "connected",
            StageLinqStatus::Failed => "failed",
        };
        answer.insert("status".into(), status.into());
        if let Some(error) = &state.error {
            answer.insert("error".into(), error.clone().into());
        }
        if state.status() == StageLinqStatus::Searching {
            answer.insert(
                "hint".into(),
                "no unit heard yet: it must be on the same network (a direct cable needs this computer to hand out an address or use link-local addressing) and UDP port 51337 must not be blocked by a firewall".into(),
            );
        }
        let Some(unit) = state.unit else {
            return Ok(Value::Object(answer));
        };
        answer.insert("unit".into(), unit.name.clone().into());
        if !unit.software_name.is_empty() {
            answer.insert(
                "software".into(),
                format!("{} {}", unit.software_name, unit.software_version).into(),
            );
        }
        answer.insert("address".into(), unit.address.clone().into());

        let tracks = self.library_tracks_of(args, &unit.decks).await?;
        let decks: Vec<Value> = unit
            .decks
            .iter()
            .zip(tracks)
            .map(|(deck, track)| describe_deck(deck, track))
            .collect();
        if !decks.is_empty() {
            answer.insert("decks".into(), decks.into());
        }
        Ok(Value::Object(answer))
    }

    /// The tracks of the open library on the loaded decks, in the decks' order (none if no
    /// library is open, or for a deck whose track it lacks).
    async fn library_tracks_of(
        &mut self,
        args: &Args<'_>,
        decks: &[StageLinqDeck],
    ) -> Result<Vec<Option<Value>>, super::Failure> {
        let paths: Vec<String> = decks
            .iter()
            .map(|deck| {
                if deck.loaded {
                    deck.drive_path.clone()
                } else {
                    String::new()
                }
            })
            .collect();
        if self.open.is_empty() || paths.iter().all(String::is_empty) {
            return Ok(vec![None; decks.len()]);
        }
        let mut client = self.library(args).await?;
        let found = client
            .find_tracks_by_path(FindTracksByPathRequest {
                paths: paths.clone(),
            })
            .await?
            .into_inner()
            .tracks;
        let tracks = list_tracks(&mut client).await?;
        Ok(found
            .iter()
            .zip(&paths)
            .map(|(found, path)| {
                found
                    .track_id
                    .filter(|_| !path.is_empty())
                    .and_then(|id| tracks.get(id as usize))
                    .map(brief)
            })
            .collect())
    }
}

fn describe_deck(deck: &StageLinqDeck, library_track: Option<Value>) -> Value {
    let mut entry = Map::new();
    entry.insert("deck".into(), deck.number.into());
    entry.insert("loaded".into(), deck.loaded.into());
    if !deck.loaded {
        return Value::Object(entry);
    }
    if !deck.title.is_empty() {
        entry.insert("title".into(), deck.title.clone().into());
    }
    if !deck.artist.is_empty() {
        entry.insert("artist".into(), deck.artist.clone().into());
    }
    if !deck.drive_path.is_empty() {
        entry.insert(
            "file".into(),
            json!({"drive": deck.drive, "path": deck.drive_path}),
        );
    } else if !deck.network_path.is_empty() {
        entry.insert("file".into(), deck.network_path.clone().into());
    }
    entry.insert("playing".into(), deck.playing.into());
    entry.insert("bpm".into(), round1(deck.bpm).into());
    if deck.track_bpm > 0.0 {
        entry.insert("track_bpm".into(), round1(deck.track_bpm).into());
    }
    entry.insert(
        "position".into(),
        minutes(deck.position_seconds.max(0.0) as u32).into(),
    );
    if deck.length_seconds > 0.0 {
        entry.insert("length".into(), minutes(deck.length_seconds as u32).into());
    }
    entry.insert("fader".into(), round1(deck.fader).into());
    if deck.master {
        entry.insert("master".into(), true.into());
    }
    if let Some(track) = library_track {
        entry.insert("library_track".into(), track);
    }
    Value::Object(entry)
}
