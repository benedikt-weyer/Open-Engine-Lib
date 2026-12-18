//! The cue pads and the cue editor.

use crate::*;

pub(crate) fn handle(state: &mut State, message: Message) -> Task<Message> {
    // What the cue menu offers closes it. (A menu left open while another track started
    // would be about a pad of that one: its choice is dropped.)
    if matches!(
        message,
        Message::CueJump(_)
            | Message::CueToPlayhead(_)
            | Message::CueEditorOpen
            | Message::CueRemove(_)
            | Message::CueMenuClose
    ) && let Some(menu) = state.cue_menu.take()
        && Some(menu.track) != state.playing_id()
    {
        return Task::none();
    }
    match message {
        Message::CueMenuClose => {}
        Message::CueMenuOpen { slot, at } => {
            if let Some(track) = state.playing_id()
                && let Some(cue) = state
                    .cues
                    .get(track)
                    .and_then(|cues| cues.iter().find(|cue| cue.slot == slot))
            {
                let title = if cue.label.is_empty() {
                    (slot + 1).to_string()
                } else {
                    format!("{} {}", slot + 1, cue.label)
                };
                state.cue_menu = Some(cue_menu::Menu {
                    track,
                    slot,
                    title,
                    at,
                });
            }
        }
        Message::CueJump(slot) => {
            let position = state
                .playing_id()
                .and_then(|id| state.cues.get(id))
                .and_then(|cues| cues.iter().find(|cue| cue.slot == slot))
                .map(|cue| cue.position);
            if let Some(position) = position {
                return handle(state, Message::SeekTo(position as f32));
            }
        }
        // The databases are being cloned: a cue set now might miss the clone. And one
        // change is written at a time.
        Message::CueAdd(_)
        | Message::CueRemove(_)
        | Message::CueEditorSave
        | Message::CueToPlayhead(_)
        | Message::CueDragStart { .. }
            if state.locked() || state.cues_busy => {}
        Message::CueDragStart { slot, lead } => {
            if let Some(track) = state.playing_id()
                && let Some(cue) = state
                    .cues
                    .get(track)
                    .and_then(|cues| cues.iter().find(|cue| cue.slot == slot))
            {
                state.cue_drag = Some(cues::Dragged {
                    track,
                    slot,
                    from: cue.position,
                    position: cue.position,
                    lead,
                });
            }
        }
        Message::CueDragTo(seconds) => {
            let duration = state.playing_duration().unwrap_or(f64::INFINITY);
            let position = state.quantized(seconds.clamp(0.0, duration));
            if let Some(drag) = &mut state.cue_drag {
                drag.position = position;
            }
        }
        Message::CueDragEnd => {
            if let Some(drag) = state.cue_drag.take()
                && drag.position != drag.from
                && state.playing_id() == Some(drag.track)
                && !state.locked()
                && !state.cues_busy
                && let Some(moved) = state
                    .cues
                    .get(drag.track)
                    .and_then(|cues| cues::moved(cues, drag.slot, drag.position))
            {
                // Shown where it was let go while it is saved (taken back if that fails).
                state
                    .cues
                    .set(state.cues.generation(), drag.track, moved.clone());
                return state.save_cues(drag.track, moved);
            }
        }
        Message::CueToPlayhead(slot) => {
            let position = state.quantized(state.playhead());
            if let Some(id) = state.playing_id()
                && let Some(moved) = state
                    .cues
                    .get(id)
                    .and_then(|cues| cues::moved(cues, slot, position))
            {
                return state.save_cues(id, moved);
            }
        }
        Message::CueEditorOpen if state.locked() || state.window_open() => {}
        Message::CueAdd(slot) => {
            if let Some(id) = state.playing_id()
                && let Some(cues) = state.cues.get(id)
                && slot < cues::SLOTS
                && cues.iter().all(|cue| cue.slot != slot)
            {
                let cues = cues::with(cues, Cue::new(slot, state.quantized(state.playhead())));
                return state.save_cues(id, cues);
            }
        }
        Message::CueRemove(slot) => {
            if let Some(id) = state.playing_id()
                && let Some(cues) = state.cues.get(id)
                && cues.iter().any(|cue| cue.slot == slot)
            {
                let cues = cues::without(cues, slot);
                return state.save_cues(id, cues);
            }
        }
        Message::CueEditorOpen => {
            if let Some(id) = state.playing_id()
                && let Some(cues) = state.cues.get(id)
                && let LibraryState::Open(browser) = &state.library
                && let Some(track) = browser.library.track_by_id(id)
            {
                state.cue_editor = Some(cue_editor::Editor::new(id, &track.title, cues));
            }
        }
        Message::CueEditor(event) => {
            let playhead = state.quantized(state.playhead());
            if let cue_editor::Event::Go(slot) = &event {
                let position = state
                    .cue_editor
                    .as_ref()
                    .and_then(|editor| editor.position_of(*slot));
                if let Some(position) = position {
                    return handle(state, Message::SeekTo(position as f32));
                }
            } else if let Some(editor) = state.cue_editor.as_mut().filter(|editor| !editor.busy) {
                editor.update(event, playhead);
            }
        }
        Message::CueEditorSave => {
            let strings = state.config.effective().language.strings();
            let Some(editor) = state.cue_editor.as_mut().filter(|editor| !editor.busy) else {
                return Task::none();
            };
            match editor.cues() {
                Err(bad) => {
                    editor.error = Some(fill(
                        &strings.cue_bad_position,
                        &[("number", &(bad.slot + 1)), ("text", &bad.text)],
                    ));
                }
                Ok(cues) => {
                    let track = editor.track;
                    editor.busy = true;
                    return state.save_cues(track, cues);
                }
            }
        }
        Message::CueEditorCancel => {
            if state.cue_editor.as_ref().is_some_and(|editor| !editor.busy) {
                state.cue_editor = None;
            }
        }
        Message::CuesLoaded(generation, id, result) => match result {
            Ok(cues) => state.cues.set(generation, id, cues),
            Err(error) => {
                // Not asked again (that would be a request after every message), so there
                // are no pads for this track.
                state.backend_error = Some(error);
            }
        },
        Message::CuesEdited {
            generation,
            track,
            result,
        } => {
            state.cues_busy = false;
            match result {
                Ok(cues) => {
                    state.backend_error = None;
                    // (An answer about another library's track means nothing here.)
                    if generation == state.cues.generation() {
                        if let LibraryState::Open(browser) = &mut state.library {
                            browser.set_cue_count(track, cues.len() as u32);
                        }
                        state.cues.set(generation, track, cues);
                    }
                    if state
                        .cue_editor
                        .as_ref()
                        .is_some_and(|editor| editor.track == track)
                    {
                        state.cue_editor = None;
                    }
                }
                Err(error) => match &mut state.cue_editor {
                    Some(editor) => {
                        let strings = state.config.effective().language.strings();
                        editor.busy = false;
                        editor.error = Some(fill(&strings.cue_failed, &[("error", &error)]));
                    }
                    None => {
                        // A cue dragged was shown where it was let go: ask again for
                        // what the backend has.
                        state.cues.release(track);
                        state.backend_error = Some(error);
                    }
                },
            }
        }
        _ => {}
    }
    Task::none()
}
