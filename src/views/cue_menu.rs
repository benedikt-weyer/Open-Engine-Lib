//! The menu that opens where a cue of the track in the player is right-clicked, on its pad
//! or on the waveform: jump to it, move it to the playhead (on the nearest beat when
//! quantizing), edit the cues, delete it. Drawn like the track list's menu, over the whole
//! window, and closed by a click anywhere else.

use iced::widget::{column, container, text};
use iced::{Element, Fill, Point};

use crate::Message;
use crate::config::Language;
use crate::track_menu::{LINE_HEIGHT, TITLE_HEIGHT, WIDTH, anchored, item_if};

/// The cue the menu is for and where it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    /// The track it is a cue of.
    pub track: u32,
    /// The pad, 0 to 7.
    pub slot: usize,
    /// What the menu says it is for: the pad's number and the cue's name.
    pub title: String,
    /// Where it opened, in the window.
    pub at: Point,
}

/// The menu in a layer over the whole window, whose clicks outside the menu close it.
pub fn layer(menu: &Menu, language: Language) -> Element<'_, Message> {
    let height = TITLE_HEIGHT + 4.0 * LINE_HEIGHT;
    anchored(menu.at, height, Message::CueMenuClose, move || {
        view(menu, language)
    })
}

fn view(menu: &Menu, language: Language) -> Element<'_, Message> {
    let strings = language.strings();
    let slot = menu.slot;
    let title = container(
        text(&menu.title)
            .size(13)
            .style(text::secondary)
            .wrapping(text::Wrapping::None),
    )
    .padding([6, 12])
    .width(Fill)
    .clip(true);
    let items = column![
        title,
        item_if(&strings.cue_menu_jump, Message::CueJump(slot), false, true),
        item_if(
            &strings.cue_menu_to_playhead,
            Message::CueToPlayhead(slot),
            false,
            true
        ),
        item_if(&strings.cue_menu_edit, Message::CueEditorOpen, false, true),
        item_if(
            &strings.cue_menu_delete,
            Message::CueRemove(slot),
            true,
            true
        ),
    ]
    .width(WIDTH);
    // (No padding, so that a click on the menu is always on one of its lines.)
    container(items)
        .width(WIDTH)
        .style(container::bordered_box)
        .into()
}
