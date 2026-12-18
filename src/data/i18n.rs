//! UI translations, loaded from `locales/<code>.yaml`. The files are embedded
//! at build time and parsed into `Strings`, so a missing or misspelled key in
//! any language fails the `locale_files_are_complete` test.
//!
//! Strings may contain `{name}` placeholders, filled with `fill`. `{{` and `}}`
//! produce literal braces. Every language must use the same placeholders for a key.

use std::fmt::{Display, Write};
use std::sync::OnceLock;

use serde::Deserialize;

use crate::config::Language;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Strings {
    /// The language's name in that language, so it is recognizable from any UI language.
    pub native_name: String,
    pub menu_file: String,
    pub menu_open: String,
    pub menu_save_as: String,
    pub menu_reload: String,
    pub menu_exit: String,
    pub save_as_title: String,
    pub saving_library: String,
    pub save_library_failed: String,
    pub reloading_library: String,
    pub reload_done: String,
    pub reload_done_kept: String,
    pub reload_failed: String,
    pub sync_save_button: String,
    pub sync_discard_button: String,
    pub sync_title: String,
    pub sync_discard_title: String,
    pub sync_source: String,
    pub sync_working_copy: String,
    pub sync_comparing: String,
    pub sync_unavailable: String,
    pub sync_busy: String,
    pub sync_outside_warning: String,
    pub sync_outside_confirm: String,
    pub sync_no_differences: String,
    pub sync_direction_hint: String,
    pub sync_tracks_summary: String,
    pub sync_playlists_summary: String,
    pub sync_databases_summary: String,
    pub sync_more: String,
    pub sync_run: String,
    pub sync_refresh: String,
    pub sync_close: String,
    pub sync_writing: String,
    pub sync_done: String,
    pub sync_nothing_written: String,
    pub sync_failed: String,
    pub sync_load_failed: String,
    pub sync_playlist_added: String,
    pub sync_playlist_removed: String,
    pub sync_playlist_renamed: String,
    pub sync_playlist_moved: String,
    pub sync_playlist_tracks: String,
    pub sync_playlist_track_counts: String,
    pub sync_playlist_order: String,
    pub sync_playlist_rules: String,
    pub sync_playlist_smart: String,
    pub nav_library: String,
    pub nav_settings: String,
    pub settings_title: String,
    pub theme: String,
    pub theme_light: String,
    pub theme_dark: String,
    pub language_heading: String,
    pub waveform_colors_heading: String,
    pub waveform_colors_mono: String,
    pub waveform_colors_rgb: String,
    pub waveform_colors_stacked: String,
    pub waveform_colors_spectrum: String,
    pub waveform_colors_short_mono: String,
    pub waveform_colors_short_rgb: String,
    pub waveform_colors_short_stacked: String,
    pub waveform_colors_short_spectrum: String,
    pub waveform_gains_heading: String,
    pub waveform_gains_hint: String,
    pub waveform_gain_low: String,
    pub waveform_gain_mid: String,
    pub waveform_gain_high: String,
    pub reset_waveform_gains: String,
    pub waveform_delay_heading: String,
    pub waveform_delay_hint: String,
    pub reset_waveform_delay: String,
    pub startup_heading: String,
    pub reopen_library: String,
    pub restore_position: String,
    pub controller_heading: String,
    pub controller_enable: String,
    pub controller_hint: String,
    pub controller_none: String,
    pub controller_connected: String,
    pub controller_last: String,
    pub controller_unavailable: String,
    pub controller_unassigned: String,
    pub controller_learn: String,
    pub controller_waiting: String,
    pub controller_cancel: String,
    pub controller_clear: String,
    pub controller_profile_heading: String,
    pub controller_profile_built_in: String,
    pub controller_profile_name: String,
    pub controller_profile_new: String,
    pub controller_profile_duplicate: String,
    pub controller_profile_rename: String,
    pub controller_profile_delete: String,
    pub controller_profile_delete_confirm: String,
    pub controller_profile_failed: String,
    pub action_play_pause: String,
    pub action_stop: String,
    pub action_previous: String,
    pub action_next: String,
    pub action_seek_back: String,
    pub action_seek_forward: String,
    pub action_pad: String,
    pub action_jog_touch: String,
    pub action_jog_wheel: String,
    pub control_note: String,
    pub control_cc: String,
    pub save_failed: String,
    pub backend_starting: String,
    pub backend_failed: String,
    pub backend_error: String,
    pub retry: String,
    pub library_closed_title: String,
    pub library_closed_hint: String,
    pub open_library: String,
    pub choose_library: String,
    pub opening_library: String,
    pub open_failed: String,
    pub recent_libraries: String,
    pub no_recent_libraries: String,
    pub forget_library: String,
    pub drives: String,
    pub no_drives: String,
    pub drive_has_library: String,
    pub drive_unmount: String,
    pub drive_unmount_failed: String,
    pub drive_no_library: String,
    pub recents_save_failed: String,
    pub close_library: String,
    pub library_summary: String,
    pub library_cache: String,
    pub collection: String,
    pub smart_new: String,
    pub smart_edit: String,
    pub smart_title_new: String,
    pub smart_title_edit: String,
    pub smart_name: String,
    pub smart_match: String,
    pub smart_match_all: String,
    pub smart_match_any: String,
    pub smart_op_contains: String,
    pub smart_op_not_contains: String,
    pub smart_op_is: String,
    pub smart_op_is_not: String,
    pub smart_op_pattern: String,
    pub smart_value: String,
    pub smart_add_rule: String,
    pub smart_remove_rule: String,
    pub smart_rule_unsupported: String,
    pub smart_pattern_hint: String,
    pub smart_save: String,
    pub smart_saving: String,
    pub smart_cancel: String,
    pub smart_name_missing: String,
    pub smart_save_failed: String,
    pub playlist_new: String,
    pub playlist_rename: String,
    pub playlist_delete: String,
    pub playlist_menu_analyse_all: String,
    pub playlist_menu_reanalyse_all: String,
    pub playlist_menu_reanalyse_confirm: String,
    pub playlist_title_new: String,
    pub playlist_title_rename: String,
    pub playlist_title_delete: String,
    pub playlist_place: String,
    pub playlist_top_level: String,
    pub playlist_create: String,
    pub playlist_rename_confirm: String,
    pub playlist_delete_confirm: String,
    pub playlist_delete_question: String,
    pub playlist_delete_inside: String,
    pub playlist_delete_note: String,
    pub playlist_failed: String,
    pub tab_close: String,
    pub tab_unsaved: String,
    pub tab_opening: String,
    pub col_origin: String,
    pub col_origin_info: String,
    pub origin_migrate: String,
    pub streaming_remove: String,
    pub streaming_remove_confirm: String,
    pub streaming_remove_cancel: String,
    pub streaming_remove_tip: String,
    pub streaming_removed: String,
    pub track_menu_playlist: String,
    pub track_menu_library: String,
    pub track_menu_library_confirm: String,
    pub track_menu_genre: String,
    pub genre_heading: String,
    pub genre_for: String,
    pub genre_placeholder: String,
    pub genre_known: String,
    pub genre_note: String,
    pub genre_save: String,
    pub genre_failed: String,
    pub track_menu_tags: String,
    pub track_menu_detect_tags: String,
    pub track_menu_detect_cues: String,
    pub cues_detect_failed: String,
    pub tags_detect_failed: String,
    pub tags_heading: String,
    pub tags_for: String,
    pub tags_energy: String,
    pub tags_position: String,
    pub tags_vocal: String,
    pub tags_none: String,
    pub tags_changed: String,
    pub tags_broken: String,
    pub tags_note: String,
    pub tags_failed: String,
    pub position_warmup: String,
    pub position_build: String,
    pub position_peak: String,
    pub position_closer: String,
    pub vocal_yes: String,
    pub vocal_no: String,
    pub track_deleted: String,
    pub origin_migrate_tip: String,
    pub origin_migrated: String,
    pub origin_prefix_button: String,
    pub origin_prefix_tip: String,
    pub origin_prefix_title: String,
    pub origin_prefix_loading: String,
    pub origin_prefix_none: String,
    pub origin_prefix_nocommon: String,
    pub origin_prefix_common: String,
    pub origin_prefix_new: String,
    pub origin_prefix_placeholder: String,
    pub origin_prefix_browse: String,
    pub origin_prefix_note: String,
    pub origin_prefix_apply: String,
    pub origin_prefix_changed: String,
    pub origin_prefix_failed: String,
    pub origin_prefix_load_failed: String,
    pub origin_none: String,
    pub path_unreachable: String,
    pub sync_origins_summary: String,
    pub libsync_origins: String,
    pub libsync_stars: String,
    pub libsync_genres: String,
    pub libsync_genres_reverse: String,
    pub libsync_tags: String,
    pub libsync_tags_reverse: String,
    pub libsync_analysis: String,
    pub libsync_analysis_reverse: String,
    pub libsync_locations: String,
    pub libsync_copy: String,
    pub libsync_stems: String,
    pub libsync_cues: String,
    pub libsync_cues_reverse: String,
    pub libsync_soundswitch: String,
    pub libsync_soundswitch_reverse: String,
    pub libsync_soundswitch_summary: String,
    pub libsync_soundswitch_done: String,
    pub libsync_all: String,
    pub libsync_tracks_summary: String,
    pub libsync_streaming_removed: String,
    pub libsync_files: String,
    pub libsync_files_missing: String,
    pub libsync_conflicts: String,
    pub libsync_new_track: String,
    pub progress_preparing: String,
    pub progress_copying: String,
    pub progress_updating: String,
    pub progress_writing: String,
    pub progress_bytes: String,
    pub progress_files: String,
    pub sync_discard_failed: String,
    pub sync_pull_run: String,
    pub sync_pull_hint: String,
    pub sync_pull_done: String,
    pub sync_pull_done_clean: String,
    pub libsync_direction_forward: String,
    pub libsync_direction_reverse: String,
    pub libsync_from: String,
    pub libsync_hint_reverse: String,
    pub libsync_remove_reverse: String,
    pub libsync_stars_reverse: String,
    pub libsync_locations_reverse: String,
    pub libsync_copy_reverse: String,
    pub libsync_run_reverse: String,
    pub libsync_done_reverse: String,
    pub progress_pulling: String,
    pub progress_scanning: String,
    pub progress_found: String,
    pub progress_reading_tags: String,
    pub libsync_drive_new: String,
    pub libsync_new_notice: String,
    pub libsync_done_new: String,
    pub sync_playlist_missing: String,
    pub libsync_button: String,
    pub repair_button: String,
    pub repair_title: String,
    pub repair_hint: String,
    pub repair_add: String,
    pub repair_add_title: String,
    pub repair_target: String,
    pub repair_working: String,
    pub repair_failed: String,
    pub repair_back: String,
    pub repair_origins_moved: String,
    pub repair_backup_removed: String,
    pub repair_nothing: String,
    pub repair_conflict: String,
    pub libsync_title: String,
    pub libsync_pick: String,
    pub libsync_add: String,
    pub libsync_add_title: String,
    pub libsync_target: String,
    pub libsync_comparing: String,
    pub libsync_failed: String,
    pub libsync_back: String,
    pub libsync_summary: String,
    pub libsync_nothing: String,
    pub libsync_hint: String,
    pub libsync_remove: String,
    pub libsync_playlists: String,
    pub libsync_missing: String,
    pub libsync_run: String,
    pub libsync_writing: String,
    pub libsync_run_failed: String,
    pub libsync_done: String,
    pub libsync_none_written: String,
    pub tracks_heading: String,
    pub no_tracks: String,
    pub col_title: String,
    pub col_artist: String,
    pub col_album: String,
    pub col_genre: String,
    pub col_bpm: String,
    pub col_length: String,
    pub col_rating: String,
    pub col_energy: String,
    pub col_set_position: String,
    pub col_vocal: String,
    pub col_lighting: String,
    pub lighting_rendered: String,
    pub lighting_analysed: String,
    pub lighting_none: String,
    pub col_stems: String,
    pub col_analysis: String,
    pub col_analysis_origin: String,
    pub analysis_origin_engine: String,
    pub analysis_origin_ours: String,
    pub analysis_origin_engine_tip: String,
    pub analysis_origin_ours_tip: String,
    pub analysis_origin_none_tip: String,
    pub track_menu_analyse: String,
    pub track_menu_analyse_again: String,
    pub track_menu_queued: String,
    pub toast_analysing: String,
    pub toast_stage_decoding: String,
    pub toast_stage_beats: String,
    pub toast_stage_key: String,
    pub toast_analysed: String,
    pub toast_analysed_no_key: String,
    pub toast_analysis_failed: String,
    pub toast_close: String,
    pub folder_menu_import: String,
    pub import_title: String,
    pub import_folder: String,
    pub import_pick: String,
    pub import_target: String,
    pub import_playlist_title: String,
    pub import_order: String,
    pub import_order_strict: String,
    pub import_order_natural: String,
    pub import_preview: String,
    pub import_preview_loading: String,
    pub import_preview_more: String,
    pub import_preview_failed: String,
    pub import_copy: String,
    pub import_analyse: String,
    pub import_start: String,
    pub import_working: String,
    pub import_failed: String,
    pub import_done: String,
    pub import_done_backup: String,
    pub import_open: String,
    pub import_open_analyse: String,
    pub toast_analysing_queue: String,
    pub toast_queue_stop: String,
    pub toast_queue_done: String,
    pub toast_queue_failed: String,
    pub track_menu_analyse_all: String,
    pub analysis_present: String,
    pub analysis_none: String,
    pub analysis_track_data: String,
    pub analysis_waveform: String,
    pub analysis_beatgrid: String,
    pub columns_button: String,
    pub recheck_list: String,
    pub recheck_list_tip: String,
    pub recheck_library: String,
    pub recheck_library_tip: String,
    pub rechecking: String,
    pub columns_hint: String,
    pub stems_rendered: String,
    pub stems_none: String,
    pub col_location: String,
    pub col_location_info: String,
    pub location_streaming: String,
    pub play: String,
    pub pause: String,
    pub stop: String,
    pub previous: String,
    pub next: String,
    pub nothing_playing: String,
    pub track_menu_stems_queued: String,
    pub toast_stems_queue: String,
    pub toast_queue_show: String,
    pub toast_queue_hide: String,
    pub toast_jobs_stopped: String,
    pub job_track_gone: String,
    pub queue_kind_analyse: String,
    pub queue_kind_stems: String,
    pub queue_waiting: String,
    pub queue_running: String,
    pub queue_done: String,
    pub queue_failed: String,
    pub queue_stopped: String,
    pub jobs_stop_option: String,
    pub track_menu_stems: String,
    pub track_menu_stems_again: String,
    pub track_menu_stems_no_key: String,
    pub toast_stems: String,
    pub toast_stage_separating: String,
    pub toast_stage_writing_stems: String,
    pub toast_stems_done: String,
    pub toast_stems_failed: String,
    pub profiles_heading: String,
    pub profiles_hint: String,
    pub profile_read_only: String,
    pub profile_changed: String,
    pub profile_file: String,
    pub profiles_folders: String,
    pub profile_new_placeholder: String,
    pub profile_create: String,
    pub reset_overrides: String,
    pub stems_heading: String,
    pub stems_key_hint: String,
    pub stems_key_placeholder: String,
    pub stems_key_fits: String,
    pub stems_key_not_hex: String,
    pub stems_key_does_not_fit: String,
    pub stems_key_none: String,
    pub stems_key_forget: String,
    pub stems_button: String,
    pub stems_play_hint: String,
    pub stems_no_key_hint: String,
    pub stems_missing_hint: String,
    pub stems_failed: String,
    pub stem_drums: String,
    pub stem_bass: String,
    pub stem_melody: String,
    pub stem_vocals: String,
    pub stem_toggle_hint: String,
    pub waveform_loading: String,
    pub waveform_unavailable: String,
    pub beatgrid_bpm: String,
    pub beatgrid_none: String,
    pub follow_unit_toggle: String,
    pub follow_unit_tip: String,
    pub waveform_count_one: String,
    pub waveform_count_many: String,
    pub waveform_source_player: String,
    pub waveform_source_deck: String,
    pub dj_unit_off: String,
    pub dj_unit_searching: String,
    pub dj_unit_connecting: String,
    pub dj_unit_connected: String,
    pub dj_unit_problem: String,
    pub deck_empty: String,
    pub deck_not_in_library: String,
    pub deck_no_library: String,
    pub deck_master: String,
    pub player_idle: String,
    pub dj_unit_heading: String,
    pub dj_unit_hint: String,
    pub col_cues: String,
    pub cue_bar_title: String,
    pub cue_pad_set_tip: String,
    pub cue_pad_empty_tip: String,
    pub quantize_toggle: String,
    pub quantize_tip: String,
    pub cue_menu_jump: String,
    pub cue_menu_to_playhead: String,
    pub cue_menu_edit: String,
    pub cue_menu_delete: String,
    pub cue_edit: String,
    pub cue_editor_title: String,
    pub cue_editor_name: String,
    pub cue_editor_position: String,
    pub cue_editor_to_playhead: String,
    pub cue_editor_go: String,
    pub cue_editor_remove: String,
    pub cue_editor_add: String,
    pub cue_editor_empty: String,
    pub cue_editor_save: String,
    pub cue_editor_note: String,
    pub cue_bad_position: String,
    pub cue_failed: String,
    pub col_loops: String,
    pub loop_bar_title: String,
    pub loop_pad_set_tip: String,
    pub loop_pad_empty_tip: String,
    pub loop_edit: String,
    pub loop_editor_title: String,
    pub loop_editor_start: String,
    pub loop_editor_end: String,
    pub loop_editor_start_to_playhead: String,
    pub loop_editor_end_to_playhead: String,
    pub loop_editor_go: String,
    pub loop_editor_add: String,
    pub loop_editor_note: String,
    pub loop_bad_position: String,
    pub loop_bad_range: String,
    pub loop_failed: String,
    pub local_music: String,
    pub no_local_music: String,
    pub local_add: String,
    pub local_choose: String,
    pub local_remove: String,
    pub local_summary: String,
    pub local_hint: String,
    pub close_folder: String,
    pub now_playing: String,
    pub streaming_not_playable: String,
    pub file_missing: String,
    pub copy_error: String,
    pub play_failed: String,
}

impl Language {
    pub fn strings(self) -> &'static Strings {
        static ENGLISH: OnceLock<Strings> = OnceLock::new();
        static GERMAN: OnceLock<Strings> = OnceLock::new();

        match self {
            Language::English => {
                ENGLISH.get_or_init(|| parse("en", include_str!("../../locales/en.yaml")))
            }
            Language::German => {
                GERMAN.get_or_init(|| parse("de", include_str!("../../locales/de.yaml")))
            }
        }
    }
}

/// Replaces `{name}` placeholders in a translated string with the given values.
/// Any `Display` value works, so numbers can be put straight into a sentence.
/// An unknown placeholder is kept as written.
pub fn fill(template: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;

    while let Some(start) = rest.find(['{', '}']) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];

        if let Some(after) = rest.strip_prefix("{{") {
            out.push('{');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("}}") {
            out.push('}');
            rest = after;
        } else if let Some((name, after)) = rest
            .strip_prefix('{')
            .and_then(|inner| inner.split_once('}'))
        {
            match args.iter().find(|(key, _)| *key == name) {
                Some((_, value)) => write!(out, "{value}").expect("writing to a String"),
                None => write!(out, "{{{name}}}").expect("writing to a String"),
            }
            rest = after;
        } else {
            // A lone brace: keep it.
            out.push_str(&rest[..1]);
            rest = &rest[1..];
        }
    }

    out.push_str(rest);
    out
}

/// The names of the `{name}` placeholders in a template.
#[cfg(test)]
fn placeholders(template: &str) -> std::collections::BTreeSet<String> {
    let template = template.replace("{{", "").replace("}}", "");
    let mut names = std::collections::BTreeSet::new();
    let mut rest = template.as_str();
    while let Some((_, after)) = rest.split_once('{') {
        let Some((name, after)) = after.split_once('}') else {
            break;
        };
        names.insert(name.to_owned());
        rest = after;
    }
    names
}

fn parse(code: &str, source: &str) -> Strings {
    // The files are embedded, so a failure here is a bug caught by the tests.
    yaml_serde::from_str(source).unwrap_or_else(|error| panic!("invalid locale {code}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_files_are_complete() {
        for language in Language::ALL {
            let strings = language.strings();
            assert!(!strings.native_name.is_empty());
            assert!(!strings.save_failed.is_empty());
        }
    }

    #[test]
    fn locales_use_the_same_placeholders() {
        let load = |source: &str| -> std::collections::BTreeMap<String, String> {
            yaml_serde::from_str(source).unwrap()
        };
        let english = load(include_str!("../../locales/en.yaml"));
        let german = load(include_str!("../../locales/de.yaml"));

        assert_eq!(
            english.keys().collect::<Vec<_>>(),
            german.keys().collect::<Vec<_>>()
        );
        for (key, template) in &english {
            assert_eq!(
                placeholders(template),
                placeholders(&german[key]),
                "placeholders differ for `{key}`"
            );
        }
    }

    #[test]
    fn fill_substitutes_numbers_and_text() {
        assert_eq!(fill("At {value}.", &[("value", &-3)]), "At -3.");
        assert_eq!(
            fill("{a} of {b} ({a})", &[("a", &1), ("b", &"two")]),
            "1 of two (1)"
        );
    }

    #[test]
    fn fill_handles_escapes_and_unknown_names() {
        assert_eq!(fill("{{literal}} {x}", &[]), "{literal} {x}");
        assert_eq!(fill("a { b", &[]), "a { b");
        assert_eq!(fill("Zähler: {n}€", &[("n", &1.5)]), "Zähler: 1.5€");
    }
}
