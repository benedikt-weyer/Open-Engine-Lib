//! The gRPC services (`openenginelib.v1`) that the UI talks to.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use open_engine_api::API_VERSION;
use open_engine_api::v1 as api;
use open_engine_api::v1::backend_service_server::BackendService;
use open_engine_api::v1::library_service_server::LibraryService;
use open_engine_api::v1::playback_service_server::PlaybackService;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};

use crate::audio_client::Audio;
use crate::controller::Controller;
use crate::cues::Cue;
use crate::engine_api;
use crate::folder_import;
use crate::library::{self, EditError, Library, OpenError};
use crate::loops::Loop;
use crate::mirror::{self, MirrorError};
use crate::name_order::NameOrder;
use crate::progress::{Phase, Progress};
use crate::repair;
use crate::save::{self, SaveError};
use crate::slot::{self, Target};
use crate::smartlist::Rules;
use crate::sync::{self, SyncError};
use crate::track_analysis::Found;
use crate::track_tags::{self, SetPosition, TagEdit};

mod controller;
mod dj_unit;

/// Tracks per message of `ListTracks`, to stay well below gRPC's message size limit.
const TRACKS_PER_BATCH: usize = 500;

struct Shared {
    /// The open libraries (Engine libraries and folders of music, any number of them) with
    /// the ids they were given, in the order they were opened.
    libraries: RwLock<Vec<(u64, Arc<Library>)>>,
    /// The id the next library that is opened gets.
    next_library: AtomicU64,
    /// The id of the library the player was last given tracks of, which the DJ controller
    /// acts on.
    playing: Mutex<Option<u64>>,
    /// The audio process, which plays and decodes for us, or why it is not there.
    audio: Result<Audio, String>,
    /// Where copies of the libraries' databases are kept.
    cache_root: PathBuf,
    /// How far the sync that is running has got.
    progress: Progress,
    /// How far the analysis or stem generation that is running has got. One of these jobs
    /// runs alongside an operation (`progress`): it only takes that for the moment it writes
    /// its result.
    jobs: Progress,
    /// The DJ controller, and the task that listens to it while it is turned on.
    controller: Controller,
    listener: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The DJ unit followed over StageLinQ, while that is on.
    dj_unit: crate::dj_unit::DjUnit,
}

#[derive(Clone)]
pub struct Service(Arc<Shared>);

impl Service {
    pub fn new(audio: Result<Audio, String>, cache_root: PathBuf, controller: Controller) -> Self {
        Self(Arc::new(Shared {
            libraries: RwLock::new(Vec::new()),
            next_library: AtomicU64::new(1),
            playing: Mutex::new(None),
            audio,
            cache_root,
            progress: Progress::default(),
            jobs: Progress::default(),
            controller,
            listener: Mutex::new(None),
            dj_unit: crate::dj_unit::DjUnit::default(),
        }))
    }

    /// The connection to the audio process.
    fn audio(&self) -> Result<crate::audio_client::Client, Status> {
        self.0
            .audio
            .as_ref()
            .map(Audio::client)
            .map_err(|error| Status::unavailable(format!("no audio process: {error}")))
    }

    /// Keeps `library` as an open one and gives it an id. A library that is open already
    /// (the same folder) is replaced, so none is open twice.
    fn add_library(&self, library: Library) -> u64 {
        let id = self.0.next_library.fetch_add(1, Ordering::Relaxed);
        let mut libraries = self.0.libraries.write().expect("library lock");
        libraries.retain(|(_, open)| {
            !(open.dir == library.dir && open.is_folder() == library.is_folder())
        });
        libraries.push((id, Arc::new(library)));
        id
    }

    /// The open library with this id.
    fn by_id(&self, id: u64) -> Option<Arc<Library>> {
        let libraries = self.0.libraries.read().expect("library lock");
        libraries
            .iter()
            .find(|(open, _)| *open == id)
            .map(|(_, library)| library.clone())
    }

    /// The id and library the request that is being handled is about: the one it names, else
    /// the Engine library that was opened last if there is one, else the last folder. A
    /// request that names a library that is not open is about none.
    fn requested(&self) -> Option<(u64, Arc<Library>)> {
        let libraries = self.0.libraries.read().expect("library lock");
        let last = |folder: bool| {
            libraries
                .iter()
                .rev()
                .find(|(_, library)| library.is_folder() == folder)
        };
        match slot::current() {
            Some(Target::Id(id)) => libraries.iter().find(|(open, _)| *open == id),
            Some(Target::Engine) => last(false),
            Some(Target::Folder) => last(true),
            None => last(false).or_else(|| last(true)),
        }
        .map(|(id, library)| (*id, library.clone()))
    }

    /// Replaces the Engine library that is open (the one in `dir`) by one read again from the
    /// same working copy (which changed). It keeps its id. Playback is not stopped.
    async fn reopen(&self, dir: PathBuf) -> Result<(), Status> {
        let cache_root = self.0.cache_root.clone();
        let place = dir.clone();
        let library = tokio::task::spawn_blocking(move || Library::open(&place, &cache_root))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(|error| Status::internal(error.to_string()))?;
        let mut libraries = self.0.libraries.write().expect("library lock");
        if let Some((_, open)) = libraries
            .iter_mut()
            .find(|(_, open)| open.dir == dir && !open.is_folder())
        {
            *open = Arc::new(library);
        }
        Ok(())
    }

    /// The library the request is about.
    fn library(&self) -> Result<Arc<Library>, Status> {
        self.requested()
            .map(|(_, library)| library)
            .ok_or_else(|| Status::failed_precondition("no library is open"))
    }

    /// Waits until no operation (a sync, a reload, an import...) is running and holds them
    /// back until the guard is dropped: for the moment a job writes its result.
    async fn wait_for_operations(&self) -> crate::progress::Running {
        loop {
            if let Some(running) = self.0.progress.try_begin() {
                return running;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }

    /// The library with the id `id` as it is now, and the track `reference` (its origin, else
    /// its path) in it: where a job's result goes, after the working copy may have been
    /// replaced or the track deleted while the job ran.
    fn find_again(
        &self,
        id: u64,
        reference: &(Option<(String, i64)>, PathBuf),
        title: &str,
    ) -> Result<(Arc<Library>, usize), Status> {
        let gone = || {
            Status::not_found(format!(
                "{title} is no longer in the library, so the result was dropped"
            ))
        };
        let library = self.by_id(id).ok_or_else(gone)?;
        let index = library
            .find(reference.0.as_ref(), &reference.1)
            .ok_or_else(gone)?;
        Ok((library, index))
    }

    /// The library the player plays from (what the DJ controller acts on), else the one a
    /// request would be about.
    fn playing_library(&self) -> Result<Arc<Library>, Status> {
        let playing = *self.0.playing.lock().expect("playing lock");
        match playing.and_then(|id| self.by_id(id)) {
            Some(library) => Ok(library),
            None => self.library(),
        }
    }

    /// The open library, which must be an Engine library: what only those have (syncing,
    /// playlists to edit, ratings) is not there for a plain folder of music.
    fn engine_library(&self) -> Result<Arc<Library>, Status> {
        let library = self.library()?;
        if library.is_folder() {
            return Err(Status::failed_precondition(
                "the open library is a folder of music, not an Engine library",
            ));
        }
        Ok(library)
    }

    /// Takes tracks out of the working copy of the open Engine library (`remove`), and if any
    /// went, reads the working copy again and stops what plays: the tracks after the first one
    /// removed have other ids now, and the player's queue has the old ones.
    async fn remove_from_library(
        &self,
        remove: impl FnOnce(&Library) -> Result<library::TracksRemoved, library::EditError>
        + Send
        + 'static,
    ) -> Result<library::TracksRemoved, Status> {
        let library = self.engine_library()?;
        let dir = library.dir.clone();
        // Writes the database: not on the async threads.
        let removed = tokio::task::spawn_blocking(move || remove(&library))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(edit_status)?;
        if removed.tracks > 0 {
            self.reopen(dir).await?;
            if let Ok(mut audio) = self.audio() {
                let _ = audio.stop(api::StopRequest {}).await;
            }
        }
        Ok(removed)
    }

    /// Forgets the library with this id. If the player was playing from it, playback stops
    /// and the audio device is released (the queue holds its tracks). The other libraries
    /// stay open, and what plays from one of them goes on.
    async fn close(&self, id: u64) {
        let playing = *self.0.playing.lock().expect("playing lock");
        if playing == Some(id) || playing.is_none() {
            if let Ok(audio) = &self.0.audio {
                let _ = audio.client().close(api::CloseRequest {}).await;
            }
            *self.0.playing.lock().expect("playing lock") = None;
        }
        self.0
            .libraries
            .write()
            .expect("library lock")
            .retain(|(open, _)| *open != id);
    }
}

#[tonic::async_trait]
impl BackendService for Service {
    async fn get_info(
        &self,
        _: Request<api::GetInfoRequest>,
    ) -> Result<Response<api::GetInfoResponse>, Status> {
        Ok(Response::new(api::GetInfoResponse {
            backend_version: env!("CARGO_PKG_VERSION").to_owned(),
            supported_api_versions: vec![API_VERSION],
        }))
    }
}

#[tonic::async_trait]
impl LibraryService for Service {
    async fn open_library(
        &self,
        request: Request<api::OpenLibraryRequest>,
    ) -> Result<Response<api::OpenLibraryResponse>, Status> {
        let path = PathBuf::from(request.into_inner().path);
        let cache_root = self.0.cache_root.clone();

        let library = tokio::task::spawn_blocking(move || Library::open(&path, &cache_root))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(|error| match error {
                OpenError::NotALibrary(_) | OpenError::NotAFolder(..) => {
                    Status::not_found(error.to_string())
                }
                OpenError::Cache(_) | OpenError::Database(_) => Status::internal(error.to_string()),
            })?;

        let mut response = api::OpenLibraryResponse {
            path: library.dir.display().to_string(),
            cache_path: library.cache.display().to_string(),
            track_count: library.tracks.len() as u32,
            playlist_count: library.playlists().len() as u32,
            library_id: 0,
        };
        response.library_id = self.add_library(library);
        Ok(Response::new(response))
    }

    async fn open_local_folder(
        &self,
        request: Request<api::OpenLocalFolderRequest>,
    ) -> Result<Response<api::OpenLibraryResponse>, Status> {
        let path = PathBuf::from(request.into_inner().path);
        // Where an edit would be noted, which a folder of music never gets.
        let scratch = self.0.cache_root.join("local-folder");

        // Looking at every file takes a moment and must not block the async threads. The UI
        // asks `GetProgress` meanwhile.
        let progress = self.0.progress.clone();
        let library = tokio::task::spawn_blocking(move || {
            let _running = progress.begin();
            Library::open_folder(&path, scratch, &progress)
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(|error| match error {
            OpenError::NotAFolder(..) | OpenError::NotALibrary(_) => {
                Status::not_found(error.to_string())
            }
            OpenError::Cache(_) | OpenError::Database(_) => Status::internal(error.to_string()),
        })?;

        let mut response = api::OpenLibraryResponse {
            path: library.dir.display().to_string(),
            cache_path: String::new(),
            track_count: library.tracks.len() as u32,
            playlist_count: library.playlists().len() as u32,
            library_id: 0,
        };
        response.library_id = self.add_library(library);
        Ok(Response::new(response))
    }

    async fn save_library_as(
        &self,
        request: Request<api::SaveLibraryAsRequest>,
    ) -> Result<Response<api::SaveLibraryAsResponse>, Status> {
        let library = self.engine_library()?;
        let id = self.requested().map(|(id, _)| id);
        let destination = PathBuf::from(request.into_inner().path);
        let cache_root = self.0.cache_root.clone();

        // Copying databases takes a moment and must not block the async threads.
        let saved = tokio::task::spawn_blocking(move || {
            let target = save::save_as(&library, &destination)?;
            // Only once everything is copied is the new place made the library's location,
            // by opening it. Were that to fail, the library would stay where it is.
            match Library::open(&target, &cache_root) {
                Ok(opened) => Ok(opened),
                Err(error) => {
                    save::discard(&target);
                    Err(SaveError::Failed(error.to_string()))
                }
            }
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(|error| match error {
            SaveError::SameAsSource => Status::invalid_argument(error.to_string()),
            SaveError::AlreadyExists(_) => Status::already_exists(error.to_string()),
            SaveError::Failed(_) => Status::internal(error.to_string()),
        })?;

        let response = api::SaveLibraryAsResponse {
            path: saved.dir.display().to_string(),
            cache_path: saved.cache.display().to_string(),
        };
        // The tracks are the same files in the same order, so playback and every id carry on.
        // (It keeps its id, so the requests about it go on.)
        let mut libraries = self.0.libraries.write().expect("library lock");
        if let Some((_, open)) = libraries.iter_mut().find(|(open, _)| Some(*open) == id) {
            *open = Arc::new(saved);
        }
        Ok(Response::new(response))
    }

    async fn get_sync_diff(
        &self,
        request: Request<api::GetSyncDiffRequest>,
    ) -> Result<Response<api::GetSyncDiffResponse>, Status> {
        let library = self.engine_library()?;
        let reverse = request.into_inner().reverse;
        // Compares files, possibly on a slow drive: not on the async threads.
        let diff = tokio::task::spawn_blocking(move || sync::diff(&library, reverse))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(sync_status)?;
        Ok(Response::new(engine_api::diff(diff)))
    }

    async fn sync_to_source(
        &self,
        request: Request<api::SyncToSourceRequest>,
    ) -> Result<Response<api::SyncToSourceResponse>, Status> {
        let library = self.engine_library()?;
        let overwrite = request.into_inner().overwrite_outside_changes;
        let progress = self.0.progress.clone();
        let done = tokio::task::spawn_blocking(move || {
            let _running = progress.begin();
            sync::push(&library, overwrite, &progress)
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(sync_status)?;
        Ok(Response::new(engine_api::pushed(done)))
    }

    async fn pull_from_source(
        &self,
        _: Request<api::PullFromSourceRequest>,
    ) -> Result<Response<api::PullFromSourceResponse>, Status> {
        let library = self.engine_library()?;
        let dir = library.dir.clone();
        let progress = self.0.progress.clone();
        let done = tokio::task::spawn_blocking(move || {
            let _running = progress.begin();
            sync::pull(&library, &progress)
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(sync_status)?;
        // The library that is open reads files that are gone.
        self.reopen(dir).await?;
        Ok(Response::new(engine_api::pulled(done)))
    }

    async fn set_rating(
        &self,
        request: Request<api::SetRatingRequest>,
    ) -> Result<Response<api::SetRatingResponse>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        if request.rating > 100 {
            return Err(Status::invalid_argument(format!(
                "a rating is 0 to 100, not {}",
                request.rating
            )));
        }
        let index = request.track_id as usize;
        // Writes a file, possibly after waiting for a read: not on the async threads.
        tokio::task::spawn_blocking(move || library.set_rating(index, request.rating))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(|error| match error {
                EditError::NoSuchTrack => Status::not_found(error.to_string()),
                _ => Status::internal(error.to_string()),
            })?;
        Ok(Response::new(api::SetRatingResponse {}))
    }

    async fn set_genre(
        &self,
        request: Request<api::SetGenreRequest>,
    ) -> Result<Response<api::SetGenreResponse>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        let indices: Vec<usize> = request.track_ids.iter().map(|&id| id as usize).collect();
        // Writes the database: not on the async threads.
        tokio::task::spawn_blocking(move || {
            library
                .set_genre(&indices, &request.genre)
                .map(|changed| api::SetGenreResponse {
                    changed: changed as u32,
                    playlists: playlist_messages(&library),
                })
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(Response::new)
        .map_err(edit_status)
    }

    async fn set_track_tags(
        &self,
        request: Request<api::SetTrackTagsRequest>,
    ) -> Result<Response<api::SetTrackTagsResponse>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        let indices: Vec<usize> = request.track_ids.iter().map(|&id| id as usize).collect();
        let edit = tag_edit(&request)?;
        // Writes the database: not on the async threads.
        tokio::task::spawn_blocking(move || {
            library
                .set_track_tags(&indices, &edit)
                .map(|changed| api::SetTrackTagsResponse {
                    changed: changed as u32,
                    playlists: playlist_messages(&library),
                    tracks: indices
                        .iter()
                        .map(|&index| tag_state(index as u32, library.comment(index)))
                        .collect(),
                })
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(Response::new)
        .map_err(edit_status)
    }

    async fn detect_cues(
        &self,
        request: Request<api::DetectCuesRequest>,
    ) -> Result<Response<api::DetectCuesResponse>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        check_track_ids(&library, &request.track_ids)?;
        let audio = self.audio()?;
        let origins = Arc::new(origins_of(&library).await?);
        let (overwrite, replace_auto) = (request.overwrite, request.replace_auto);
        let tracks = in_parallel(&request.track_ids, move |id| {
            detect_cues_of(
                Arc::clone(&library),
                audio.clone(),
                Arc::clone(&origins),
                id,
                overwrite,
                replace_auto,
            )
        })
        .await?;
        Ok(Response::new(api::DetectCuesResponse { tracks }))
    }

    async fn detect_track_tags(
        &self,
        request: Request<api::DetectTrackTagsRequest>,
    ) -> Result<Response<api::DetectTrackTagsResponse>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        check_track_ids(&library, &request.track_ids)?;
        let audio = self.audio()?;
        let origins = Arc::new(origins_of(&library).await?);
        let overwrite = request.overwrite;
        let found = {
            let library = Arc::clone(&library);
            in_parallel(&request.track_ids, move |id| {
                detect_tags_of(
                    Arc::clone(&library),
                    audio.clone(),
                    Arc::clone(&origins),
                    id,
                    overwrite,
                )
            })
            .await?
        };
        let changed: usize = found.iter().map(|(_, written)| written).sum();
        Ok(Response::new(api::DetectTrackTagsResponse {
            changed: changed as u32,
            detected: found.into_iter().map(|(detected, _)| detected).collect(),
            tracks: request
                .track_ids
                .iter()
                .map(|&id| tag_state(id, library.comment(id as usize)))
                .collect(),
            playlists: playlist_messages(&library),
        }))
    }

    async fn create_smart_playlist(
        &self,
        request: Request<api::CreateSmartPlaylistRequest>,
    ) -> Result<Response<api::SmartPlaylistEdited>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        let rules = rules_from(request.rules)?;
        edited(library, move |library| {
            library.create_smart_playlist_in(
                &request.title,
                request.parent_id.map(|id| id as usize),
                &rules.to_json(),
            )
        })
        .await
    }

    async fn update_smart_playlist(
        &self,
        request: Request<api::UpdateSmartPlaylistRequest>,
    ) -> Result<Response<api::SmartPlaylistEdited>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        let rules = rules_from(request.rules)?;
        edited(library, move |library| {
            library.update_smart_playlist(request.playlist_id as usize, &request.title, &rules)
        })
        .await
    }

    async fn create_playlist(
        &self,
        request: Request<api::CreatePlaylistRequest>,
    ) -> Result<Response<api::PlaylistsEdited>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        playlists_edited(library, move |library| {
            library
                .create_playlist(&request.title, request.parent_id.map(|id| id as usize))
                .map(Some)
        })
        .await
    }

    async fn rename_playlist(
        &self,
        request: Request<api::RenamePlaylistRequest>,
    ) -> Result<Response<api::PlaylistsEdited>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        playlists_edited(library, move |library| {
            library
                .rename_playlist(request.playlist_id as usize, &request.title)
                .map(|()| None)
        })
        .await
    }

    async fn move_track_in_playlist(
        &self,
        request: Request<api::MoveTrackInPlaylistRequest>,
    ) -> Result<Response<api::PlaylistsEdited>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        playlists_edited(library, move |library| {
            library
                .move_track_in_playlist(
                    request.playlist_id as usize,
                    request.track_id as usize,
                    request.before_track_id.map(|id| id as usize),
                )
                .map(|()| None)
        })
        .await
    }

    async fn move_playlist(
        &self,
        request: Request<api::MovePlaylistRequest>,
    ) -> Result<Response<api::PlaylistsEdited>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        playlists_edited(library, move |library| {
            library
                .move_playlist(
                    request.playlist_id as usize,
                    request.parent_id.map(|id| id as usize),
                    request.before_id.map(|id| id as usize),
                )
                .map(Some)
        })
        .await
    }

    async fn delete_playlist(
        &self,
        request: Request<api::DeletePlaylistRequest>,
    ) -> Result<Response<api::PlaylistsEdited>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        playlists_edited(library, move |library| {
            library
                .delete_playlist(request.playlist_id as usize)
                .map(|()| None)
        })
        .await
    }

    async fn repair_library(
        &self,
        request: Request<api::RepairLibraryRequest>,
    ) -> Result<Response<api::RepairLibraryResponse>, Status> {
        let target = request.into_inner().target_path;
        // Moves and deletes files, maybe on a slow drive: not on the async threads.
        let done =
            tokio::task::spawn_blocking(move || repair::repair(std::path::Path::new(&target)))
                .await
                .map_err(|error| Status::internal(error.to_string()))?
                .map_err(|error| match error {
                    repair::RepairError::NotALibrary(_) => Status::not_found(error.to_string()),
                    repair::RepairError::Io(_) => Status::internal(error.to_string()),
                })?;
        Ok(Response::new(api::RepairLibraryResponse {
            target_path: done.library.display().to_string(),
            origins_moved: done.origins_moved,
            origins_conflict: done.origins_conflict,
            backup_removed: done.backup_removed,
        }))
    }

    async fn migrate_origins(
        &self,
        _: Request<api::MigrateOriginsRequest>,
    ) -> Result<Response<api::MigrateOriginsResponse>, Status> {
        let library = self.engine_library()?;
        // Reads and writes a file: not on the async threads.
        tokio::task::spawn_blocking(move || {
            let locations = library.locations();
            let new = library
                .save_origins(
                    &locations
                        .iter()
                        .map(|(_, key, location)| (key.clone(), location.clone()))
                        .collect::<Vec<_>>(),
                    false,
                )
                .map_err(edit_status)?;
            Ok(api::MigrateOriginsResponse {
                saved: new as u32,
                kept: (locations.len() - new) as u32,
                skipped: (library.tracks.len() - locations.len()) as u32,
                origins: known_origins(&library),
            })
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(Response::new)
    }

    async fn remove_streaming_tracks(
        &self,
        _: Request<api::RemoveStreamingTracksRequest>,
    ) -> Result<Response<api::RemoveStreamingTracksResponse>, Status> {
        let removed = self
            .remove_from_library(|library| library.remove_streaming_tracks())
            .await?;
        Ok(Response::new(api::RemoveStreamingTracksResponse {
            removed: removed.tracks as u32,
            playlist_entries: removed.playlist_entries as u32,
        }))
    }

    async fn remove_tracks(
        &self,
        request: Request<api::RemoveTracksRequest>,
    ) -> Result<Response<api::RemoveTracksResponse>, Status> {
        let indices: Vec<usize> = request
            .into_inner()
            .track_ids
            .into_iter()
            .map(|id| id as usize)
            .collect();
        let removed = self
            .remove_from_library(move |library| library.remove_tracks(&indices))
            .await?;
        Ok(Response::new(api::RemoveTracksResponse {
            removed: removed.tracks as u32,
            playlist_entries: removed.playlist_entries as u32,
        }))
    }

    async fn remove_track_from_playlist(
        &self,
        request: Request<api::RemoveTrackFromPlaylistRequest>,
    ) -> Result<Response<api::PlaylistsEdited>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        playlists_edited(library, move |library| {
            library
                .remove_track_from_playlist(request.playlist_id as usize, request.track_id as usize)
                .map(|_| None)
        })
        .await
    }

    async fn set_playlist_tracks(
        &self,
        request: Request<api::SetPlaylistTracksRequest>,
    ) -> Result<Response<api::PlaylistsEdited>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        let tracks: Vec<usize> = request.track_ids.iter().map(|&id| id as usize).collect();
        playlists_edited(library, move |library| {
            library
                .set_playlist_tracks(request.playlist_id as usize, &tracks)
                .map(|()| None)
        })
        .await
    }

    async fn get_origin_prefix(
        &self,
        _: Request<api::GetOriginPrefixRequest>,
    ) -> Result<Response<api::GetOriginPrefixResponse>, Status> {
        let library = self.engine_library()?;
        // Reads a file: not on the async threads.
        tokio::task::spawn_blocking(move || {
            let (prefix, count) = library.origin_prefix();
            api::GetOriginPrefixResponse {
                prefix,
                count: count as u32,
            }
        })
        .await
        .map(Response::new)
        .map_err(|error| Status::internal(error.to_string()))
    }

    async fn replace_origin_prefix(
        &self,
        request: Request<api::ReplaceOriginPrefixRequest>,
    ) -> Result<Response<api::ReplaceOriginPrefixResponse>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        if request.from.is_empty() || request.to.is_empty() {
            return Err(Status::invalid_argument(
                "the folder to replace and the new one must not be empty",
            ));
        }
        // Reads and writes a file: not on the async threads.
        tokio::task::spawn_blocking(move || {
            let changed = library
                .replace_origin_prefix(&request.from, &request.to)
                .map_err(edit_status)?;
            Ok(api::ReplaceOriginPrefixResponse {
                changed: changed as u32,
                origins: known_origins(&library),
            })
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(Response::new)
    }

    async fn get_library_sync_diff(
        &self,
        request: Request<api::GetLibrarySyncDiffRequest>,
    ) -> Result<Response<api::GetLibrarySyncDiffResponse>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        let scratch = self.0.cache_root.clone();
        // Copies a database and reads it: not on the async threads.
        tokio::task::spawn_blocking(move || {
            mirror::diff(
                &library,
                std::path::Path::new(&request.target_path),
                &scratch,
                mirror_options(
                    request.remove_missing,
                    request.skip_playlists,
                    crate::track_sync::Options {
                        stars: request.sync_stars,
                        genres: request.sync_genres,
                        track_tags: request.sync_track_tags,
                        locations: request.sync_locations,
                        copy_tracks: request.copy_tracks,
                        copy_stems: request.copy_stems,
                        analysis: request.sync_analysis,
                        cues: request.sync_cues,
                    },
                    request.reverse,
                    request.create_if_missing,
                    request.sync_soundswitch,
                ),
            )
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(Response::new)
        .map_err(mirror_status)
    }

    async fn sync_to_library(
        &self,
        request: Request<api::SyncToLibraryRequest>,
    ) -> Result<Response<api::SyncToLibraryResponse>, Status> {
        let library = self.engine_library()?;
        let request = request.into_inner();
        let scratch = self.0.cache_root.clone();
        let progress = self.0.progress.clone();
        let reverse = request.reverse;
        let dir = library.dir.clone();
        let done = tokio::task::spawn_blocking(move || {
            let _running = progress.begin();
            mirror::push(
                &library,
                std::path::Path::new(&request.target_path),
                &scratch,
                mirror_options(
                    request.remove_missing,
                    request.skip_playlists,
                    crate::track_sync::Options {
                        stars: request.sync_stars,
                        genres: request.sync_genres,
                        track_tags: request.sync_track_tags,
                        locations: request.sync_locations,
                        copy_tracks: request.copy_tracks,
                        copy_stems: request.copy_stems,
                        analysis: request.sync_analysis,
                        cues: request.sync_cues,
                    },
                    request.reverse,
                    request.create_if_missing,
                    request.sync_soundswitch,
                ),
                &progress,
            )
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(mirror_status)?;
        // The other way round the working copy was changed, and the library that is open
        // still reads the one that was replaced (and its SoundSwitch lighting as it was).
        let soundswitch_changed =
            done.soundswitch_files_copied + done.soundswitch_files_removed > 0;
        if reverse && (!done.backup_path.is_empty() || soundswitch_changed) {
            self.reopen(dir).await?;
        }
        Ok(Response::new(done))
    }

    async fn import_folder_as_playlist(
        &self,
        request: Request<api::ImportFolderRequest>,
    ) -> Result<Response<api::ImportFolderResponse>, Status> {
        let library = self.library()?;
        if !library.is_folder() {
            return Err(Status::failed_precondition(
                "the open library is not a folder of music",
            ));
        }
        let request = request.into_inner();
        let index = request.playlist_id as usize;
        let title = {
            let playlists = library.playlists();
            let playlist = playlists
                .get(index)
                .ok_or_else(|| Status::not_found(format!("unknown playlist id {index}")))?;
            if request.title.trim().is_empty() {
                playlist.title.clone()
            } else {
                request.title.clone()
            }
        };
        let progress = self.0.progress.clone();
        // Copies files and writes a database: not on the async threads.
        tokio::task::spawn_blocking(move || {
            let _running = progress.try_begin().ok_or_else(|| {
                Status::failed_precondition(
                    "another operation is running, try again when it is done",
                )
            })?;
            folder_import::import(
                &library,
                &folder_import::Request {
                    target: std::path::Path::new(&request.target_path),
                    playlist: index,
                    title: &title,
                    copy_files: request.copy_files,
                    name_order: NameOrder::from_api(request.name_order),
                },
                &progress,
            )
            .map_err(mirror_status)
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(Response::new)
    }

    async fn preview_folder_import(
        &self,
        request: Request<api::PreviewFolderImportRequest>,
    ) -> Result<Response<api::PreviewFolderImportResponse>, Status> {
        let library = self.library()?;
        if !library.is_folder() {
            return Err(Status::failed_precondition(
                "the open library is not a folder of music",
            ));
        }
        let request = request.into_inner();
        // Sorting thousands of names is not for the async threads.
        let paths = tokio::task::spawn_blocking(move || {
            folder_import::preview(
                &library,
                request.playlist_id as usize,
                NameOrder::from_api(request.name_order),
            )
            .map_err(mirror_status)
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))??;
        Ok(Response::new(api::PreviewFolderImportResponse { paths }))
    }

    async fn get_progress(
        &self,
        _: Request<api::GetProgressRequest>,
    ) -> Result<Response<api::OperationProgress>, Status> {
        Ok(Response::new(progress_message(self.0.progress.snapshot())))
    }

    async fn get_job_progress(
        &self,
        _: Request<api::GetProgressRequest>,
    ) -> Result<Response<api::OperationProgress>, Status> {
        Ok(Response::new(progress_message(self.0.jobs.snapshot())))
    }

    async fn close_library(
        &self,
        _: Request<api::CloseLibraryRequest>,
    ) -> Result<Response<api::CloseLibraryResponse>, Status> {
        // The one the request names; without one, all of them.
        match slot::current() {
            Some(_) => {
                if let Some((id, _)) = self.requested() {
                    self.close(id).await;
                }
            }
            None => {
                let ids: Vec<u64> = self
                    .0
                    .libraries
                    .read()
                    .expect("library lock")
                    .iter()
                    .map(|(id, _)| *id)
                    .collect();
                for id in ids {
                    self.close(id).await;
                }
            }
        }
        Ok(Response::new(api::CloseLibraryResponse {}))
    }

    async fn get_library_status(
        &self,
        _: Request<api::GetLibraryStatusRequest>,
    ) -> Result<Response<api::GetLibraryStatusResponse>, Status> {
        let library = self.library()?;
        Ok(Response::new(api::GetLibraryStatusResponse {
            has_unsaved_changes: !library.is_folder()
                && library.cache.join(crate::cache::EDITED).exists(),
        }))
    }

    type ListTracksStream = ReceiverStream<Result<api::TrackBatch, Status>>;

    async fn list_tracks(
        &self,
        _: Request<api::ListTracksRequest>,
    ) -> Result<Response<Self::ListTracksStream>, Status> {
        let library = self.library()?;
        let (sender, receiver) = mpsc::channel(4);

        tokio::spawn(async move {
            // (Read off the async threads; a library without origins just has none, nor
            // analyses that Open Engine Lib made.)
            let (origins, ours) = {
                let library = Arc::clone(&library);
                tokio::task::spawn_blocking(move || (library.origins(), library.analysed_by_us()))
                    .await
                    .unwrap_or_default()
            };
            for (batch, tracks) in library.tracks.chunks(TRACKS_PER_BATCH).enumerate() {
                let first = batch * TRACKS_PER_BATCH;
                let tracks = tracks
                    .iter()
                    .enumerate()
                    .map(|(offset, track)| {
                        let id = first + offset;
                        let origin = track
                            .origin_key
                            .as_ref()
                            .and_then(|key| origins.get(key))
                            .cloned();
                        let analysis = library.analysis(id);
                        track_message(
                            id as u32,
                            track,
                            Counts {
                                rating: library.rating(id),
                                genre: library.genre(id),
                                comment: library.comment(id),
                                cues: library.cue_count(id),
                                loops: library.loop_count(id),
                                bpm: library.analysed_bpm(id),
                                analysis,
                                analysis_note: ours.get(&id).cloned(),
                                has_stems: library.has_stems(id),
                            },
                            origin,
                        )
                    })
                    .collect();
                if sender.send(Ok(api::TrackBatch { tracks })).await.is_err() {
                    break; // the UI stopped listening
                }
            }
        });

        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    async fn list_playlists(
        &self,
        _: Request<api::ListPlaylistsRequest>,
    ) -> Result<Response<api::ListPlaylistsResponse>, Status> {
        let library = self.library()?;
        Ok(Response::new(api::ListPlaylistsResponse {
            playlists: playlist_messages(&library),
        }))
    }

    async fn get_album_art(
        &self,
        request: Request<api::GetAlbumArtRequest>,
    ) -> Result<Response<api::GetAlbumArtResponse>, Status> {
        let library = self.library()?;
        let id = request.into_inner().id;

        // Reads a file, so keep it off the async threads.
        let art = tokio::task::spawn_blocking(move || library.album_art(id))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(|error| Status::internal(error.to_string()))?
            .ok_or_else(|| Status::not_found(format!("no image for cover {id}")))?;
        Ok(Response::new(api::GetAlbumArtResponse {
            data: art.data,
            mime_type: art.mime_type.to_owned(),
        }))
    }

    async fn find_tracks_by_path(
        &self,
        request: Request<api::FindTracksByPathRequest>,
    ) -> Result<Response<api::FindTracksByPathResponse>, Status> {
        let paths = request.into_inner().paths;
        Service::find_tracks_by_path(self, paths)
            .await
            .map(Response::new)
    }

    async fn get_waveform(
        &self,
        request: Request<api::GetWaveformRequest>,
    ) -> Result<Response<api::GetWaveformResponse>, Status> {
        let library = self.library()?;
        let request = request.into_inner();
        let id = request.track_id;
        let track = library
            .tracks
            .get(id as usize)
            .ok_or_else(|| Status::invalid_argument(format!("unknown track id {id}")))?;
        if track.streaming {
            return Err(Status::failed_precondition(
                "a streaming track has no audio file to analyse",
            ));
        }
        let path = track.path.display().to_string();
        let mut audio = self.audio()?;

        // The saved origin is where else the file may be, and the beatgrid is read from
        // the database: not on the async threads.
        let (origin, grid) = tokio::task::spawn_blocking(move || {
            let origin = library.tracks[id as usize]
                .origin_key
                .as_ref()
                .and_then(|key| library.origins().remove(key));
            let grid = library.beat_grid(id as usize).unwrap_or_else(|error| {
                // The waveform is still worth showing without its grid.
                eprintln!("could not read the beatgrid of track {id}: {error}");
                None
            });
            (origin, grid)
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?;

        // The audio process decodes the file (and checks the settings): its errors say
        // what is wrong with the file or the request, so they are passed on.
        let peaks = audio
            .analyze_waveform(api::AnalyzeWaveformRequest {
                path,
                fallback_path: origin.unwrap_or_default(),
                low_mid_hz: request.low_mid_hz,
                mid_high_hz: request.mid_high_hz,
                gain_low: request.gain_low,
                gain_mid: request.gain_mid,
                gain_high: request.gain_high,
            })
            .await?
            .into_inner();

        Ok(Response::new(api::GetWaveformResponse {
            duration_seconds: peaks.duration_seconds,
            columns_per_second: peaks.columns_per_second,
            columns: peaks.columns,
            beat_grid: grid.map(|markers| api::BeatGrid {
                markers: markers
                    .into_iter()
                    .map(|marker| api::BeatMarker {
                        position_seconds: marker.position_seconds,
                        beat_number: marker.beat_number,
                    })
                    .collect(),
            }),
        }))
    }

    async fn analyze_track(
        &self,
        request: Request<api::AnalyzeTrackRequest>,
    ) -> Result<Response<api::AnalyzeTrackResponse>, Status> {
        let (library_id, library) = self
            .requested()
            .ok_or_else(|| Status::failed_precondition("no library is open"))?;
        let request = request.into_inner();
        let id = request.track_id;
        let index = id as usize;
        let track = library
            .tracks
            .get(index)
            .ok_or_else(|| Status::invalid_argument(format!("unknown track id {id}")))?;
        if library.is_folder() {
            return Err(edit_status(EditError::NotEngine));
        }
        if track.streaming {
            return Err(edit_status(EditError::Streaming));
        }
        if library.analysis(index) != 0 && !request.overwrite {
            return Err(edit_status(EditError::AlreadyAnalysed));
        }
        let path = track.path.display().to_string();
        let title = track.title.clone();
        let reference = (track.origin_key.clone(), track.path.clone());
        let mut audio = self.audio()?;
        // (Taken after the checks, which need no progress; ends when this call does. A job,
        // not an operation: syncs and edits go on meanwhile.)
        let jobs = self.0.jobs.clone();
        let _running = jobs.try_begin().ok_or_else(|| {
            Status::failed_precondition(
                "another analysis or stem generation is running, try again when it is done",
            )
        })?;
        jobs.analysing(Phase::AnalysingDecoding, 0, &title);

        let origin = {
            let library = Arc::clone(&library);
            tokio::task::spawn_blocking(move || {
                library.tracks[index]
                    .origin_key
                    .as_ref()
                    .and_then(|key| library.origins().remove(key))
            })
            .await
            .map_err(|error| Status::internal(error.to_string()))?
        };
        drop(library);

        // The audio process decodes the file and finds the beats and the key, and says how
        // far it is; its errors (no file, no models) say what is wrong and are passed on.
        let mut events = audio
            .analyze_track(api::AudioAnalyzeTrackRequest {
                path,
                fallback_path: origin.unwrap_or_default(),
            })
            .await?
            .into_inner();
        let found = loop {
            let event = events.message().await?.ok_or_else(|| {
                Status::internal("the audio process ended the analysis without a result")
            })?;
            match event.event {
                Some(api::audio_analyze_track_event::Event::Progress(step)) => {
                    let phase = match step.stage() {
                        api::AudioAnalysisStage::Beats => Phase::AnalysingBeats,
                        api::AudioAnalysisStage::Key => Phase::AnalysingKey,
                        _ => Phase::AnalysingDecoding,
                    };
                    jobs.analysing(
                        phase,
                        (step.fraction.clamp(0.0, 1.0) * 1000.0) as u64,
                        &title,
                    );
                }
                Some(api::audio_analyze_track_event::Event::Found(found)) => break found,
                None => {}
            }
        };
        jobs.analysing(Phase::AnalysingKey, 1000, &title);

        let found = Found {
            beats: found.beats,
            downbeats: found.downbeats,
            sample_rate: found.sample_rate,
            frames: found.frames,
            key: found.key,
            overview: found.overview,
        };
        let overwrite = request.overwrite;
        // The short moment everything else waits for: the library as it is now (its working
        // copy may have been replaced meanwhile), and the track in it.
        let _writing = self.wait_for_operations().await;
        let (library, index) = self.find_again(library_id, &reference, &title)?;
        // Writes the database: not on the async threads.
        let applied =
            tokio::task::spawn_blocking(move || library.apply_analysis(index, &found, overwrite))
                .await
                .map_err(|error| Status::internal(error.to_string()))?
                .map_err(edit_status)?;
        Ok(Response::new(api::AnalyzeTrackResponse {
            analysis: applied.bits,
            analysis_origin: api::AnalysisOrigin::OpenEngineLib.into(),
            analysis_note: Some(applied.note),
            bpm: Some(applied.bpm),
            key: applied.key.map(str::to_owned),
            beats: applied.beats as u32,
        }))
    }

    async fn generate_stems(
        &self,
        request: Request<api::GenerateStemsRequest>,
    ) -> Result<Response<api::GenerateStemsResponse>, Status> {
        let (library_id, library) = self
            .requested()
            .ok_or_else(|| Status::failed_precondition("no library is open"))?;
        let request = request.into_inner();
        let id = request.track_id;
        let index = id as usize;
        let track = library
            .tracks
            .get(index)
            .ok_or_else(|| Status::invalid_argument(format!("unknown track id {id}")))?;
        if library.is_folder() {
            return Err(edit_status(EditError::NotEngine));
        }
        if track.streaming {
            return Err(edit_status(EditError::Streaming));
        }
        if !open_engine_api::stems_key::fits(&request.key) {
            return Err(Status::invalid_argument(
                "the key is not the one Engine encrypts its stems with",
            ));
        }
        let stems_path = library.stems_path(index).ok_or_else(|| {
            Status::failed_precondition(
                "the track has no origin, which Engine names its stems file by",
            )
        })?;
        if library.has_stems(index) && !request.overwrite {
            return Err(Status::failed_precondition("the track has stems already"));
        }
        let path = track.path.display().to_string();
        let title = track.title.clone();
        let reference = (track.origin_key.clone(), track.path.clone());
        let mut audio = self.audio()?;
        // (Taken after the checks, which need no progress; ends when this call does. A job,
        // not an operation: syncs and edits go on meanwhile.)
        let progress = self.0.jobs.clone();
        let _running = progress.try_begin().ok_or_else(|| {
            Status::failed_precondition(
                "another analysis or stem generation is running, try again when it is done",
            )
        })?;
        progress.analysing(Phase::StemsDecoding, 0, &title);

        let origin = {
            let library = Arc::clone(&library);
            tokio::task::spawn_blocking(move || {
                library.tracks[index]
                    .origin_key
                    .as_ref()
                    .and_then(|key| library.origins().remove(key))
            })
            .await
            .map_err(|error| Status::internal(error.to_string()))?
        };
        drop(library);

        // The audio process separates the file and writes the stems, and says how far it is;
        // its errors (no file, no model) say what is wrong and are passed on.
        let mut events = audio
            .separate_stems(api::AudioSeparateStemsRequest {
                path,
                fallback_path: origin.unwrap_or_default(),
                stems_path: stems_path.display().to_string(),
                key: request.key,
            })
            .await?
            .into_inner();
        loop {
            let event = events.message().await?.ok_or_else(|| {
                Status::internal("the audio process ended the separation without a result")
            })?;
            match event.event {
                Some(api::audio_separate_stems_event::Event::Progress(step)) => {
                    let phase = match step.stage() {
                        api::AudioStemsStage::Separating => Phase::StemsSeparating,
                        api::AudioStemsStage::Writing => Phase::StemsWriting,
                        _ => Phase::StemsDecoding,
                    };
                    progress.analysing(
                        phase,
                        (step.fraction.clamp(0.0, 1.0) * 1000.0) as u64,
                        &title,
                    );
                }
                Some(api::audio_separate_stems_event::Event::Done(_)) => break,
                None => {}
            }
        }
        // (The file is written already, by its origin's name, wherever the track went: only the
        // library as it is now is told.)
        let _writing = self.wait_for_operations().await;
        let (library, index) = self.find_again(library_id, &reference, &title)?;
        library.stems_were_made(index);
        Ok(Response::new(api::GenerateStemsResponse {}))
    }

    async fn get_cues(
        &self,
        request: Request<api::GetCuesRequest>,
    ) -> Result<Response<api::CuesResponse>, Status> {
        let library = self.library()?;
        let id = request.into_inner().track_id;
        if library.tracks.get(id as usize).is_none() {
            return Err(Status::not_found(format!("unknown track id {id}")));
        }
        let cues = tokio::task::spawn_blocking(move || library.cues(id as usize))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(cues_message(cues)))
    }

    async fn set_cues(
        &self,
        request: Request<api::SetCuesRequest>,
    ) -> Result<Response<api::CuesResponse>, Status> {
        let library = self.library()?;
        let request = request.into_inner();
        let id = request.track_id;
        let mut cues = Vec::with_capacity(request.cues.len());
        for cue in request.cues {
            cues.push(Cue {
                slot: cue.slot as usize,
                label: cue.label,
                position_seconds: cue.position_seconds,
                color: cue.color_argb,
            });
        }
        // Reads and writes the database: not on the async threads.
        let cues = tokio::task::spawn_blocking(move || library.set_cues(id as usize, &cues))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(edit_status)?;
        Ok(Response::new(cues_message(cues)))
    }

    async fn get_loops(
        &self,
        request: Request<api::GetLoopsRequest>,
    ) -> Result<Response<api::LoopsResponse>, Status> {
        let library = self.library()?;
        let id = request.into_inner().track_id;
        if library.tracks.get(id as usize).is_none() {
            return Err(Status::not_found(format!("unknown track id {id}")));
        }
        let loops = tokio::task::spawn_blocking(move || library.loops(id as usize))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(loops_message(loops)))
    }

    async fn set_loops(
        &self,
        request: Request<api::SetLoopsRequest>,
    ) -> Result<Response<api::LoopsResponse>, Status> {
        let library = self.library()?;
        let request = request.into_inner();
        let id = request.track_id;
        let loops = request
            .loops
            .into_iter()
            .map(|saved| Loop {
                slot: saved.slot as usize,
                label: saved.label,
                start_seconds: saved.start_seconds,
                end_seconds: saved.end_seconds,
                color: saved.color_argb,
            })
            .collect::<Vec<_>>();
        // Reads and writes the database: not on the async threads.
        let loops = tokio::task::spawn_blocking(move || library.set_loops(id as usize, &loops))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(edit_status)?;
        Ok(Response::new(loops_message(loops)))
    }
}

fn loops_message(loops: Vec<Loop>) -> api::LoopsResponse {
    api::LoopsResponse {
        loops: loops
            .into_iter()
            .map(|saved| api::Loop {
                slot: saved.slot as u32,
                label: saved.label,
                start_seconds: saved.start_seconds,
                end_seconds: saved.end_seconds,
                color_argb: saved.color,
            })
            .collect(),
    }
}

fn cues_message(cues: Vec<Cue>) -> api::CuesResponse {
    api::CuesResponse {
        cues: cues
            .into_iter()
            .map(|cue| api::Cue {
                slot: cue.slot as u32,
                label: cue.label,
                position_seconds: cue.position_seconds,
                color_argb: cue.color,
            })
            .collect(),
    }
}

fn playlist_messages(library: &Library) -> Vec<api::Playlist> {
    library
        .playlists()
        .iter()
        .enumerate()
        .map(|(index, playlist)| api::Playlist {
            id: index as u32,
            title: playlist.title.clone(),
            depth: playlist.depth as u32,
            parent_id: playlist.parent.map(|parent| parent as u32),
            has_children: playlist.has_children,
            is_smart: playlist.smart,
            rules: playlist.rules.as_ref().map(|rules| api::SmartRules {
                match_all: rules.match_all(),
                rules: rules
                    .parts()
                    .map(|(column, condition, param)| api::SmartRule {
                        column: column.to_string(),
                        condition: condition.to_string(),
                        param,
                    })
                    .collect(),
            }),
            track_ids: playlist.tracks.iter().map(|&track| track as u32).collect(),
        })
        .collect()
}

fn rules_from(rules: Option<api::SmartRules>) -> Result<Rules, Status> {
    let rules = rules.ok_or_else(|| Status::invalid_argument("a smart playlist needs rules"))?;
    Rules::from_parts(
        rules.match_all,
        rules
            .rules
            .into_iter()
            .map(|rule| (rule.column, rule.condition, rule.param))
            .collect(),
    )
    .map_err(Status::invalid_argument)
}

/// Runs a change of the smart playlists off the async threads (it writes a file,
/// possibly after waiting for a read) and answers with the playlists as they are then.
async fn edited(
    library: Arc<Library>,
    edit: impl FnOnce(&Library) -> Result<usize, EditError> + Send + 'static,
) -> Result<Response<api::SmartPlaylistEdited>, Status> {
    tokio::task::spawn_blocking(move || {
        edit(&library).map(|index| api::SmartPlaylistEdited {
            playlist_id: index as u32,
            playlists: playlist_messages(&library),
        })
    })
    .await
    .map_err(|error| Status::internal(error.to_string()))?
    .map(Response::new)
    .map_err(edit_status)
}

/// Like `edited`, for the changes of playlists in general: the closure gives the index of
/// the playlist that was added, if one was.
async fn playlists_edited(
    library: Arc<Library>,
    edit: impl FnOnce(&Library) -> Result<Option<usize>, EditError> + Send + 'static,
) -> Result<Response<api::PlaylistsEdited>, Status> {
    tokio::task::spawn_blocking(move || {
        edit(&library).map(|index| api::PlaylistsEdited {
            playlist_id: index.map(|index| index as u32),
            playlists: playlist_messages(&library),
        })
    })
    .await
    .map_err(|error| Status::internal(error.to_string()))?
    .map(Response::new)
    .map_err(edit_status)
}

/// The origin of every track of the library that has one saved.
fn known_origins(library: &Library) -> Vec<api::TrackOrigin> {
    let saved = library.origins();
    library
        .tracks
        .iter()
        .enumerate()
        .filter_map(|(index, track)| {
            let origin = saved.get(track.origin_key.as_ref()?)?;
            Some(api::TrackOrigin {
                track_id: index as u32,
                origin: origin.clone(),
            })
        })
        .collect()
}

fn mirror_options(
    remove_missing: bool,
    skip_playlists: bool,
    tracks: crate::track_sync::Options,
    reverse: bool,
    create: bool,
    soundswitch: bool,
) -> mirror::Options {
    mirror::Options {
        remove_missing,
        skip_playlists,
        reverse,
        create,
        tracks,
        soundswitch,
    }
}

fn mirror_status(error: MirrorError) -> Status {
    match error {
        MirrorError::NotALibrary(_) => Status::not_found(error.to_string()),
        MirrorError::SameLibrary | MirrorError::NothingToImport => {
            Status::invalid_argument(error.to_string())
        }
        MirrorError::Busy => Status::failed_precondition(error.to_string()),
        MirrorError::Edit(error) => edit_status(error),
        MirrorError::Io(_) | MirrorError::Open(_) | MirrorError::Database(_) => {
            Status::internal(error.to_string())
        }
    }
}

fn edit_status(error: EditError) -> Status {
    match error {
        EditError::NoSuchTrack | EditError::NoSuchPlaylist => Status::not_found(error.to_string()),
        EditError::NotSmart
        | EditError::IsSmart
        | EditError::EmptyTitle
        | EditError::BadCue(_)
        | EditError::BadLoop(_)
        | EditError::BadTags(_) => Status::invalid_argument(error.to_string()),
        EditError::TitleTaken => Status::already_exists(error.to_string()),
        EditError::BadMove => Status::invalid_argument(error.to_string()),
        EditError::NoSmartlists
        | EditError::NotEngine
        | EditError::Streaming
        | EditError::AlreadyAnalysed
        | EditError::NoBeats
        | EditError::NoAnalysis
        | EditError::UnreadableCues
        | EditError::UnreadableLoops => Status::failed_precondition(error.to_string()),
        EditError::Cache(_) | EditError::Database(_) => Status::internal(error.to_string()),
    }
}

/// What a track has now, which may differ from what it was opened with.
struct Counts {
    rating: Option<u32>,
    genre: String,
    comment: String,
    cues: u32,
    loops: u32,
    /// The tempo of an analysis made since the library was opened.
    bpm: Option<f64>,
    /// The `ANALYSIS_*` bits.
    analysis: u32,
    /// What is saved about an analysis that Open Engine Lib made.
    analysis_note: Option<String>,
    /// The track has stems (made since the library was opened, too).
    has_stems: bool,
}

fn track_message(
    id: u32,
    track: &library::Track,
    now: Counts,
    origin: Option<String>,
) -> api::Track {
    let Counts {
        rating,
        genre,
        comment,
        cues: cue_count,
        loops: loop_count,
        bpm,
        analysis,
        analysis_note,
        has_stems,
    } = now;
    let tags = tag_state(id, comment);
    let analysis_origin = match (analysis, &analysis_note) {
        (0, _) => api::AnalysisOrigin::Unspecified,
        (_, Some(_)) => api::AnalysisOrigin::OpenEngineLib,
        (_, None) => api::AnalysisOrigin::Engine,
    };
    api::Track {
        id,
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        genre,
        bpm: bpm.or(track.bpm),
        length_seconds: track.length,
        streaming: track.streaming,
        album_art_id: track.album_art,
        rating,
        soundswitch: engine_api::soundswitch(track.lighting.state).into(),
        soundswitch_projects: track.lighting.projects.clone(),
        has_stems,
        origin_database_uuid: track.origin_key.as_ref().map(|(uuid, _)| uuid.clone()),
        origin_track_id: track.origin_key.as_ref().map(|(_, id)| *id),
        analysis,
        analysis_origin: analysis_origin.into(),
        analysis_note,
        path: track.relative_path.clone(),
        origin,
        cue_count,
        loop_count,
        energy: tags.energy,
        energy_changed: tags.energy_changed,
        set_position: tags.set_position,
        set_position_changed: tags.set_position_changed,
        vocal: tags.vocal,
        vocal_changed: tags.vocal_changed,
        tags_broken: tags.tags_broken,
        comment: tags.comment,
    }
}

/// How many tracks `DetectTrackTags` and `DetectCues` analyse at the same time. Each takes
/// about a gigabyte while it runs; the writes to the working copy still go one after another.
const PARALLEL_ANALYSES: usize = 4;

/// The saved origins of a library's tracks, by Engine's identity of the track.
type Origins = std::collections::HashMap<crate::origins::TrackKey, String>;

/// NOT_FOUND for the first of `ids` that is not a track of `library`.
fn check_track_ids(library: &Library, ids: &[u32]) -> Result<(), Status> {
    match ids.iter().find(|&&id| id as usize >= library.tracks.len()) {
        Some(id) => Err(Status::not_found(format!("unknown track id {id}"))),
        None => Ok(()),
    }
}

/// Where the tracks' files were saved from, for tracks whose file is not where the library
/// says. (Read from the database: not on the async threads.)
async fn origins_of(library: &Arc<Library>) -> Result<Origins, Status> {
    let library = Arc::clone(library);
    tokio::task::spawn_blocking(move || library.origins())
        .await
        .map_err(|error| Status::internal(error.to_string()))
}

/// The answers of `work` for each of `ids`, `PARALLEL_ANALYSES` at a time, in the order of
/// `ids`. The first error stops the others.
async fn in_parallel<T, F, Fut>(ids: &[u32], work: F) -> Result<Vec<T>, Status>
where
    T: Send + 'static,
    F: Fn(u32) -> Fut,
    Fut: std::future::Future<Output = Result<T, Status>> + Send + 'static,
{
    let permits = Arc::new(tokio::sync::Semaphore::new(PARALLEL_ANALYSES));
    let mut tasks = tokio::task::JoinSet::new();
    for (at, &id) in ids.iter().enumerate() {
        let permits = Arc::clone(&permits);
        let job = work(id);
        tasks.spawn(async move {
            let _permit = permits
                .acquire_owned()
                .await
                .expect("the semaphore stays open");
            (at, job.await)
        });
    }
    let mut answers: Vec<Option<T>> = (0..ids.len()).map(|_| None).collect();
    while let Some(done) = tasks.join_next().await {
        let (at, answer) = done.map_err(|error| Status::internal(error.to_string()))?;
        match answer {
            Ok(value) => answers[at] = Some(value),
            Err(status) => {
                tasks.abort_all();
                return Err(status);
            }
        }
    }
    Ok(answers
        .into_iter()
        .map(|answer| answer.expect("every task answered"))
        .collect())
}

/// The file of the track at `index` and its saved origin, as the audio process takes them.
fn file_of(library: &Library, origins: &Origins, index: usize) -> (String, String) {
    let track = &library.tracks[index];
    (
        track.path.display().to_string(),
        track
            .origin_key
            .as_ref()
            .and_then(|key| origins.get(key))
            .cloned()
            .unwrap_or_default(),
    )
}

/// Finds the energy and vocals of one track and writes what is to be written; and how many
/// comments changed (0 or 1). A track that can't be analysed is an answer with its error;
/// missing models or ONNX Runtime are an error, which no other track would do better with.
async fn detect_tags_of(
    library: Arc<Library>,
    mut audio: crate::audio_client::Client,
    origins: Arc<Origins>,
    id: u32,
    overwrite: bool,
) -> Result<(api::DetectedTrack, usize), Status> {
    let index = id as usize;
    let failed = |error: String| {
        (
            api::DetectedTrack {
                track_id: id,
                error: Some(error),
                ..Default::default()
            },
            0,
        )
    };
    if library.tracks[index].streaming {
        return Ok(failed("a streaming track has no file here".into()));
    }
    let (path, fallback_path) = file_of(&library, &origins, index);
    let found = audio
        .analyze_character(api::AudioAnalyzeCharacterRequest {
            path,
            fallback_path,
            bpm: library.analysed_bpm(index).or(library.tracks[index].bpm),
        })
        .await;
    let found = match found {
        Ok(found) => found.into_inner(),
        Err(status) if status.code() == tonic::Code::FailedPrecondition => return Err(status),
        Err(status) => return Ok(failed(status.message().to_owned())),
    };
    let energy = found
        .energy
        .clamp(1, u32::from(open_engine_api::ENERGY_MAX)) as u8;
    let vocal = found.vocal;
    let written = {
        let library = Arc::clone(&library);
        tokio::task::spawn_blocking(move || {
            let tags = track_tags::read(&library.comment(index)).tags;
            let edit = TagEdit {
                energy: (overwrite || tags.energy.is_none()).then_some(Some(energy)),
                position: None,
                vocal: (overwrite || tags.vocal.is_none()).then_some(Some(vocal)),
            };
            library.set_track_tags(&[index], &edit)
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(edit_status)?
    };
    Ok((
        api::DetectedTrack {
            track_id: id,
            error: None,
            energy: found.energy,
            vocal: found.vocal,
            voice: found.voice,
            score: found.score,
            written: written > 0,
        },
        written,
    ))
}

/// Finds the hot cues of one track and writes them to its pads: empty ones, with
/// `replace_auto` the ones an earlier detection set that are still as it set them, with
/// `overwrite` all of pads 1 to 6. What it writes is recorded as automatic (`AutoCue`). A track
/// that can't be analysed is an answer with its error.
async fn detect_cues_of(
    library: Arc<Library>,
    mut audio: crate::audio_client::Client,
    origins: Arc<Origins>,
    id: u32,
    overwrite: bool,
    replace_auto: bool,
) -> Result<api::DetectedCues, Status> {
    let index = id as usize;
    let failed = |error: String| api::DetectedCues {
        track_id: id,
        error: Some(error),
        cue_count: library.cue_count(index),
        ..Default::default()
    };
    if library.tracks[index].streaming {
        return Ok(failed("a streaming track has no file here".into()));
    }
    let grid = {
        let library = Arc::clone(&library);
        tokio::task::spawn_blocking(move || library.beat_grid(index))
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(|error| Status::internal(error.to_string()))?
    };
    let Some(grid) = grid else {
        return Ok(failed("the track has no beatgrid: analyse it first".into()));
    };
    let (path, fallback_path) = file_of(&library, &origins, index);
    let found = audio
        .analyze_structure(api::AudioAnalyzeStructureRequest {
            path,
            fallback_path,
            markers: grid
                .iter()
                .map(|marker| api::StructureMarker {
                    seconds: marker.position_seconds,
                    beat_number: marker.beat_number,
                })
                .collect(),
        })
        .await;
    let found = match found {
        Ok(found) => found.into_inner(),
        Err(status) => return Ok(failed(status.message().to_owned())),
    };
    let wanted: Vec<Cue> = found
        .cues
        .iter()
        .map(|cue| Cue {
            slot: cue.pad as usize - 1,
            label: cue.label.clone(),
            position_seconds: cue.position_seconds,
            color: cue.color,
        })
        .collect();
    let key = library.tracks[index].origin_key.clone();
    let (written, count) = {
        let library = Arc::clone(&library);
        tokio::task::spawn_blocking(move || {
            let recorded = key
                .as_ref()
                .map(|key| library.auto_cues(key))
                .unwrap_or_default();
            let have = library.cues(index).map_err(EditError::Database)?;
            let Merged {
                mut cues,
                written,
                automatic: automatic_now,
            } = merge_cues(have, &wanted, &recorded, overwrite, replace_auto);
            let mut now = cues.clone();
            if written > 0 {
                cues.sort_by_key(|cue| cue.slot);
                now = library.set_cues(index, &cues)?;
            }
            // (Positions as the track has them now, after the round trip through samples.)
            let mut record: Vec<(usize, f64)> = now
                .iter()
                .filter(|cue| automatic_now.contains(&cue.slot))
                .map(|cue| (cue.slot, cue.position_seconds))
                .collect();
            record.sort_by_key(|&(slot, _)| slot);
            record.dedup_by_key(|&mut (slot, _)| slot);
            let mut before: Vec<(usize, f64)> = recorded.into_iter().collect();
            before.sort_by_key(|&(slot, _)| slot);
            if let Some(key) = key.as_ref()
                && record != before
            {
                library.record_auto_cues(key, &record)?;
            }
            Ok::<_, EditError>((written, library.cue_count(index)))
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(edit_status)?
    };
    Ok(api::DetectedCues {
        track_id: id,
        error: None,
        found: found
            .cues
            .iter()
            .map(|cue| api::Cue {
                slot: cue.pad - 1,
                label: cue.label.clone(),
                position_seconds: cue.position_seconds,
                color_argb: cue.color,
            })
            .collect(),
        written,
        cue_count: count,
    })
}

/// How far (in seconds) a cue may be from where the detection put it and still be its own:
/// positions go through samples and back.
const AUTO_CUE_SLACK: f64 = 0.01;

/// A track's cues with the detected ones put in.
#[derive(Debug, PartialEq)]
struct Merged {
    cues: Vec<Cue>,
    /// How many detected cues were written.
    written: u32,
    /// The pads whose cue is the detection's now.
    automatic: Vec<usize>,
}

/// Puts the detected cues `wanted` into the track's cues `have`: on empty pads, with
/// `replace_auto` over cues the detection set and nobody changed (at the place `recorded`
/// has for their pad; without a record, with the label the detection gives the pad), with
/// `overwrite` over every cue.
fn merge_cues(
    mut have: Vec<Cue>,
    wanted: &[Cue],
    recorded: &std::collections::HashMap<usize, f64>,
    overwrite: bool,
    replace_auto: bool,
) -> Merged {
    let automatic = |cue: &Cue| match recorded.get(&cue.slot) {
        Some(&at) => (cue.position_seconds - at).abs() < AUTO_CUE_SLACK,
        None => wanted
            .iter()
            .any(|found| found.slot == cue.slot && found.label == cue.label),
    };
    let mut automatic_now: Vec<usize> = have
        .iter()
        .filter(|cue| recorded.contains_key(&cue.slot) && automatic(cue))
        .map(|cue| cue.slot)
        .collect();
    let mut written = 0;
    for cue in wanted {
        match have.iter().position(|set| set.slot == cue.slot) {
            Some(at) if overwrite || (replace_auto && automatic(&have[at])) => {
                have[at] = cue.clone();
                written += 1;
                automatic_now.push(cue.slot);
            }
            Some(_) => {}
            None => {
                have.push(cue.clone());
                written += 1;
                automatic_now.push(cue.slot);
            }
        }
    }
    automatic_now.sort_unstable();
    automatic_now.dedup();
    Merged {
        cues: have,
        written,
        automatic: automatic_now,
    }
}

/// The comment of a track and Open Engine Lib's fields read from it.
fn tag_state(track_id: u32, comment: String) -> api::TrackTagState {
    let track_tags::Read { tags, broken } = track_tags::read(&comment);
    api::TrackTagState {
        track_id,
        energy: tags.energy.map(|field| u32::from(field.value)),
        energy_changed: changed(&tags.energy),
        set_position: tags
            .position
            .map_or(api::SetPosition::Unspecified, |field| {
                set_position_message(field.value)
            })
            .into(),
        set_position_changed: changed(&tags.position),
        vocal: match tags.vocal.map(|field| field.value) {
            Some(true) => api::Vocal::Vocal,
            Some(false) => api::Vocal::Instrumental,
            None => api::Vocal::Unspecified,
        }
        .into(),
        vocal_changed: changed(&tags.vocal),
        tags_broken: broken,
        comment,
    }
}

/// The day a field of `track_tags` last changed, as `YYYY-MM-DD`.
fn changed<T>(field: &Option<track_tags::Field<T>>) -> Option<String> {
    field.as_ref()?.changed.map(track_tags::Date::iso)
}

fn set_position_message(position: SetPosition) -> api::SetPosition {
    match position {
        SetPosition::Warmup => api::SetPosition::Warmup,
        SetPosition::Build => api::SetPosition::Build,
        SetPosition::Peak => api::SetPosition::Peak,
        SetPosition::Closer => api::SetPosition::Closer,
    }
}

/// The change a `SetTrackTags` asks for.
fn tag_edit(request: &api::SetTrackTagsRequest) -> Result<TagEdit, Status> {
    let energy = match request.energy {
        None => None,
        Some(0) => Some(None),
        Some(energy) if (1..=u32::from(open_engine_api::ENERGY_MAX)).contains(&energy) => {
            Some(Some(energy as u8))
        }
        Some(energy) => {
            return Err(Status::invalid_argument(format!(
                "energy {energy} is not from 1 to {}",
                open_engine_api::ENERGY_MAX
            )));
        }
    };
    let position = request.set_position.map(|position| {
        match api::SetPosition::try_from(position).unwrap_or_default() {
            api::SetPosition::Unspecified => None,
            api::SetPosition::Warmup => Some(SetPosition::Warmup),
            api::SetPosition::Build => Some(SetPosition::Build),
            api::SetPosition::Peak => Some(SetPosition::Peak),
            api::SetPosition::Closer => Some(SetPosition::Closer),
        }
    });
    let vocal = request.vocal.map(
        |vocal| match api::Vocal::try_from(vocal).unwrap_or_default() {
            api::Vocal::Unspecified => None,
            api::Vocal::Vocal => Some(true),
            api::Vocal::Instrumental => Some(false),
        },
    );
    Ok(TagEdit {
        energy,
        position,
        vocal,
    })
}

#[tonic::async_trait]
impl PlaybackService for Service {
    async fn play(
        &self,
        request: Request<api::PlayRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        let library = self.library()?;
        *self.0.playing.lock().expect("playing lock") = self.requested().map(|(id, _)| id);
        let request = request.into_inner();
        let mut audio = self.audio()?;

        // The saved origins, for a file that is not at its location. (Read from the
        // database: not on the async threads.)
        let origins = {
            let library = Arc::clone(&library);
            tokio::task::spawn_blocking(move || library.origins())
                .await
                .map_err(|error| Status::internal(error.to_string()))?
        };
        let queue = request
            .track_ids
            .iter()
            .map(|&id| {
                let track = library
                    .tracks
                    .get(id as usize)
                    .ok_or_else(|| Status::invalid_argument(format!("unknown track id {id}")))?;
                Ok(api::QueueEntry {
                    track_id: id,
                    path: track.path.display().to_string(),
                    fallback_path: track
                        .origin_key
                        .as_ref()
                        .and_then(|key| origins.get(key))
                        .cloned()
                        .unwrap_or_default(),
                    streaming: track.streaming,
                    stems_path: library
                        .stems_path(id as usize)
                        .filter(|_| library.has_stems(id as usize))
                        .map(|path| path.display().to_string())
                        .unwrap_or_default(),
                })
            })
            .collect::<Result<Vec<_>, Status>>()?;

        let position = request.position as usize;
        if position >= queue.len() {
            return Err(Status::invalid_argument(format!(
                "position {position} is outside the queue of {} tracks",
                queue.len()
            )));
        }

        Ok(audio
            .play(api::AudioPlayRequest {
                queue,
                position: request.position,
                start_paused: request.start_paused,
                start_position_ms: request.start_position_ms,
            })
            .await?)
    }

    async fn toggle_pause(
        &self,
        _: Request<api::TogglePauseRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        Ok(self
            .audio()?
            .toggle_pause(api::TogglePauseRequest {})
            .await?)
    }

    async fn stop(
        &self,
        _: Request<api::StopRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        Ok(self.audio()?.stop(api::StopRequest {}).await?)
    }

    async fn next(
        &self,
        _: Request<api::NextRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        Ok(self.audio()?.next(api::NextRequest {}).await?)
    }

    async fn previous(
        &self,
        _: Request<api::PreviousRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        Ok(self.audio()?.previous(api::PreviousRequest {}).await?)
    }

    async fn seek(
        &self,
        request: Request<api::SeekRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        Ok(self.audio()?.seek(request.into_inner()).await?)
    }

    async fn begin_scratch(
        &self,
        request: Request<api::BeginScratchRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        Ok(self.audio()?.begin_scratch(request.into_inner()).await?)
    }

    async fn move_scratch(
        &self,
        request: Request<api::MoveScratchRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        Ok(self.audio()?.move_scratch(request.into_inner()).await?)
    }

    async fn end_scratch(
        &self,
        request: Request<api::EndScratchRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        Ok(self.audio()?.end_scratch(request.into_inner()).await?)
    }

    async fn set_stems(
        &self,
        request: Request<api::SetStemsRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        Ok(self.audio()?.set_stems(request.into_inner()).await?)
    }

    async fn get_status(
        &self,
        _: Request<api::GetStatusRequest>,
    ) -> Result<Response<api::PlaybackStatus>, Status> {
        Ok(self.audio()?.get_status(api::GetStatusRequest {}).await?)
    }
}

/// What `GetProgress` and `GetJobProgress` say of a snapshot.
fn progress_message(snapshot: crate::progress::Snapshot) -> api::OperationProgress {
    api::OperationProgress {
        running: snapshot.running,
        phase: match snapshot.phase {
            Phase::Idle => api::ProgressPhase::Unspecified,
            Phase::Preparing => api::ProgressPhase::Preparing,
            Phase::CopyingTracks => api::ProgressPhase::CopyingTracks,
            Phase::Updating => api::ProgressPhase::Updating,
            Phase::Writing => api::ProgressPhase::Writing,
            Phase::Pulling => api::ProgressPhase::Pulling,
            Phase::Scanning => api::ProgressPhase::Scanning,
            Phase::ReadingTags => api::ProgressPhase::ReadingTags,
            Phase::AnalysingDecoding => api::ProgressPhase::AnalysingDecoding,
            Phase::AnalysingBeats => api::ProgressPhase::AnalysingBeats,
            Phase::AnalysingKey => api::ProgressPhase::AnalysingKey,
            Phase::StemsDecoding => api::ProgressPhase::StemsDecoding,
            Phase::StemsSeparating => api::ProgressPhase::StemsSeparating,
            Phase::StemsWriting => api::ProgressPhase::StemsWriting,
        }
        .into(),
        done_bytes: snapshot.done_bytes,
        total_bytes: snapshot.total_bytes,
        done_files: snapshot.done_files,
        total_files: snapshot.total_files,
        current: snapshot.current,
    }
}

/// A sync problem the caller can do something about is a failed precondition; the rest is
/// an error of the backend.
fn sync_status(error: SyncError) -> Status {
    match error {
        SyncError::Unavailable(_) | SyncError::Busy | SyncError::ChangedOutside => {
            Status::failed_precondition(error.to_string())
        }
        SyncError::Failed(_) => Status::internal(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(slot: usize, label: &str, at: f64) -> Cue {
        Cue {
            slot,
            label: label.into(),
            position_seconds: at,
            color: 0,
        }
    }

    #[test]
    fn only_the_detections_own_unchanged_cues_are_replaced() {
        let wanted = [
            cue(0, "Mix in", 1.0),
            cue(1, "Breakdown 1", 60.0),
            cue(2, "Mix out", 300.0),
            cue(3, "Drop 1", 90.0),
        ];
        let have = vec![
            // detected before and untouched: replaced
            cue(0, "Mix in", 5.0),
            // detected before, then moved on the player: kept
            cue(1, "Breakdown 1", 70.0),
            // set by hand: kept
            cue(2, "Cue 3", 280.0),
            // from before the record, with the detection's label: replaced
            cue(3, "Drop 1", 95.0),
        ];
        let recorded = std::collections::HashMap::from([(0, 5.0), (1, 64.0)]);

        let merged = merge_cues(have.clone(), &wanted, &recorded, false, true);
        assert_eq!(
            merged.cues,
            [
                cue(0, "Mix in", 1.0),
                cue(1, "Breakdown 1", 70.0),
                cue(2, "Cue 3", 280.0),
                cue(3, "Drop 1", 90.0),
            ]
        );
        assert_eq!((merged.written, merged.automatic), (2, vec![0, 3]));

        // Without replace_auto only empty pads; with overwrite everything.
        assert_eq!(
            merge_cues(have.clone(), &wanted, &recorded, false, false).written,
            0
        );
        let all = merge_cues(have, &wanted, &recorded, true, false);
        assert_eq!(all.cues, wanted);
        assert_eq!(all.automatic, vec![0, 1, 2, 3]);
    }
}
