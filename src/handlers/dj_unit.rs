//! The DJ unit followed over StageLinQ ("Control software from controller") and the
//! waveforms: how many there are and what each shows. The backend finds and follows the unit;
//! the UI shows what it reports, finds the decks' tracks in the shown library and fetches their
//! waveforms, cues and loops.

use crate::*;

pub(crate) fn handle(state: &mut State, message: Message) -> Task<Message> {
    match message {
        Message::DjUnitState(Ok(report)) => {
            state.dj_unit.update(report, Instant::now());
            return state.refresh_decks();
        }
        Message::DjUnitState(Err(error)) => state.dj_unit.error = Some(error),
        Message::DjUnitTracksFound(library, asked, answer) => {
            if let Err(error) = &answer {
                eprintln!("open-engine-lib: finding the DJ unit's tracks: {error}");
            }
            state.dj_unit.found(library, &asked, answer.ok());
            return state.refresh_decks();
        }
        Message::DjUnitTick => return state.refresh_decks(),
        Message::FollowUnitToggled(follow) => {
            state.config_error = state
                .config
                .set_follow_unit(follow)
                .err()
                .map(|e| e.to_string());
            return state.tell_follow_unit();
        }
        Message::WaveformCountSelected(count) => {
            state.config_error = state
                .config
                .set_waveform_count(count)
                .err()
                .map(|e| e.to_string());
            return state.refresh_decks();
        }
        Message::WaveformSourceSelected(slot, source) => {
            state.config_error = state
                .config
                .set_waveform_source(slot, source)
                .err()
                .map(|e| e.to_string());
            return state.refresh_decks();
        }
        _ => {}
    }
    Task::none()
}

/// What to do once the backend is ready: follow what it reports of the DJ unit, and have it
/// follow one if the setting says so.
pub(crate) fn start(state: &State, backend: &Backend) -> Task<Message> {
    let watch = Task::run(
        backend::watch_dj_unit(backend.clone()),
        Message::DjUnitState,
    );
    if state.config.effective().follow_unit {
        Task::batch([
            watch,
            Task::perform(
                backend::set_dj_unit_followed(backend.clone(), true),
                Message::DjUnitState,
            ),
        ])
    } else {
        watch
    }
}

impl State {
    /// Tells the backend whether to follow a DJ unit, as the settings say.
    pub(crate) fn tell_follow_unit(&self) -> Task<Message> {
        let follow = self.config.effective().follow_unit;
        match self.backend() {
            Some(backend) => Task::perform(
                backend::set_dj_unit_followed(backend, follow),
                Message::DjUnitState,
            ),
            None => Task::none(),
        }
    }

    /// The decks of the unit that a shown waveform is of.
    pub(crate) fn shown_decks(&self) -> Vec<u8> {
        let config = self.config.effective();
        if !config.follow_unit {
            return Vec::new();
        }
        let mut decks: Vec<u8> = config.waveform_sources[..config.waveform_count]
            .iter()
            .filter_map(|source| source.deck())
            .collect();
        decks.sort_unstable();
        decks.dedup();
        decks
    }

    /// The track of the shown library that is on deck `number`, once found.
    pub(crate) fn deck_track_id(&self, number: u8) -> Option<u32> {
        let LibraryState::Open(browser) = &self.library else {
            return None;
        };
        match self.dj_unit.track(browser.library.id, number)? {
            dj_unit::Lookup::Found(id) => Some(id),
            _ => None,
        }
    }

    /// After the unit or the waveforms shown changed: looks up the decks' new tracks in the
    /// shown library, and fetches what is shown of the tracks found.
    pub(crate) fn refresh_decks(&mut self) -> Task<Message> {
        let lookup = match (&self.library, self.backend()) {
            (LibraryState::Open(browser), Some(backend)) if browser.library.is_engine() => {
                let library = browser.library.id;
                let paths = self.dj_unit.claim_lookups(library);
                if paths.is_empty() {
                    Task::none()
                } else {
                    let asked = paths.clone();
                    Task::perform(
                        backend::find_tracks_by_path(backend, paths),
                        move |answer| Message::DjUnitTracksFound(library, asked.clone(), answer),
                    )
                }
            }
            _ => Task::none(),
        };
        Task::batch([
            lookup,
            self.fetch_waveform(),
            self.fetch_cues(),
            self.fetch_loops(),
        ])
    }
}
