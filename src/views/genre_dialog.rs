//! The window for changing a track's genre ("Edit genre…" in the track's context menu): a
//! field for the genre, with the genres the library has that fit what is typed to pick from.

use iced::widget::{
    Space, button, center, column, container, opaque, row, scrollable, text, text_input,
};
use iced::{Color, Element, Fill, Theme};

use crate::Message;
use crate::config::Language;
use crate::error_text;
use crate::i18n::fill;

const WIDTH: f32 = 520.0;
/// How many genres of the library are offered at most.
const SUGGESTIONS: usize = 24;

#[derive(Debug, Clone)]
pub struct Dialog {
    /// The id of the track.
    pub track: u32,
    /// What the window says it is for: the track's title.
    pub title: String,
    /// The genre the track has, to tell whether anything changed.
    pub before: String,
    pub genre: String,
    /// The genres the library has, in order.
    pub known: Vec<String>,
    /// Why the last attempt failed.
    pub error: Option<String>,
    /// Waiting for the backend to write it.
    pub busy: bool,
}

impl Dialog {
    pub fn new(track: u32, title: String, genre: &str, known: Vec<String>) -> Self {
        Self {
            track,
            title,
            before: genre.to_owned(),
            genre: genre.to_owned(),
            known,
            error: None,
            busy: false,
        }
    }

    pub fn set(&mut self, genre: String) {
        self.error = None;
        self.genre = genre;
    }

    /// The genre to write, trimmed as the backend trims it.
    pub fn wanted(&self) -> &str {
        self.genre.trim()
    }

    pub fn changed(&self) -> bool {
        self.wanted() != self.before.trim()
    }

    /// The genres of the library to offer: those that contain what is typed (ignoring
    /// case), but not exactly it.
    pub fn suggestions(&self) -> Vec<&str> {
        let typed = self.wanted().to_lowercase();
        self.known
            .iter()
            .map(String::as_str)
            .filter(|genre| genre.to_lowercase().contains(&typed) && *genre != self.wanted())
            .take(SUGGESTIONS)
            .collect()
    }
}

/// The window, centred over a dimmed view of the app that can't be clicked.
pub fn modal(dialog: &Dialog, language: Language) -> Element<'_, Message> {
    let strings = language.strings();

    let mut body = column![
        text(fill(&strings.genre_for, &[("title", &dialog.title)]))
            .size(13)
            .style(text::secondary),
        text_input(&strings.genre_placeholder, &dialog.genre)
            .on_input(Message::GenreInput)
            .on_submit(Message::GenreConfirm),
    ]
    .spacing(14);

    let suggestions = dialog.suggestions();
    if !suggestions.is_empty() {
        let mut list = row![].spacing(6);
        for genre in suggestions {
            list = list.push(
                button(text(genre).size(13))
                    .padding([4, 10])
                    .style(button::secondary)
                    .on_press_maybe((!dialog.busy).then(|| Message::GenreInput(genre.to_owned()))),
            );
        }
        body = body.push(
            column![
                text(&strings.genre_known).size(13).style(text::secondary),
                scrollable(list.wrap()).height(iced::Shrink).width(Fill),
            ]
            .spacing(6),
        );
    }
    body = body.push(text(&strings.genre_note).size(13).style(text::secondary));
    if let Some(error) = &dialog.error {
        body = body.push(error_text::view(error.as_str(), language));
    }

    let confirm = button(text(if dialog.busy {
        &strings.smart_saving
    } else {
        &strings.genre_save
    }))
    .style(button::primary)
    .on_press_maybe((!dialog.busy && dialog.changed()).then_some(Message::GenreConfirm));
    let cancel = button(text(&strings.smart_cancel))
        .style(button::secondary)
        .on_press_maybe((!dialog.busy).then_some(Message::GenreCancel));
    body = body.push(row![Space::new().width(Fill), cancel, confirm].spacing(10));

    let window = container(column![text(&strings.genre_heading).size(24), body].spacing(14))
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
    fn offers_the_genres_that_fit_and_knows_whether_anything_changed() {
        let known = vec!["Deep House".into(), "House".into(), "Techno".into()];
        let mut dialog = Dialog::new(3, "One".into(), "House", known);
        assert!(!dialog.changed());
        assert_eq!(dialog.suggestions(), ["Deep House"]);
        dialog.set("tech".into());
        assert!(dialog.changed());
        assert_eq!(dialog.suggestions(), ["Techno"]);
        dialog.set(" House ".into());
        assert!(!dialog.changed(), "spaces around it are dropped");
        dialog.set(String::new());
        assert!(dialog.changed(), "clearing it is a change");
        assert_eq!(dialog.suggestions().len(), 3);
    }
}
