//! Build the replacement song before releasing the current one.
use super::{
    AudioPlayer, LoadedSong, Message, RuxApplication, SessionRestore, SongDisplayInfo, Tablature,
    TempoSelection, TrackOverview, TrackSelection,
};
use crate::audio::playback_order::PlaybackTimeline;
use crate::parser::parse_gp_data;
use crate::ui::picker::{FilePickerError, TabFile, load_file, open_file_dialog};
use crate::ui::selection_drag::SelectionDrag;
use iced::Task;
use iced::widget::{Id, operation::scroll_to, scrollable::AbsoluteOffset};
use std::path::PathBuf;
use std::rc::Rc;

/// The track a song opens on, as an index: the one asked for on the command
/// line (numbered from 1) when the song has it, else the first, with the
/// error to show.
pub(super) fn opening_track(
    requested: Option<usize>,
    track_count: usize,
) -> (usize, Option<String>) {
    match requested {
        Some(number) if (1..=track_count).contains(&number) => (number - 1, None),
        Some(number) => (
            0,
            Some(format!(
                "Track {number} not found: the song has {track_count} track{}",
                if track_count == 1 { "" } else { "s" }
            )),
        ),
        None => (0, None),
    }
}

impl RuxApplication {
    pub(super) fn open_file(&mut self, path: Option<PathBuf>) -> Task<Message> {
        if self.tab_file_is_loading {
            return Task::none();
        }
        self.tab_file_is_loading = true;
        match path {
            Some(path) => Task::perform(load_file(path), Message::FileOpened),
            None => Task::perform(
                open_file_dialog(self.config.get_tabs_folder()),
                Message::FileOpened,
            ),
        }
    }

    pub(super) fn close_tab(&mut self) -> Task<Message> {
        if self.tab_file_is_loading || self.song.is_none() {
            return Task::none();
        }
        if let Some(player) = self.player_mut() {
            player.stop();
        }
        self.song = None;
        self.session_restore = None;
        self.selection_drag = SelectionDrag::Idle;
        self.notice = None;
        self.persist_session();
        Task::none()
    }

    /// A file was read: parse it, show it and get it ready to play.
    pub(super) fn on_file_opened(
        &mut self,
        result: Result<TabFile, FilePickerError>,
    ) -> Task<Message> {
        self.tab_file_is_loading = false;
        // a startup restore, like a track asked for on the command line,
        // only applies to the file opened at startup, whether or not that
        // load succeeds
        let restore_session = SessionRestore::take_on_load(&mut self.session_restore);
        let startup_track = self.startup_track.take();
        let TabFile { contents, path } = match result {
            Ok(file) => file,
            Err(FilePickerError::DialogClosed) => return Task::none(),
            Err(err) => {
                return Task::done(Message::ReportError(format!("Failed to open file: {err}")));
            }
        };
        let song = match parse_gp_data(&contents) {
            Ok(song) => song,
            Err(err) => {
                return Task::done(Message::ReportError(format!(
                    "Failed to open GP file: {err}"
                )));
            }
        };
        let track_selections = TrackSelection::all_of(&song);
        if track_selections.is_empty() {
            return Task::done(Message::ReportError(
                "No tracks found in GP file".to_string(),
            ));
        }
        let file_name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let parent_folder = path.parent().and_then(|folder| folder.canonicalize().ok());
        let info = SongDisplayInfo::new(&song, file_name);
        // the first track, unless the command line asked for another
        let (default_track, track_error) = opening_track(startup_track, track_selections.len());
        let track = track_selections[default_track].clone();
        // share song ownership with tablature and player
        let song_rc = Rc::new(song);
        let timeline = Rc::new(PlaybackTimeline::new(&song_rc.measure_headers));
        let mut prefs = self.prefs;
        if restore_session.is_none() {
            prefs.tempo = TempoSelection::default();
        }
        let (audio_player, audio_error) = match AudioPlayer::new(
            &song_rc,
            prefs.tempo.percentage,
            self.sound_font_file.clone(),
            self.current_tick.clone(),
            self.beat_notify.clone(),
            timeline.clone(),
        ) {
            Ok(player) => {
                prefs.apply_to(&player);
                (Some(player), Task::none())
            }
            Err(err) => {
                let error = Task::done(Message::ReportError(format!(
                    "Failed to initialize audio: {err}"
                )));
                if self.player().is_some() {
                    return error;
                }
                // Without a working player, the new tablature can still be read.
                (None, error)
            }
        };
        if let Err(err) = self.config.set_tabs_folder(parent_folder) {
            return Task::done(Message::ReportError(format!(
                "Failed to set tabs folder: {err}"
            )));
        }
        if let Some(player) = self.player_mut() {
            player.stop();
        }
        self.selection_drag = SelectionDrag::Idle;
        self.notice = None;
        self.prefs = prefs;
        self.session_restore = restore_session.map(SessionRestore::OnLayout);
        let tablature_scroll_id = Id::new("tablature-scroll-elements");
        let tablature = Tablature::new(
            song_rc.clone(),
            default_track,
            tablature_scroll_id.clone(),
            timeline,
        );
        let mut overview = TrackOverview::new(&song_rc, self.window_size.height);
        // its view is not known yet: the row shows once it is
        let _ = overview.follow_track(default_track);
        self.song = Some(LoadedSong {
            path,
            player: audio_player,
            info,
            tracks: track_selections,
            track,
            tablature,
            overview,
        });
        self.persist_session();
        Task::batch([
            audio_error,
            scroll_to(tablature_scroll_id, AbsoluteOffset::<f32>::default()),
            Task::done(Message::WindowResized),
            track_error.map_or_else(Task::none, |error| Task::done(Message::ReportError(error))),
        ])
    }
}
