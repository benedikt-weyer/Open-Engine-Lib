//! The widgets and windows: what is drawn and the messages it sends.
//!
//! `main.rs` imports these modules, so the rest of the app refers to them as `crate::deck`,
//! `crate::sidebar` and so on.

pub(crate) mod browser;
pub(crate) mod cue_bar;
pub(crate) mod cue_editor;
pub(crate) mod cue_menu;
pub(crate) mod deck;
pub(crate) mod deck_stack;
pub(crate) mod error_text;
pub(crate) mod folder_menu;
pub(crate) mod genre_dialog;
pub(crate) mod import_view;
pub(crate) mod library_sync_view;
pub(crate) mod loop_bar;
pub(crate) mod loop_editor;
pub(crate) mod menubar;
pub(crate) mod navbar;
pub(crate) mod origin_prefix_dialog;
pub(crate) mod player_bar;
pub(crate) mod playlist_dialog;
pub(crate) mod playlist_drag;
pub(crate) mod playlist_menu;
pub(crate) mod progress_view;
pub(crate) mod repair_view;
pub(crate) mod right_click;
pub(crate) mod settings;
pub(crate) mod sidebar;
pub(crate) mod smart_editor;
pub(crate) mod sync_view;
pub(crate) mod tabs;
pub(crate) mod tags_dialog;
pub(crate) mod toast;
pub(crate) mod track_menu;
