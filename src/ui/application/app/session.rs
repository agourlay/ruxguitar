//! Persist a session and restore it once the score has a viewport.
use super::{LoadedSong, Message, RuxApplication, SessionRestore, TempoSelection};
use crate::config::SessionState;
use iced::Task;
use iced::widget::operation::scroll_to;

impl SessionRestore {
    /// Take the session waiting for its file to load, leaving any other.
    pub(super) fn take_on_load(slot: &mut Option<Self>) -> Option<SessionState> {
        match slot.take_if(|restore| matches!(restore, Self::OnLoad(_))) {
            Some(Self::OnLoad(session)) => Some(session),
            _ => None,
        }
    }

    /// Take the session waiting for the layout, leaving any other: a
    /// layout pass that runs while the file still loads must not drop it.
    pub(super) fn take_on_layout(slot: &mut Option<Self>) -> Option<SessionState> {
        match slot.take_if(|restore| matches!(restore, Self::OnLayout(_))) {
            Some(Self::OnLayout(session)) => Some(session),
            _ => None,
        }
    }
}

impl RuxApplication {
    pub(super) fn persist_session(&mut self) {
        if self.session_restore.is_some() {
            // The tablature does not yet reflect the saved cursor and selection.
            return;
        }
        let (measure_index, beat_index, selection_start, selection_end) =
            if let Some(LoadedSong { tablature, .. }) = &self.song {
                let selection = tablature.selection_range();
                (
                    tablature.focused_measure(),
                    tablature.focused_beat(),
                    selection.map(|(start, _)| start),
                    selection.map(|(_, end)| end),
                )
            } else {
                (
                    self.config.session().measure_index,
                    self.config.session().beat_index,
                    self.config.session().selection_start,
                    self.config.session().selection_end,
                )
            };

        let session = SessionState {
            last_tab_file: self.song.as_ref().map(|song| song.path.clone()),
            track_index: self.song.as_ref().map_or(0, |song| song.track.index),
            tempo_percentage: self.prefs.tempo.percentage,
            master_volume: self.prefs.master_volume,
            measure_index,
            beat_index,
            selection_start,
            selection_end,
            ui_scale_percentage: self.ui_scale.percentage,
        };
        log::debug!(
            "Session saved (tab={:?}, track={}, measure={})",
            session.last_tab_file,
            session.track_index,
            session.measure_index
        );
        if let Err(err) = self.config.set_session(session) {
            log::warn!("Failed to save session: {err}");
        }
    }

    pub(super) fn apply_session_restore(&mut self, session: &SessionState) -> Task<Message> {
        let Some(song) = &mut self.song else {
            return Task::none();
        };

        let track_count = song.tracks.len();
        if track_count == 0 {
            return Task::none();
        }
        let track = session.track_index.min(track_count - 1);
        if track != song.track.index {
            song.track = song.tracks[track].clone();
            song.tablature.update_track(track);
        }
        let tablature = &mut song.tablature;

        let tempo = session.tempo_percentage.clamp(25, 200);
        self.prefs.tempo = TempoSelection::new(tempo);

        let volume = session.master_volume.clamp(0.0, 1.0);
        self.prefs.master_volume = volume;

        let measure_count = tablature.measure_count();
        if measure_count == 0 {
            return Task::none();
        }
        let measure = session.measure_index.min(measure_count - 1);
        if let Some(player) = &song.player {
            player.set_tempo_percentage(tempo);
            player.set_master_volume(volume);
        }

        match (session.selection_start, session.selection_end) {
            (Some(start), Some(end)) => {
                let lo = start.min(end).min(measure_count - 1);
                let hi = start.max(end).min(measure_count - 1);
                tablature.restore_selection(lo, hi);
            }
            _ => tablature.clear_selection(),
        }

        let follow_track = song
            .overview
            .follow_track(track)
            .map_or_else(Task::none, |(id, offset)| scroll_to(id, offset));
        let scroll_task = self.seek_to(measure, Some(session.beat_index));
        Task::batch([scroll_task, follow_track])
    }
}
