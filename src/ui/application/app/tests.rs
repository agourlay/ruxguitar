use super::loading::opening_track;
use super::*;
use crate::ui::picker::{FilePickerError, TabFile};
use iced::Point;
use std::rc::Rc;

fn load_song(app: &mut RuxApplication, filename: &str) {
    let path = PathBuf::from("test-files").join(filename);
    let _ = app.update(Message::FileOpened(Ok(TabFile {
        contents: std::fs::read(&path).unwrap(),
        path,
    })));
    assert!(app.player().is_some());
}

pub(super) fn app_with_demo_song() -> RuxApplication {
    let mut app = RuxApplication::new(None, Config::in_memory(SessionState::default()));
    load_song(&mut app, "Demo v5.gp5");
    app
}

#[test]
fn opening_another_song_keeps_the_master_volume() {
    let mut app = app_with_demo_song();
    let _ = app.update(Message::MasterVolumeChanged(0.1));
    load_song(&mut app, "Ghost - Cirice.gp5");
    assert_eq!(
        app.song.as_ref().unwrap().info.file_name,
        "Ghost - Cirice.gp5"
    );
    assert_eq!(app.player().unwrap().master_volume(), 0.1);
    assert_eq!(app.config.session().master_volume, 0.1);
}

#[test]
fn following_playback_never_seeks_the_player_or_rewrites_the_session() {
    let mut app = app_with_demo_song();
    let _ = app.update(Message::TrackOverviewMeasure(0, 2));
    let before = app.current_tick.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(app.song.as_ref().unwrap().tablature.playback_tick(), before);
    let next = before + 480;
    let _ = app.update(Message::FocusTick(next));
    assert_eq!(app.song.as_ref().unwrap().tablature.playback_tick(), next);
    assert_eq!(
        app.current_tick.load(std::sync::atomic::Ordering::Relaxed),
        before
    );
    assert_eq!(app.config.session().measure_index, 2);
}

#[test]
fn a_lost_audio_device_stops_playback_where_it_is() {
    use cpal::{Error, ErrorKind};
    let mut app = app_with_demo_song();
    let _ = app.update(Message::TrackOverviewMeasure(0, 2));
    let tick = app.current_tick.load(std::sync::atomic::Ordering::Relaxed);

    // a glitch the stream recovers from
    app.player()
        .unwrap()
        .fail_stream(&Error::new(ErrorKind::Xrun));
    assert!(app.player_mut().unwrap().handle_stream_failure().is_none());

    let lost = Error::new(ErrorKind::DeviceNotAvailable);
    app.player().unwrap().fail_stream(&lost);
    assert!(app.handle(Message::FocusTick(tick)).units() > 0);
    assert!(!app.player().unwrap().is_playing());
    let song = app.song.as_ref().unwrap();
    assert_eq!(song.tablature.focused_measure(), 2);
    assert_eq!(app.config.session().measure_index, 2);
    // reported once
    assert!(app.player_mut().unwrap().handle_stream_failure().is_none());

    // a stream to rebuild is no error: there is nothing to report
    let invalidated = Error::new(ErrorKind::StreamInvalidated);
    app.player().unwrap().fail_stream(&invalidated);
    assert!(app.player_mut().unwrap().handle_stream_failure().is_none());

    // stopping drops an error not handled yet
    app.player().unwrap().fail_stream(&lost);
    let _ = app.update(Message::StopPlayer);
    assert!(app.player_mut().unwrap().handle_stream_failure().is_none());
}

#[test]
fn changing_tracks_preserves_the_beat_without_seeking() {
    let mut app = app_with_demo_song();
    let _ = app.update(Message::TablatureResized(Size::new(1024.0, 420.0)));
    let _ = app.update(Message::SelectionDragStart(17, 1, Point::ORIGIN));
    let _ = app.update(Message::SelectionDragEnd);
    let tick = app.current_tick.load(std::sync::atomic::Ordering::Relaxed);
    let _ = app.update(Message::TrackOverviewTrack(1));
    let tab = &app.song.as_ref().unwrap().tablature;
    assert_eq!((tab.focused_measure(), tab.focused_beat()), (17, 1));
    assert_eq!(app.config.session().beat_index, 1);
    assert_eq!(
        app.current_tick.load(std::sync::atomic::Ordering::Relaxed),
        tick
    );
}

#[test]
fn dragging_backwards_selects_a_range_and_clicking_seeks_to_a_beat() {
    let mut app = app_with_demo_song();
    let _ = app.update(Message::TrackOverviewTrack(2));
    let press = Point::new(100.0, 100.0);
    let _ = app.update(Message::SelectionDragStart(9, 0, press));
    let _ = app.update(Message::SelectionDragTo(5, Point::new(40.0, 100.0)));
    let _ = app.update(Message::SelectionDragEnd);
    let tab = &app.song.as_ref().unwrap().tablature;
    assert_eq!(tab.selection_range(), Some((5, 9)));
    assert_eq!((tab.focused_measure(), tab.focused_beat()), (5, 0));
    let saved = app.config.session();
    assert_eq!(
        (saved.selection_start, saved.selection_end),
        (Some(5), Some(9))
    );

    let measure = (0..tab.measure_count())
        .find(|&m| {
            tab.canvas_measures[m]
                .column_start(1)
                .is_some_and(|tick| tick > tab.song.measure_headers[m].start)
        })
        .expect("demo track has a measure with a second beat");
    let _ = app.update(Message::SelectionDragStart(measure, 1, press));
    let _ = app.update(Message::SelectionDragTo(measure, Point::new(102.0, 100.0)));
    let _ = app.update(Message::SelectionDragEnd);
    let tab = &app.song.as_ref().unwrap().tablature;
    assert_eq!(tab.selection_range(), None);
    assert_eq!((tab.focused_measure(), tab.focused_beat()), (measure, 1));
    let saved = app.config.session();
    assert_eq!((saved.selection_start, saved.selection_end), (None, None));
    assert_eq!((saved.measure_index, saved.beat_index), (measure, 1));
    let tick = app.current_tick.load(std::sync::atomic::Ordering::Relaxed);
    let _ = app.update(Message::FocusTick(tick));
    let tab = &app.song.as_ref().unwrap().tablature;
    assert_eq!((tab.focused_measure(), tab.focused_beat()), (measure, 1));
}

#[test]
fn zooming_saves_the_scale_and_brings_the_focused_measure_back_on_top() {
    let mut app = app_with_demo_song();
    let _ = app.update(Message::TablatureResized(Size::new(1024.0, 768.0)));
    let middle = app.song.as_ref().unwrap().tablature.measure_count() / 2;
    let _ = app.update(Message::TrackOverviewMeasure(0, middle));

    let _ = app.update(Message::ZoomIn);
    assert_eq!(app.config.session().ui_scale_percentage, 110);
    // the same window holds fewer logical pixels
    assert!((app.window_size.height - WINDOW_SIZE.height / 1.1).abs() < 0.01);
    assert!(app.refocus_after_layout);

    // the new layout puts the focused measure's line on top of the page
    // a big step, so the measure lands on another line
    let _ = app.update(Message::TablatureResized(Size::new(512.0, 384.0)));
    assert!(!app.refocus_after_layout);
    let tab = &mut app.song.as_mut().unwrap().tablature;
    assert_eq!(tab.page_scroll_offset(middle), None, "already on top");

    let _ = app.update(Message::ZoomReset);
    assert_eq!(app.config.session().ui_scale_percentage, 100);
    assert!((app.window_size.height - WINDOW_SIZE.height).abs() < 0.01);
}

#[test]
fn a_saved_zoom_applies_from_the_start() {
    let session = SessionState {
        ui_scale_percentage: 200,
        ..SessionState::default()
    };
    let app = RuxApplication::new(None, Config::in_memory(session));
    assert_eq!(app.ui_scale.percentage, 200);
    assert!((app.window_size.height - WINDOW_SIZE.height).abs() < f32::EPSILON);
}

#[test]
fn measure_navigation_stops_at_the_ends_and_stop_saves_the_resume_position() {
    let mut app = app_with_demo_song();
    let _ = app.update(Message::PreviousMeasure);
    assert_eq!(app.song.as_ref().unwrap().tablature.focused_measure(), 0);
    let last = app.song.as_ref().unwrap().tablature.measure_count() - 1;
    let _ = app.update(Message::TrackOverviewMeasure(1, last - 1));
    assert_eq!(app.config.session().track_index, 1);
    assert_eq!(app.config.session().measure_index, last - 1);
    let _ = app.update(Message::NextMeasure);
    let _ = app.update(Message::NextMeasure);
    assert_eq!(app.song.as_ref().unwrap().tablature.focused_measure(), last);
    let _ = app.update(Message::PreviousMeasure);
    assert_eq!(
        app.song.as_ref().unwrap().tablature.focused_measure(),
        last - 1
    );
    // Playback moves the cursor without saving on every tick.
    let second_measure_tick = app.song.as_ref().unwrap().tablature.song.measure_headers[1].start;
    let _ = app.update(Message::FocusTick(second_measure_tick));
    assert_eq!(app.song.as_ref().unwrap().tablature.focused_measure(), 1);
    let _ = app.update(Message::StopPlayer);
    assert_eq!(app.song.as_ref().unwrap().tablature.focused_measure(), 0);
    assert_eq!(app.config.session().measure_index, 1);
}

#[test]
fn track_controls_address_the_selected_track_or_the_named_overview_track() {
    let mut app = app_with_demo_song();
    let _ = app.update(Message::TrackOverviewTrack(1));
    let _ = app.update(Message::TrackMix(MixAction::Solo, None));
    let _ = app.update(Message::TrackMix(MixAction::Mute, Some(0)));
    let player = app.player().unwrap();
    assert!(player.is_track_solo(1));
    assert!(!player.is_track_solo(0));
    assert!(player.is_track_muted(0));
    assert!(!player.is_track_muted(1));

    let _ = app.update(Message::TrackOverviewTrack(0));
    let _ = app.update(Message::TrackMix(MixAction::Solo, Some(1)));
    let _ = app.update(Message::TrackMix(MixAction::Mute, None));
    let player = app.player().unwrap();
    assert!(!player.is_track_solo(1));
    assert!(!player.is_track_muted(0));
}

#[test]
fn up_and_down_step_through_the_tracks_and_stop_at_the_ends() {
    let mut app = app_with_demo_song();
    let last = app.song.as_ref().unwrap().tracks.len() - 1;
    assert!(last > 0);
    let current = |app: &RuxApplication| app.song.as_ref().unwrap().track.index;
    let _ = app.update(Message::PreviousTrack);
    assert_eq!(current(&app), 0);
    let _ = app.update(Message::NextTrack);
    assert_eq!(current(&app), 1);
    assert_eq!(app.config.session().track_index, 1);
    let _ = app.update(Message::TrackOverviewTrack(last));
    let _ = app.update(Message::NextTrack);
    assert_eq!(current(&app), last);
}

#[test]
fn a_track_change_is_told_in_fullscreen_only_and_cleared_by_its_own_expiry() {
    let mut app = app_with_demo_song();
    let _ = app.update(Message::NextTrack);
    assert_eq!(app.notice, None);
    let _ = app.update(Message::ToggleFullscreen);
    let _ = app.update(Message::NextTrack);
    let first = app.notice.clone().expect("a notice in fullscreen");
    assert!(first.starts_with("3 - "));
    let _ = app.update(Message::TrackMix(MixAction::Solo, None));
    let second = app.notice.clone().unwrap();
    assert!(second.ends_with("solo"));
    // the first notice's expiry leaves the second one up
    let _ = app.update(Message::NoticeExpired(app.notice_count - 1));
    assert_eq!(app.notice, Some(second));
    let _ = app.update(Message::NoticeExpired(app.notice_count));
    assert_eq!(app.notice, None);
    // leaving fullscreen takes the notice with it
    let _ = app.update(Message::TrackMix(MixAction::Mute, None));
    assert!(app.notice.is_some());
    let _ = app.update(Message::ToggleFullscreen);
    assert_eq!(app.notice, None);
}

#[test]
fn the_theme_follows_the_choice_then_the_desktop() {
    use theme::Mode;
    let mut app = RuxApplication::new(None, Config::in_memory(SessionState::default()));
    let _ = app.update(Message::DesktopToneChanged(Mode::Light));
    assert_eq!(app.theme(), rux_theme(false));
    let _ = app.update(Message::DesktopToneChanged(Mode::Dark));
    assert_eq!(app.theme(), rux_theme(true));
    app.theme_choice = Some(ThemeChoice::Light);
    let _ = app.update(Message::DesktopToneChanged(Mode::Dark));
    assert_eq!(app.theme(), rux_theme(false));

    assert!(is_dark(Some(ThemeChoice::Dark), Mode::Light));
    assert!(!is_dark(Some(ThemeChoice::Light), Mode::Dark));
    assert!(is_dark(None, Mode::Dark));
    assert!(!is_dark(None, Mode::Light));
    assert_eq!(is_dark(None, Mode::None), cfg!(target_os = "linux"));
}

#[test]
fn the_track_asked_for_opens_numbered_from_one() {
    assert_eq!(opening_track(None, 8), (0, None));
    assert_eq!(opening_track(Some(1), 8), (0, None));
    assert_eq!(opening_track(Some(8), 8), (7, None));
}

#[test]
fn closing_the_tab_returns_to_the_start_screen_for_good() {
    let mut app = app_with_demo_song();
    app.persist_session();
    assert!(app.config.session().last_tab_file.is_some());

    let _ = app.update(Message::CloseTab);
    assert!(app.song.is_none());
    assert!(app.player().is_none());
    assert_eq!(app.title(), "Ruxguitar - untitled");
    // the next launch has no tab to reopen
    assert!(app.config.session().last_tab_file.is_none());

    // nothing left to close
    let _ = app.update(Message::CloseTab);
    assert!(app.song.is_none());
}

#[test]
fn canceling_or_failing_to_replace_a_file_keeps_its_song_and_player() {
    let mut app = app_with_demo_song();
    let path = app.song.as_ref().unwrap().path.clone();
    let contents = std::fs::read(&path).unwrap();
    let song = app.song.as_ref().unwrap().tablature.song.clone();
    let player = app.player().unwrap();
    player.seek_to(song.measure_headers[2].start);
    player.toggle_track_solo(0);
    // A valid replacement also has to initialize its own sound font.
    app.sound_font_file = Some(path.with_extension("missing-soundfont"));
    let replacement = |contents| {
        Ok(TabFile {
            contents,
            path: "new.gp5".into(),
        })
    };
    let tick = app.current_tick.load(std::sync::atomic::Ordering::Relaxed);
    for (result, reports_error) in [
        (Err(FilePickerError::DialogClosed), false),
        (Err(FilePickerError::IoError("unreadable".into())), true),
        (replacement(Vec::new()), true),
        (replacement(contents), true),
    ] {
        app.tab_file_is_loading = true;
        let task = app.on_file_opened(result);
        assert_eq!(task.units() > 0, reports_error);
        assert!(!app.tab_file_is_loading);
        assert!(app.player().unwrap().is_track_solo(0));
        assert_eq!(
            app.current_tick.load(std::sync::atomic::Ordering::Relaxed),
            tick
        );
        assert!(Rc::ptr_eq(
            &app.song.as_ref().unwrap().tablature.song,
            &song
        ));
        assert_eq!(app.song.as_ref().map(|song| &song.path), Some(&path));
    }
}

#[test]
fn a_failed_soundfont_still_restores_the_saved_tablature() {
    let path = PathBuf::from("test-files/Demo v5.gp5");
    let session = SessionState {
        last_tab_file: Some(path.clone()),
        track_index: 2,
        measure_index: 8,
        beat_index: 1,
        selection_start: Some(5),
        selection_end: Some(9),
        tempo_percentage: 75,
        master_volume: 0.5,
        ui_scale_percentage: 100,
    };
    let config = Config::in_memory(session.clone());
    let mut app = RuxApplication::new(Some(path.with_extension("missing-soundfont")), config);
    app.session_restore = Some(SessionRestore::OnLoad(session));
    let _ = app.on_file_opened(Ok(TabFile {
        contents: std::fs::read(&path).unwrap(),
        path,
    }));
    assert!(app.player().is_none());
    assert_eq!(app.config.session().track_index, 2);
    assert_eq!(app.config.session().measure_index, 8);

    let _ = app.handle(Message::TablatureResized(Size::new(1024.0, 768.0)));
    let song = app.song.as_ref().unwrap();
    assert_eq!(song.track.index, 2);
    assert_eq!(song.tablature.focused_measure(), 8);
    assert_eq!(song.tablature.focused_beat(), 1);
    assert_eq!(song.tablature.selection_range(), Some((5, 9)));
    assert_eq!(app.config.session().tempo_percentage, 75);
    assert_eq!(app.config.session().master_volume, 0.5);
}

#[test]
fn a_startup_track_does_not_outlive_a_failed_startup_load() {
    let mut app = RuxApplication::new(None, Config::default());
    app.startup_track = Some(3);
    // the file given on the command line cannot be read
    let _ = app.on_file_opened(Err(FilePickerError::IoError("unreadable".to_string())));
    // the next file opened starts on its first track again
    assert_eq!(app.startup_track, None);
}

#[test]
fn a_track_the_song_lacks_opens_the_first_with_an_error() {
    let (track, error) = opening_track(Some(9), 8);
    assert_eq!(track, 0);
    assert_eq!(
        error.as_deref(),
        Some("Track 9 not found: the song has 8 tracks")
    );
    let (_, error) = opening_track(Some(2), 1);
    assert_eq!(
        error.as_deref(),
        Some("Track 2 not found: the song has 1 track")
    );
}

#[test]
fn a_layout_pass_while_loading_keeps_the_startup_restore() {
    let mut slot = Some(SessionRestore::OnLoad(SessionState::default()));
    assert!(SessionRestore::take_on_layout(&mut slot).is_none());
    assert!(matches!(slot, Some(SessionRestore::OnLoad(_))));
    assert!(SessionRestore::take_on_load(&mut slot).is_some());
    assert!(slot.is_none());
}

#[test]
fn a_load_keeps_a_restore_waiting_for_the_layout() {
    let mut slot = Some(SessionRestore::OnLayout(SessionState::default()));
    assert!(SessionRestore::take_on_load(&mut slot).is_none());
    assert!(SessionRestore::take_on_layout(&mut slot).is_some());
    assert!(slot.is_none());
}
