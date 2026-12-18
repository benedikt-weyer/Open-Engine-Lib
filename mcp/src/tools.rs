//! The tools this server offers, and what each does with the backend.
//!
//! Every tool answers with compact JSON. Track and playlist ids are the backend's: indices
//! that are only good while the library stays open (see `Track.id` in `library.proto`).
//! Ratings are shown as stars (Engine keeps 0 to 100, 20 a star), pads as 1 to 8 (the API's
//! slots are 0 to 7) and colors as `#RRGGBB`.

use std::path::PathBuf;

use open_engine_api::CUE_PAD_COLORS;
use open_engine_api::v1::{
    AnalyzeTrackRequest, CloseLibraryRequest, CreatePlaylistRequest, CreateSmartPlaylistRequest,
    Cue, DeletePlaylistRequest, DetectCuesRequest, DetectTrackTagsRequest, GetCuesRequest,
    GetLibraryStatusRequest, GetLibrarySyncDiffRequest, GetLoopsRequest, GetStatusRequest,
    GetSyncDiffRequest, ListPlaylistsRequest, ListTracksRequest, Loop, MovePlaylistRequest,
    OpenLibraryRequest, OpenLocalFolderRequest, PlayRequest, Playlist, PullFromSourceRequest,
    RemoveTracksRequest, RenamePlaylistRequest, SetCuesRequest, SetGenreRequest, SetLoopsRequest,
    SetPlaylistTracksRequest, SetPosition, SetRatingRequest, SetTrackTagsRequest, SmartRule,
    SmartRules, StopRequest, SyncToLibraryRequest, SyncToSourceRequest, TogglePauseRequest, Track,
    UpdateSmartPlaylistRequest, Vocal,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tonic::{Code, Status};

use crate::backend::{self, Backend, Connection};

mod dj_unit;

/// The most tracks one answer lists.
const MAX_LIMIT: usize = 500;
/// How many entries of a list of changes an answer shows.
const MAX_CHANGES: usize = 100;
/// A pad of the eight (Engine shows them as 1 to 8).
const PADS: u32 = 8;

type LibraryClient = open_engine_api::v1::library_service_client::LibraryServiceClient<Connection>;

/// Why a tool failed: a message for the model, or the backend's answer.
enum Failure {
    Message(String),
    Status(Status),
}

impl From<Status> for Failure {
    fn from(status: Status) -> Self {
        Self::Status(status)
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::Message(message.to_owned())
    }
}

type Outcome = Result<Value, Failure>;

/// A library the backend has open for us.
struct Opened {
    id: u64,
    path: String,
    folder: bool,
}

/// The backend (started when first needed) and the libraries it has open.
#[derive(Default)]
pub struct Session {
    backend: Option<Backend>,
    /// In the order they were opened; the last is the one a tool is about by default.
    open: Vec<Opened>,
}

impl Session {
    /// Runs the tool `name` (one of `definitions`) with `arguments`: its answer, or why it
    /// failed.
    pub async fn call(&mut self, name: &str, arguments: &Value) -> Result<Value, String> {
        let args = Args(arguments);
        match self.dispatch(name, &args).await {
            Ok(value) => Ok(value),
            Err(Failure::Message(message)) => Err(message),
            Err(Failure::Status(status)) => {
                if status.code() == Code::Unavailable {
                    // The backend is gone (it crashed or was killed): the next tool starts
                    // a new one, which has no library open.
                    self.backend = None;
                    self.open.clear();
                    return Err(format!(
                        "the backend stopped ({}); open the library again",
                        status.message()
                    ));
                }
                Err(format!("{:?}: {}", status.code(), status.message()))
            }
        }
    }

    async fn dispatch(&mut self, name: &str, args: &Args<'_>) -> Outcome {
        match name {
            "list_recent_libraries" => Ok(recent_libraries()),
            "open_library" => self.open_library(args, false).await,
            "open_music_folder" => self.open_library(args, true).await,
            "list_open_libraries" => self.list_open_libraries().await,
            "close_library" => self.close_library(args).await,
            "search_tracks" => self.search_tracks(args).await,
            "get_track" => self.get_track(args).await,
            "list_playlists" => self.list_playlists(args).await,
            "get_playlist" => self.get_playlist(args).await,
            "create_playlist" => self.create_playlist(args).await,
            "add_tracks_to_playlist" => self.add_tracks_to_playlist(args).await,
            "remove_tracks_from_playlist" => self.remove_tracks_from_playlist(args).await,
            "set_playlist_tracks" => self.set_playlist_tracks_tool(args).await,
            "remove_tracks" => self.remove_tracks(args).await,
            "rename_playlist" => self.rename_playlist(args).await,
            "move_playlist" => self.move_playlist(args).await,
            "delete_playlist" => self.delete_playlist(args).await,
            "create_smart_playlist" => self.create_smart_playlist(args).await,
            "update_smart_playlist" => self.update_smart_playlist(args).await,
            "set_rating" => self.set_rating(args).await,
            "set_genre" => self.set_genre(args).await,
            "set_track_tags" => self.set_track_tags(args).await,
            "detect_track_tags" => self.detect_track_tags(args).await,
            "detect_cues" => self.detect_cues(args).await,
            "list_genres" => self.list_genres(args).await,
            "sync_to_library" => self.sync_to_library(args).await,
            "set_cues" => self.set_cues(args).await,
            "set_loops" => self.set_loops(args).await,
            "analyze_track" => self.analyze_track(args).await,
            "get_unsaved_changes" => self.get_unsaved_changes(args).await,
            "save_changes" => self.save_changes(args).await,
            "discard_changes" => self.discard_changes(args).await,
            "play_tracks" => self.play_tracks(args).await,
            "toggle_pause" => self.playback_command(args, Command::TogglePause).await,
            "stop_playback" => self.playback_command(args, Command::Stop).await,
            "playback_status" => self.playback_command(args, Command::Status).await,
            "connect_dj_unit" => self.connect_dj_unit(args).await,
            "dj_unit_status" => self.dj_unit_status(args).await,
            "disconnect_dj_unit" => self.disconnect_dj_unit(args).await,
            _ => Err(format!("unknown tool: {name}").into()),
        }
    }

    async fn backend(&mut self) -> Result<&Backend, Failure> {
        if self.backend.is_none() {
            self.backend = Some(backend::start().await?);
        }
        Ok(self.backend.as_ref().expect("started above"))
    }

    /// The open library the tool is about: the one `library_id` names, else the one opened
    /// last.
    fn library_id(&self, args: &Args) -> Result<u64, Failure> {
        let Some(last) = self.open.last() else {
            return Err("no library is open: call open_library first".into());
        };
        match args.opt_u64("library_id")? {
            None => Ok(last.id),
            Some(id) if self.open.iter().any(|open| open.id == id) => Ok(id),
            Some(id) => Err(format!("library {id} is not open (see list_open_libraries)").into()),
        }
    }

    /// The library service, about the library the tool is about.
    async fn library(&mut self, args: &Args<'_>) -> Result<LibraryClient, Failure> {
        let id = self.library_id(args)?;
        Ok(self.backend().await?.library(Some(id)))
    }

    async fn open_library(&mut self, args: &Args<'_>, folder: bool) -> Outcome {
        let path = args.string("path")?;
        let mut client = self.backend().await?.library(None);
        let opened = if folder {
            client
                .open_local_folder(OpenLocalFolderRequest { path })
                .await?
        } else {
            client.open_library(OpenLibraryRequest { path }).await?
        }
        .into_inner();
        // Opening a library that is open already replaces it, with a new id.
        self.open.retain(|open| open.path != opened.path);
        self.open.push(Opened {
            id: opened.library_id,
            path: opened.path.clone(),
            folder,
        });
        Ok(json!({
            "library_id": opened.library_id,
            "path": opened.path,
            "kind": if folder { "folder of music" } else { "Engine library" },
            "tracks": opened.track_count,
            "playlists": opened.playlist_count,
            "working_copy": (!opened.cache_path.is_empty()).then_some(opened.cache_path),
        }))
    }

    async fn list_open_libraries(&mut self) -> Outcome {
        let mut libraries = Vec::new();
        let last = self.open.last().map(|open| open.id);
        let ids: Vec<(u64, String, bool)> = self
            .open
            .iter()
            .map(|open| (open.id, open.path.clone(), open.folder))
            .collect();
        for (id, path, folder) in ids {
            let unsaved = if folder {
                false
            } else {
                self.backend()
                    .await?
                    .library(Some(id))
                    .get_library_status(GetLibraryStatusRequest {})
                    .await?
                    .into_inner()
                    .has_unsaved_changes
            };
            libraries.push(json!({
                "library_id": id,
                "path": path,
                "kind": if folder { "folder of music" } else { "Engine library" },
                "has_unsaved_changes": unsaved,
                "default": Some(id) == last,
            }));
        }
        Ok(json!({ "libraries": libraries }))
    }

    async fn close_library(&mut self, args: &Args<'_>) -> Outcome {
        let id = self.library_id(args)?;
        let mut client = self.backend().await?.library(Some(id));
        let unsaved = client
            .get_library_status(GetLibraryStatusRequest {})
            .await?
            .into_inner()
            .has_unsaved_changes;
        client.close_library(CloseLibraryRequest {}).await?;
        self.open.retain(|open| open.id != id);
        Ok(json!({
            "closed": id,
            "unsaved_changes_kept_in_working_copy": unsaved,
        }))
    }

    async fn search_tracks(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let tracks = list_tracks(&mut client).await?;
        let words: Vec<String> = args
            .opt_string("query")?
            .unwrap_or_default()
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let artist = args.opt_string("artist")?.map(|s| s.to_lowercase());
        let album = args.opt_string("album")?.map(|s| s.to_lowercase());
        let genre = args.opt_string("genre")?.map(|s| s.to_lowercase());
        let bpm_min = args.opt_f64("bpm_min")?;
        let bpm_max = args.opt_f64("bpm_max")?;
        let min_stars = args.opt_f64("min_stars")?;
        let unanalysed = args.opt_bool("unanalysed_only")?.unwrap_or(false);
        let without_genre = args.opt_bool("without_genre")?.unwrap_or(false);
        let energy_min = args.opt_u32("energy_min")?;
        let energy_max = args.opt_u32("energy_max")?;
        // `Some(None)`: only tracks without one.
        let wanted_position = args
            .opt_string("set_position")?
            .map(|word| position_from_word(&word))
            .transpose()?;
        let wanted_vocal = args
            .opt_string("vocal")?
            .map(|word| vocal_from_word(&word))
            .transpose()?;
        let (offset, limit) = args.page(50)?;

        // In a playlist's order, or the library's.
        let order: Vec<usize> = match args.opt_u32("playlist_id")? {
            Some(id) => {
                let playlists = list_playlists(&mut client).await?;
                playlist(&playlists, id)?
                    .track_ids
                    .iter()
                    .map(|&id| id as usize)
                    .collect()
            }
            None => (0..tracks.len()).collect(),
        };
        let mut found: Vec<&Track> = order
            .into_iter()
            .filter_map(|index| tracks.get(index))
            .filter(|track| {
                let haystack = format!(
                    "{} {} {} {} {}",
                    track.title, track.artist, track.album, track.genre, track.path
                )
                .to_lowercase();
                let contains = |field: &str, wanted: &Option<String>| {
                    wanted
                        .as_ref()
                        .is_none_or(|wanted| field.to_lowercase().contains(wanted))
                };
                words.iter().all(|word| haystack.contains(word))
                    && contains(&track.artist, &artist)
                    && contains(&track.album, &album)
                    && contains(&track.genre, &genre)
                    && bpm_min.is_none_or(|min| track.bpm.is_some_and(|bpm| bpm >= min))
                    && bpm_max.is_none_or(|max| track.bpm.is_some_and(|bpm| bpm <= max))
                    && min_stars.is_none_or(|min| {
                        track
                            .rating
                            .is_some_and(|rating| f64::from(rating) >= min * 20.0 - 0.5)
                    })
                    && (!unanalysed || (track.analysis == 0 && !track.streaming))
                    && (!without_genre || track.genre.trim().is_empty())
                    && energy_min.is_none_or(|min| track.energy.is_some_and(|e| e >= min))
                    && energy_max.is_none_or(|max| track.energy.is_some_and(|e| e <= max))
                    && wanted_position.is_none_or(|wanted| {
                        Some(track.set_position()).filter(|p| *p != SetPosition::Unspecified)
                            == wanted
                    })
                    && wanted_vocal.is_none_or(|wanted| {
                        Some(track.vocal()).filter(|v| *v != Vocal::Unspecified) == wanted
                    })
            })
            .collect();
        match args.opt_string("sort_by")?.as_deref() {
            None | Some("") => {}
            Some("title") => found.sort_by_key(|t| t.title.to_lowercase()),
            Some("artist") => {
                found.sort_by_key(|t| (t.artist.to_lowercase(), t.title.to_lowercase()))
            }
            Some("bpm") => found.sort_by(|a, b| {
                a.bpm
                    .unwrap_or(f64::MAX)
                    .total_cmp(&b.bpm.unwrap_or(f64::MAX))
            }),
            Some("length") => found.sort_by_key(|t| t.length_seconds.unwrap_or(u32::MAX)),
            Some("rating") => found.sort_by_key(|t| std::cmp::Reverse(t.rating.unwrap_or(0))),
            Some(other) => return Err(format!("sort_by can't be {other:?}").into()),
        }
        Ok(json!({
            "total": found.len(),
            "offset": offset,
            "tracks": found.iter().skip(offset).take(limit).map(|t| brief(t)).collect::<Vec<_>>(),
        }))
    }

    async fn get_track(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let id = args.u32("track_id")?;
        let tracks = list_tracks(&mut client).await?;
        let track = tracks
            .get(id as usize)
            .ok_or_else(|| format!("there is no track {id}"))?;
        let mut details = full(track);
        // A folder of music, or a track that was not analysed, has none.
        let cues = client
            .get_cues(GetCuesRequest { track_id: id })
            .await
            .map(|answer| answer.into_inner().cues)
            .unwrap_or_default();
        let loops = client
            .get_loops(GetLoopsRequest { track_id: id })
            .await
            .map(|answer| answer.into_inner().loops)
            .unwrap_or_default();
        details.insert("cues".into(), cues.iter().map(cue_json).collect());
        details.insert("loops".into(), loops.iter().map(loop_json).collect());
        let playlists = list_playlists(&mut client).await?;
        let in_playlists: Vec<Value> = playlists
            .iter()
            .filter(|list| !list.is_smart && list.track_ids.contains(&id))
            .map(|list| json!({"id": list.id, "path": playlist_path(&playlists, list.id)}))
            .collect();
        details.insert("in_playlists".into(), in_playlists.into());
        Ok(Value::Object(details))
    }

    async fn list_playlists(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let playlists = list_playlists(&mut client).await?;
        Ok(json!({
            "playlists": playlists.iter().map(|list| {
                let mut entry = Map::new();
                entry.insert("id".into(), list.id.into());
                entry.insert("path".into(), playlist_path(&playlists, list.id).into());
                if let Some(parent) = list.parent_id {
                    entry.insert("parent_id".into(), parent.into());
                }
                entry.insert("tracks".into(), list.track_ids.len().into());
                if list.has_children {
                    entry.insert("has_children".into(), true.into());
                }
                if list.is_smart {
                    entry.insert("smart".into(), true.into());
                    if let Some(rules) = &list.rules {
                        entry.insert("rules".into(), rules_json(rules));
                    }
                }
                Value::Object(entry)
            }).collect::<Vec<_>>(),
        }))
    }

    async fn get_playlist(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let id = args.u32("playlist_id")?;
        let (offset, limit) = args.page(200)?;
        let playlists = list_playlists(&mut client).await?;
        let list = playlist(&playlists, id)?;
        let tracks = list_tracks(&mut client).await?;
        let mut answer = json!({
            "id": id,
            "path": playlist_path(&playlists, id),
            "smart": list.is_smart,
            "total": list.track_ids.len(),
            "offset": offset,
            "tracks": list.track_ids.iter().enumerate().skip(offset).take(limit)
                .filter_map(|(position, &track)| {
                    let mut entry = brief(tracks.get(track as usize)?);
                    entry.as_object_mut()?.insert("position".into(), (position + 1).into());
                    Some(entry)
                })
                .collect::<Vec<_>>(),
        });
        if let Some(rules) = &list.rules {
            answer["rules"] = rules_json(rules);
        }
        Ok(answer)
    }

    async fn create_playlist(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let title = args.string("title")?;
        let parent_id = args.opt_u32("parent_id")?;
        let track_ids = args.opt_u32_list("track_ids")?.unwrap_or_default();
        let created = client
            .create_playlist(CreatePlaylistRequest {
                title: title.clone(),
                parent_id,
            })
            .await?
            .into_inner();
        let id = created
            .playlist_id
            .ok_or("the backend did not say which playlist it made")?;
        let mut count = 0;
        if !track_ids.is_empty() {
            let edited = set_tracks(&mut client, id, track_ids.clone()).await?;
            count = playlist(&edited, id)?.track_ids.len();
        }
        let mut answer = json!({
            "playlist_id": id,
            "path": playlist_path(&created.playlists, id),
            "tracks": count,
            "note": "the ids of the playlists after this one changed",
        });
        note_left_out(&mut answer, distinct(&track_ids), count);
        Ok(answer)
    }

    async fn add_tracks_to_playlist(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let id = args.u32("playlist_id")?;
        let adding = args.u32_list("track_ids")?;
        let before = args.opt_u32("before_track_id")?;
        let playlists = list_playlists(&mut client).await?;
        let mut tracks = playlist(&playlists, id)?.track_ids.clone();
        let already: Vec<u32> = adding
            .iter()
            .copied()
            .filter(|track| tracks.contains(track))
            .collect();
        let mut new: Vec<u32> = Vec::new();
        for track in adding {
            if !tracks.contains(&track) && !new.contains(&track) {
                new.push(track);
            }
        }
        let at = match before {
            Some(before) => tracks
                .iter()
                .position(|&track| track == before)
                .ok_or_else(|| format!("track {before} is not in playlist {id}"))?,
            None => tracks.len(),
        };
        let wanted = new.len();
        tracks.splice(at..at, new);
        let total_wanted = tracks.len();
        let edited = set_tracks(&mut client, id, tracks).await?;
        let total = playlist(&edited, id)?.track_ids.len();
        let mut answer = json!({
            "playlist_id": id,
            "added": wanted - (total_wanted - total).min(wanted),
            "already_in_playlist": already,
            "tracks": total,
        });
        note_left_out(&mut answer, total_wanted, total);
        Ok(answer)
    }

    async fn remove_tracks_from_playlist(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let id = args.u32("playlist_id")?;
        let removing = args.u32_list("track_ids")?;
        let playlists = list_playlists(&mut client).await?;
        let before = playlist(&playlists, id)?.track_ids.clone();
        let kept: Vec<u32> = before
            .iter()
            .copied()
            .filter(|track| !removing.contains(track))
            .collect();
        let edited = set_tracks(&mut client, id, kept).await?;
        let total = playlist(&edited, id)?.track_ids.len();
        Ok(json!({
            "playlist_id": id,
            "removed": before.len() - total,
            "tracks": total,
        }))
    }

    async fn set_playlist_tracks_tool(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let id = args.u32("playlist_id")?;
        let tracks = args.u32_list("track_ids")?;
        let wanted = distinct(&tracks);
        let edited = set_tracks(&mut client, id, tracks).await?;
        let total = playlist(&edited, id)?.track_ids.len();
        let mut answer = json!({"playlist_id": id, "tracks": total});
        note_left_out(&mut answer, wanted, total);
        Ok(answer)
    }

    async fn remove_tracks(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let removed = client
            .remove_tracks(RemoveTracksRequest {
                track_ids: args.u32_list("track_ids")?,
            })
            .await?
            .into_inner();
        Ok(json!({
            "removed": removed.removed,
            "playlist_entries_removed": removed.playlist_entries,
            "note": "taken out of the working copy with their playlist entries (audio files stay); track and playlist ids changed: fetch them again; save_changes writes it to the library",
        }))
    }

    async fn rename_playlist(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let id = args.u32("playlist_id")?;
        let edited = client
            .rename_playlist(RenamePlaylistRequest {
                playlist_id: id,
                title: args.string("title")?,
            })
            .await?
            .into_inner();
        Ok(json!({"playlist_id": id, "path": playlist_path(&edited.playlists, id)}))
    }

    async fn move_playlist(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let edited = client
            .move_playlist(MovePlaylistRequest {
                playlist_id: args.u32("playlist_id")?,
                parent_id: args.opt_u32("parent_id")?,
                before_id: args.opt_u32("before_id")?,
            })
            .await?
            .into_inner();
        let id = edited.playlist_id.unwrap_or_default();
        Ok(json!({
            "playlist_id": id,
            "path": playlist_path(&edited.playlists, id),
            "note": "the playlist has this new id, and the ids of other playlists changed",
        }))
    }

    async fn delete_playlist(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let id = args.u32("playlist_id")?;
        let playlists = list_playlists(&mut client).await?;
        let path = playlist_path(&playlists, id);
        playlist(&playlists, id)?;
        client
            .delete_playlist(DeletePlaylistRequest { playlist_id: id })
            .await?;
        Ok(json!({
            "deleted": path,
            "note": "the playlists in it went with it; the ids of the playlists after it changed",
        }))
    }

    async fn create_smart_playlist(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let rules = SmartRules {
            match_all: args.match_all()?.unwrap_or(true),
            rules: args.rules()?.ok_or("rules are needed")?,
        };
        let edited = client
            .create_smart_playlist(CreateSmartPlaylistRequest {
                title: args.string("title")?,
                rules: Some(rules),
                parent_id: args.opt_u32("parent_id")?,
            })
            .await?
            .into_inner();
        smart_answer(&edited.playlists, edited.playlist_id)
    }

    async fn update_smart_playlist(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let id = args.u32("playlist_id")?;
        let playlists = list_playlists(&mut client).await?;
        let list = playlist(&playlists, id)?;
        if !list.is_smart {
            return Err(format!("playlist {id} is not a smart playlist").into());
        }
        let current = list.rules.clone().unwrap_or_default();
        let rules = SmartRules {
            match_all: args.match_all()?.unwrap_or(current.match_all),
            rules: args.rules()?.unwrap_or(current.rules),
        };
        let edited = client
            .update_smart_playlist(UpdateSmartPlaylistRequest {
                playlist_id: id,
                title: args
                    .opt_string("title")?
                    .unwrap_or_else(|| list.title.clone()),
                rules: Some(rules),
            })
            .await?
            .into_inner();
        smart_answer(&edited.playlists, edited.playlist_id)
    }

    async fn set_rating(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let stars = args.f64("stars")?;
        if !(0.0..=5.0).contains(&stars) {
            return Err("stars go from 0 to 5".into());
        }
        let rating = (stars * 20.0).round() as u32;
        let ids = args.u32_list("track_ids")?;
        for &track_id in &ids {
            client
                .set_rating(SetRatingRequest { track_id, rating })
                .await
                .map_err(|status| {
                    Failure::Message(format!(
                        "track {track_id}: {} (the tracks before it got their rating)",
                        status.message()
                    ))
                })?;
        }
        Ok(json!({"rated": ids.len(), "stars": f64::from(rating) / 20.0}))
    }

    async fn set_genre(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let track_ids = args.u32_list("track_ids")?;
        let genre = args.string("genre")?;
        let done = client
            .set_genre(SetGenreRequest {
                track_ids,
                genre: genre.clone(),
            })
            .await?
            .into_inner();
        Ok(json!({
            "changed": done.changed,
            "genre": genre.trim(),
            "note": "smart playlists with rules about the genre follow",
        }))
    }

    async fn set_track_tags(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let track_ids = args.u32_list("track_ids")?;
        let energy = args.opt_u32("energy")?;
        if energy.is_some_and(|energy| energy > u32::from(open_engine_api::ENERGY_MAX)) {
            return Err("energy goes from 1 to 20 (0 clears it)".into());
        }
        let set_position = args
            .opt_string("set_position")?
            .map(|word| position_from_word(&word))
            .transpose()?
            .map(|position| position.unwrap_or(SetPosition::Unspecified) as i32);
        let vocal = args
            .opt_string("vocal")?
            .map(|word| vocal_from_word(&word))
            .transpose()?
            .map(|vocal| vocal.unwrap_or(Vocal::Unspecified) as i32);
        if energy.is_none() && set_position.is_none() && vocal.is_none() {
            return Err("give energy, set_position or vocal".into());
        }
        let done = client
            .set_track_tags(SetTrackTagsRequest {
                track_ids,
                energy,
                set_position,
                vocal,
            })
            .await?
            .into_inner();
        Ok(json!({
            "changed": done.changed,
            "note": "written to the {OEL …} items of the comments; smart playlists with rules about the comment follow",
        }))
    }

    async fn detect_cues(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let replace_auto = args.opt_bool("replace_auto")?.unwrap_or(true);
        let overwrite = args.opt_bool("overwrite")?.unwrap_or(false);
        let limit = args.opt_u32("limit")?.unwrap_or(100).clamp(1, 500) as usize;
        let offset = args.opt_u32("offset")?.unwrap_or(0) as usize;
        let tracks = list_tracks(&mut client).await?;
        let wanted: Vec<u32> = match (
            args.opt_u32_list("track_ids")?,
            args.opt_u32("playlist_id")?,
        ) {
            (Some(ids), None) => ids,
            (None, Some(id)) => {
                let playlists = list_playlists(&mut client).await?;
                playlist(&playlists, id)?.track_ids.clone()
            }
            _ => return Err("give track_ids or playlist_id".into()),
        };
        let now: Vec<u32> = wanted.iter().copied().skip(offset).take(limit).collect();
        let done = client
            .detect_cues(DetectCuesRequest {
                track_ids: now.clone(),
                overwrite,
                replace_auto,
            })
            .await?
            .into_inner();
        let found: Vec<Value> = done
            .tracks
            .iter()
            .map(|track| {
                let title = tracks
                    .get(track.track_id as usize)
                    .map(|t| t.title.clone())
                    .unwrap_or_default();
                match &track.error {
                    Some(error) => json!({"id": track.track_id, "title": title, "error": error}),
                    None => json!({
                        "id": track.track_id,
                        "title": title,
                        "cues": track.found.iter().map(|cue| json!({
                            "pad": cue.slot + 1,
                            "label": cue.label,
                            "at": minutes_precise(cue.position_seconds),
                        })).collect::<Vec<_>>(),
                        "written": track.written,
                    }),
                }
            })
            .collect();
        let next = offset + now.len();
        Ok(json!({
            "analysed": now.len(),
            "remaining": wanted.len().saturating_sub(next),
            "next_offset": (next < wanted.len()).then_some(next),
            "tracks": found,
            "note": "pads 1-6: mix in, breakdown 1, mix out, drop 1, breakdown 2, drop 2, always all six (estimated where not found); written to empty pads and over the detection's own earlier cues (unless replace_auto is false), over every cue with overwrite; written to the working copy",
        }))
    }

    async fn detect_track_tags(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let overwrite = args.opt_bool("overwrite")?.unwrap_or(false);
        let limit = args.opt_u32("limit")?.unwrap_or(100).clamp(1, 500) as usize;
        let tracks = list_tracks(&mut client).await?;
        let wanted: Vec<u32> = match (
            args.opt_u32_list("track_ids")?,
            args.opt_u32("playlist_id")?,
        ) {
            (Some(ids), None) => ids,
            (None, Some(id)) => {
                let playlists = list_playlists(&mut client).await?;
                playlist(&playlists, id)?.track_ids.clone()
            }
            _ => return Err("give track_ids or playlist_id".into()),
        };
        // Tracks that have both fields already are left out, unless they are to be replaced;
        // streaming tracks have no file to analyse.
        let todo: Vec<u32> = wanted
            .iter()
            .copied()
            .filter(|&id| {
                tracks.get(id as usize).is_some_and(|track| {
                    !track.streaming
                        && (overwrite
                            || track.energy.is_none()
                            || track.vocal() == Vocal::Unspecified)
                })
            })
            .collect();
        let (now, later) = todo.split_at(todo.len().min(limit));
        let done = client
            .detect_track_tags(DetectTrackTagsRequest {
                track_ids: now.to_vec(),
                overwrite,
            })
            .await?
            .into_inner();
        let detected: Vec<Value> = done
            .detected
            .iter()
            .map(|found| {
                let title = tracks
                    .get(found.track_id as usize)
                    .map(|track| track.title.clone())
                    .unwrap_or_default();
                match &found.error {
                    Some(error) => json!({"id": found.track_id, "title": title, "error": error}),
                    None => json!({
                        "id": found.track_id,
                        "title": title,
                        "energy": found.energy,
                        "vocal": if found.vocal { "yes" } else { "no" },
                        "voice_share": round2(found.voice),
                        "written": found.written,
                    }),
                }
            })
            .collect();
        Ok(json!({
            "analysed": now.len(),
            "comments_changed": done.changed,
            "remaining": later.len(),
            "skipped_already_set": wanted.len() - todo.len(),
            "tracks": detected,
            "note": if later.is_empty() {
                "written to the working copy; save_changes writes it to the library"
            } else {
                "call again with the same arguments for the remaining tracks"
            },
        }))
    }

    async fn list_genres(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let tracks = list_tracks(&mut client).await?;
        let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
        let mut none = 0;
        for track in &tracks {
            if track.genre.is_empty() {
                none += 1;
            } else {
                *counts.entry(track.genre.clone()).or_default() += 1;
            }
        }
        Ok(json!({
            "genres": counts.into_iter().map(|(genre, tracks)| json!({"genre": genre, "tracks": tracks})).collect::<Vec<_>>(),
            "tracks_without_genre": none,
        }))
    }

    async fn sync_to_library(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let flag = |name: &str| args.opt_bool(name).map(|value| value.unwrap_or(false));
        let playlists = args.opt_bool("playlists")?.unwrap_or(true);
        let target_path = args.string("target_path")?;
        let (remove_missing, stars, genres, locations) = (
            flag("remove_missing")? && playlists,
            flag("stars")?,
            flag("genres")?,
            flag("locations")?,
        );
        let track_tags = flag("track_tags")?;
        let soundswitch = flag("soundswitch")?;
        let cues = flag("cues")?;
        let (copy_tracks, copy_stems, analysis, reverse, create) = (
            flag("copy_tracks")?,
            flag("copy_stems")?,
            flag("analysis")?,
            flag("reverse")?,
            flag("create_if_missing")?,
        );
        if !flag("apply")? {
            let diff = client
                .get_library_sync_diff(GetLibrarySyncDiffRequest {
                    target_path,
                    remove_missing,
                    sync_stars: stars,
                    sync_genres: genres,
                    sync_track_tags: track_tags,
                    sync_locations: locations,
                    copy_tracks,
                    reverse,
                    create_if_missing: create,
                    copy_stems,
                    sync_analysis: analysis,
                    skip_playlists: !playlists,
                    sync_soundswitch: soundswitch,
                    sync_cues: cues,
                })
                .await?
                .into_inner();
            let track_ref = |track: &open_engine_api::v1::TrackRef| json!({"title": track.title, "artist": track.artist, "path": track.path});
            return Ok(json!({
                "preview": true,
                "library_that_changes": if reverse { "the open library's working copy" } else { "the other library" },
                "other_library": diff.target_path,
                "other_library_is_new": diff.target_is_new,
                "playlists_changed": diff.playlists_changed,
                "changed_playlists": diff.changed_playlists.iter().take(MAX_CHANGES).map(|change| json!({
                    "name": change.name,
                    "change": playlist_change(change.kind()),
                    "tracks_added": change.tracks_added,
                    "tracks_removed": change.tracks_removed,
                })).collect::<Vec<_>>(),
                "tracks_changed": diff.tracks_changed,
                "changed_tracks": diff.changed_tracks.iter().take(MAX_CHANGES).map(|change| json!({
                    "track": change.track.as_ref().map(track_ref),
                    "fields": change.fields.iter().map(|field| json!({
                        "field": field.field,
                        "now": field.source_value,
                        "becomes": field.working_value,
                    })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "tracks_added": diff.tracks_added,
                "tracks_removed": diff.tracks_removed,
                "tracks_missing": diff.tracks_missing,
                "files_to_copy": diff.files_to_copy,
                "bytes_to_copy": diff.bytes_to_copy,
                "origins_changed": diff.origins_changed,
                "soundswitch_files_to_copy": diff.soundswitch_files_to_copy,
                "soundswitch_bytes_to_copy": diff.soundswitch_bytes_to_copy,
                "soundswitch_files_to_remove": diff.soundswitch_files_to_remove,
                "soundswitch_changed": diff.soundswitch_changed,
                "note": "nothing was changed: call again with apply to do it",
            }));
        }
        let done = client
            .sync_to_library(SyncToLibraryRequest {
                target_path,
                remove_missing,
                sync_stars: stars,
                sync_genres: genres,
                sync_track_tags: track_tags,
                sync_locations: locations,
                copy_tracks,
                reverse,
                create_if_missing: create,
                copy_stems,
                sync_analysis: analysis,
                skip_playlists: !playlists,
                sync_soundswitch: soundswitch,
                sync_cues: cues,
            })
            .await?
            .into_inner();
        let mut answer = json!({
            "other_library": done.target_path,
            "created": done.created,
            "playlists_changed": done.playlists_changed,
            "tracks_changed": done.tracks_changed,
            "tracks_added": done.tracks_added,
            "tracks_removed": done.tracks_removed,
            "tracks_missing": done.tracks_missing,
            "files_copied": done.files_copied,
            "origins_changed": done.origins_changed,
            "backup_of_the_replaced_database": (!done.backup_path.is_empty()).then_some(done.backup_path.clone()),
            "soundswitch_files_copied": done.soundswitch_files_copied,
            "soundswitch_files_removed": done.soundswitch_files_removed,
            "backup_of_the_replaced_soundswitch_files": (!done.soundswitch_backup_path.is_empty()).then_some(done.soundswitch_backup_path),
        });
        // (SoundSwitch is written to the drive at once, not to the working copy.)
        if reverse && !done.backup_path.is_empty() {
            answer["note"] = json!(
                "the open library's working copy changed and was read again: fetch track and playlist ids again, and save_changes writes it to the library"
            );
        }
        Ok(answer)
    }

    async fn set_cues(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let track_id = args.u32("track_id")?;
        let given: Vec<CueArg> = args.opt_parse("cues")?.unwrap_or_default();
        let remove = args.opt_u32_list("remove_pads")?.unwrap_or_default();
        let current = if args.opt_bool("replace_all")?.unwrap_or(false) {
            Vec::new()
        } else {
            client
                .get_cues(GetCuesRequest { track_id })
                .await?
                .into_inner()
                .cues
        };
        let mut cues: Vec<Cue> = current
            .into_iter()
            .filter(|cue| !remove.contains(&(cue.slot + 1)))
            .collect();
        for wanted in given {
            let slot = pad_slot(wanted.pad)?;
            let old = cues.iter().position(|cue| cue.slot == slot);
            let old_color = old.map(|index| cues[index].color_argb);
            let cue = Cue {
                slot,
                label: wanted.label.unwrap_or_default(),
                position_seconds: wanted.position_seconds,
                color_argb: color(wanted.color.as_deref(), old_color, slot)?,
            };
            match old {
                Some(index) => cues[index] = cue,
                None => cues.push(cue),
            }
        }
        cues.sort_by_key(|cue| cue.slot);
        let now = client
            .set_cues(SetCuesRequest { track_id, cues })
            .await?
            .into_inner()
            .cues;
        Ok(json!({"track_id": track_id, "cues": now.iter().map(cue_json).collect::<Vec<_>>()}))
    }

    async fn set_loops(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let track_id = args.u32("track_id")?;
        let given: Vec<LoopArg> = args.opt_parse("loops")?.unwrap_or_default();
        let remove = args.opt_u32_list("remove_pads")?.unwrap_or_default();
        let current = if args.opt_bool("replace_all")?.unwrap_or(false) {
            Vec::new()
        } else {
            client
                .get_loops(GetLoopsRequest { track_id })
                .await?
                .into_inner()
                .loops
        };
        let mut loops: Vec<Loop> = current
            .into_iter()
            .filter(|saved| !remove.contains(&(saved.slot + 1)))
            .collect();
        for wanted in given {
            let slot = pad_slot(wanted.pad)?;
            let old = loops.iter().position(|saved| saved.slot == slot);
            let old_color = old.map(|index| loops[index].color_argb);
            let saved = Loop {
                slot,
                label: wanted.label.unwrap_or_default(),
                start_seconds: wanted.start_seconds,
                end_seconds: wanted.end_seconds,
                color_argb: color(wanted.color.as_deref(), old_color, slot)?,
            };
            match old {
                Some(index) => loops[index] = saved,
                None => loops.push(saved),
            }
        }
        loops.sort_by_key(|saved| saved.slot);
        let now = client
            .set_loops(SetLoopsRequest { track_id, loops })
            .await?
            .into_inner()
            .loops;
        Ok(json!({"track_id": track_id, "loops": now.iter().map(loop_json).collect::<Vec<_>>()}))
    }

    async fn analyze_track(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let track_id = args.u32("track_id")?;
        let done = client
            .analyze_track(AnalyzeTrackRequest {
                track_id,
                overwrite: args.opt_bool("overwrite")?.unwrap_or(false),
            })
            .await?
            .into_inner();
        Ok(json!({
            "track_id": track_id,
            "bpm": done.bpm.map(round1),
            "key": done.key,
            "beats": done.beats,
            "note": done.analysis_note,
        }))
    }

    async fn get_unsaved_changes(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let unsaved = client
            .get_library_status(GetLibraryStatusRequest {})
            .await?
            .into_inner()
            .has_unsaved_changes;
        let diff = client
            .get_sync_diff(GetSyncDiffRequest { reverse: false })
            .await?
            .into_inner();
        let track_ref = |track: &open_engine_api::v1::TrackRef| json!({"title": track.title, "artist": track.artist, "path": track.path});
        Ok(json!({
            "has_unsaved_changes": unsaved,
            "library": diff.source_path,
            "library_reachable": diff.source_available,
            "library_in_use_by_another_program": diff.source_busy,
            "library_changed_by_someone_else": diff.source_changed_outside,
            "changed_databases": diff.changed_databases,
            "tracks_added": diff.tracks_added,
            "tracks_removed": diff.tracks_removed,
            "tracks_changed": diff.tracks_changed,
            "added_tracks": diff.added_tracks.iter().take(MAX_CHANGES).map(track_ref).collect::<Vec<_>>(),
            "removed_tracks": diff.removed_tracks.iter().take(MAX_CHANGES).map(track_ref).collect::<Vec<_>>(),
            "changed_tracks": diff.changed_tracks.iter().take(MAX_CHANGES).map(|change| json!({
                "track": change.track.as_ref().map(track_ref),
                "fields": change.fields.iter().map(|field| json!({
                    "field": field.field,
                    "in_library": field.source_value,
                    "in_working_copy": field.working_value,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "playlists_changed": diff.playlists_changed,
            "changed_playlists": diff.changed_playlists.iter().take(MAX_CHANGES).map(|change| {
                let mut entry = Map::new();
                entry.insert("name".into(), change.name.clone().into());
                entry.insert("change".into(), playlist_change(change.kind()).into());
                if !change.detail.is_empty() {
                    entry.insert("was".into(), change.detail.clone().into());
                }
                if change.tracks_added > 0 {
                    entry.insert("tracks_added".into(), change.tracks_added.into());
                }
                if change.tracks_removed > 0 {
                    entry.insert("tracks_removed".into(), change.tracks_removed.into());
                }
                if change.order_changed {
                    entry.insert("order_changed".into(), true.into());
                }
                if change.rules_changed {
                    entry.insert("rules_changed".into(), true.into());
                }
                Value::Object(entry)
            }).collect::<Vec<_>>(),
            "origins_changed": diff.origins_changed,
        }))
    }

    async fn save_changes(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let done = client
            .sync_to_source(SyncToSourceRequest {
                overwrite_outside_changes: args
                    .opt_bool("overwrite_outside_changes")?
                    .unwrap_or(false),
            })
            .await?
            .into_inner();
        Ok(json!({
            "files_written": done.files_written,
            "backup_of_the_replaced_databases": done.backup_path,
        }))
    }

    async fn discard_changes(&mut self, args: &Args<'_>) -> Outcome {
        let mut client = self.library(args).await?;
        let done = client
            .pull_from_source(PullFromSourceRequest {})
            .await?
            .into_inner();
        Ok(json!({
            "files_read": done.files_written,
            "discarded_edits_kept_in": (!done.kept_edits_path.is_empty()).then_some(done.kept_edits_path),
            "note": "the library was read again: fetch track and playlist ids again",
        }))
    }

    async fn play_tracks(&mut self, args: &Args<'_>) -> Outcome {
        let id = self.library_id(args)?;
        let track_ids = args.u32_list("track_ids")?;
        if track_ids.is_empty() {
            return Err("give at least one track".into());
        }
        let position = args.opt_u32("start_index")?.unwrap_or(0);
        let start = args.opt_f64("start_seconds")?.unwrap_or(0.0).max(0.0);
        let status = self
            .backend()
            .await?
            .playback(Some(id))
            .play(PlayRequest {
                track_ids,
                position,
                start_paused: false,
                start_position_ms: (start * 1000.0) as u64,
            })
            .await?
            .into_inner();
        self.describe_status(args, status).await
    }

    async fn playback_command(&mut self, args: &Args<'_>, command: Command) -> Outcome {
        let id = self.library_id(args)?;
        let mut playback = self.backend().await?.playback(Some(id));
        let status = match command {
            Command::TogglePause => playback.toggle_pause(TogglePauseRequest {}).await?,
            Command::Stop => playback.stop(StopRequest {}).await?,
            Command::Status => playback.get_status(GetStatusRequest {}).await?,
        }
        .into_inner();
        self.describe_status(args, status).await
    }

    async fn describe_status(
        &mut self,
        args: &Args<'_>,
        status: open_engine_api::v1::PlaybackStatus,
    ) -> Outcome {
        let mut answer = Map::new();
        let state = match status.state() {
            open_engine_api::v1::PlaybackState::Playing => "playing",
            open_engine_api::v1::PlaybackState::Paused => "paused",
            _ => "stopped",
        };
        answer.insert("state".into(), state.into());
        if let Some(track_id) = status.track_id {
            let mut client = self.library(args).await?;
            let tracks = list_tracks(&mut client).await?;
            answer.insert("track_id".into(), track_id.into());
            if let Some(track) = tracks.get(track_id as usize) {
                answer.insert("track".into(), brief(track));
            }
            answer.insert(
                "position".into(),
                minutes((status.position_ms / 1000) as u32).into(),
            );
        }
        if let Some(position) = status.queue_position {
            answer.insert("queue_index".into(), position.into());
        }
        if let Some(error) = status.error {
            answer.insert(
                "error".into(),
                json!({"track_id": error.track_id, "detail": error.detail}),
            );
        }
        Ok(Value::Object(answer))
    }
}

enum Command {
    TogglePause,
    Stop,
    Status,
}

/// The tracks of the library, in id order.
async fn list_tracks(client: &mut LibraryClient) -> Result<Vec<Track>, Status> {
    let mut stream = client.list_tracks(ListTracksRequest {}).await?.into_inner();
    let mut tracks = Vec::new();
    while let Some(batch) = stream.message().await? {
        tracks.extend(batch.tracks);
    }
    Ok(tracks)
}

async fn list_playlists(client: &mut LibraryClient) -> Result<Vec<Playlist>, Status> {
    Ok(client
        .list_playlists(ListPlaylistsRequest {})
        .await?
        .into_inner()
        .playlists)
}

/// Sets the tracks of a playlist: the playlists as they are then.
async fn set_tracks(
    client: &mut LibraryClient,
    playlist_id: u32,
    track_ids: Vec<u32>,
) -> Result<Vec<Playlist>, Status> {
    Ok(client
        .set_playlist_tracks(SetPlaylistTracksRequest {
            playlist_id,
            track_ids,
        })
        .await?
        .into_inner()
        .playlists)
}

fn playlist(playlists: &[Playlist], id: u32) -> Result<&Playlist, Failure> {
    playlists
        .get(id as usize)
        .filter(|list| list.id == id)
        .or_else(|| playlists.iter().find(|list| list.id == id))
        .ok_or_else(|| format!("there is no playlist {id} (see list_playlists)").into())
}

/// The playlist as a path of titles, `House / Deep`.
fn playlist_path(playlists: &[Playlist], id: u32) -> String {
    let mut titles = Vec::new();
    let mut next = Some(id);
    while let Some(id) = next {
        let Some(list) = playlists.iter().find(|list| list.id == id) else {
            break;
        };
        titles.push(list.title.as_str());
        next = list.parent_id;
        if titles.len() > playlists.len() {
            break;
        }
    }
    titles.reverse();
    titles.join(" / ")
}

fn smart_answer(playlists: &[Playlist], id: u32) -> Outcome {
    let list = playlist(playlists, id)?;
    let mut answer = json!({
        "playlist_id": id,
        "path": playlist_path(playlists, id),
        "tracks": list.track_ids.len(),
        "note": "the ids of the playlists after this one may have changed",
    });
    if let Some(rules) = &list.rules {
        answer["rules"] = rules_json(rules);
    }
    Ok(answer)
}

fn distinct(ids: &[u32]) -> usize {
    let mut seen = std::collections::HashSet::new();
    ids.iter().filter(|id| seen.insert(**id)).count()
}

/// Says so in `answer` if fewer tracks are in the playlist than were asked for: the ones
/// without an origin can't be.
fn note_left_out(answer: &mut Value, wanted: usize, got: usize) {
    if got < wanted {
        answer["left_out"] = json!(format!(
            "{} track(s) have no Engine origin (originDatabaseUuid/originTrackId) and can't be in a playlist",
            wanted - got
        ));
    }
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// `m:ss.s`, for a cue position.
fn minutes_precise(seconds: f64) -> String {
    let whole = seconds.max(0.0);
    format!("{}:{:04.1}", (whole / 60.0) as u32, whole % 60.0)
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn minutes(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn stars(rating: u32) -> f64 {
    round1(f64::from(rating) / 20.0)
}

/// A track in a list: what tells it apart, the empty fields left out.
fn brief(track: &Track) -> Value {
    let mut entry = Map::new();
    entry.insert("id".into(), track.id.into());
    entry.insert("title".into(), track.title.clone().into());
    for (key, value) in [
        ("artist", &track.artist),
        ("album", &track.album),
        ("genre", &track.genre),
    ] {
        if !value.is_empty() {
            entry.insert(key.into(), value.clone().into());
        }
    }
    if let Some(bpm) = track.bpm.filter(|bpm| *bpm > 0.0) {
        entry.insert("bpm".into(), round1(bpm).into());
    }
    if let Some(length) = track.length_seconds {
        entry.insert("length".into(), minutes(length).into());
    }
    if let Some(rating) = track.rating.filter(|rating| *rating > 0) {
        entry.insert("stars".into(), stars(rating).into());
    }
    if track.streaming {
        entry.insert("streaming".into(), true.into());
    }
    if let Some(energy) = track.energy {
        entry.insert("energy".into(), energy.into());
    }
    if let Some(word) = position_word(track.set_position()) {
        entry.insert("set_position".into(), word.into());
    }
    if let Some(word) = vocal_word(track.vocal()) {
        entry.insert("vocal".into(), word.into());
    }
    Value::Object(entry)
}

/// Everything about a track.
fn full(track: &Track) -> Map<String, Value> {
    let Value::Object(mut entry) = brief(track) else {
        unreachable!("brief is an object")
    };
    entry.insert("path".into(), track.path.clone().into());
    let analysis: Vec<&str> = [(1, "track data"), (2, "overview waveform"), (4, "beatgrid")]
        .into_iter()
        .filter(|(bit, _)| track.analysis & bit != 0)
        .map(|(_, name)| name)
        .collect();
    entry.insert("analysis".into(), analysis.into());
    let origin = match track.analysis_origin() {
        open_engine_api::v1::AnalysisOrigin::Engine => Some("Engine"),
        open_engine_api::v1::AnalysisOrigin::OpenEngineLib => Some("Open Engine Lib"),
        open_engine_api::v1::AnalysisOrigin::Unspecified => None,
    };
    if let Some(origin) = origin {
        entry.insert("analysed_by".into(), origin.into());
    }
    if let Some(note) = &track.analysis_note {
        entry.insert("analysis_note".into(), note.clone().into());
    }
    entry.insert("has_stems".into(), track.has_stems.into());
    let lighting = match track.soundswitch() {
        open_engine_api::v1::SoundSwitchState::Rendered => Some("rendered"),
        open_engine_api::v1::SoundSwitchState::Analysed => Some("analysed, no lighting"),
        open_engine_api::v1::SoundSwitchState::Unspecified => None,
    };
    if let Some(lighting) = lighting {
        entry.insert("soundswitch".into(), lighting.into());
    }
    if let Some(origin) = &track.origin {
        entry.insert("saved_origin".into(), origin.clone().into());
    }
    if !track.comment.is_empty() {
        entry.insert("comment".into(), track.comment.clone().into());
    }
    for (key, date) in [
        ("energy_changed", &track.energy_changed),
        ("set_position_changed", &track.set_position_changed),
        ("vocal_changed", &track.vocal_changed),
    ] {
        if let Some(date) = date {
            entry.insert(key.into(), date.clone().into());
        }
    }
    if track.tags_broken {
        entry.insert(
            "tags_broken".into(),
            "the comment has an {OEL …} item that is not valid; setting that field replaces it"
                .into(),
        );
    }
    entry
}

fn position_word(position: SetPosition) -> Option<&'static str> {
    match position {
        SetPosition::Warmup => Some("warmup"),
        SetPosition::Build => Some("build"),
        SetPosition::Peak => Some("peak"),
        SetPosition::Closer => Some("closer"),
        SetPosition::Unspecified => None,
    }
}

/// A set position as the tools take it; `None` for "none".
fn position_from_word(word: &str) -> Result<Option<SetPosition>, Failure> {
    Ok(match word.trim().to_lowercase().as_str() {
        "warmup" => Some(SetPosition::Warmup),
        "build" => Some(SetPosition::Build),
        "peak" => Some(SetPosition::Peak),
        "closer" => Some(SetPosition::Closer),
        "none" => None,
        other => return Err(format!("set_position can't be {other:?}").into()),
    })
}

fn vocal_word(vocal: Vocal) -> Option<&'static str> {
    match vocal {
        Vocal::Vocal => Some("yes"),
        Vocal::Instrumental => Some("no"),
        Vocal::Unspecified => None,
    }
}

/// Whether a track has vocals, as the tools take it; `None` for "none".
fn vocal_from_word(word: &str) -> Result<Option<Vocal>, Failure> {
    Ok(match word.trim().to_lowercase().as_str() {
        "yes" => Some(Vocal::Vocal),
        "no" => Some(Vocal::Instrumental),
        "none" => None,
        other => return Err(format!("vocal can't be {other:?}").into()),
    })
}

fn hex(argb: u32) -> String {
    format!("#{:06X}", argb & 0x00ff_ffff)
}

fn cue_json(cue: &Cue) -> Value {
    json!({
        "pad": cue.slot + 1,
        "label": cue.label,
        "position_seconds": (cue.position_seconds * 1000.0).round() / 1000.0,
        "color": hex(cue.color_argb),
    })
}

fn loop_json(saved: &Loop) -> Value {
    json!({
        "pad": saved.slot + 1,
        "label": saved.label,
        "start_seconds": (saved.start_seconds * 1000.0).round() / 1000.0,
        "end_seconds": (saved.end_seconds * 1000.0).round() / 1000.0,
        "color": hex(saved.color_argb),
    })
}

fn rules_json(rules: &SmartRules) -> Value {
    json!({
        "match": if rules.match_all { "all" } else { "any" },
        "rules": rules.rules.iter().map(|rule| json!({
            "field": rule.column,
            "condition": rule.condition,
            "value": rule.param,
        })).collect::<Vec<_>>(),
    })
}

fn playlist_change(kind: open_engine_api::v1::PlaylistChangeKind) -> &'static str {
    use open_engine_api::v1::PlaylistChangeKind as Kind;
    match kind {
        Kind::Added => "added",
        Kind::Removed => "removed",
        Kind::Renamed => "renamed",
        Kind::Moved => "moved",
        Kind::Tracks => "tracks",
        Kind::Rules => "rules",
        Kind::Unspecified => "changed",
    }
}

fn pad_slot(pad: u32) -> Result<u32, Failure> {
    if (1..=PADS).contains(&pad) {
        Ok(pad - 1)
    } else {
        Err(format!("pads go from 1 to {PADS}, not {pad}").into())
    }
}

/// The color to give a pad: the one asked for (`#RRGGBB`), else the one it has, else
/// Engine's for the pad.
fn color(asked: Option<&str>, old: Option<u32>, slot: u32) -> Result<u32, Failure> {
    match asked {
        Some(text) => {
            let digits = text.trim().trim_start_matches('#');
            let rgb = (digits.len() == 6)
                .then(|| u32::from_str_radix(digits, 16).ok())
                .flatten()
                .ok_or_else(|| format!("a color is #RRGGBB, not {text:?}"))?;
            Ok(0xff00_0000 | rgb)
        }
        None => Ok(old.unwrap_or(CUE_PAD_COLORS[slot as usize % CUE_PAD_COLORS.len()])),
    }
}

#[derive(Deserialize)]
struct CueArg {
    pad: u32,
    position_seconds: f64,
    label: Option<String>,
    color: Option<String>,
}

#[derive(Deserialize)]
struct LoopArg {
    pad: u32,
    start_seconds: f64,
    end_seconds: f64,
    label: Option<String>,
    color: Option<String>,
}

#[derive(Deserialize)]
struct RuleArg {
    field: String,
    condition: String,
    value: String,
}

/// What the libraries the Open Engine Lib app opened lately are, most recent first (its
/// `recent-libraries.toml` in the user state dir).
fn recent_libraries() -> Value {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Saved {
        libraries: Vec<PathBuf>,
    }
    let file = dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_default()
        .join("open-engine-lib")
        .join("recent-libraries.toml");
    let saved: Saved = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default();
    json!({
        "libraries": saved.libraries.iter().map(|path| json!({
            "path": path.display().to_string(),
            "reachable": path.exists(),
        })).collect::<Vec<_>>(),
    })
}

/// The arguments of a tool call.
struct Args<'a>(&'a Value);

impl Args<'_> {
    fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name).filter(|value| !value.is_null())
    }

    fn opt_parse<T: for<'de> Deserialize<'de>>(&self, name: &str) -> Result<Option<T>, Failure> {
        self.get(name)
            .map(|value| {
                serde_json::from_value(value.clone()).map_err(|error| {
                    Failure::Message(format!("argument {name:?} is not right: {error}"))
                })
            })
            .transpose()
    }

    fn required<T: for<'de> Deserialize<'de>>(&self, name: &str) -> Result<T, Failure> {
        self.opt_parse(name)?
            .ok_or_else(|| format!("argument {name:?} is missing").into())
    }

    fn string(&self, name: &str) -> Result<String, Failure> {
        self.required(name)
    }

    fn opt_string(&self, name: &str) -> Result<Option<String>, Failure> {
        self.opt_parse(name)
    }

    fn u32(&self, name: &str) -> Result<u32, Failure> {
        self.required(name)
    }

    fn opt_u32(&self, name: &str) -> Result<Option<u32>, Failure> {
        self.opt_parse(name)
    }

    fn opt_u64(&self, name: &str) -> Result<Option<u64>, Failure> {
        self.opt_parse(name)
    }

    fn f64(&self, name: &str) -> Result<f64, Failure> {
        self.required(name)
    }

    fn opt_f64(&self, name: &str) -> Result<Option<f64>, Failure> {
        self.opt_parse(name)
    }

    fn opt_bool(&self, name: &str) -> Result<Option<bool>, Failure> {
        self.opt_parse(name)
    }

    fn u32_list(&self, name: &str) -> Result<Vec<u32>, Failure> {
        self.required(name)
    }

    fn opt_u32_list(&self, name: &str) -> Result<Option<Vec<u32>>, Failure> {
        self.opt_parse(name)
    }

    /// `offset` and `limit`, with `limit` defaulting to `default`.
    fn page(&self, default: usize) -> Result<(usize, usize), Failure> {
        let offset = self.opt_parse::<usize>("offset")?.unwrap_or(0);
        let limit = self
            .opt_parse::<usize>("limit")?
            .unwrap_or(default)
            .clamp(1, MAX_LIMIT);
        Ok((offset, limit))
    }

    fn match_all(&self) -> Result<Option<bool>, Failure> {
        match self.opt_string("match")?.as_deref() {
            None => Ok(None),
            Some("all") => Ok(Some(true)),
            Some("any") => Ok(Some(false)),
            Some(other) => Err(format!("match is \"all\" or \"any\", not {other:?}").into()),
        }
    }

    fn rules(&self) -> Result<Option<Vec<SmartRule>>, Failure> {
        Ok(self.opt_parse::<Vec<RuleArg>>("rules")?.map(|rules| {
            rules
                .into_iter()
                .map(|rule| SmartRule {
                    column: rule.field,
                    condition: rule.condition,
                    param: rule.value,
                })
                .collect()
        }))
    }
}

/// Whether there is a tool called `name`.
pub fn exists(name: &str) -> bool {
    definitions().iter().any(|tool| tool["name"] == name)
}

/// What one tool is: its name, title, description, arguments and hints.
struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    properties: Value,
    required: &'static [&'static str],
    /// Only reads.
    read_only: bool,
    /// Can take something away that is not easily had back.
    destructive: bool,
    /// About an open library, so it takes `library_id`.
    library: bool,
}

impl Tool {
    fn json(self) -> Value {
        let mut properties = self.properties;
        if self.library {
            properties["library_id"] = json!({
                "type": "integer",
                "description": "Which open library (see list_open_libraries); the one opened last if not given.",
            });
        }
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": {
                "type": "object",
                "properties": properties,
                "required": self.required,
            },
            "annotations": {
                "title": self.title,
                "readOnlyHint": self.read_only,
                "destructiveHint": self.destructive,
                "idempotentHint": self.read_only,
                "openWorldHint": false,
            },
        })
    }
}

fn ids(description: &str) -> Value {
    json!({"type": "array", "items": {"type": "integer"}, "description": description})
}

/// The tools, as `tools/list` gives them.
pub fn definitions() -> Vec<Value> {
    let pad =
        json!({"type": "integer", "minimum": 1, "maximum": 8, "description": "The pad, 1 to 8."});
    let color = json!({"type": "string", "description": "#RRGGBB; the pad's current color, else Engine's default for the pad, if not given."});
    let rules = json!({
        "type": "array",
        "description": "The rules. field: title, artist, album, genre, comment or bpm (comment rules match Open Engine Lib's {OEL …} items too, e.g. comment LIKE '%pos:peak%'; Engine players may not know comment rules). condition: LIKE, NOT LIKE, =, !=, and for bpm also <, <=, >, >=. value: plain text; with LIKE, % is any run of characters and _ one character (\"%house%\"). Only genre LIKE has been seen in real libraries, so prefer that.",
        "items": {
            "type": "object",
            "properties": {
                "field": {"type": "string"},
                "condition": {"type": "string"},
                "value": {"type": "string"},
            },
            "required": ["field", "condition", "value"],
        },
    });
    let tools = vec![
        Tool {
            name: "connect_dj_unit",
            title: "Connect to a DJ unit",
            description: "Starts following a Denon DJ / Engine DJ unit on the network (an SC LIVE 4, a Prime player) over StageLinQ: the first one that announces itself, and the next one when it goes away. Waits a few seconds for it and answers what dj_unit_status does. Only follows: what the unit does can be read, nothing on it can be changed.",
            properties: json!({}),
            required: &[],
            read_only: true,
            destructive: false,
            library: true,
        },
        Tool {
            name: "dj_unit_status",
            title: "DJ unit status",
            description: "What the followed DJ unit's decks do: for each, whether a track is loaded, its title, artist and file on the unit's drive, whether it plays, the tempo, the playhead, the length, the channel fader and whether it is the tempo master, and the track of the open library that has the same file (library_track, with its id), if a library is open. Call connect_dj_unit first.",
            properties: json!({}),
            required: &[],
            read_only: true,
            destructive: false,
            library: true,
        },
        Tool {
            name: "disconnect_dj_unit",
            title: "Disconnect from the DJ unit",
            description: "Stops following the DJ unit.",
            properties: json!({}),
            required: &[],
            read_only: true,
            destructive: false,
            library: false,
        },
        Tool {
            name: "list_recent_libraries",
            title: "Recent libraries",
            description: "The Engine libraries the Open Engine Lib app opened lately, most recent first, and whether each can be reached now (a USB drive may not be plugged in).",
            properties: json!({}),
            required: &[],
            read_only: true,
            destructive: false,
            library: false,
        },
        Tool {
            name: "open_library",
            title: "Open an Engine library",
            description: "Opens an Engine library (the `Engine Library` folder, the drive or folder that holds it, or its `Database2` folder). Its databases are copied into a working copy, which every edit goes to; the library itself only changes with save_changes. Opening the same library again reads it again. Answers its library_id and how many tracks and playlists it has.",
            properties: json!({"path": {"type": "string", "description": "Absolute path."}}),
            required: &["path"],
            read_only: false,
            destructive: false,
            library: false,
        },
        Tool {
            name: "open_music_folder",
            title: "Open a folder of music",
            description: "Opens a plain folder of music files as a library to browse: its tracks are the audio files below it with what their tags say, and its playlists the folders. It is read only: nothing can be edited or saved in it.",
            properties: json!({"path": {"type": "string", "description": "Absolute path."}}),
            required: &["path"],
            read_only: false,
            destructive: false,
            library: false,
        },
        Tool {
            name: "list_open_libraries",
            title: "Open libraries",
            description: "The libraries that are open, which one tools are about by default, and whether each has unsaved changes.",
            properties: json!({}),
            required: &[],
            read_only: true,
            destructive: false,
            library: false,
        },
        Tool {
            name: "close_library",
            title: "Close a library",
            description: "Closes an open library. Unsaved changes stay in its working copy and are there when it is opened again.",
            properties: json!({}),
            required: &[],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "search_tracks",
            title: "Search tracks",
            description: "Finds tracks of the library. All filters are optional and all must match; without any, lists the library (or the playlist). Answers the number found and one page of them: id, title, artist, album, genre, bpm, length, stars.",
            properties: json!({
                "query": {"type": "string", "description": "Words that must all appear in the title, artist, album, genre or file path (any case)."},
                "artist": {"type": "string", "description": "Part of the artist."},
                "album": {"type": "string", "description": "Part of the album."},
                "genre": {"type": "string", "description": "Part of the genre."},
                "bpm_min": {"type": "number"},
                "bpm_max": {"type": "number"},
                "min_stars": {"type": "number", "description": "0 to 5."},
                "unanalysed_only": {"type": "boolean", "description": "Only tracks with a file and no analysis (no beatgrid, BPM or key)."},
                "without_genre": {"type": "boolean", "description": "Only tracks that have no genre."},
                "energy_min": {"type": "integer", "description": "Energy (1 to 20) at least this."},
                "energy_max": {"type": "integer", "description": "Energy (1 to 20) at most this."},
                "set_position": {"type": "string", "enum": ["warmup", "build", "peak", "closer", "none"], "description": "Only tracks with this set position (none: without one)."},
                "vocal": {"type": "string", "enum": ["yes", "no", "none"], "description": "Only vocal (yes) or instrumental (no) tracks (none: not set)."},
                "playlist_id": {"type": "integer", "description": "Only the tracks of this playlist, in its order."},
                "sort_by": {"type": "string", "enum": ["title", "artist", "bpm", "length", "rating"], "description": "Else in library (or playlist) order."},
                "limit": {"type": "integer", "description": "Default 50, at most 500."},
                "offset": {"type": "integer"},
            }),
            required: &[],
            read_only: true,
            destructive: false,
            library: true,
        },
        Tool {
            name: "get_track",
            title: "Track details",
            description: "Everything about one track: tags, file path, analysis, stems, SoundSwitch lighting, its hot cues and saved loops, and the playlists it is in.",
            properties: json!({"track_id": {"type": "integer"}}),
            required: &["track_id"],
            read_only: true,
            destructive: false,
            library: true,
        },
        Tool {
            name: "list_playlists",
            title: "Playlists",
            description: "All playlists, depth first in the order Engine shows them: id, path of titles (\"House / Deep\"), parent, number of tracks, and the rules of smart playlists.",
            properties: json!({}),
            required: &[],
            read_only: true,
            destructive: false,
            library: true,
        },
        Tool {
            name: "get_playlist",
            title: "Playlist tracks",
            description: "The tracks of one playlist in order, a page at a time.",
            properties: json!({
                "playlist_id": {"type": "integer"},
                "limit": {"type": "integer", "description": "Default 200, at most 500."},
                "offset": {"type": "integer"},
            }),
            required: &["playlist_id"],
            read_only: true,
            destructive: false,
            library: true,
        },
        Tool {
            name: "create_playlist",
            title: "Create a playlist",
            description: "Adds an ordinary playlist, at the end of the top level or of a parent playlist, optionally with tracks. Answers its id; the ids of the playlists after it change.",
            properties: json!({
                "title": {"type": "string", "description": "Unique among the parent's playlists."},
                "parent_id": {"type": "integer", "description": "The playlist to put it in; the top level if not given."},
                "track_ids": ids("Its tracks, in order."),
            }),
            required: &["title"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "add_tracks_to_playlist",
            title: "Add tracks to a playlist",
            description: "Adds tracks to an ordinary playlist, at its end or in front of a track of it. Tracks already in it stay where they are. The tracks stay in the library's other playlists too.",
            properties: json!({
                "playlist_id": {"type": "integer"},
                "track_ids": ids("In the order to add them."),
                "before_track_id": {"type": "integer", "description": "A track of the playlist to put them in front of; the end if not given."},
            }),
            required: &["playlist_id", "track_ids"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "remove_tracks_from_playlist",
            title: "Remove tracks from a playlist",
            description: "Takes tracks out of an ordinary playlist. They stay in the library and in other playlists.",
            properties: json!({
                "playlist_id": {"type": "integer"},
                "track_ids": ids("The tracks to take out."),
            }),
            required: &["playlist_id", "track_ids"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "set_playlist_tracks",
            title: "Set a playlist's tracks",
            description: "Makes the tracks of an ordinary playlist exactly these, in this order: to reorder it, or to replace its contents. Tracks it has that are not listed are taken out (they stay in the library).",
            properties: json!({
                "playlist_id": {"type": "integer"},
                "track_ids": ids("All its tracks, in order."),
            }),
            required: &["playlist_id", "track_ids"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "remove_tracks",
            title: "Remove tracks from the library",
            description: "Takes tracks out of the library (the working copy): their rows, analysis and playlist entries. Their audio files stay where they are. Track ids change afterwards: fetch them again. For duplicates or tracks whose file is gone.",
            properties: json!({
                "track_ids": ids("The tracks to remove."),
            }),
            required: &["track_ids"],
            read_only: false,
            destructive: true,
            library: true,
        },
        Tool {
            name: "rename_playlist",
            title: "Rename a playlist",
            description: "Changes the title of an ordinary playlist (for a smart one, use update_smart_playlist).",
            properties: json!({
                "playlist_id": {"type": "integer"},
                "title": {"type": "string"},
            }),
            required: &["playlist_id", "title"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "move_playlist",
            title: "Move a playlist",
            description: "Moves a playlist, with the playlists in it, to the end of another parent's playlists (or of the top level), or in front of one of that parent's playlists. A smart playlist moves into an ordinary playlist (or the top level) the same way: after the smart playlists there, or in front of one of them (before_id must then be a smart playlist). It gets a new id (in the answer), and other playlists' ids change.",
            properties: json!({
                "playlist_id": {"type": "integer"},
                "parent_id": {"type": "integer", "description": "The new parent; the top level if not given."},
                "before_id": {"type": "integer", "description": "A playlist of that parent to put it in front of (a smart one for a smart playlist); the end if not given."},
            }),
            required: &["playlist_id"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "delete_playlist",
            title: "Delete a playlist",
            description: "Deletes a playlist with the playlists and smart playlists in it, or a smart playlist. Its tracks stay in the library. The ids of the playlists after it change.",
            properties: json!({"playlist_id": {"type": "integer"}}),
            required: &["playlist_id"],
            read_only: false,
            destructive: true,
            library: true,
        },
        Tool {
            name: "create_smart_playlist",
            title: "Create a smart playlist",
            description: "Adds a smart playlist, at the top level or in an ordinary playlist, after the smart playlists there: its tracks are the ones that match all (or any) of its rules, in the whole library (not only the parent's tracks), and stay up to date. Answers its id and how many tracks match.",
            properties: json!({
                "title": {"type": "string"},
                "parent_id": {"type": "integer", "description": "The ordinary playlist to put it in; the top level if not given."},
                "match": {"type": "string", "enum": ["all", "any"], "description": "Default all."},
                "rules": rules.clone(),
            }),
            required: &["title", "rules"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "update_smart_playlist",
            title: "Change a smart playlist",
            description: "Changes the title, match or rules of a smart playlist; what is not given stays.",
            properties: json!({
                "playlist_id": {"type": "integer"},
                "title": {"type": "string"},
                "match": {"type": "string", "enum": ["all", "any"]},
                "rules": rules,
            }),
            required: &["playlist_id"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "set_rating",
            title: "Rate tracks",
            description: "Gives tracks a star rating.",
            properties: json!({
                "track_ids": ids("The tracks to rate."),
                "stars": {"type": "number", "minimum": 0, "maximum": 5, "description": "0 (none) to 5."},
            }),
            required: &["track_ids", "stars"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "set_genre",
            title: "Set the genre",
            description: "Sets the genre of tracks (an empty genre clears it). Smart playlists with rules about the genre follow. Only the library's database changes, not the files' tags. list_genres shows the genres the library uses, to keep the spelling consistent.",
            properties: json!({
                "track_ids": ids("The tracks."),
                "genre": {"type": "string"},
            }),
            required: &["track_ids", "genre"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "set_track_tags",
            title: "Set energy, set position, vocal",
            description: "Sets Open Engine Lib's own fields of tracks: energy (1 to 20), set position (warmup, build, peak, closer) and whether they have vocals. Each is kept as an item in the track's comment, like {OEL energy:6@261216} {OEL pos:peak@261216} {OEL vocal:yes}, with the day it last changed; the rest of the comment stays. Fields not given stay as they are; energy 0 and \"none\" clear one. Smart playlists can use them with comment rules, e.g. comment LIKE '%pos:peak%'.",
            properties: json!({
                "track_ids": ids("The tracks."),
                "energy": {"type": "integer", "description": "1 to 20; 0 clears it."},
                "set_position": {"type": "string", "enum": ["warmup", "build", "peak", "closer", "none"]},
                "vocal": {"type": "string", "enum": ["yes", "no", "none"], "description": "yes: vocal, no: instrumental, none: clears it."},
            }),
            required: &["track_ids"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "detect_cues",
            title: "Detect hot cues",
            description: "Sets hot cues from tracks' structure, found from the audio on their beatgrid: pad 1 mix in (on a 16-bar phrase start: bar 1 if there is a beatless intro, else the phrase start nearest the first kick), 2 breakdown 1, 3 mix out (where the outro after the last full section starts: a beat-only one or vocals without the kick; with the full mix to the end, 16 bars before it), 4 drop 1, 5 breakdown 2, 6 drop 2. All six are always set: where a part is not found it is estimated (drops at the loudest 8 bars, breakdowns at the quietest before their drop, mix out 16 bars before the end, on the 8-bar grid). They go on empty pads and replace cues an earlier detection set that were not moved by hand (replace_auto, default true); overwrite replaces every cue on pads 1-6. Tracks need a beatgrid (analyse_track first). A few seconds a track; at most `limit` tracks a call: call again with `next_offset` while `remaining` is above 0.",
            properties: json!({
                "track_ids": ids("The tracks."),
                "playlist_id": {"type": "integer", "description": "Instead of track_ids: the tracks of this playlist."},
                "overwrite": {"type": "boolean", "description": "Replace every cue on pads 1-6, also ones set by hand. Default false."},
                "replace_auto": {"type": "boolean", "description": "Replace the cues an earlier detection set that are still where it put them (cues set or moved by hand stay). Default true."},
                "limit": {"type": "integer", "description": "Tracks in this call; default 100, at most 500."},
                "offset": {"type": "integer", "description": "Where to go on in the list (next_offset of the last call)."},
            }),
            required: &[],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "detect_track_tags",
            title: "Detect energy and vocals",
            description: "Analyses tracks' audio for their energy (1 to 20, a fixed formula of loudness, spectral flux, tempo and Essentia models' arousal, aggressiveness, engagement and relaxedness) and whether they have vocals (Essentia's voice/instrumental model), and writes them like set_track_tags: only fields a track does not have yet, unless overwrite. About two seconds a track; at most `limit` tracks a call (tracks that have both fields are skipped), so call again while `remaining` is above 0. Needs the Essentia models (CC BY-NC-SA 4.0) in the models folder.",
            properties: json!({
                "track_ids": ids("The tracks."),
                "playlist_id": {"type": "integer", "description": "Instead of track_ids: the tracks of this playlist."},
                "overwrite": {"type": "boolean", "description": "Replace energy and vocal a track has already. Default false."},
                "limit": {"type": "integer", "description": "Tracks to analyse in this call; default 100, at most 500."},
            }),
            required: &[],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "list_genres",
            title: "Genres",
            description: "The genres the library's tracks have, each with how many tracks have it, and how many tracks have none.",
            properties: json!({}),
            required: &[],
            read_only: true,
            destructive: false,
            library: true,
        },
        Tool {
            name: "sync_to_library",
            title: "Sync to another library",
            description: "Makes another Engine library (say a USB stick's) like the open one, as the app's \"Sync to…\" does: its playlists and smart playlists, and whatever of the tracks both have is asked for (stars, genres, energy/set position/vocal, analysis, hot cues and loops, paths), optionally copying the audio files, stems and SoundSwitch projects. Without apply it only says what would change; with apply it writes the other library (backing up its database first). With reverse the other library is the master and the open library's working copy changes instead. Only apply when the user asks.",
            properties: json!({
                "target_path": {"type": "string", "description": "The other library's `Engine Library` folder, or the drive or folder that holds it."},
                "apply": {"type": "boolean", "description": "Do it; else only preview. Default false."},
                "playlists": {"type": "boolean", "description": "Make the playlists the same. Default true."},
                "remove_missing": {"type": "boolean", "description": "Also delete playlists (and streaming songs) only the other library has."},
                "stars": {"type": "boolean"},
                "genres": {"type": "boolean"},
                "track_tags": {"type": "boolean", "description": "Energy, set position and vocal: the {OEL …} items of the comments (the rest of each comment stays)."},
                "analysis": {"type": "boolean", "description": "Beatgrid, tempo, key and waveform."},
                "cues": {"type": "boolean", "description": "Hot cues and loops of the tracks both have, where they differ (replaces cues set on the other side, say on a player)."},
                "locations": {"type": "boolean", "description": "Overwrite the track paths as written (only when both libraries are laid out the same)."},
                "copy_tracks": {"type": "boolean", "description": "Copy the audio files to an Engine-Tracks folder beside the library that changes, and add the tracks it lacks."},
                "copy_stems": {"type": "boolean", "description": "Copy the .stems files too (big)."},
                "soundswitch": {"type": "boolean", "description": "Copy the master's SoundSwitch folder (lighting projects) to the changing library's drive as files: each project becomes an exact copy, with remove_missing projects only that drive has go too. With reverse the open library's drive changes at once (not the working copy). Backed up first."},
                "reverse": {"type": "boolean", "description": "The other library is the master."},
                "create_if_missing": {"type": "boolean", "description": "Make a new library there if there is none."},
            }),
            required: &["target_path"],
            read_only: false,
            destructive: true,
            library: true,
        },
        Tool {
            name: "set_cues",
            title: "Set hot cues",
            description: "Sets hot cues of an analysed track (get_track shows the ones it has). The pads given are set, the ones in remove_pads cleared, and the others stay unless replace_all.",
            properties: json!({
                "track_id": {"type": "integer"},
                "cues": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "pad": pad.clone(),
                            "position_seconds": {"type": "number"},
                            "label": {"type": "string"},
                            "color": color.clone(),
                        },
                        "required": ["pad", "position_seconds"],
                    },
                },
                "remove_pads": ids("Pads (1 to 8) to clear."),
                "replace_all": {"type": "boolean", "description": "Clear the pads not given."},
            }),
            required: &["track_id"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "set_loops",
            title: "Set saved loops",
            description: "Sets saved loops of an analysed track (get_track shows the ones it has). The pads given are set, the ones in remove_pads cleared, and the others stay unless replace_all.",
            properties: json!({
                "track_id": {"type": "integer"},
                "loops": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "pad": pad,
                            "start_seconds": {"type": "number"},
                            "end_seconds": {"type": "number"},
                            "label": {"type": "string"},
                            "color": color,
                        },
                        "required": ["pad", "start_seconds", "end_seconds"],
                    },
                },
                "remove_pads": ids("Pads (1 to 8) to clear."),
                "replace_all": {"type": "boolean", "description": "Clear the pads not given."},
            }),
            required: &["track_id"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "analyze_track",
            title: "Analyse a track",
            description: "Analyses a track's audio: finds its beats (beatgrid and BPM) and key, and writes them to the working copy. Takes seconds to minutes; one at a time.",
            properties: json!({
                "track_id": {"type": "integer"},
                "overwrite": {"type": "boolean", "description": "Replace an analysis the track has."},
            }),
            required: &["track_id"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "get_unsaved_changes",
            title: "Unsaved changes",
            description: "What differs between the working copy and the library itself, i.e. what save_changes would write: changed tracks and playlists, and whether the library can be reached, is in use, or was changed by someone else meanwhile.",
            properties: json!({}),
            required: &[],
            read_only: true,
            destructive: false,
            library: true,
        },
        Tool {
            name: "save_changes",
            title: "Save changes to the library",
            description: "Writes the working copy's databases to the library, replacing the ones there (which are backed up first). Only do this when the user asks. Engine DJ or a player must not be using the library. Refused if the library was changed by someone else since it was opened, unless overwrite_outside_changes, which would undo those changes.",
            properties: json!({
                "overwrite_outside_changes": {"type": "boolean"},
            }),
            required: &[],
            read_only: false,
            destructive: true,
            library: true,
        },
        Tool {
            name: "discard_changes",
            title: "Discard unsaved changes",
            description: "Replaces the working copy by the library as it is now, dropping the unsaved changes (they are kept in a folder, named in the answer). Track and playlist ids may change.",
            properties: json!({}),
            required: &[],
            read_only: false,
            destructive: true,
            library: true,
        },
        Tool {
            name: "play_tracks",
            title: "Play tracks",
            description: "Plays tracks on this computer's audio output, one after the other.",
            properties: json!({
                "track_ids": ids("The queue."),
                "start_index": {"type": "integer", "description": "Which of them to start with; default the first."},
                "start_seconds": {"type": "number", "description": "Where in that track to start."},
            }),
            required: &["track_ids"],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "toggle_pause",
            title: "Pause or resume",
            description: "Pauses what plays, or resumes it.",
            properties: json!({}),
            required: &[],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "stop_playback",
            title: "Stop playback",
            description: "Stops playing.",
            properties: json!({}),
            required: &[],
            read_only: false,
            destructive: false,
            library: true,
        },
        Tool {
            name: "playback_status",
            title: "Playback status",
            description: "What plays and where in the track it is.",
            properties: json!({}),
            required: &[],
            read_only: true,
            destructive: false,
            library: true,
        },
    ];
    tools.into_iter().map(Tool::json).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_every_one_is_handled() {
        let tools = definitions();
        let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), count);
        for tool in &tools {
            for required in tool["inputSchema"]["required"].as_array().unwrap() {
                assert!(
                    tool["inputSchema"]["properties"]
                        .get(required.as_str().unwrap())
                        .is_some(),
                    "{tool}"
                );
            }
        }
    }

    #[tokio::test]
    async fn every_tool_is_dispatched() {
        // Without a library open each tool fails before it needs the backend, unless it is
        // one that needs no library, so none of them is "unknown".
        let mut session = Session::default();
        for tool in definitions() {
            let name = tool["name"].as_str().unwrap();
            if matches!(
                name,
                "open_library" | "open_music_folder" | "list_recent_libraries"
            ) {
                continue;
            }
            let result = session.call(name, &json!({})).await;
            if let Err(error) = &result {
                assert!(!error.starts_with("unknown tool"), "{name}: {error}");
            }
        }
    }

    #[test]
    fn reads_colors_pads_and_paths() {
        assert_eq!(color(Some("#FF0000"), None, 0).ok(), Some(0xffff_0000));
        assert_eq!(color(None, Some(0xff12_3456), 0).ok(), Some(0xff12_3456));
        assert_eq!(color(None, None, 1).ok(), Some(CUE_PAD_COLORS[1]));
        assert!(color(Some("red"), None, 0).is_err());
        assert_eq!(pad_slot(1).ok(), Some(0));
        assert!(pad_slot(0).is_err() && pad_slot(9).is_err());
        let list = |id, title: &str, parent| Playlist {
            id,
            title: title.into(),
            parent_id: parent,
            ..Default::default()
        };
        let playlists = [list(0, "House", None), list(1, "Deep", Some(0))];
        assert_eq!(playlist_path(&playlists, 1), "House / Deep");
        assert_eq!(minutes(61), "1:01");
    }
}
