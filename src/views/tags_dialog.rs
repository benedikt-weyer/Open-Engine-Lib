//! The window for changing Open Engine Lib's fields of a track ("Edit energy, set position,
//! vocal…" in the track's context menu): a row of choices for each field, which the backend
//! keeps as `{OEL key:value}` items in the track's comment, with the day each changed.

use iced::widget::{Space, button, center, column, container, opaque, row, text};
use iced::{Color, Element, Fill, Theme};

use crate::Message;
use crate::backend::TagEdit;
use crate::browser::{position_name, vocal_name};
use crate::config::Language;
use crate::error_text;
use crate::i18n::fill;
use crate::model::{SetPosition, Tags};

const WIDTH: f32 = 600.0;

#[derive(Debug, Clone)]
pub struct Dialog {
    /// The id of the track.
    pub track: u32,
    /// What the window says it is for: the track's title.
    pub title: String,
    /// The fields the track has, to tell what changed and to show when they changed.
    pub before: Tags,
    pub energy: Option<u8>,
    pub position: Option<SetPosition>,
    pub vocal: Option<bool>,
    /// Why the last attempt failed.
    pub error: Option<String>,
    /// Waiting for the backend to write it.
    pub busy: bool,
}

impl Dialog {
    pub fn new(track: u32, title: String, tags: &Tags) -> Self {
        Self {
            track,
            title,
            before: tags.clone(),
            energy: tags.energy,
            position: tags.position,
            vocal: tags.vocal,
            error: None,
            busy: false,
        }
    }

    /// The change to ask for: only the fields that differ from what the track has.
    pub fn edit(&self) -> TagEdit {
        TagEdit {
            energy: (self.energy != self.before.energy).then_some(self.energy),
            position: (self.position != self.before.position).then_some(self.position),
            vocal: (self.vocal != self.before.vocal).then_some(self.vocal),
        }
    }

    /// Something differs from what the track has (or a broken item is to be replaced).
    pub fn changed(&self) -> bool {
        self.edit() != TagEdit::default()
    }
}

/// A row of buttons, the chosen one highlighted.
fn choices<'a, T: Copy + PartialEq + 'a>(
    options: impl IntoIterator<Item = (T, String)>,
    chosen: T,
    busy: bool,
    message: impl Fn(T) -> Message + 'a,
) -> Element<'a, Message> {
    let mut line = row![].spacing(6);
    for (value, label) in options {
        line = line.push(
            button(text(label).size(13))
                .padding([4, 10])
                .style(if value == chosen {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press_maybe((!busy).then(|| message(value))),
        );
    }
    line.wrap().into()
}

/// A field's heading, with the day it last changed if that is known.
fn heading<'a>(label: &'a str, changed: Option<&str>, language: Language) -> Element<'a, Message> {
    let mut line = row![text(label).size(15)].spacing(10).align_y(iced::Center);
    if let Some(date) = changed {
        line = line.push(
            text(fill(&language.strings().tags_changed, &[("date", &date)]))
                .size(12)
                .style(text::secondary),
        );
    }
    line.into()
}

/// The window, centred over a dimmed view of the app that can't be clicked.
pub fn modal(dialog: &Dialog, language: Language) -> Element<'_, Message> {
    let strings = language.strings();
    let none = || strings.tags_none.clone();

    let energies = std::iter::once((None, none()))
        .chain((1..=open_engine_api::ENERGY_MAX).map(|energy| (Some(energy), energy.to_string())));
    let positions = std::iter::once((None, none())).chain(
        SetPosition::ALL
            .into_iter()
            .map(|position| (Some(position), position_name(position, language).to_owned())),
    );
    let vocals = [
        (None, none()),
        (Some(true), vocal_name(true, language).to_owned()),
        (Some(false), vocal_name(false, language).to_owned()),
    ];

    let mut body = column![
        text(fill(&strings.tags_for, &[("title", &dialog.title)]))
            .size(13)
            .style(text::secondary),
        column![
            heading(
                &strings.tags_energy,
                dialog.before.energy_changed.as_deref(),
                language
            ),
            choices(energies, dialog.energy, dialog.busy, Message::TagsEnergy),
        ]
        .spacing(6),
        column![
            heading(
                &strings.tags_position,
                dialog.before.position_changed.as_deref(),
                language
            ),
            choices(
                positions,
                dialog.position,
                dialog.busy,
                Message::TagsPosition
            ),
        ]
        .spacing(6),
        column![
            heading(
                &strings.tags_vocal,
                dialog.before.vocal_changed.as_deref(),
                language
            ),
            choices(vocals, dialog.vocal, dialog.busy, Message::TagsVocal),
        ]
        .spacing(6),
    ]
    .spacing(14);

    if dialog.before.broken {
        body = body.push(error_text::view(strings.tags_broken.as_str(), language));
    }
    body = body.push(text(&strings.tags_note).size(13).style(text::secondary));
    if let Some(error) = &dialog.error {
        body = body.push(error_text::view(error.as_str(), language));
    }

    let confirm = button(text(if dialog.busy {
        &strings.smart_saving
    } else {
        &strings.genre_save
    }))
    .style(button::primary)
    .on_press_maybe((!dialog.busy && dialog.changed()).then_some(Message::TagsConfirm));
    let cancel = button(text(&strings.smart_cancel))
        .style(button::secondary)
        .on_press_maybe((!dialog.busy).then_some(Message::TagsCancel));
    body = body.push(row![Space::new().width(Fill), cancel, confirm].spacing(10));

    let window = container(column![text(&strings.tags_heading).size(24), body].spacing(14))
        .padding(20)
        .width(WIDTH)
        .style(container::rounded_box);

    // The dimmed backdrop swallows clicks, so nothing behind the window can be used.
    opaque(center(opaque(window)).style(|_: &Theme| {
        container::Style {
            background: Some(
                Color {
                    a: 0.6,
                    ..Color::BLACK
                }
                .into(),
            ),
            ..container::Style::default()
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_only_for_the_fields_that_changed() {
        let tags = Tags {
            energy: Some(6),
            energy_changed: Some("2026-12-16".into()),
            position: Some(SetPosition::Peak),
            ..Tags::default()
        };
        let mut dialog = Dialog::new(3, "One".into(), &tags);
        assert!(!dialog.changed());
        dialog.energy = Some(8);
        dialog.vocal = Some(false);
        assert_eq!(
            dialog.edit(),
            TagEdit {
                energy: Some(Some(8)),
                position: None,
                vocal: Some(Some(false)),
            }
        );
        dialog.energy = Some(6);
        dialog.vocal = None;
        assert!(!dialog.changed());
        dialog.position = None;
        assert_eq!(
            dialog.edit(),
            TagEdit {
                position: Some(None),
                ..TagEdit::default()
            }
        );
    }
}
