//! The `engine-library` crate's types as the messages of the API.

use engine_library::soundswitch;
use engine_library::sync::{Diff, PlaylistChange, PlaylistChangeKind, Pulled, Pushed, TrackRef};
use open_engine_api::v1 as api;

pub fn diff(diff: Diff) -> api::GetSyncDiffResponse {
    api::GetSyncDiffResponse {
        source_path: diff.source_path.display().to_string(),
        cache_path: diff.cache_path.display().to_string(),
        source_available: diff.source_available,
        source_busy: diff.source_busy,
        source_changed_outside: diff.source_changed_outside,
        changed_databases: diff.changed_databases,
        tracks_added: diff.tracks_added,
        tracks_removed: diff.tracks_removed,
        tracks_changed: diff.tracks_changed,
        added_tracks: diff.added_tracks.into_iter().map(track_ref).collect(),
        removed_tracks: diff.removed_tracks.into_iter().map(track_ref).collect(),
        changed_tracks: diff
            .changed_tracks
            .into_iter()
            .map(|change| api::TrackChange {
                track: Some(track_ref(change.track)),
                fields: change
                    .fields
                    .into_iter()
                    .map(|field| api::FieldChange {
                        field: field.field,
                        source_value: field.source_value,
                        working_value: field.working_value,
                    })
                    .collect(),
            })
            .collect(),
        playlists_changed: diff.playlists_changed,
        changed_playlists: diff
            .changed_playlists
            .into_iter()
            .map(playlist_change)
            .collect(),
        origins_changed: diff.origins_changed,
    }
}

fn track_ref(track: TrackRef) -> api::TrackRef {
    api::TrackRef {
        title: track.title,
        artist: track.artist,
        path: track.path,
    }
}

fn playlist_change(change: PlaylistChange) -> api::PlaylistChange {
    let kind = match change.kind {
        PlaylistChangeKind::Added => api::PlaylistChangeKind::Added,
        PlaylistChangeKind::Removed => api::PlaylistChangeKind::Removed,
        PlaylistChangeKind::Renamed => api::PlaylistChangeKind::Renamed,
        PlaylistChangeKind::Moved => api::PlaylistChangeKind::Moved,
        PlaylistChangeKind::Tracks => api::PlaylistChangeKind::Tracks,
        PlaylistChangeKind::Rules => api::PlaylistChangeKind::Rules,
    };
    api::PlaylistChange {
        name: change.name,
        kind: kind.into(),
        detail: change.detail,
        tracks_added: change.tracks_added,
        tracks_removed: change.tracks_removed,
        order_changed: change.order_changed,
        smart: change.smart,
        rules_changed: change.rules_changed,
        // (Only a sync to another library knows this.)
        tracks_missing: 0,
    }
}

pub fn pushed(done: Pushed) -> api::SyncToSourceResponse {
    api::SyncToSourceResponse {
        files_written: done.files_written,
        backup_path: done
            .backup
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
    }
}

pub fn pulled(done: Pulled) -> api::PullFromSourceResponse {
    api::PullFromSourceResponse {
        files_written: done.files_written,
        kept_edits_path: done
            .kept_edits
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
    }
}

pub fn soundswitch(state: soundswitch::State) -> api::SoundSwitchState {
    match state {
        soundswitch::State::None => api::SoundSwitchState::Unspecified,
        soundswitch::State::Analysed => api::SoundSwitchState::Analysed,
        soundswitch::State::Rendered => api::SoundSwitchState::Rendered,
    }
}

#[cfg(test)]
mod tests {
    /// The UI and the MCP server take these from the API crate, so that they don't link SQLite.
    #[test]
    fn the_constants_of_the_api_are_the_crates() {
        assert_eq!(
            open_engine_api::CUE_PAD_COLORS,
            engine_library::cues::PAD_COLORS
        );
        assert_eq!(
            open_engine_api::ENERGY_MAX,
            engine_library::track_tags::ENERGY_MAX
        );
    }
}
