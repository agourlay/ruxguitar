//! Playback preferences, transport controls and track mixing.
use super::{AudioPlayer, Message, MixAction, PlaybackPrefs, RuxApplication, TempoSelection};
use iced::Task;
use iced::widget::{operation::scroll_to, scrollable::AbsoluteOffset};

impl PlaybackPrefs {
    pub(super) fn apply_to(&self, audio_player: &AudioPlayer) {
        audio_player.set_metronome(self.metronome);
        audio_player.set_count_in(self.count_in);
        audio_player.set_master_volume(self.master_volume);
    }
}

impl RuxApplication {
    /// Loop the selected measures, or play through when nothing is selected.
    /// Returns the measure each pass of the loop starts on.
    pub(super) fn sync_measure_loop(&self) -> Option<usize> {
        let song = self.song.as_ref()?;
        let audio_player = song.player.as_ref()?;
        if let Some((start, end)) = song.tablature.selection_range() {
            audio_player.set_measure_loop(start, end)
        } else {
            audio_player.clear_measure_loop();
            None
        }
    }

    pub(super) fn on_play_pause(&mut self) -> Task<Message> {
        if self.tab_file_is_loading {
            return Task::none();
        }
        let was_playing = self.player().is_some_and(AudioPlayer::is_playing);
        let mut scroll_task = Task::none();
        if !was_playing {
            let loop_start = self.sync_measure_loop();
            // resume in place inside the loop, otherwise jump to its start
            let outside_loop = self.song.as_ref().and_then(|song| {
                let tablature = &song.tablature;
                let (_, end) = tablature.selection_range()?;
                let start = loop_start?;
                let focused = tablature.focused_measure();
                (focused < start || focused > end).then_some(start)
            });
            if let Some(start) = outside_loop {
                scroll_task = self.seek_to(start, None);
            }
        }
        if let Some(audio_player) = self.player_mut() {
            if let Err(err) = audio_player.toggle_play() {
                return Task::done(Message::ReportError(err));
            }
            if was_playing {
                self.persist_session();
            }
        }
        // Hack to make sure the tablature is aware of its size
        Task::batch([scroll_task, Task::done(Message::WindowResized)])
    }

    pub(super) fn stop_player(&mut self) -> Task<Message> {
        if self.player().is_none() {
            return Task::none();
        }
        self.persist_session();
        let Some(song) = &mut self.song else {
            return Task::none();
        };
        if let Some(player) = &mut song.player {
            player.stop();
        }
        song.tablature.focus_on_measure(0);
        scroll_to(
            song.tablature.scroll_id.clone(),
            AbsoluteOffset::<f32>::default(),
        )
    }

    pub(super) fn track_mix(&mut self, action: MixAction, target: Option<usize>) -> Task<Message> {
        let Some(song) = &self.song else {
            return Task::none();
        };
        let index = target.unwrap_or(song.track.index);
        if let Some(player) = &song.player {
            match action {
                MixAction::Solo => player.toggle_track_solo(index),
                MixAction::Mute => player.toggle_track_mute(index),
            }
        }
        if target.is_none() {
            self.notify_track()
        } else {
            Task::none()
        }
    }

    pub(super) fn adjust_tempo(&self, next: Option<TempoSelection>) -> Task<Message> {
        if self.tab_file_is_loading {
            return Task::none();
        }
        next.map_or_else(Task::none, |tempo| {
            Task::done(Message::TempoSelected(tempo))
        })
    }
    pub(super) fn toggle_metronome(&mut self) -> Task<Message> {
        self.prefs.metronome = !self.prefs.metronome;
        if let Some(audio_player) = self.player() {
            audio_player.set_metronome(self.prefs.metronome);
        }
        Task::none()
    }

    pub(super) fn toggle_count_in(&mut self) -> Task<Message> {
        self.prefs.count_in = !self.prefs.count_in;
        if let Some(audio_player) = self.player() {
            audio_player.set_count_in(self.prefs.count_in);
        }
        Task::none()
    }

    pub(super) fn set_tempo(&mut self, tempo: TempoSelection) -> Task<Message> {
        if let Some(audio_player) = self.player() {
            audio_player.set_tempo_percentage(tempo.percentage);
        }
        self.prefs.tempo = tempo;
        self.persist_session();
        Task::none()
    }

    pub(super) fn set_volume(&mut self, volume: f32) -> Task<Message> {
        let volume = volume.clamp(0.0, 1.0);
        self.prefs.master_volume = volume;
        if let Some(audio_player) = self.player() {
            audio_player.set_master_volume(volume);
        }
        self.persist_session();
        Task::none()
    }
}
