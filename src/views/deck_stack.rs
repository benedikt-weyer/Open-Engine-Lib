//! The waveforms over the player bar: one to four stacked, each showing the app's own player
//! or a deck of the DJ unit followed over StageLinQ (picked in the waveform's header), with a
//! toolbar above them to switch "Control software from controller" on and off, choose how
//! many waveforms there are and how they are colored. `deck.rs` draws each waveform.

use iced::widget::{Space, checkbox, column, container, pick_list, row, text, tooltip};
use iced::{Element, Fill};
use open_engine_api::v1::{StageLinqDeck, StageLinqStatus};

use crate::config::{Language, WaveformSource};
use crate::dj_unit::Lookup;
use crate::i18n::fill;
use crate::model::Library;
use crate::player_bar::NowPlaying;
use crate::{Message, State, deck};

/// An entry of a waveform's source menu: the source and its name in the UI language.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SourceChoice {
    source: WaveformSource,
    name: String,
}

impl std::fmt::Display for SourceChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

fn source_choice(language: Language, source: WaveformSource) -> SourceChoice {
    let strings = language.strings();
    SourceChoice {
        source,
        name: match source.deck() {
            None => strings.waveform_source_player.clone(),
            Some(number) => fill(
                &strings.waveform_source_deck,
                &[("number", &number.to_string())],
            ),
        },
    }
}

/// An entry of the menu of how many waveforms are shown.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CountChoice {
    count: usize,
    name: String,
}

impl std::fmt::Display for CountChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

fn count_choice(language: Language, count: usize) -> CountChoice {
    let strings = language.strings();
    CountChoice {
        count,
        name: if count == 1 {
            strings.waveform_count_one.clone()
        } else {
            fill(
                &strings.waveform_count_many,
                &[("count", &count.to_string())],
            )
        },
    }
}

/// The toolbar and the waveforms. Without anything to show (nothing plays and no unit is
/// followed) only the toolbar, so that following can be switched on.
pub fn view<'a>(
    state: &'a State,
    library: &'a Library,
    now: Option<&NowPlaying<'a>>,
    language: Language,
) -> Element<'a, Message> {
    let config = state.config.effective();
    let mut section = column![toolbar(state, language)].spacing(6);
    if now.is_none() && !config.follow_unit {
        return section.into();
    }
    let compact = config.waveform_count > 1;
    for (slot, source) in config.waveform_sources[..config.waveform_count]
        .iter()
        .enumerate()
    {
        section = section.push(match source.deck() {
            None => player_slot(state, now, slot, compact, language),
            Some(number) => deck_slot(state, library, slot, number, compact, language),
        });
    }
    section.into()
}

fn toolbar<'a>(state: &'a State, language: Language) -> Element<'a, Message> {
    let strings = language.strings();
    let config = state.config.effective();
    let follow = tooltip(
        checkbox(config.follow_unit)
            .label(&strings.follow_unit_toggle)
            .text_size(13)
            .on_toggle(Message::FollowUnitToggled),
        text(&strings.follow_unit_tip).size(13),
        tooltip::Position::Top,
    )
    .style(container::rounded_box);

    let quantize = tooltip(
        checkbox(config.quantize)
            .label(&strings.quantize_toggle)
            .text_size(13)
            .on_toggle(Message::QuantizeToggled),
        text(&strings.quantize_tip).size(13),
        tooltip::Position::Top,
    )
    .style(container::rounded_box);

    let status: Element<'a, Message> = if config.follow_unit {
        let message = unit_status(state, language);
        text(message).size(13).style(text::secondary).into()
    } else {
        Space::new().into()
    };
    let counts: Vec<CountChoice> = (1..=crate::config::MAX_WAVEFORMS)
        .map(|count| count_choice(language, count))
        .collect();
    let count_menu = pick_list(
        counts,
        Some(count_choice(language, config.waveform_count)),
        |choice: CountChoice| Message::WaveformCountSelected(choice.count),
    )
    .text_size(13)
    .padding([2, 8]);

    row![
        follow,
        container(status).width(Fill),
        quantize,
        count_menu,
        deck::scheme_menu(config.waveform_colors, language),
    ]
    .spacing(10)
    .align_y(iced::Center)
    .into()
}

/// How following the DJ unit goes, in a few words.
pub fn unit_status(state: &State, language: Language) -> String {
    let strings = language.strings();
    let unit = &state.dj_unit;
    let name = unit.unit_name().unwrap_or_default();
    match unit.status() {
        StageLinqStatus::Connected => fill(&strings.dj_unit_connected, &[("name", &name)]),
        StageLinqStatus::Connecting => fill(&strings.dj_unit_connecting, &[("name", &name)]),
        StageLinqStatus::Failed => fill(
            &strings.dj_unit_problem,
            &[("error", &unit.problem().unwrap_or_default())],
        ),
        _ => match unit.problem() {
            Some(error) => fill(&strings.dj_unit_problem, &[("error", &error)]),
            None => strings.dj_unit_searching.clone(),
        },
    }
}

/// The menu that picks what the waveform at `slot` shows. The unit's decks are offered while
/// one is followed (and the one picked before, so that the menu can show it).
fn source_menu<'a>(state: &State, slot: usize, language: Language) -> Element<'a, Message> {
    let config = state.config.effective();
    let current = config.waveform_sources[slot];
    let choices: Vec<SourceChoice> = WaveformSource::ALL
        .into_iter()
        .filter(|source| config.follow_unit || source.deck().is_none() || *source == current)
        .map(|source| source_choice(language, source))
        .collect();
    pick_list(
        choices,
        Some(source_choice(language, current)),
        move |choice: SourceChoice| Message::WaveformSourceSelected(slot, choice.source),
    )
    .text_size(13)
    .padding([2, 8])
    .into()
}

/// A waveform's header (what it shows and what plays there) over the waveform.
fn slot<'a>(
    menu: Element<'a, Message>,
    title: String,
    details: String,
    body: Element<'a, Message>,
) -> Element<'a, Message> {
    column![
        row![
            menu,
            text(title).size(14).width(Fill),
            text(details).size(13).style(text::secondary),
        ]
        .spacing(10)
        .align_y(iced::Center),
        body,
    ]
    .spacing(4)
    .into()
}

fn player_slot<'a>(
    state: &'a State,
    now: Option<&NowPlaying<'a>>,
    index: usize,
    compact: bool,
    language: Language,
) -> Element<'a, Message> {
    let strings = language.strings();
    let menu = source_menu(state, index, language);
    let Some(now) = now else {
        return slot(
            menu,
            String::new(),
            String::new(),
            deck::placeholder(&strings.player_idle, compact),
        );
    };
    let config = state.config.effective();
    let id = now.track.id;
    let display = state.waveforms.display(id);
    let details = match &display {
        crate::waveform::Display::Ready(waveform) => deck::grid_label(waveform, language),
        _ => String::new(),
    };
    // Trailing the player by the set delay, to line up with what is heard (a scratch is heard
    // as it is moved).
    let clock = if state.scratch.is_some() || state.status.scratching {
        state.clock
    } else {
        state
            .clock
            .delayed(f64::from(config.waveform_delay_ms) / 1000.0)
    };
    let body = deck::waveform(
        display,
        deck::Marks {
            cues: state.cues.get(id).unwrap_or_default(),
            loops: state.loops.get(id).unwrap_or_default(),
            dragged: state.cue_drag.filter(|drag| drag.track == id),
        },
        clock,
        deck::Look {
            colors: config.waveform_colors,
            compact,
            interactive: true,
        },
        language,
    );
    slot(
        menu,
        track_title(&now.track.title, &now.track.artist),
        details,
        body,
    )
}

fn deck_slot<'a>(
    state: &'a State,
    library: &'a Library,
    index: usize,
    number: u8,
    compact: bool,
    language: Language,
) -> Element<'a, Message> {
    let strings = language.strings();
    let config = state.config.effective();
    let say = |message: String| {
        let menu = source_menu(state, index, language);
        slot(
            menu,
            String::new(),
            String::new(),
            deck::placeholder(&message, compact),
        )
    };
    if !config.follow_unit {
        return say(strings.dj_unit_off.clone());
    }
    if state.dj_unit.status() != StageLinqStatus::Connected {
        return say(unit_status(state, language));
    }
    let Some(deck) = state.dj_unit.deck(number).filter(|deck| deck.loaded) else {
        return say(strings.deck_empty.clone());
    };

    let found = state.deck_track_id(number);
    let library_track = found.and_then(|id| library.track_by_id(id));
    let title = match library_track {
        Some(track) => track_title(&track.title, &track.artist),
        None => unit_track_title(deck),
    };
    let details = deck_details(deck, language);
    let menu = source_menu(state, index, language);

    let body = if !library.is_engine() {
        deck::placeholder(&strings.deck_no_library, compact)
    } else {
        match (found, state.dj_unit.track(library.id, number)) {
            (Some(id), _) => deck::waveform(
                state.waveforms.display(id),
                deck::Marks {
                    cues: state.cues.get(id).unwrap_or_default(),
                    loops: state.loops.get(id).unwrap_or_default(),
                    dragged: None,
                },
                // (The unit plays the sound itself: no delay for this computer's speakers.)
                state.dj_unit.clock(number),
                deck::Look {
                    colors: config.waveform_colors,
                    compact,
                    interactive: false,
                },
                language,
            ),
            (None, Some(Lookup::Missing)) => {
                deck::placeholder(&strings.deck_not_in_library, compact)
            }
            _ => deck::placeholder(&strings.waveform_loading, compact),
        }
    };
    slot(menu, title, details, body)
}

fn track_title(title: &str, artist: &str) -> String {
    if artist.is_empty() {
        title.to_owned()
    } else {
        format!("{artist} – {title}")
    }
}

/// What the unit says the track is: its title and artist, else the file's name.
fn unit_track_title(deck: &StageLinqDeck) -> String {
    if !deck.title.is_empty() {
        return track_title(&deck.title, &deck.artist);
    }
    let path = if deck.drive_path.is_empty() {
        &deck.network_path
    } else {
        &deck.drive_path
    };
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

/// The deck's state in a few words: playing or not, its tempo and position, master.
fn deck_details(deck: &StageLinqDeck, language: Language) -> String {
    let strings = language.strings();
    let mut parts = vec![
        if deck.playing { "▶" } else { "❚❚" }.to_owned(),
        format!("{:.1} BPM", deck.bpm),
    ];
    let position = state_position(deck);
    parts.push(position);
    if deck.master {
        parts.push(strings.deck_master.clone());
    }
    parts.join(" · ")
}

/// The playhead and the length as m:ss / m:ss.
fn state_position(deck: &StageLinqDeck) -> String {
    let minutes = |seconds: f64| {
        let seconds = seconds.max(0.0) as u64;
        format!("{}:{:02}", seconds / 60, seconds % 60)
    };
    format!(
        "{} / {}",
        minutes(deck.position_seconds),
        minutes(deck.length_seconds)
    )
}
