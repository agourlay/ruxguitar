use super::picker::{FilePickerError, TabFile};
use super::selections::TempoSelection;
use iced::widget::scrollable::Viewport;
use iced::{Point, Size, theme};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy)]
pub enum MixAction {
    Solo,
    Mute,
}

#[derive(Debug, Clone)]
pub enum Message {
    OpenFileDialog,
    OpenFile(PathBuf),
    FileOpened(Result<TabFile, FilePickerError>),
    /// A track was picked, by its label in the overview or its number key.
    TrackOverviewTrack(usize),
    /// A square was pressed in the overview: its track and measure.
    TrackOverviewMeasure(usize, usize),
    TrackOverviewScrolled(Viewport),
    TrackOverviewLabelsScrolled(Viewport),
    SelectionDragStart(usize, usize, Point),
    SelectionDragTo(usize, Point),
    SelectionDragEnd,
    FocusTick(u32),
    NextMeasure,
    PreviousMeasure,
    NextTrack,
    PreviousTrack,
    PlayPause,
    StopPlayer,
    /// Target the selected track when invoked from the keyboard.
    TrackMix(MixAction, Option<usize>),
    ToggleMetronome,
    ToggleCountIn,
    /// The window took a new size.
    WindowSized(Size),
    /// The layout changed: measure the tablature again.
    WindowResized,
    TablatureResized(Size),
    /// The desktop switched between its light and dark tones.
    DesktopToneChanged(theme::Mode),
    /// The notice with this count has been shown long enough.
    NoticeExpired(u64),
    TempoSelected(TempoSelection),
    IncreaseTempo,
    DecreaseTempo,
    ClearError,
    ReportError(String),
    /// Toggle fullscreen, which also hides the controls and status bar.
    ToggleFullscreen,
    /// Master volume slider, in `0.0..=1.0`.
    MasterVolumeChanged(f32),
    /// The window is closing: save the session, then exit.
    CloseRequested,
    /// Close the tab, back to the start screen, where the next launch opens too.
    CloseTab,
    /// Draw the whole window one step bigger.
    ZoomIn,
    /// Draw the whole window one step smaller.
    ZoomOut,
    /// Draw the whole window at its normal size.
    ZoomReset,
}
