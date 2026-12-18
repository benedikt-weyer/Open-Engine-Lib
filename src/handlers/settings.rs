//! Settings, window and backend start-up.

use crate::*;

pub(crate) fn handle(state: &mut State, message: Message) -> Task<Message> {
    match message {
        Message::Navigate(page) => {
            state.page = page;
            state.controller.confirm_delete = None;
            // A control pressed on the controller must not be bound by accident later.
            if state.controller.learning().is_some() {
                return super::controller::ask(state, backend::cancel_learning);
            }
        }
        Message::ThemeSelected(theme) => {
            state.config_error = state.config.set_theme(theme).err().map(|e| e.to_string());
        }
        Message::LanguageSelected(language) => {
            state.config_error = state
                .config
                .set_language(language)
                .err()
                .map(|e| e.to_string());
        }
        Message::WaveformColorsSelected(colors) => {
            state.config_error = state
                .config
                .set_waveform_colors(colors)
                .err()
                .map(|e| e.to_string());
        }
        Message::QuantizeToggled(quantize) => {
            state.config_error = state
                .config
                .set_quantize(quantize)
                .err()
                .map(|e| e.to_string());
        }
        Message::ResizeStarted(column) => {
            state.resize = Some(Resize {
                column,
                width: state.columns.widths.get(column),
                grab: None,
            });
        }
        Message::ResizeMoved(x) => {
            if let Some(resize) = &mut state.resize {
                let grab = *resize.grab.get_or_insert(x);
                state
                    .columns
                    .widths
                    .set(resize.column, resize.width + (x - grab));
            }
        }
        Message::ResizeEnded => {
            if state.resize.take().is_some() {
                // Not being able to remember the widths is not worth bothering the user about.
                if let Err(error) = state.columns.save() {
                    eprintln!("could not save the column widths: {error}");
                }
            }
        }
        Message::ColumnsMenuToggle => state.columns_menu = !state.columns_menu,
        Message::ColumnShown(column, shown) => {
            state.columns.hidden.set(column, !shown);
            // Not being able to remember the choice is not worth bothering the user about.
            if let Err(error) = state.columns.save() {
                eprintln!("could not save the hidden columns: {error}");
            }
        }
        Message::WaveformGainDragged(band, gain) => state.gain_draft = Some((band, gain)),
        Message::WaveformGainReleased => {
            if let Some((band, gain)) = state.gain_draft.take() {
                state.config_error = state
                    .config
                    .set_waveform_gain(band, gain)
                    .err()
                    .map(|e| e.to_string());
                // The waveform of the track in the player is drawn again with the new gain.
                state.waveforms.clear();
            }
        }
        Message::ResetWaveformGains => {
            state.gain_draft = None;
            state.config_error = state
                .config
                .reset_waveform_gains()
                .err()
                .map(|e| e.to_string());
            state.waveforms.clear();
        }
        Message::WaveformDelayDragged(delay) => state.delay_draft = Some(delay),
        Message::WaveformDelayReleased => {
            if let Some(delay) = state.delay_draft.take() {
                state.config_error = state
                    .config
                    .set_waveform_delay_ms(delay)
                    .err()
                    .map(|e| e.to_string());
            }
        }
        Message::ResetWaveformDelay => {
            state.delay_draft = None;
            state.config_error = state
                .config
                .set_waveform_delay_ms(0)
                .err()
                .map(|e| e.to_string());
        }
        Message::ReopenLibraryToggled(reopen) => {
            state.config_error = state
                .config
                .set_reopen_library(reopen)
                .err()
                .map(|e| e.to_string());
        }
        Message::RestorePositionToggled(restore) => {
            state.config_error = state
                .config
                .set_restore_position(restore)
                .err()
                .map(|e| e.to_string());
        }
        Message::StemsKeyEdited(text) => {
            // Saved once it is a whole key, or nothing; kept as a draft until then.
            let whole = text.trim().is_empty()
                || !matches!(
                    open_engine_api::stems_key::parse(&text),
                    Err(open_engine_api::stems_key::Problem::NotHex)
                );
            if whole {
                state.stems_key_draft = None;
                state.config_error = state
                    .config
                    .set_stems_key(&text)
                    .err()
                    .map(|e| e.to_string());
                // The stems that play are played with the new key (or not at all).
                if state.stems.on {
                    return state.send_stems();
                }
            } else {
                state.stems_key_draft = Some(text);
            }
        }
        Message::StemsKeyRemove => {
            state.stems_key_draft = None;
            state.config_error = state.config.set_stems_key("").err().map(|e| e.to_string());
            if state.stems.on {
                return state.send_stems();
            }
        }
        Message::CloseRequested(_) => return state.exit(),
        Message::ResetOverrides => {
            state.config_error = state.config.reset_overrides().err().map(|e| e.to_string());
            return state.profile_changed();
        }
        Message::ProfileSelected(path) => {
            state.config_error = state
                .config
                .select_profile(&path)
                .err()
                .map(|e| e.to_string());
            return state.profile_changed();
        }
        Message::NewProfileNameChanged(name) => state.new_profile_name = name,
        Message::CreateProfile => {
            match state.config.create_profile(&state.new_profile_name) {
                Ok(()) => {
                    state.new_profile_name.clear();
                    state.config_error = None;
                }
                Err(error) => state.config_error = Some(error.to_string()),
            }
            return state.profile_changed();
        }

        Message::BackendStarted(Ok(backend)) => {
            let controller = Task::batch([
                super::controller::start(state, &backend),
                super::dj_unit::start(state, &backend),
            ]);
            state.backend = BackendState::Ready(backend);
            if let Some((path, restore)) = state.open_when_ready.take() {
                return Task::batch([controller, state.open(path, restore)]);
            }
            return controller;
        }
        Message::BackendStarted(Err(error)) => state.backend = BackendState::Failed(error),
        Message::RetryBackend => {
            state.backend = BackendState::Starting;
            state.backend_error = None;
            return start_backend();
        }

        _ => {}
    }
    Task::none()
}
