//! The backend process and the gRPC client the UI talks to it with.
//!
//! The UI starts the backend (`open-engine-backend`, found next to this program),
//! which listens on a loopback port and tells us the address on its first line of
//! output. Every request carries a random per-launch token, so other programs on
//! the machine can't use the port. The backend exits by itself when we exit,
//! because it watches the pipe on its stdin; dropping the last [`Backend`] also
//! kills it right away.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use open_engine_api::v1::backend_service_client::BackendServiceClient;
use open_engine_api::v1::controller_service_client::ControllerServiceClient;
use open_engine_api::v1::library_service_client::LibraryServiceClient;
use open_engine_api::v1::playback_service_client::PlaybackServiceClient;
use open_engine_api::v1::stage_linq_service_client::StageLinqServiceClient;
use open_engine_api::v1::{
    AnalysisOrigin as AnalysisOriginState, AnalyzeTrackRequest, AnalyzeTrackResponse,
    BeginScratchRequest, CancelLearnRequest, ClearBindingRequest, CloseLibraryRequest,
    ControllerAction, ControllerState, CreatePlaylistRequest, CreateProfileRequest,
    CreateSmartPlaylistRequest, DeletePlaylistRequest, DeleteProfileRequest, DetectCuesRequest,
    DetectTrackTagsRequest, EndScratchRequest, GetAlbumArtRequest, GetCuesRequest, GetInfoRequest,
    GetLibraryStatusRequest, GetLibrarySyncDiffRequest, GetLibrarySyncDiffResponse,
    GetLoopsRequest, GetOriginPrefixRequest, GetOriginPrefixResponse, GetProgressRequest,
    GetSyncDiffRequest, GetSyncDiffResponse, GetWaveformRequest, ImportFolderRequest,
    ImportFolderResponse, LearnRequest, ListPlaylistsRequest, ListTracksRequest,
    MigrateOriginsRequest, MigrateOriginsResponse, MovePlaylistRequest, MoveScratchRequest,
    MoveTrackInPlaylistRequest, NameOrder, NextRequest, OpenLibraryRequest, OpenLocalFolderRequest,
    OperationProgress, PlayRequest, PlaybackStatus, PreviewFolderImportRequest, PreviousRequest,
    PullFromSourceRequest, PullFromSourceResponse, RemoveStreamingTracksRequest,
    RemoveStreamingTracksResponse, RemoveTrackFromPlaylistRequest, RemoveTracksRequest,
    RemoveTracksResponse, RenamePlaylistRequest, RenameProfileRequest, RepairLibraryRequest,
    RepairLibraryResponse, ReplaceOriginPrefixRequest, ReplaceOriginPrefixResponse,
    SaveLibraryAsRequest, SeekRequest, SelectProfileRequest, SetControllerEnabledRequest,
    SetCuesRequest, SetGenreRequest, SetLoopsRequest, SetPosition as SetPositionState,
    SetRatingRequest, SetTrackTagsRequest, SmartRules, SoundSwitchState, StopRequest,
    SyncToLibraryRequest, SyncToLibraryResponse, SyncToSourceRequest, SyncToSourceResponse,
    TogglePauseRequest, TrackTagState, UpdateSmartPlaylistRequest, Vocal as VocalState,
    WatchControllerRequest,
};
use open_engine_api::{API_VERSION, AUTHORIZATION, LIBRARY_SLOT, LISTENING_PREFIX, TOKEN_ENV};
use tonic::metadata::MetadataValue;
use tonic::service::Interceptor;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Channel, Endpoint};
use tonic::{Request, Status};

use crate::cues::Cue;
use crate::loops::Loop;
use crate::model::{AnalysisOrigin, Kind, Library, Lighting, Playlist, SetPosition, Tags, Track};
use crate::waveform::{BeatGrid, Marker, Waveform};

/// Overrides where to find the backend executable.
const BACKEND_ENV: &str = "OPEN_ENGINE_BACKEND";
const BACKEND_NAME: &str = "open-engine-backend";
/// How long the backend gets to start and report its address.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// Replies like the playlist list can exceed gRPC's 4 MB default for big libraries.
const MAX_MESSAGE_SIZE: usize = 64 * 1024 * 1024;

/// Adds the launch token to every request, and says which of the open libraries the
/// request is about.
#[derive(Clone)]
struct Token {
    bearer: MetadataValue<tonic::metadata::Ascii>,
    /// The open library the requests are about (the id the backend gave it), if one.
    library: Option<u64>,
}

impl Interceptor for Token {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        request
            .metadata_mut()
            .insert(AUTHORIZATION, self.bearer.clone());
        if let Some(id) = self.library {
            request.metadata_mut().insert(
                LIBRARY_SLOT,
                id.to_string()
                    .parse()
                    .map_err(|_| Status::internal("bad id"))?,
            );
        }
        Ok(request)
    }
}

type Connection = InterceptedService<Channel, Token>;

/// The running backend process. Dropping it stops the backend.
struct Process {
    child: Child,
    /// Held open on purpose: the backend exits when the other end closes.
    _stdin: ChildStdin,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A connection to a running backend. Cheap to clone; the process stops when the
/// last clone is gone.
#[derive(Clone)]
pub struct Backend {
    _process: Arc<Process>,
    channel: Channel,
    token: Token,
    library: LibraryServiceClient<Connection>,
    playback: PlaybackServiceClient<Connection>,
    controller: ControllerServiceClient<Connection>,
    stage_linq: StageLinqServiceClient<Connection>,
}

impl Backend {
    fn new(process: Arc<Process>, channel: Channel, token: Token) -> Self {
        Self {
            library: LibraryServiceClient::with_interceptor(channel.clone(), token.clone())
                .max_decoding_message_size(MAX_MESSAGE_SIZE),
            playback: PlaybackServiceClient::with_interceptor(channel.clone(), token.clone())
                .max_decoding_message_size(MAX_MESSAGE_SIZE),
            controller: ControllerServiceClient::with_interceptor(channel.clone(), token.clone()),
            stage_linq: StageLinqServiceClient::with_interceptor(channel.clone(), token.clone()),
            _process: process,
            channel,
            token,
        }
    }

    /// The same backend, with every request about the open library with this id (any number
    /// of libraries can be open at the same time, and without this a request is about the
    /// Engine library that was opened last).
    pub fn about(&self, library: u64) -> Self {
        Self::new(
            self._process.clone(),
            self.channel.clone(),
            Token {
                library: Some(library),
                ..self.token.clone()
            },
        )
    }

    /// The id of the library the requests are about, if they are about one.
    fn library_id(&self) -> Option<u64> {
        self.token.library
    }
}

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Backend")
    }
}

fn backend_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os(BACKEND_ENV) {
        return Ok(PathBuf::from(path));
    }
    let own = std::env::current_exe().map_err(|error| error.to_string())?;
    let path = own.with_file_name(format!("{BACKEND_NAME}{}", std::env::consts::EXE_SUFFIX));
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "{} not found; build it with `cargo build -p {BACKEND_NAME}`",
            path.display()
        ))
    }
}

fn describe(status: Status) -> String {
    status.message().to_owned()
}

/// Starts the backend, connects to it and checks that it speaks our API version.
pub async fn start() -> Result<Backend, String> {
    let path = backend_path()?;

    let mut token_bytes = [0u8; 32];
    getrandom::fill(&mut token_bytes).map_err(|error| error.to_string())?;
    let token: String = token_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    let mut command = Command::new(&path);
    command
        .env(TOKEN_ENV, &token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    #[cfg(windows)]
    {
        // The UI has no console, so don't let the backend open one.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start {}: {error}", path.display()))?;
    let stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    // From here on the child is killed if anything below fails or times out.
    let process = Arc::new(Process {
        child,
        _stdin: stdin,
    });

    // The first line of output says where the backend listens.
    let line = tokio::time::timeout(
        START_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            BufReader::new(stdout).read_line(&mut line).map(|_| line)
        }),
    )
    .await
    .map_err(|_| "the backend did not start in time".to_owned())?
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    let address = line
        .strip_prefix(LISTENING_PREFIX)
        .map(str::trim)
        .ok_or_else(|| "the backend exited before it was ready".to_owned())?;

    let channel = Endpoint::from_shared(format!("http://{address}"))
        .map_err(|error| error.to_string())?
        .connect_timeout(START_TIMEOUT)
        .connect()
        .await
        .map_err(|error| error.to_string())?;
    let token = Token {
        bearer: format!("Bearer {token}")
            .parse()
            .map_err(|_| "invalid token".to_owned())?,
        library: None,
    };

    let info = BackendServiceClient::with_interceptor(channel.clone(), token.clone())
        .get_info(GetInfoRequest {})
        .await
        .map_err(describe)?
        .into_inner();
    if !info.supported_api_versions.contains(&API_VERSION) {
        return Err(format!(
            "backend {} speaks API version(s) {:?}, but this app needs version {API_VERSION}",
            info.backend_version, info.supported_api_versions
        ));
    }

    Ok(Backend::new(process, channel, token))
}

/// Has the backend open the library at `path` and fetches its tracks and playlists.
pub async fn open_library(mut backend: Backend, path: PathBuf) -> Result<Arc<Library>, String> {
    let opened = backend
        .library
        .open_library(OpenLibraryRequest {
            path: path.display().to_string(),
        })
        .await
        .map_err(describe)?
        .into_inner();

    // (What follows is about the library that was just opened, not the Engine library that
    // was opened last, which another one may be by now.)
    let mut backend = backend.about(opened.library_id);
    load_library(
        &mut backend,
        opened.path,
        opened.cache_path,
        opened.track_count,
    )
    .await
}

/// Has the backend open the plain folder of music at `path` as the library and fetches its
/// tracks and the folders as playlists.
pub async fn open_local_folder(
    mut backend: Backend,
    path: PathBuf,
) -> Result<Arc<Library>, String> {
    let opened = backend
        .library
        .open_local_folder(OpenLocalFolderRequest {
            path: path.display().to_string(),
        })
        .await
        .map_err(describe)?
        .into_inner();

    let mut backend = backend.about(opened.library_id);
    let library = load_library(
        &mut backend,
        opened.path,
        opened.cache_path,
        opened.track_count,
    )
    .await?;
    // (Nothing else holds the library yet, so it is not shared.)
    Ok(Arc::new(
        Arc::into_inner(library)
            .expect("the library was just made")
            .of_kind(Kind::Folder),
    ))
}

/// Saves the open library to a new place, which becomes its location, and fetches it
/// again: the tracks are the same but their paths now start from the new folder.
pub async fn save_library_as(mut backend: Backend, path: PathBuf) -> Result<Arc<Library>, String> {
    let saved = backend
        .library
        .save_library_as(SaveLibraryAsRequest {
            path: path.display().to_string(),
        })
        .await
        .map_err(describe)?
        .into_inner();
    load_library(&mut backend, saved.path, saved.cache_path, 0).await
}

/// Fetches the tracks and playlists of the library the backend has open.
async fn load_library(
    backend: &mut Backend,
    path: String,
    cache_path: String,
    track_count: u32,
) -> Result<Arc<Library>, String> {
    let mut tracks = Vec::with_capacity(track_count as usize);
    let mut stream = backend
        .library
        .list_tracks(ListTracksRequest {})
        .await
        .map_err(describe)?
        .into_inner();
    while let Some(batch) = stream.message().await.map_err(describe)? {
        tracks.extend(batch.tracks.into_iter().map(|track| {
            let lighting = match track.soundswitch() {
                SoundSwitchState::Rendered => Lighting::Rendered,
                SoundSwitchState::Analysed => Lighting::Analysed,
                SoundSwitchState::Unspecified => Lighting::None,
            };
            let analysis_origin = match track.analysis_origin() {
                AnalysisOriginState::Engine => AnalysisOrigin::Engine,
                AnalysisOriginState::OpenEngineLib => AnalysisOrigin::OpenEngineLib,
                AnalysisOriginState::Unspecified => AnalysisOrigin::None,
            };
            let tags = tags_from(&TrackTagState {
                track_id: track.id,
                comment: String::new(),
                energy: track.energy,
                energy_changed: track.energy_changed.clone(),
                set_position: track.set_position,
                set_position_changed: track.set_position_changed.clone(),
                vocal: track.vocal,
                vocal_changed: track.vocal_changed.clone(),
                tags_broken: track.tags_broken,
            });
            Track {
                id: track.id,
                title: track.title,
                artist: track.artist,
                album: track.album,
                genre: track.genre,
                bpm: track.bpm,
                length: track.length_seconds,
                streaming: track.streaming,
                album_art: track.album_art_id,
                location: if track.streaming {
                    String::new()
                } else {
                    crate::model::location(&path, &track.path)
                },
                rating: track.rating,
                lighting,
                lighting_projects: track.soundswitch_projects,
                has_stems: track.has_stems,
                origin_key: track.origin_database_uuid.zip(track.origin_track_id),
                cue_count: track.cue_count,
                loop_count: track.loop_count,
                analysis: track.analysis,
                analysis_origin,
                analysis_note: track.analysis_note,
                origin: track.origin,
                path: track.path,
                tags,
            }
        }));
    }

    let index_of: HashMap<u32, usize> = tracks
        .iter()
        .enumerate()
        .map(|(index, track)| (track.id, index))
        .collect();
    let playlists = backend
        .library
        .list_playlists(ListPlaylistsRequest {})
        .await
        .map_err(describe)?
        .into_inner()
        .playlists;
    let playlists = playlists_from(playlists, |id| index_of.get(&id).copied());

    let id = backend.library_id().unwrap_or_default();
    Ok(Arc::new(
        Library::new(path, cache_path, tracks, playlists).with_id(id),
    ))
}

/// Whether the library the backend is about has edits that were not written to the source.
pub async fn has_unsaved_changes(mut backend: Backend) -> Result<bool, String> {
    backend
        .library
        .get_library_status(GetLibraryStatusRequest {})
        .await
        .map(|response| response.into_inner().has_unsaved_changes)
        .map_err(describe)
}

/// The UI's playlists from the backend's, with the tracks as indices into the UI's list.
fn playlists_from(
    playlists: Vec<open_engine_api::v1::Playlist>,
    index_of: impl Fn(u32) -> Option<usize>,
) -> Vec<Playlist> {
    playlists
        .into_iter()
        .map(|playlist| Playlist {
            title: playlist.title,
            depth: playlist.depth as usize,
            has_children: playlist.has_children,
            is_smart: playlist.is_smart,
            rules: playlist.rules,
            tracks: playlist
                .track_ids
                .iter()
                .filter_map(|&id| index_of(id))
                .collect(),
        })
        .collect()
}

/// A smart playlist that was added or changed: all playlists as they are now, and which
/// one it is.
#[derive(Debug, Clone)]
pub struct SmartPlaylistEdited {
    pub playlists: Vec<Playlist>,
    pub playlist: usize,
}

/// Adds a smart playlist to the working copy. `library` is the open one, whose tracks the
/// playlists refer to.
pub async fn create_smart_playlist(
    mut backend: Backend,
    library: Arc<Library>,
    title: String,
    rules: SmartRules,
) -> Result<SmartPlaylistEdited, String> {
    let edited = backend
        .library
        .create_smart_playlist(CreateSmartPlaylistRequest {
            title,
            rules: Some(rules),
            parent_id: None,
        })
        .await
        .map_err(describe)?
        .into_inner();
    Ok(edited_from(edited, &library))
}

/// Changes the title and rules of the smart playlist `playlist` (an index into the
/// library's playlists).
pub async fn update_smart_playlist(
    mut backend: Backend,
    library: Arc<Library>,
    playlist: usize,
    title: String,
    rules: SmartRules,
) -> Result<SmartPlaylistEdited, String> {
    let edited = backend
        .library
        .update_smart_playlist(UpdateSmartPlaylistRequest {
            playlist_id: playlist as u32,
            title,
            rules: Some(rules),
        })
        .await
        .map_err(describe)?
        .into_inner();
    Ok(edited_from(edited, &library))
}

fn edited_from(
    edited: open_engine_api::v1::SmartPlaylistEdited,
    library: &Library,
) -> SmartPlaylistEdited {
    SmartPlaylistEdited {
        playlist: edited.playlist_id as usize,
        playlists: playlists_from(edited.playlists, |id| library.track_index(id)),
    }
}

/// The playlists after a playlist was added, renamed or deleted: all of them, and the
/// one that was added, if one was.
#[derive(Debug, Clone)]
pub struct PlaylistsEdited {
    pub playlists: Vec<Playlist>,
    pub playlist: Option<usize>,
}

/// Adds an empty playlist to `parent` (an index into the library's playlists), or to
/// the top level.
pub async fn create_playlist(
    mut backend: Backend,
    library: Arc<Library>,
    title: String,
    parent: Option<usize>,
) -> Result<PlaylistsEdited, String> {
    let edited = backend
        .library
        .create_playlist(CreatePlaylistRequest {
            title,
            parent_id: parent.map(|parent| parent as u32),
        })
        .await
        .map_err(describe)?
        .into_inner();
    Ok(playlists_edited_from(edited, &library))
}

/// Gives the playlist at index `playlist` another title.
pub async fn rename_playlist(
    mut backend: Backend,
    library: Arc<Library>,
    playlist: usize,
    title: String,
) -> Result<PlaylistsEdited, String> {
    let edited = backend
        .library
        .rename_playlist(RenamePlaylistRequest {
            playlist_id: playlist as u32,
            title,
        })
        .await
        .map_err(describe)?
        .into_inner();
    Ok(playlists_edited_from(edited, &library))
}

/// Moves the playlist at index `playlist` (with what is in it) to the end of the playlists
/// of `parent`, or in front of `before` if there is one (both are indices; no parent: the
/// top level). `playlist` of the answer is where it is now.
pub async fn move_playlist(
    mut backend: Backend,
    library: Arc<Library>,
    playlist: usize,
    parent: Option<usize>,
    before: Option<usize>,
) -> Result<PlaylistsEdited, String> {
    let edited = backend
        .library
        .move_playlist(MovePlaylistRequest {
            playlist_id: playlist as u32,
            parent_id: parent.map(|parent| parent as u32),
            before_id: before.map(|before| before as u32),
        })
        .await
        .map_err(describe)?
        .into_inner();
    Ok(playlists_edited_from(edited, &library))
}

/// Moves the track `track` of the ordinary playlist `playlist` in front of the track `before`
/// (both are the tracks' ids), or to the end of the playlist if there is none.
pub async fn move_track_in_playlist(
    mut backend: Backend,
    library: Arc<Library>,
    playlist: usize,
    track: u32,
    before: Option<u32>,
) -> Result<PlaylistsEdited, String> {
    let edited = backend
        .library
        .move_track_in_playlist(MoveTrackInPlaylistRequest {
            playlist_id: playlist as u32,
            track_id: track,
            before_track_id: before,
        })
        .await
        .map_err(describe)?
        .into_inner();
    Ok(playlists_edited_from(edited, &library))
}

/// Deletes the playlist at index `playlist` and what is in it.
pub async fn delete_playlist(
    mut backend: Backend,
    library: Arc<Library>,
    playlist: usize,
) -> Result<PlaylistsEdited, String> {
    let edited = backend
        .library
        .delete_playlist(DeletePlaylistRequest {
            playlist_id: playlist as u32,
        })
        .await
        .map_err(describe)?
        .into_inner();
    Ok(playlists_edited_from(edited, &library))
}

fn playlists_edited_from(
    edited: open_engine_api::v1::PlaylistsEdited,
    library: &Library,
) -> PlaylistsEdited {
    PlaylistsEdited {
        playlist: edited.playlist_id.map(|id| id as usize),
        playlists: playlists_from(edited.playlists, |id| library.track_index(id)),
    }
}

/// Fetches a cover image: `None` if the backend has no image for it.
pub async fn album_art(mut backend: Backend, id: u32) -> Result<Option<Vec<u8>>, String> {
    match backend
        .library
        .get_album_art(GetAlbumArtRequest { id })
        .await
    {
        Ok(response) => Ok(Some(response.into_inner().data)),
        Err(status) if status.code() == tonic::Code::NotFound => Ok(None),
        Err(status) => Err(describe(status)),
    }
}

/// Fetches the waveform and beatgrid of a track: `None` if there is none, because the
/// track is a streaming track or its file is missing or can't be decoded.
/// How the backend should compute a waveform: where the bands meet and how much each
/// is amplified.
#[derive(Debug, Clone, Copy)]
pub struct WaveformSettings {
    pub low_mid_hz: u32,
    pub mid_high_hz: u32,
    /// Low, mid and high.
    pub gains: [f32; 3],
}

pub async fn waveform(
    mut backend: Backend,
    id: u32,
    settings: WaveformSettings,
) -> Result<Option<Arc<Waveform>>, String> {
    let response = match backend
        .library
        .get_waveform(GetWaveformRequest {
            track_id: id,
            low_mid_hz: Some(settings.low_mid_hz),
            mid_high_hz: Some(settings.mid_high_hz),
            gain_low: Some(settings.gains[0]),
            gain_mid: Some(settings.gains[1]),
            gain_high: Some(settings.gains[2]),
        })
        .await
    {
        Ok(response) => response.into_inner(),
        Err(status)
            if matches!(
                status.code(),
                tonic::Code::NotFound | tonic::Code::FailedPrecondition | tonic::Code::Internal
            ) =>
        {
            return Ok(None);
        }
        Err(status) => return Err(describe(status)),
    };
    if response.columns_per_second == 0 {
        return Ok(None);
    }

    let columns = response.columns.as_chunks::<3>().0.to_vec();
    let grid = response.beat_grid.and_then(|grid| {
        BeatGrid::new(
            grid.markers
                .into_iter()
                .map(|marker| Marker {
                    position: marker.position_seconds,
                    beat_number: marker.beat_number,
                })
                .collect(),
        )
    });
    Ok(Some(Arc::new(Waveform::new(
        response.duration_seconds,
        f64::from(response.columns_per_second),
        columns,
        grid,
    ))))
}

/// Sets a track's rating (0 to 100) in the working copy.
pub async fn set_rating(mut backend: Backend, track_id: u32, rating: u32) -> Result<(), String> {
    backend
        .library
        .set_rating(SetRatingRequest { track_id, rating })
        .await
        .map(|_| ())
        .map_err(describe)
}

/// Sets the genre of tracks in the working copy (empty clears it): the playlists as they are
/// then, since smart playlists follow the genre.
pub async fn set_genre(
    mut backend: Backend,
    library: Arc<Library>,
    track_ids: Vec<u32>,
    genre: String,
) -> Result<Vec<Playlist>, String> {
    let answer = backend
        .library
        .set_genre(SetGenreRequest { track_ids, genre })
        .await
        .map_err(describe)?
        .into_inner();
    Ok(playlists_from(answer.playlists, |id| {
        library.track_index(id)
    }))
}

/// Open Engine Lib's fields of a track as the backend says them.
fn tags_from(state: &TrackTagState) -> Tags {
    Tags {
        energy: state
            .energy
            .and_then(|energy| u8::try_from(energy).ok())
            .filter(|energy| (1..=open_engine_api::ENERGY_MAX).contains(energy)),
        energy_changed: state.energy_changed.clone(),
        position: match state.set_position() {
            SetPositionState::Warmup => Some(SetPosition::Warmup),
            SetPositionState::Build => Some(SetPosition::Build),
            SetPositionState::Peak => Some(SetPosition::Peak),
            SetPositionState::Closer => Some(SetPosition::Closer),
            SetPositionState::Unspecified => None,
        },
        position_changed: state.set_position_changed.clone(),
        vocal: match state.vocal() {
            VocalState::Vocal => Some(true),
            VocalState::Instrumental => Some(false),
            VocalState::Unspecified => None,
        },
        vocal_changed: state.vocal_changed.clone(),
        broken: state.tags_broken,
    }
}

/// A change of Open Engine Lib's fields of tracks: `None` leaves a field as it is,
/// `Some(None)` clears it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TagEdit {
    pub energy: Option<Option<u8>>,
    pub position: Option<Option<SetPosition>>,
    pub vocal: Option<Option<bool>>,
}

/// Changes Open Engine Lib's fields (energy, set position, vocal) of tracks in the working
/// copy: the playlists as they are then (smart playlists can follow the comment), and the
/// fields of the tracks as they are now, with the days they changed.
/// Finds the energy and the vocals of tracks from their audio and writes the fields they don't
/// have yet: the playlists then, the tracks' fields as they are now, and why tracks could not
/// be analysed (if any could not).
pub async fn detect_track_tags(
    mut backend: Backend,
    library: Arc<Library>,
    track_ids: Vec<u32>,
) -> Result<(TagsSet, Vec<String>), String> {
    let answer = backend
        .library
        .detect_track_tags(DetectTrackTagsRequest {
            track_ids,
            overwrite: false,
        })
        .await
        .map_err(describe)?
        .into_inner();
    let errors = answer
        .detected
        .iter()
        .filter_map(|found| found.error.clone())
        .collect();
    let tags = answer
        .tracks
        .iter()
        .map(|state| (state.track_id, tags_from(state)))
        .collect();
    Ok((
        (
            playlists_from(answer.playlists, |id| library.track_index(id)),
            tags,
        ),
        errors,
    ))
}

/// What `detect_cues` found for a track: its id, how many cues it has now, how many were
/// written, and why it could not be analysed if it could not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedCues {
    pub track: u32,
    pub cue_count: u32,
    pub written: u32,
    pub error: Option<String>,
}

/// Sets hot cues of tracks from their structure (pads 1 to 6: empty ones, and ones an earlier
/// detection set that were not changed by hand).
pub async fn detect_cues(
    mut backend: Backend,
    track_ids: Vec<u32>,
) -> Result<Vec<DetectedCues>, String> {
    let answer = backend
        .library
        .detect_cues(DetectCuesRequest {
            track_ids,
            overwrite: false,
            replace_auto: true,
        })
        .await
        .map_err(describe)?
        .into_inner();
    Ok(answer
        .tracks
        .into_iter()
        .map(|track| DetectedCues {
            track: track.track_id,
            cue_count: track.cue_count,
            written: track.written,
            error: track.error,
        })
        .collect())
}

/// What `set_track_tags` answers: the playlists, and the tracks' fields by track id.
pub type TagsSet = (Vec<Playlist>, Vec<(u32, Tags)>);

pub async fn set_track_tags(
    mut backend: Backend,
    library: Arc<Library>,
    track_ids: Vec<u32>,
    edit: TagEdit,
) -> Result<TagsSet, String> {
    let position = |position: Option<SetPosition>| -> i32 {
        match position {
            Some(SetPosition::Warmup) => SetPositionState::Warmup,
            Some(SetPosition::Build) => SetPositionState::Build,
            Some(SetPosition::Peak) => SetPositionState::Peak,
            Some(SetPosition::Closer) => SetPositionState::Closer,
            None => SetPositionState::Unspecified,
        }
        .into()
    };
    let vocal = |vocal: Option<bool>| -> i32 {
        match vocal {
            Some(true) => VocalState::Vocal,
            Some(false) => VocalState::Instrumental,
            None => VocalState::Unspecified,
        }
        .into()
    };
    let answer = backend
        .library
        .set_track_tags(SetTrackTagsRequest {
            track_ids,
            energy: edit.energy.map(|energy| energy.map_or(0, u32::from)),
            set_position: edit.position.map(position),
            vocal: edit.vocal.map(vocal),
        })
        .await
        .map_err(describe)?
        .into_inner();
    let tags = answer
        .tracks
        .iter()
        .map(|state| (state.track_id, tags_from(state)))
        .collect();
    Ok((
        playlists_from(answer.playlists, |id| library.track_index(id)),
        tags,
    ))
}

fn cues_from(cues: Vec<open_engine_api::v1::Cue>) -> Vec<Cue> {
    cues.into_iter()
        .map(|cue| Cue {
            slot: cue.slot as usize,
            label: cue.label,
            position: cue.position_seconds,
            color: cue.color_argb,
        })
        .collect()
}

/// The cues of a track, in slot order.
pub async fn cues(mut backend: Backend, track_id: u32) -> Result<Vec<Cue>, String> {
    backend
        .library
        .get_cues(GetCuesRequest { track_id })
        .await
        .map(|response| cues_from(response.into_inner().cues))
        .map_err(describe)
}

/// Makes `cues` the cues of a track in the working copy, and gives back what the track has
/// now.
pub async fn set_cues(
    mut backend: Backend,
    track_id: u32,
    cues: Vec<Cue>,
) -> Result<Vec<Cue>, String> {
    let cues = cues
        .into_iter()
        .map(|cue| open_engine_api::v1::Cue {
            slot: cue.slot as u32,
            label: cue.label,
            position_seconds: cue.position,
            color_argb: cue.color,
        })
        .collect();
    backend
        .library
        .set_cues(SetCuesRequest { track_id, cues })
        .await
        .map(|response| cues_from(response.into_inner().cues))
        .map_err(describe)
}

fn loops_from(loops: Vec<open_engine_api::v1::Loop>) -> Vec<Loop> {
    loops
        .into_iter()
        .map(|saved| Loop {
            slot: saved.slot as usize,
            label: saved.label,
            start: saved.start_seconds,
            end: saved.end_seconds,
            color: saved.color_argb,
        })
        .collect()
}

/// The saved loops of a track, in slot order.
pub async fn loops(mut backend: Backend, track_id: u32) -> Result<Vec<Loop>, String> {
    backend
        .library
        .get_loops(GetLoopsRequest { track_id })
        .await
        .map(|response| loops_from(response.into_inner().loops))
        .map_err(describe)
}

/// Makes `loops` the saved loops of a track in the working copy, and gives back what the
/// track has now.
pub async fn set_loops(
    mut backend: Backend,
    track_id: u32,
    loops: Vec<Loop>,
) -> Result<Vec<Loop>, String> {
    let loops = loops
        .into_iter()
        .map(|saved| open_engine_api::v1::Loop {
            slot: saved.slot as u32,
            label: saved.label,
            start_seconds: saved.start,
            end_seconds: saved.end,
            color_argb: saved.color,
        })
        .collect();
    backend
        .library
        .set_loops(SetLoopsRequest { track_id, loops })
        .await
        .map(|response| loops_from(response.into_inner().loops))
        .map_err(describe)
}

/// Saves the location of each track's file as its origin, for the tracks that have none.
pub async fn migrate_origins(mut backend: Backend) -> Result<MigrateOriginsResponse, String> {
    backend
        .library
        .migrate_origins(MigrateOriginsRequest {})
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Takes every streaming track out of the working copy of the open library.
pub async fn remove_streaming_tracks(
    mut backend: Backend,
) -> Result<RemoveStreamingTracksResponse, String> {
    backend
        .library
        .remove_streaming_tracks(RemoveStreamingTracksRequest {})
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Takes the tracks with these ids out of the working copy of the open library.
pub async fn remove_tracks(
    mut backend: Backend,
    track_ids: Vec<u32>,
) -> Result<RemoveTracksResponse, String> {
    backend
        .library
        .remove_tracks(RemoveTracksRequest { track_ids })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Takes a track (an index into the library's tracks) out of one playlist (an index into
/// its playlists), and gives the playlists as they are then.
pub async fn remove_track_from_playlist(
    mut backend: Backend,
    library: Arc<Library>,
    playlist: usize,
    track: u32,
) -> Result<PlaylistsEdited, String> {
    let edited = backend
        .library
        .remove_track_from_playlist(RemoveTrackFromPlaylistRequest {
            playlist_id: playlist as u32,
            track_id: track,
        })
        .await
        .map_err(describe)?
        .into_inner();
    Ok(playlists_edited_from(edited, &library))
}

/// The folder all saved origins are in, and how many there are.
pub async fn get_origin_prefix(mut backend: Backend) -> Result<GetOriginPrefixResponse, String> {
    backend
        .library
        .get_origin_prefix(GetOriginPrefixRequest {})
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Replaces the folder `from` the saved origins start with by `to`, whether or not
/// anything is at the new place.
pub async fn replace_origin_prefix(
    mut backend: Backend,
    from: String,
    to: String,
) -> Result<ReplaceOriginPrefixResponse, String> {
    backend
        .library
        .replace_origin_prefix(ReplaceOriginPrefixRequest { from, to })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Repairs the library at `target`: the folder of old backups in its `Database2` is deleted
/// and its origins are moved beside its `Engine Library` folder.
pub async fn repair_library(
    mut backend: Backend,
    target: PathBuf,
) -> Result<RepairLibraryResponse, String> {
    backend
        .library
        .repair_library(RepairLibraryRequest {
            target_path: target.display().to_string(),
        })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// What making the playlists of the library at `target` the same as the open one's would
/// change.
pub async fn library_sync_diff(
    mut backend: Backend,
    target: PathBuf,
    options: crate::library_sync_view::Options,
) -> Result<Arc<GetLibrarySyncDiffResponse>, String> {
    backend
        .library
        .get_library_sync_diff(GetLibrarySyncDiffRequest {
            target_path: target.display().to_string(),
            remove_missing: options.remove_missing && options.playlists,
            skip_playlists: !options.playlists,
            sync_stars: options.stars,
            sync_genres: options.genres,
            sync_track_tags: options.track_tags,
            sync_locations: options.locations,
            copy_tracks: options.copy_tracks,
            copy_stems: options.copy_stems,
            sync_analysis: options.analysis,
            reverse: options.reverse,
            create_if_missing: true,
            sync_soundswitch: options.soundswitch,
            sync_cues: options.cues,
        })
        .await
        .map(|response| Arc::new(response.into_inner()))
        .map_err(describe)
}

/// Makes the playlists of the library at `target` the same as the open one's.
pub async fn sync_to_library(
    mut backend: Backend,
    target: PathBuf,
    options: crate::library_sync_view::Options,
) -> Result<SyncToLibraryResponse, String> {
    backend
        .library
        .sync_to_library(SyncToLibraryRequest {
            target_path: target.display().to_string(),
            remove_missing: options.remove_missing && options.playlists,
            skip_playlists: !options.playlists,
            sync_stars: options.stars,
            sync_genres: options.genres,
            sync_track_tags: options.track_tags,
            sync_locations: options.locations,
            copy_tracks: options.copy_tracks,
            copy_stems: options.copy_stems,
            sync_analysis: options.analysis,
            reverse: options.reverse,
            create_if_missing: true,
            sync_soundswitch: options.soundswitch,
            sync_cues: options.cues,
        })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Imports the tracks of the folder `playlist` (an id in the open folder library's playlists)
/// into the Engine library at `target` as a playlist called `title` (the progress is asked
/// with `progress` meanwhile).
pub async fn import_folder(
    mut backend: Backend,
    playlist: usize,
    target: PathBuf,
    title: String,
    copy_files: bool,
    name_order: NameOrder,
) -> Result<ImportFolderResponse, String> {
    backend
        .library
        .import_folder_as_playlist(ImportFolderRequest {
            playlist_id: playlist as u32,
            target_path: target.display().to_string(),
            copy_files,
            title,
            name_order: name_order as i32,
        })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// The files of the folder `playlist` in the order an import would put them in the
/// playlist, as paths below the folder.
pub async fn preview_import(
    mut backend: Backend,
    playlist: usize,
    name_order: NameOrder,
) -> Result<Vec<String>, String> {
    backend
        .library
        .preview_folder_import(PreviewFolderImportRequest {
            playlist_id: playlist as u32,
            name_order: name_order as i32,
        })
        .await
        .map(|response| response.into_inner().paths)
        .map_err(describe)
}

/// Analyses the track with the audio process and writes the result to the working copy (the
/// progress is asked with `progress` meanwhile).
pub async fn analyze_track(
    mut backend: Backend,
    track_id: u32,
    overwrite: bool,
) -> Result<AnalyzeTrackResponse, String> {
    backend
        .library
        .analyze_track(AnalyzeTrackRequest {
            track_id,
            overwrite,
        })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Separates a track into stems and writes Engine's stems file for it (minutes).
pub async fn generate_stems(
    mut backend: Backend,
    track_id: u32,
    key: Vec<u8>,
    overwrite: bool,
) -> Result<(), String> {
    backend
        .library
        .generate_stems(open_engine_api::v1::GenerateStemsRequest {
            track_id,
            key,
            overwrite,
        })
        .await
        .map(|_| ())
        .map_err(describe)
}

/// How far the job (an analysis, a stem generation) that is running has got.
pub async fn job_progress(mut backend: Backend) -> Result<OperationProgress, String> {
    backend
        .library
        .get_job_progress(GetProgressRequest {})
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// How far the sync that is running has got.
pub async fn progress(mut backend: Backend) -> Result<OperationProgress, String> {
    backend
        .library
        .get_progress(GetProgressRequest {})
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// What would change in the source if the working copy were written to it.
pub async fn sync_diff(
    mut backend: Backend,
    reverse: bool,
) -> Result<Arc<GetSyncDiffResponse>, String> {
    backend
        .library
        .get_sync_diff(GetSyncDiffRequest { reverse })
        .await
        .map(|response| Arc::new(response.into_inner()))
        .map_err(describe)
}

/// Replaces the working copy by the source's databases (edits that were not synced are
/// kept aside).
pub async fn pull_from_source(mut backend: Backend) -> Result<PullFromSourceResponse, String> {
    backend
        .library
        .pull_from_source(PullFromSourceRequest {})
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Fetches the library the backend has open again, after its working copy was replaced or
/// changed (the backend reads it again by itself).
pub async fn reload_library(
    mut backend: Backend,
    path: String,
    cache_path: String,
    track_count: u32,
) -> Result<Arc<Library>, String> {
    load_library(&mut backend, path, cache_path, track_count).await
}

/// Writes the working copy to the source.
pub async fn sync_to_source(
    mut backend: Backend,
    overwrite_outside_changes: bool,
) -> Result<SyncToSourceResponse, String> {
    backend
        .library
        .sync_to_source(SyncToSourceRequest {
            overwrite_outside_changes,
        })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

pub async fn close_library(mut backend: Backend) -> Result<(), String> {
    backend
        .library
        .close_library(CloseLibraryRequest {})
        .await
        .map(|_| ())
        .map_err(describe)
}

/// A playback request. Every one of them answers with the resulting status.
#[derive(Debug, Clone)]
pub enum Control {
    Play {
        track_ids: Vec<u32>,
        position: u32,
        /// Load the track without playing it.
        start_paused: bool,
        start_position_ms: u64,
    },
    TogglePause,
    Stop,
    Next,
    Previous,
    Seek {
        position_ms: u64,
    },
    /// Hold the track for scratching it, and let go of it.
    ScratchBegin,
    ScratchEnd,
    /// Drag the track by so many seconds, negative for backwards.
    ScratchMove {
        delta_seconds: f64,
    },
    /// Play from the stems with this key (empty: from the tracks' own files), each stem this
    /// loud.
    SetStems {
        key: Vec<u8>,
        gains: Vec<f32>,
    },
    Poll,
}

pub async fn control(mut backend: Backend, control: Control) -> Result<PlaybackStatus, String> {
    let playback = &mut backend.playback;
    let status = match control {
        Control::Play {
            track_ids,
            position,
            start_paused,
            start_position_ms,
        } => {
            playback
                .play(PlayRequest {
                    track_ids,
                    position,
                    start_paused,
                    start_position_ms,
                })
                .await
        }
        Control::TogglePause => playback.toggle_pause(TogglePauseRequest {}).await,
        Control::Stop => playback.stop(StopRequest {}).await,
        Control::Next => playback.next(NextRequest {}).await,
        Control::Previous => playback.previous(PreviousRequest {}).await,
        Control::Seek { position_ms } => playback.seek(SeekRequest { position_ms }).await,
        Control::ScratchBegin => playback.begin_scratch(BeginScratchRequest {}).await,
        Control::ScratchEnd => playback.end_scratch(EndScratchRequest {}).await,
        Control::ScratchMove { delta_seconds } => {
            playback
                .move_scratch(MoveScratchRequest { delta_seconds })
                .await
        }
        Control::SetStems { key, gains } => {
            playback
                .set_stems(open_engine_api::v1::SetStemsRequest { key, gains })
                .await
        }
        Control::Poll => {
            playback
                .get_status(open_engine_api::v1::GetStatusRequest {})
                .await
        }
    };
    status.map(|status| status.into_inner()).map_err(describe)
}

/// The state of the DJ controller as the backend reports it: now, and again whenever it
/// changes. Ends with an error when the backend stops answering.
pub fn watch_controller(
    mut backend: Backend,
) -> impl iced::futures::Stream<Item = Result<ControllerState, String>> {
    use iced::futures::SinkExt;
    iced::stream::channel(8, async move |mut output| {
        let mut states = match backend.controller.watch(WatchControllerRequest {}).await {
            Ok(response) => response.into_inner(),
            Err(status) => {
                let _ = output.send(Err(describe(status))).await;
                return;
            }
        };
        loop {
            let next = match states.message().await {
                Ok(Some(state)) => Ok(state),
                Ok(None) => Err("the backend stopped reporting the controller".to_owned()),
                Err(status) => Err(describe(status)),
            };
            let failed = next.is_err();
            if output.send(next).await.is_err() || failed {
                return;
            }
        }
    })
}

/// Has the backend start or stop listening to DJ controllers.
pub async fn set_controller_enabled(
    mut backend: Backend,
    enabled: bool,
) -> Result<ControllerState, String> {
    backend
        .controller
        .set_enabled(SetControllerEnabledRequest { enabled })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Has the backend bind the next control pressed on a controller to `action`.
pub async fn learn_control(
    mut backend: Backend,
    action: ControllerAction,
) -> Result<ControllerState, String> {
    backend
        .controller
        .learn(LearnRequest {
            action: action.into(),
        })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

pub async fn cancel_learning(mut backend: Backend) -> Result<ControllerState, String> {
    backend
        .controller
        .cancel_learn(CancelLearnRequest {})
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

pub async fn clear_binding(
    mut backend: Backend,
    action: ControllerAction,
) -> Result<ControllerState, String> {
    backend
        .controller
        .clear_binding(ClearBindingRequest {
            action: action.into(),
        })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Has the backend use the controller profile of that name.
pub async fn select_profile(mut backend: Backend, name: String) -> Result<ControllerState, String> {
    backend
        .controller
        .select_profile(SelectProfileRequest { name })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// Has the backend add a controller profile and use it: empty, or with the bindings of
/// `copy_of`.
pub async fn create_profile(
    mut backend: Backend,
    name: String,
    copy_of: Option<String>,
) -> Result<ControllerState, String> {
    backend
        .controller
        .create_profile(CreateProfileRequest { name, copy_of })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

pub async fn rename_profile(
    mut backend: Backend,
    name: String,
    new_name: String,
) -> Result<ControllerState, String> {
    backend
        .controller
        .rename_profile(RenameProfileRequest { name, new_name })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

pub async fn delete_profile(mut backend: Backend, name: String) -> Result<ControllerState, String> {
    backend
        .controller
        .delete_profile(DeleteProfileRequest { name })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// The DJ unit followed over StageLinQ, as the backend reports it: now, and again whenever it
/// changes. Ends with an error when the backend stops answering.
pub fn watch_dj_unit(
    mut backend: Backend,
) -> impl iced::futures::Stream<Item = Result<open_engine_api::v1::StageLinqState, String>> {
    use iced::futures::SinkExt;
    iced::stream::channel(8, async move |mut output| {
        let mut states = match backend
            .stage_linq
            .watch(open_engine_api::v1::WatchStageLinqRequest {})
            .await
        {
            Ok(response) => response.into_inner(),
            Err(status) => {
                let _ = output.send(Err(describe(status))).await;
                return;
            }
        };
        loop {
            let next = match states.message().await {
                Ok(Some(state)) => Ok(state),
                Ok(None) => Err("the backend stopped reporting the DJ unit".to_owned()),
                Err(status) => Err(describe(status)),
            };
            let failed = next.is_err();
            if output.send(next).await.is_err() || failed {
                return;
            }
        }
    })
}

/// Has the backend start or stop following a DJ unit.
pub async fn set_dj_unit_followed(
    mut backend: Backend,
    enabled: bool,
) -> Result<open_engine_api::v1::StageLinqState, String> {
    backend
        .stage_linq
        .set_enabled(open_engine_api::v1::SetStageLinqEnabledRequest { enabled })
        .await
        .map(|response| response.into_inner())
        .map_err(describe)
}

/// The tracks of the library whose files are at `paths` (as a DJ unit names them within its
/// drive): each path with its track id, `None` for a path no track has.
pub async fn find_tracks_by_path(
    mut backend: Backend,
    paths: Vec<String>,
) -> Result<Vec<(String, Option<u32>)>, String> {
    backend
        .library
        .find_tracks_by_path(open_engine_api::v1::FindTracksByPathRequest { paths })
        .await
        .map(|response| {
            response
                .into_inner()
                .tracks
                .into_iter()
                .map(|found| (found.path, found.track_id))
                .collect()
        })
        .map_err(describe)
}
