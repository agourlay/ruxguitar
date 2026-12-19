#[cfg(test)]
mod demo;
mod loading;
mod navigation;
mod session;
#[cfg(test)]
mod tests;
mod transport;

use crate::ui::message::{Message, MixAction};
use iced::widget::operation::scroll_to;
use iced::widget::{Id, selector};
use iced::{Size, Task, Theme, theme, window};

use crate::audio::midi_player::AudioPlayer;
use crate::config::{Config, SessionState};
use crate::ui::selection_drag::SelectionDrag;
use crate::ui::selections::{TempoSelection, TrackSelection, UiScale};
use crate::ui::song_info::SongDisplayInfo;
use crate::ui::tablature::Tablature;
use crate::ui::track_overview::TrackOverview;
use crate::ui::utils::rux_theme;
use crate::{ApplicationArgs, ThemeChoice};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::Duration;
use tokio::sync::Notify;

const ICONS_FONT: &[u8] = include_bytes!("../../../resources/icons.ttf");
const WINDOW_SIZE: Size = Size::new(1150.0, 768.0);
/// How long a notice stays over the fullscreen tablature.
const NOTICE_DURATION: Duration = Duration::from_millis(1500);

pub struct RuxApplication {
    /// The open song, if any.
    pub(super) song: Option<LoadedSong>,
    pub(super) tablature_id: Id,
    pub(super) prefs: PlaybackPrefs,
    pub(super) tab_file_is_loading: bool,
    sound_font_file: Option<PathBuf>,
    /// Latest tick published by the audio callback, with its wake-up signal.
    pub(super) current_tick: Arc<AtomicU32>,
    pub(super) beat_notify: Arc<Notify>,
    config: Config,
    pub(super) error_message: Option<String>,
    pub(super) is_fullscreen: bool,
    /// What a key just changed, shown for a moment over the fullscreen
    /// tablature, which hides the overview.
    pub(super) notice: Option<String>,
    /// Counts the notices, so an expiry only clears its own.
    notice_count: u64,
    /// The theme asked for on the command line, over the desktop's tone.
    theme_choice: Option<ThemeChoice>,
    /// Built once per tone: iced asks for it on every refresh.
    theme: Theme,
    pub(super) window_size: Size,
    /// How big the whole window is drawn.
    ui_scale: UiScale,
    /// The zoom changed: bring the focused measure back into view once the
    /// tablature is laid out again.
    refocus_after_layout: bool,
    pub(super) selection_drag: SelectionDrag,
    session_restore: Option<SessionRestore>,
    /// The track asked for on the command line (numbered from 1), for the
    /// tab file opened at startup only.
    startup_track: Option<usize>,
}

/// A parsed song, with its tablature and the track it shows.
pub(super) struct LoadedSong {
    path: PathBuf,
    /// A song can still be read when the audio device fails.
    player: Option<AudioPlayer>,
    pub(super) info: SongDisplayInfo,
    pub(super) tracks: Vec<TrackSelection>,
    pub(super) track: TrackSelection,
    pub(super) tablature: Tablature,
    /// Every track's measures at a glance, under the tablature.
    pub(super) overview: TrackOverview,
}

/// A saved session waiting to be applied to the file reopened at startup.
#[derive(Debug)]
enum SessionRestore {
    /// The file is loading; the session only applies if it opens.
    OnLoad(SessionState),
    /// The file is open; the session waits for the tablature to be laid out.
    OnLayout(SessionState),
}

/// Playback preferences, kept at the app level so they survive reloading a file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PlaybackPrefs {
    pub(super) tempo: TempoSelection,
    pub(super) metronome: bool,
    pub(super) count_in: bool,
    pub(super) master_volume: f32,
}

impl RuxApplication {
    fn new(sound_font_file: Option<PathBuf>, config: Config) -> Self {
        let session = config.session().clone();
        let ui_scale = UiScale::new(session.ui_scale_percentage);
        Self {
            song: None,
            tablature_id: Id::new("tablature-outer-container"),
            prefs: PlaybackPrefs {
                tempo: TempoSelection::new(session.tempo_percentage.clamp(25, 200)),
                metronome: false,
                count_in: false,
                master_volume: session.master_volume.clamp(0.0, 1.0),
            },
            tab_file_is_loading: false,
            sound_font_file,
            current_tick: Arc::new(AtomicU32::new(0)),
            beat_notify: Arc::new(Notify::new()),
            config,
            error_message: None,
            is_fullscreen: false,
            notice: None,
            notice_count: 0,
            theme_choice: None,
            theme: rux_theme(is_dark(None, theme::Mode::None)),
            // iced opens the window scaled up: its logical size stays the same
            window_size: WINDOW_SIZE,
            ui_scale,
            refocus_after_layout: false,
            selection_drag: SelectionDrag::Idle,
            session_restore: None,
            startup_track: None,
        }
    }

    fn boot(args: &ApplicationArgs) -> (Self, Task<Message>) {
        let mut app = Self::new(args.sound_font_bank.clone(), args.local_config.clone());
        app.theme_choice = args.theme;
        app.theme = rux_theme(is_dark(app.theme_choice, theme::Mode::None));

        let init_task = if let Some(path) = &args.tab_file_path {
            app.startup_track = args.track;
            Task::done(Message::OpenFile(path.clone()))
        } else if let Some(path) = app.config.session().last_tab_file.clone() {
            if path.is_file() {
                app.session_restore = Some(SessionRestore::OnLoad(app.config.session().clone()));
                Task::done(Message::OpenFile(path))
            } else {
                Task::none()
            }
        } else {
            Task::none()
        };
        let desktop_tone = iced::system::theme().map(Message::DesktopToneChanged);
        (app, Task::batch([init_task, desktop_tone]))
    }

    /// The command line's theme, or the desktop's tone.
    fn theme(&self) -> Theme {
        self.theme.clone()
    }

    /// Show `text` for a moment over the fullscreen tablature.
    fn notify(&mut self, text: String) -> Task<Message> {
        if !self.is_fullscreen {
            return Task::none();
        }
        self.notice = Some(text);
        self.notice_count += 1;
        let count = self.notice_count;
        // built when polled: the timer needs the runtime
        Task::perform(
            async { tokio::time::sleep(NOTICE_DURATION).await },
            move |()| Message::NoticeExpired(count),
        )
    }

    /// Tell which track shows and how it sounds, when the overview that
    /// shows it is hidden.
    fn notify_track(&mut self) -> Task<Message> {
        let Some(song) = &self.song else {
            return Task::none();
        };
        let mut text = song.track.to_string();
        if let Some(player) = &song.player {
            if player.is_track_solo(song.track.index) {
                text.push_str(" \u{2022} solo");
            }
            if player.is_track_muted(song.track.index) {
                text.push_str(" \u{2022} muted");
            }
        }
        self.notify(text)
    }

    pub fn start(args: ApplicationArgs) -> iced::Result {
        let antialiasing = !args.no_antialiasing;
        iced::application(move || Self::boot(&args), Self::update, Self::view)
            .title(Self::title)
            .subscription(Self::subscription)
            .default_font(iced::Font::MONOSPACE)
            .theme(Self::theme)
            .scale_factor(|app| app.ui_scale.factor())
            .font(ICONS_FONT)
            .window_size(WINDOW_SIZE)
            .centered()
            .exit_on_close_request(false)
            .antialiasing(antialiasing)
            .run()
    }

    fn title(&self) -> String {
        match &self.song {
            Some(song) => format!("Ruxguitar - {}", song.info.file_name),
            None => String::from("Ruxguitar - untitled"),
        }
    }

    pub(super) fn player(&self) -> Option<&AudioPlayer> {
        self.song.as_ref()?.player.as_ref()
    }

    fn player_mut(&mut self) -> Option<&mut AudioPlayer> {
        self.song.as_mut()?.player.as_mut()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        Task::batch([task, self.follow_in_overview()])
    }

    /// Draw the whole window at `scale`, and lay the tablature out again
    /// for the room it now has.
    fn set_ui_scale(&mut self, scale: UiScale) -> Task<Message> {
        if scale == self.ui_scale {
            return Task::none();
        }
        // the window keeps its size on screen: no resize event tells the
        // toolbar and overview their new logical dimensions
        self.window_size = self.window_size * (self.ui_scale.factor() / scale.factor());
        self.ui_scale = scale;
        if let Some(song) = &mut self.song {
            song.overview.window_resized(self.window_size.height);
            self.refocus_after_layout = true;
        }
        self.persist_session();
        let notice = self.notify(format!("Zoom {scale}"));
        Task::batch([Task::done(Message::WindowResized), notice])
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::TrackOverviewTrack(index) => self.select_track(index, None),
            Message::NextTrack => self
                .track_step(1)
                .map_or_else(Task::none, |index| self.select_track(index, None)),
            Message::PreviousTrack => self
                .track_step(-1)
                .map_or_else(Task::none, |index| self.select_track(index, None)),
            Message::TrackOverviewMeasure(track, measure) => {
                self.select_track(track, Some(measure))
            }
            Message::TrackOverviewScrolled(viewport) => self
                .song
                .as_mut()
                .and_then(|song| song.overview.squares_scrolled(viewport))
                .map_or_else(Task::none, |(id, offset)| scroll_to(id, offset)),
            Message::TrackOverviewLabelsScrolled(viewport) => self
                .song
                .as_mut()
                .and_then(|song| song.overview.labels_scrolled(viewport))
                .map_or_else(Task::none, |(id, offset)| scroll_to(id, offset)),
            Message::OpenFileDialog => self.open_file(None),
            Message::OpenFile(path) => self.open_file(Some(path)),
            Message::FileOpened(result) => self.on_file_opened(result),
            Message::SelectionDragStart(measure, beat, at) => self.start_drag(measure, beat, at),
            Message::SelectionDragTo(measure, at) => self.drag_to(measure, at),
            Message::SelectionDragEnd => self.on_selection_drag_end(),
            Message::FocusTick(tick) => self.follow_tick(tick),
            Message::NextMeasure => self.step_measure(1),
            Message::PreviousMeasure => self.step_measure(-1),
            Message::PlayPause => self.on_play_pause(),
            Message::StopPlayer => self.stop_player(),
            Message::TrackMix(action, target) => self.track_mix(action, target),
            Message::ToggleMetronome => self.toggle_metronome(),
            Message::ToggleCountIn => self.toggle_count_in(),
            Message::WindowSized(size) => {
                self.window_size = size;
                if let Some(song) = &mut self.song {
                    song.overview.window_resized(size.height);
                }
                Task::done(Message::WindowResized)
            }
            Message::ZoomIn => self
                .ui_scale
                .larger()
                .map_or_else(Task::none, |scale| self.set_ui_scale(scale)),
            Message::ZoomOut => self
                .ui_scale
                .smaller()
                .map_or_else(Task::none, |scale| self.set_ui_scale(scale)),
            Message::ZoomReset => self.set_ui_scale(UiScale::default()),
            Message::DesktopToneChanged(tone) => {
                self.theme = rux_theme(is_dark(self.theme_choice, tone));
                Task::none()
            }
            Message::NoticeExpired(count) => {
                if count == self.notice_count {
                    self.notice = None;
                }
                Task::none()
            }
            Message::WindowResized => {
                // query tablature container size
                selector::find(self.tablature_id.clone()).then(|target| {
                    // the container can be fully clipped out of the viewport
                    // (e.g. window resized very short): skip the layout update
                    target
                        .and_then(|t| t.visible_bounds())
                        .map_or_else(Task::none, |bounds| {
                            Task::done(Message::TablatureResized(bounds.size()))
                        })
                })
            }
            Message::TablatureResized(size) => self.layout_tablature(size),
            Message::TempoSelected(tempo) => self.set_tempo(tempo),
            Message::IncreaseTempo => self.adjust_tempo(self.prefs.tempo.faster()),
            Message::DecreaseTempo => self.adjust_tempo(self.prefs.tempo.slower()),
            Message::ToggleFullscreen => {
                self.is_fullscreen = !self.is_fullscreen;
                self.notice = None;
                if !self.is_fullscreen
                    && let Some(song) = &mut self.song
                {
                    // shown again, the overview starts scrolled back: follow
                    // the focused measure once it reports its view
                    song.overview.reset_view(song.track.index);
                }
                let mode = if self.is_fullscreen {
                    window::Mode::Fullscreen
                } else {
                    window::Mode::Windowed
                };
                window::latest().and_then(move |id| window::set_mode(id, mode))
            }
            Message::MasterVolumeChanged(volume) => self.set_volume(volume),
            Message::CloseRequested => {
                self.persist_session();
                iced::exit()
            }
            Message::CloseTab => self.close_tab(),
            Message::ClearError => {
                self.error_message = None;
                Task::none()
            }
            Message::ReportError(error) => {
                log::warn!("{error}");
                self.error_message = Some(error);
                Task::none()
            }
        }
    }
}

/// Whether to run on the dark tone.
///
/// An explicit choice always wins, then the desktop's tone - except on
/// Linux, where winit often reports none: the dark tab stays the default
/// there, and the light one elsewhere, as iced would pick.
fn is_dark(choice: Option<ThemeChoice>, desktop_tone: theme::Mode) -> bool {
    match (choice, desktop_tone) {
        (Some(ThemeChoice::Dark), _) | (None, theme::Mode::Dark) => true,
        (Some(ThemeChoice::Light), _) | (None, theme::Mode::Light) => false,
        (None, theme::Mode::None) => cfg!(target_os = "linux"),
    }
}
