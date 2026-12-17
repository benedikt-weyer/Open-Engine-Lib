//! Following a DJ unit: finding it on the network, connecting to it and keeping what its decks
//! do up to date (the track loaded, playing or not, the tempo, where the playhead is, the
//! channel faders), for as long as the [`Follower`] is kept.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::codec::{BeatFrame, EXIT, HOWDY, StateValue};
use crate::net::{BeatInfo, Directory, Discovery, Identity, StateMap};

/// How often we announce ourselves. Devices drop a program they have not heard of for a
/// few seconds.
const ANNOUNCE_EVERY: Duration = Duration::from_secs(1);
/// How long to wait after losing a unit (or failing to reach it) before trying again.
const RETRY_AFTER: Duration = Duration::from_secs(2);
/// The software of a unit's analyser, which announces itself as well but has no decks.
const ANALYZER: &str = "OfflineAnalyzer";
/// The sample rate assumed until the unit tells the track's.
const DEFAULT_SAMPLE_RATE: f64 = 44_100.0;
/// The most decks a unit has.
pub const MAX_DECKS: usize = 4;

/// One deck of the unit.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Deck {
    /// 1 to 4.
    pub number: u8,
    /// A track is loaded.
    pub loaded: bool,
    pub title: String,
    pub artist: String,
    /// Where the track's file is, as the unit names it:
    /// `net://<device>/<drive>/Engine-Tracks/Artist/Album/file.flac` for a track of a drive in
    /// the unit.
    pub network_path: String,
    pub playing: bool,
    /// The tempo the deck plays at.
    pub bpm: f64,
    /// The tempo of the track as analysed.
    pub track_bpm: f64,
    /// The playhead, in seconds into the track.
    pub position: f64,
    /// How fast the playhead moves: 1 at the track's own tempo (worked out from BeatInfo).
    pub speed: f64,
    /// The length of the track, in seconds (0 while unknown).
    pub length: f64,
    pub sample_rate: f64,
    /// The beat the playhead is at and how many beats the track has, as BeatInfo says.
    pub beat: f64,
    pub total_beats: f64,
    /// The channel fader of the deck, 0 to its top.
    pub fader: f64,
    /// The deck is the tempo master.
    pub master: bool,
    /// Engine's key number of the track (see `docs/engine-library-format.md`).
    pub key: Option<i32>,
    length_samples: f64,
}

impl Deck {
    fn new(number: u8) -> Self {
        Self {
            number,
            speed: 1.0,
            sample_rate: DEFAULT_SAMPLE_RATE,
            ..Self::default()
        }
    }

    /// The paths of the StateMap that make up a deck's state.
    pub fn paths(number: u8) -> Vec<String> {
        let deck = format!("/Engine/Deck{number}");
        let mut paths: Vec<String> = [
            "Track/SongLoaded",
            "Track/SongName",
            "Track/ArtistName",
            "Track/TrackNetworkPath",
            "Track/SampleRate",
            "Track/TrackLength",
            "Track/CurrentBPM",
            "Track/CurrentKeyIndex",
            "CurrentBPM",
            "PlayState",
            "DeckIsMaster",
        ]
        .iter()
        .map(|part| format!("{deck}/{part}"))
        .collect();
        paths.push(format!("/Mixer/CH{number}faderPosition"));
        paths
    }

    /// Takes a value of the StateMap that is about this deck (`part` is the path after
    /// `/Engine/DeckN/`, or `fader` for its channel fader).
    fn apply(&mut self, part: &str, value: &StateValue) {
        match part {
            "Track/SongLoaded" => self.loaded = value.as_bool().unwrap_or(false),
            "Track/SongName" => self.title = value.as_str().unwrap_or_default().to_owned(),
            "Track/ArtistName" => self.artist = value.as_str().unwrap_or_default().to_owned(),
            "Track/TrackNetworkPath" => {
                self.network_path = value.as_str().unwrap_or_default().to_owned();
            }
            "Track/SampleRate" => {
                if let Some(rate) = value.as_f64().filter(|rate| *rate > 0.0) {
                    self.sample_rate = rate;
                    self.update_length();
                }
            }
            "Track/TrackLength" => {
                self.length_samples = value.as_f64().unwrap_or(0.0).max(0.0);
                self.update_length();
            }
            "Track/CurrentBPM" => self.track_bpm = value.as_f64().unwrap_or(0.0),
            "Track/CurrentKeyIndex" => self.key = value.as_f64().map(|key| key as i32),
            "CurrentBPM" => self.bpm = value.as_f64().unwrap_or(0.0),
            "PlayState" => self.playing = value.as_bool().unwrap_or(false),
            "DeckIsMaster" => self.master = value.as_bool().unwrap_or(false),
            "fader" => self.fader = value.as_f64().unwrap_or(0.0),
            _ => {}
        }
    }

    fn update_length(&mut self) {
        self.length = self.length_samples / self.sample_rate;
    }
}

/// A unit the follower is connected to.
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    /// The name it announces ("scx4" for an SC LIVE 4).
    pub name: String,
    pub software_name: String,
    pub software_version: String,
    pub address: IpAddr,
    pub decks: Vec<Deck>,
}

impl Unit {
    fn new(name: String, software_name: String, software_version: String, address: IpAddr) -> Self {
        Self {
            name,
            software_name,
            software_version,
            address,
            decks: (1..=MAX_DECKS as u8).map(Deck::new).collect(),
        }
    }

    /// Takes a value of the StateMap. Gives whether it changed anything.
    pub fn apply(&mut self, path: &str, value: &StateValue) -> bool {
        let Some((number, part)) = deck_of(path) else {
            if path == "/Engine/DeckCount"
                && let Some(count) = value.as_f64()
            {
                let count = (count as usize).clamp(1, MAX_DECKS);
                if count != self.decks.len() {
                    self.decks.resize_with(count, || Deck::new(0));
                    for (index, deck) in self.decks.iter_mut().enumerate() {
                        deck.number = index as u8 + 1;
                    }
                    return true;
                }
            }
            return false;
        };
        let Some(deck) = self.decks.get_mut(usize::from(number) - 1) else {
            return false;
        };
        let before = deck.clone();
        deck.apply(part, value);
        *deck != before
    }

    /// Takes a BeatInfo frame: the playheads, and how fast they moved since `previous`.
    pub fn apply_beats(&mut self, frame: &BeatFrame, previous: Option<&BeatFrame>) {
        for (index, beat) in frame.decks.iter().enumerate() {
            let Some(deck) = self.decks.get_mut(index) else {
                break;
            };
            deck.position = beat.samples / deck.sample_rate;
            deck.beat = beat.beat;
            deck.total_beats = beat.total_beats;
            if beat.bpm > 0.0 {
                deck.bpm = beat.bpm;
            }
            if let Some((clock, before)) =
                previous.and_then(|previous| Some((previous.clock, previous.decks.get(index)?)))
            {
                let elapsed = frame.clock.saturating_sub(clock) as f64 / 1e9;
                if elapsed > 0.0 && elapsed < 1.0 {
                    let moved = (beat.samples - before.samples) / deck.sample_rate;
                    let measured = moved / elapsed;
                    // Leaned towards, since single frames are a little uneven.
                    deck.speed = if deck.playing && measured.is_finite() {
                        deck.speed + (measured - deck.speed) * 0.3
                    } else {
                        0.0
                    };
                }
            }
        }
    }
}

/// The deck a path is about (1 to 4) and the rest of the path; the channel faders count as
/// their deck's, with the part `fader`.
fn deck_of(path: &str) -> Option<(u8, &str)> {
    if let Some(rest) = path.strip_prefix("/Engine/Deck") {
        let (number, part) = rest.split_once('/')?;
        let number: u8 = number.parse().ok()?;
        return (1..=MAX_DECKS as u8)
            .contains(&number)
            .then_some((number, part));
    }
    let number: u8 = path
        .strip_prefix("/Mixer/CH")?
        .strip_suffix("faderPosition")?
        .parse()
        .ok()?;
    (1..=MAX_DECKS as u8)
        .contains(&number)
        .then_some((number, "fader"))
}

/// How the following goes.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Listening for a unit on the network.
    Searching,
    /// One was heard, and is being connected to.
    Connecting {
        name: String,
        address: IpAddr,
    },
    Connected(Unit),
    /// Could not listen on the network at all (the discovery port is taken, no network):
    /// tried again after a while.
    Failed(String),
}

impl Status {
    pub fn unit(&self) -> Option<&Unit> {
        match self {
            Self::Connected(unit) => Some(unit),
            _ => None,
        }
    }
}

/// Follows the first DJ unit that announces itself, and the next one when it goes away.
/// Stops (and tells the network it is going) when dropped.
pub struct Follower {
    status: watch::Receiver<Status>,
    /// Also why the unit was lost the last time, until the next one is connected.
    last_error: watch::Receiver<Option<String>>,
    task: JoinHandle<()>,
}

impl Follower {
    /// Starts following. Must be called within a tokio runtime.
    pub fn start(identity: Identity) -> Self {
        let (status_tx, status) = watch::channel(Status::Searching);
        let (error_tx, last_error) = watch::channel(None);
        let task = tokio::spawn(run(identity, status_tx, error_tx));
        Self {
            status,
            last_error,
            task,
        }
    }

    /// The status now; `changed()` on it waits for the next change.
    pub fn watch(&self) -> watch::Receiver<Status> {
        self.status.clone()
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    /// Why the last unit was lost or could not be reached.
    pub fn last_error(&self) -> Option<String> {
        self.last_error.borrow().clone()
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run(
    identity: Identity,
    status: watch::Sender<Status>,
    last_error: watch::Sender<Option<String>>,
) {
    loop {
        let discovery = match Discovery::bind(identity.clone()) {
            Ok(discovery) => discovery,
            Err(error) => {
                status.send_replace(Status::Failed(format!(
                    "cannot listen for DJ units on UDP port {}: {error}",
                    crate::codec::DISCOVERY_PORT
                )));
                tokio::time::sleep(RETRY_AFTER * 3).await;
                continue;
            }
        };
        let discovery = Arc::new(discovery);
        let announcer = Announcer::start(&discovery);

        loop {
            status.send_replace(Status::Searching);
            let (announcement, address) = match discovery.next().await {
                Ok(heard) => heard,
                Err(error) => {
                    status.send_replace(Status::Failed(error.to_string()));
                    tokio::time::sleep(RETRY_AFTER).await;
                    break;
                }
            };
            if announcement.action != HOWDY
                || announcement.port == 0
                || announcement.software_name == ANALYZER
            {
                continue;
            }
            // (An IPv4 link-local address and a DHCP one may both be heard: either works.)
            status.send_replace(Status::Connecting {
                name: announcement.source.clone(),
                address,
            });
            let unit = Unit::new(
                announcement.source.clone(),
                announcement.software_name.clone(),
                announcement.software_version.clone(),
                address,
            );
            let error = follow_unit(
                &discovery,
                SocketAddr::new(address, announcement.port),
                announcement.token,
                unit,
                &status,
                &last_error,
            )
            .await;
            last_error.send_replace(Some(error));
            status.send_replace(Status::Searching);
            tokio::time::sleep(RETRY_AFTER).await;
        }
        drop(announcer);
    }
}

/// Announces us once a second, and says goodbye on the network when dropped.
struct Announcer(JoinHandle<()>, Arc<Discovery>);

impl Announcer {
    fn start(discovery: &Arc<Discovery>) -> Self {
        let announcing = Arc::clone(discovery);
        let task = tokio::spawn(async move {
            let mut every = tokio::time::interval(ANNOUNCE_EVERY);
            loop {
                every.tick().await;
                let _ = announcing.announce(HOWDY).await;
            }
        });
        Self(task, Arc::clone(discovery))
    }
}

impl Drop for Announcer {
    fn drop(&mut self) {
        self.0.abort();
        // Best effort, without waiting: the socket is still there for a plain send.
        let discovery = Arc::clone(&self.1);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = discovery.announce(EXIT).await;
            });
        }
    }
}

/// Follows one unit until it is lost; gives why.
async fn follow_unit(
    discovery: &Discovery,
    directory_address: SocketAddr,
    device: crate::codec::Token,
    mut unit: Unit,
    status: &watch::Sender<Status>,
    last_error: &watch::Sender<Option<String>>,
) -> String {
    let token = discovery.identity().token;
    let mut directory = match Directory::connect(directory_address, token).await {
        Ok(directory) => directory,
        Err(error) => return format!("could not reach {}: {error}", unit.name),
    };
    let address = directory_address.ip();
    let state_map = match directory.port(StateMap::SERVICE) {
        Ok(port) => StateMap::connect(SocketAddr::new(address, port), token).await,
        Err(error) => Err(error),
    };
    let mut state_map = match state_map {
        Ok(state_map) => state_map,
        Err(error) => return format!("{}: StateMap: {error}", unit.name),
    };
    let beat_info = match directory.port(BeatInfo::SERVICE) {
        Ok(port) => BeatInfo::connect(SocketAddr::new(address, port), token).await,
        Err(error) => Err(error),
    };
    // (Without BeatInfo the decks are still shown, without playheads.)
    let mut beat_info = beat_info.ok();

    let mut subscribed = Ok(());
    for path in std::iter::once("/Engine/DeckCount".to_owned())
        .chain((1..=MAX_DECKS as u8).flat_map(Deck::paths))
    {
        subscribed = subscribed.and(state_map.subscribe(&path).await);
    }
    if let Err(error) = subscribed {
        return format!("{}: StateMap: {error}", unit.name);
    }

    last_error.send_replace(None);
    status.send_replace(Status::Connected(unit.clone()));
    let mut previous: Option<BeatFrame> = None;
    loop {
        tokio::select! {
            value = state_map.next() => match value {
                Ok((path, value)) => {
                    if unit.apply(&path, &value) {
                        status.send_replace(Status::Connected(unit.clone()));
                    }
                }
                Err(error) => return format!("{}: StateMap: {error}", unit.name),
            },
            frame = next_frame(&mut beat_info) => match frame {
                Ok(frame) => {
                    unit.apply_beats(&frame, previous.as_ref());
                    previous = Some(frame);
                    // (BeatInfo comes about 30 times a second; that many updates are fine
                    // for a watch channel, whose readers only see the latest.)
                    status.send_replace(Status::Connected(unit.clone()));
                }
                Err(error) => {
                    eprintln!("stagelinq: {}: BeatInfo: {error}", unit.name);
                    beat_info = None;
                }
            },
            heard = discovery.next() => {
                if let Ok((announcement, _)) = heard
                    && announcement.token == device
                    && announcement.action == EXIT
                {
                    return format!("{} went away", unit.name);
                }
            }
            error = directory.closed() => return format!("{}: {error}", unit.name),
        }
    }
}

async fn next_frame(beat_info: &mut Option<BeatInfo>) -> std::io::Result<BeatFrame> {
    match beat_info {
        Some(beat_info) => beat_info.next().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::DeckBeat;

    fn unit() -> Unit {
        Unit::new(
            "scx4".into(),
            "JP20".into(),
            "5.4.0".into(),
            "10.42.0.220".parse().unwrap(),
        )
    }

    #[test]
    fn paths_find_their_deck() {
        assert_eq!(
            deck_of("/Engine/Deck2/Track/SongName"),
            Some((2, "Track/SongName"))
        );
        assert_eq!(deck_of("/Engine/Deck4/PlayState"), Some((4, "PlayState")));
        assert_eq!(deck_of("/Mixer/CH3faderPosition"), Some((3, "fader")));
        assert_eq!(deck_of("/Engine/Deck5/PlayState"), None);
        assert_eq!(deck_of("/Engine/DeckCount"), None);
        assert_eq!(deck_of("/Engine/Master/MasterTempo"), None);
    }

    #[test]
    fn every_path_subscribed_to_is_understood() {
        for path in Deck::paths(1) {
            assert!(deck_of(&path).is_some(), "{path}");
        }
    }

    #[test]
    fn values_build_up_a_deck() {
        let mut unit = unit();
        let text = |text: &str| StateValue::Text(text.into());
        assert!(unit.apply("/Engine/Deck1/Track/SongName", &text("No Fear")));
        unit.apply("/Engine/Deck1/Track/ArtistName", &text("Karla Blum"));
        unit.apply("/Engine/Deck1/Track/SongLoaded", &StateValue::Bool(true));
        unit.apply("/Engine/Deck1/PlayState", &StateValue::Bool(true));
        unit.apply(
            "/Engine/Deck1/Track/TrackLength",
            &StateValue::Number(11_127_296.0),
        );
        unit.apply(
            "/Engine/Deck1/Track/SampleRate",
            &StateValue::Number(44_100.0),
        );
        unit.apply("/Mixer/CH1faderPosition", &StateValue::Number(1.27));
        assert!(
            !unit.apply("/Mixer/CH1faderPosition", &StateValue::Number(1.27)),
            "the same value again changes nothing"
        );

        let deck = &unit.decks[0];
        assert_eq!(deck.number, 1);
        assert_eq!(
            (deck.title.as_str(), deck.artist.as_str()),
            ("No Fear", "Karla Blum")
        );
        assert!(deck.loaded && deck.playing);
        assert!((deck.length - 252.32).abs() < 0.01, "{}", deck.length);
        assert_eq!(deck.fader, 1.27);
        assert_eq!(unit.decks[1], Deck::new(2), "the others are untouched");
    }

    #[test]
    fn the_deck_count_resizes_and_renumbers() {
        let mut unit = unit();
        assert!(unit.apply("/Engine/DeckCount", &StateValue::Number(2.0)));
        assert_eq!(unit.decks.len(), 2);
        assert!(unit.apply("/Engine/DeckCount", &StateValue::Number(4.0)));
        assert_eq!(
            unit.decks
                .iter()
                .map(|deck| deck.number)
                .collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        assert!(!unit.apply("/Engine/Deck3/PlayState", &StateValue::Bool(false)));
    }

    #[test]
    fn beat_frames_move_the_playheads_and_measure_the_speed() {
        let mut unit = unit();
        unit.apply("/Engine/Deck1/PlayState", &StateValue::Bool(true));
        let frame = |clock: u64, samples: f64| BeatFrame {
            clock,
            decks: vec![DeckBeat {
                beat: 1.0,
                total_beats: 500.0,
                bpm: 128.0,
                samples,
            }],
        };
        let first = frame(1_000_000_000, 44_100.0);
        unit.apply_beats(&first, None);
        assert_eq!(unit.decks[0].position, 1.0);
        assert_eq!(unit.decks[0].bpm, 128.0);

        // A tenth of a second later, 8% faster: the speed leans towards 1.08.
        let mut previous = first;
        for step in 1..=30 {
            let next = frame(
                1_000_000_000 + step * 100_000_000,
                44_100.0 * (1.0 + 0.108 * step as f64),
            );
            unit.apply_beats(&next, Some(&previous));
            previous = next;
        }
        assert!(
            (unit.decks[0].speed - 1.08).abs() < 0.001,
            "{}",
            unit.decks[0].speed
        );
    }
}
