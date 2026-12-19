//! The application layout: control bar, tablature and status bar.

use iced::advanced::text::Shaping::Auto;
use iced::widget::space::horizontal;
use iced::widget::{Text, column, container, pick_list, row, rule, slider, stack, text};
use iced::{Alignment, Border, Element, Length, Theme};

use crate::audio::midi_player::AudioPlayer;
use crate::parser::song_parser::{MeasureHeader, QUARTER_TIME};
use crate::ui::icons::{
    close_icon, count_in_icon, metronome_icon, open_icon, pause_icon, play_icon, stop_icon,
};
use crate::ui::selections::TempoSelection;
use crate::ui::song_info::SongDisplayInfo;
use crate::ui::track_overview::TrackSound;
use crate::ui::utils::{
    TablatureColors, action_gated, action_toggle, modal, untitled_text_table_box,
};

use super::app::{Message, RuxApplication};

/// Vertical space between the control bar, tablature and status bar.
const SECTION_SPACING: f32 = 20.0;
/// Below this width the transport and playback settings need separate rows.
const TWO_ROWS: f32 = 960.0;
/// Leave room for the slider and toggles even at 300% zoom.
const SHORT_LABELS: f32 = 520.0;

impl RuxApplication {
    pub(super) fn view(&self) -> Element<'_, Message> {
        let tablature_view = self.song.as_ref().map_or_else(
            || {
                let open = (!self.tab_file_is_loading).then_some(Message::OpenFileDialog);
                untitled_text_table_box(open).into()
            },
            |song| song.tablature.view(),
        );
        let tablature = container(tablature_view).id(self.tablature_id.clone());

        let base: Element<Message> = if self.is_fullscreen {
            // the overview is hidden: a key's effect on the track shows here
            let notice = self.notice.as_ref().map(|notice| {
                container(
                    container(text(notice).size(16).shaping(Auto))
                        .padding([6, 12])
                        .style(container::rounded_box),
                )
                .align_right(Length::Fill)
                .padding(10)
            });
            column![stack![tablature].push(notice)]
                .spacing(SECTION_SPACING)
                .padding(10)
                .into()
        } else {
            let overview = self.song.as_ref().map(|song| {
                song.overview.view(
                    song.track.index,
                    song.tablature.focused_measure(),
                    song.tablature.selection_range(),
                    self.track_sounds(song.tracks.len()),
                )
            });
            let compact = self.window_size.width < TWO_ROWS || self.window_size.height < 500.0;
            let show_status = self.window_size.height >= 350.0;
            column![self.control_bar(), tablature]
                .push(overview)
                .push(show_status.then(|| rule::horizontal(1)))
                .push(show_status.then(|| self.status_bar(compact)))
                .spacing(if compact { 6.0 } else { SECTION_SPACING })
                .padding(if compact { 6 } else { 10 })
                .into()
        };

        // add error modal if any
        if let Some(error_message) = &self.error_message {
            let error_view = text(error_message).size(20);
            modal(base, error_view, Message::ClearError)
        } else {
            base
        }
    }

    /// Each track's solo and mute, and whether it will be heard.
    fn track_sounds(&self, tracks: usize) -> Vec<TrackSound> {
        (0..tracks)
            .map(|track| {
                self.audio_player
                    .as_ref()
                    .map_or_else(TrackSound::default, |player| TrackSound {
                        solo: player.is_track_solo(track),
                        muted: player.is_track_muted(track),
                        audible: player.is_track_audible(track),
                    })
            })
            .collect()
    }

    /// The bar above the tablature: open, transport and playback settings.
    fn control_bar(&self) -> Element<'_, Message> {
        let open_file = action_gated(
            open_icon(),
            "Open file",
            (!self.tab_file_is_loading).then_some(Message::OpenFileDialog),
            false,
        );
        let close_tab = self
            .song
            .is_some()
            .then(|| action_gated(close_icon(), "Close tab", Some(Message::CloseTab), false));
        let files = row![open_file].push(close_tab).spacing(10);
        let two_rows = self.song.is_some() && self.window_size.width < TWO_ROWS;
        let transport = row![files, horizontal(), self.transport_controls()]
            .spacing(10)
            .align_y(Alignment::Center);
        let controls: Element<Message> = if two_rows {
            column![transport, self.playback_settings()]
                .spacing(6)
                .into()
        } else {
            transport
                .push(horizontal())
                .push(self.playback_settings())
                .into()
        };

        container(controls)
            .padding(if two_rows { 6 } else { 10 })
            .style(|theme: &Theme| container::Style {
                // a muted border that reads on either theme tone
                border: Border::default()
                    .color(TablatureColors::of(theme).string_line)
                    .width(1),
                ..Default::default()
            })
            .into()
    }

    /// Play/pause, stop and where playback stands, once a song can play.
    fn transport_controls(&self) -> Element<'_, Message> {
        let Some(audio_player) = &self.audio_player else {
            return row![horizontal()].into();
        };
        let (icon, message) = if audio_player.is_playing() {
            (pause_icon(), "Pause")
        } else {
            (play_icon(), "Play")
        };
        let play_button = action_gated(icon, message, Some(Message::PlayPause), true);
        let stop_button = action_gated(stop_icon(), "Stop", Some(Message::StopPlayer), false);
        let counter = self
            .song
            .as_ref()
            .map(|song| {
                let tablature = &song.tablature;
                if self.window_size.width < SHORT_LABELS {
                    return format!(
                        "{}/{}",
                        tablature.focused_measure() + 1,
                        tablature.measure_count()
                    );
                }
                position_label(
                    &tablature.song.measure_headers,
                    tablature.focused_measure(),
                    tablature.measure_count(),
                )
            })
            .unwrap_or_default();
        row![play_button, stop_button]
            .push((self.window_size.width >= 340.0).then(|| text(counter).size(14)))
            .spacing(10)
            .align_y(Alignment::Center)
            .into()
    }

    /// Tempo, volume, metronome and count-in, once a song is open.
    fn playback_settings(&self) -> Element<'_, Message> {
        if self.song.is_none() {
            return row![horizontal()].into();
        }
        let tempo_percentage = pick_list(
            TempoSelection::PRESET,
            Some(&self.prefs.tempo),
            Message::TempoSelected,
        )
        .text_size(14)
        .padding([5, 10]);
        let metronome_mode = action_toggle(
            metronome_icon(),
            "Metronome",
            Message::ToggleMetronome,
            self.prefs.metronome,
        );
        let count_in_mode = action_toggle(
            count_in_icon(),
            "Count-in",
            Message::ToggleCountIn,
            self.prefs.count_in,
        );
        let current_volume = self
            .audio_player
            .as_ref()
            .map_or(self.prefs.master_volume, AudioPlayer::master_volume);
        let short = self.window_size.width < SHORT_LABELS;
        let volume_slider = slider(0.0..=1.0, current_volume, Message::MasterVolumeChanged)
            .step(0.01_f32)
            .width(if self.window_size.width < TWO_ROWS {
                Length::Fill
            } else {
                Length::Fixed(100.0)
            });

        row![]
            .push((!short).then(|| text("Tempo").size(14)))
            .push(tempo_percentage)
            .push(text(if short { "Vol" } else { "Volume" }).size(14))
            .push(volume_slider)
            .push(metronome_mode)
            .push(count_in_mode)
            .spacing(if short { 6 } else { 10 })
            .align_y(Alignment::Center)
            .into()
    }

    /// The bar under the tablature: title, metadata and file format.
    fn status_bar(&self, compact: bool) -> Element<'_, Message> {
        let song_info = self.song.as_ref().map(|song| &song.info);
        let title_line = song_info
            .map(SongDisplayInfo::title_line)
            .unwrap_or_default();
        if compact {
            return container(
                text(title_line)
                    .size(14)
                    .shaping(Auto)
                    .wrapping(text::Wrapping::None),
            )
            .clip(true)
            .into();
        }
        let metadata_line = song_info
            .and_then(SongDisplayInfo::metadata_line)
            .unwrap_or_default();
        let gp_version = song_info
            .map(|info| format!("{:?}", info.gp_version))
            .unwrap_or_default();
        let status = row![
            container(Text::new(title_line).shaping(Auto))
                .width(Length::FillPortion(1))
                .align_x(Alignment::Start),
            container(Text::new(metadata_line).shaping(Auto))
                .width(Length::FillPortion(1))
                .align_x(Alignment::Center),
            container(text(gp_version))
                .width(Length::FillPortion(1))
                .align_x(Alignment::End),
        ]
        .spacing(10);
        container(status).padding(4).into()
    }
}

/// Where playback stands: the focused measure out of all of them, and the
/// time it starts at out of the song's length.
fn position_label(headers: &[MeasureHeader], focused: usize, total_measures: usize) -> String {
    format!(
        "Measure {}/{} \u{2022} {}/{}",
        focused + 1,
        total_measures,
        format_mmss(song_time_up_to_measure(headers, focused)),
        format_mmss(song_time_up_to_measure(headers, total_measures)),
    )
}

/// Seconds elapsed from the song's start up to (but not including) `measure_idx`.
/// Tempo changes across measures are honored. Repeats are ignored — we compute
/// the song's linear duration, not expanded playback time.
fn song_time_up_to_measure(headers: &[MeasureHeader], measure_idx: usize) -> f32 {
    headers
        .iter()
        .take(measure_idx)
        .enumerate()
        .map(|(i, h)| {
            let next_start = headers
                .get(i + 1)
                .map_or(h.start + h.length(), |next| next.start);
            let duration_ticks = next_start.saturating_sub(h.start) as f32;
            duration_ticks / QUARTER_TIME as f32 * 60.0 / h.tempo.value as f32
        })
        .sum()
}

fn format_mmss(seconds: f32) -> String {
    let total = seconds.max(0.0) as u32;
    format!("{}:{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::song_parser::Tempo;

    fn measure(start: u32, bpm: u32) -> MeasureHeader {
        MeasureHeader {
            start,
            tempo: Tempo::new(bpm, None),
            ..Default::default()
        }
    }

    #[test]
    fn song_time_follows_tempo_changes() {
        let bar = QUARTER_TIME * 4;
        // two 4/4 bars at 120 bpm, then one at 60 bpm
        let headers = [
            measure(QUARTER_TIME, 120),
            measure(QUARTER_TIME + bar, 120),
            measure(QUARTER_TIME + 2 * bar, 60),
        ];
        assert_eq!(song_time_up_to_measure(&headers, 0), 0.0);
        assert_eq!(song_time_up_to_measure(&headers, 2), 4.0);
        assert_eq!(song_time_up_to_measure(&headers, 3), 8.0);
    }

    #[test]
    fn the_position_reads_as_measure_and_time() {
        let bar = QUARTER_TIME * 4;
        let headers = [measure(QUARTER_TIME, 120), measure(QUARTER_TIME + bar, 120)];
        assert_eq!(
            position_label(&headers, 1, 2),
            "Measure 2/2 \u{2022} 0:02/0:04"
        );
    }

    #[test]
    fn times_read_as_minutes_and_seconds() {
        assert_eq!(format_mmss(0.0), "0:00");
        assert_eq!(format_mmss(65.9), "1:05");
        assert_eq!(format_mmss(-3.0), "0:00");
    }
}
