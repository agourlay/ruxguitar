//! User seeks move the player. Following the audio cursor only moves the view.
use super::{
    AudioPlayer, LoadedSong, Message, RuxApplication, SelectionDrag, SessionRestore, Tablature,
};
use crate::ui::selection_drag::DragRelease;
use crate::ui::track_overview::PLAYING_MARGIN;
use iced::widget::{operation::scroll_to, scrollable::AbsoluteOffset};
use iced::{Point, Size, Task};

fn follow_page(tablature: &mut Tablature) -> Task<Message> {
    let focused = tablature.focused_measure();
    tablature
        .page_scroll_offset(focused)
        .map_or_else(Task::none, |y| {
            scroll_to(tablature.scroll_id.clone(), AbsoluteOffset { x: 0.0, y })
        })
}

impl RuxApplication {
    pub(super) fn seek_to(&mut self, measure: usize, beat: Option<usize>) -> Task<Message> {
        let Some(song) = &mut self.song else {
            return Task::none();
        };
        let tab = &mut song.tablature;
        if measure >= tab.measure_count() {
            return Task::none();
        }
        match beat {
            Some(column) => tab.focus_on_measure_beat(measure, column),
            None => tab.focus_on_measure(measure),
        }
        if let Some(player) = &song.player {
            player.seek_to(tab.playback_tick());
        }
        let task = follow_page(tab);
        self.persist_session();
        task
    }

    pub(super) fn step_measure(&mut self, step: isize) -> Task<Message> {
        let target = self
            .song
            .as_ref()
            .and_then(|song| song.tablature.focused_measure().checked_add_signed(step));
        target.map_or_else(Task::none, |measure| self.seek_to(measure, None))
    }

    pub(super) fn follow_tick(&mut self, tick: u32) -> Task<Message> {
        let Some(song) = &mut self.song else {
            return Task::none();
        };
        if song.player.as_ref().is_some_and(AudioPlayer::is_finished) {
            return Task::done(Message::StopPlayer);
        }
        song.tablature.focus_on_tick(tick);
        let failure = song
            .player
            .as_mut()
            .and_then(AudioPlayer::handle_stream_failure);
        let follow = follow_page(&mut song.tablature);
        let Some(failure) = failure else {
            return follow;
        };
        self.persist_session();
        let error = Message::ReportError(format!("Playback stopped: {failure}"));
        Task::batch([follow, Task::done(error)])
    }

    /// The press on the tablature was released: settle the selection, the
    /// loop and the focus.
    pub(super) fn on_selection_drag_end(&mut self) -> Task<Message> {
        let Some(DragRelease { moved, focus_beat }) = self.selection_drag.release() else {
            return Task::none();
        };
        if let Some(LoadedSong { tablature, .. }) = &mut self.song {
            tablature.set_pointer_drag_active(false);
            if !moved {
                tablature.clear_selection();
            }
        }
        // keep a running loop in step with the selection
        let loop_start = self.sync_measure_loop();
        let Some(LoadedSong { tablature, .. }) = &self.song else {
            return Task::none();
        };
        // a new loop starts playing from its first measure
        let (measure_id, beat_id) = match (loop_start, tablature.selection_range()) {
            (Some(first_measure), _) => (first_measure, None),
            (None, Some((start, _))) => (start, None),
            (None, None) => (tablature.selection_anchor(), Some(focus_beat)),
        };
        self.seek_to(measure_id, beat_id)
    }

    /// Scroll the overview to the focused measure when it moved out of view.
    pub(super) fn follow_in_overview(&mut self) -> Task<Message> {
        let Some(song) = &mut self.song else {
            return Task::none();
        };
        let is_playing = song.player.as_ref().is_some_and(AudioPlayer::is_playing);
        let margin = if is_playing { PLAYING_MARGIN } else { 0 };
        song.overview
            .follow(song.tablature.focused_measure(), margin)
            .map_or_else(Task::none, |(id, offset)| scroll_to(id, offset))
    }

    /// Switch tracks at the same musical position unless a square in the
    /// overview explicitly requested a different measure.
    pub(super) fn select_track(&mut self, index: usize, measure: Option<usize>) -> Task<Message> {
        let Some(song) = &mut self.song else {
            return Task::none();
        };
        if index == song.track.index {
            return match measure {
                Some(measure) => self.seek_to(measure, None),
                None => self.notify_track(),
            };
        }
        let Some(selection) = song.tracks.get(index).cloned() else {
            return Task::none();
        };
        song.tablature.update_track(index);
        song.track = selection;
        let follow = song.overview.follow_track(index);
        let scroll = if let Some(measure) = measure {
            self.seek_to(measure, None)
        } else if song.tablature.measure_count() > 0 {
            let y = song.tablature.turn_to_focused_page();
            let id = song.tablature.scroll_id.clone();
            self.persist_session();
            scroll_to(id, AbsoluteOffset { x: 0.0, y })
        } else {
            Task::none()
        };
        Task::batch([
            scroll,
            follow.map_or_else(Task::none, |(id, offset)| scroll_to(id, offset)),
            self.notify_track(),
        ])
    }

    /// The track `step` away from the current one, if any.
    pub(super) fn track_step(&self, step: isize) -> Option<usize> {
        let song = self.song.as_ref()?;
        song.track
            .index
            .checked_add_signed(step)
            .filter(|&index| index < song.tracks.len())
    }

    pub(super) fn start_drag(
        &mut self,
        measure_id: usize,
        beat_id: usize,
        press_position: Point,
    ) -> Task<Message> {
        self.selection_drag = SelectionDrag::press(press_position, beat_id);
        if let Some(LoadedSong { tablature, .. }) = &mut self.song {
            tablature.set_pointer_drag_active(true);
            tablature.begin_selection_drag(measure_id);
        }
        Task::none()
    }

    pub(super) fn drag_to(&mut self, measure_id: usize, cursor_position: Point) -> Task<Message> {
        if self.selection_drag.move_to(cursor_position)
            && let Some(LoadedSong { tablature, .. }) = &mut self.song
        {
            tablature.extend_selection_drag(measure_id);
        }
        Task::none()
    }

    pub(super) fn layout_tablature(&mut self, tablature_container_size: Size) -> Task<Message> {
        if let Some(LoadedSong { tablature, .. }) = &mut self.song {
            tablature.update_container_size(
                tablature_container_size.width,
                tablature_container_size.height,
            );
        }
        if tablature_container_size.width > 0.0
            && let Some(session) = SessionRestore::take_on_layout(&mut self.session_restore)
        {
            // the restore scrolls to its own measure
            self.refocus_after_layout = false;
            return self.apply_session_restore(&session);
        }
        if std::mem::take(&mut self.refocus_after_layout)
            && let Some(LoadedSong { tablature, .. }) = &mut self.song
        {
            let y = tablature.turn_to_focused_page();
            let scroll_id = tablature.scroll_id.clone();
            return scroll_to(scroll_id, AbsoluteOffset { x: 0.0, y });
        }
        Task::none()
    }
}
