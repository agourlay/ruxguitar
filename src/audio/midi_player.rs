mod output;

use crate::audio::midi_builder::{METRONOME_KEYS, METRONOME_VELOCITY, MidiBuilder};
use crate::audio::midi_event::{FIRST_TICK, MidiEvent, MidiEventType};
use crate::audio::midi_player_params::MidiPlayerParams;
#[cfg(test)]
use crate::audio::midi_sequencer::TickRate;
use crate::audio::midi_sequencer::{CountIn, MidiSequencer};
#[cfg(test)]
use crate::audio::playback_order::playback_tick;
use crate::audio::playback_order::{MeasureLoop, PlaybackTimeline};
use crate::parser::model::Song;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use output::MidiOutput;
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use std::fs::File;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::Notify;

const DEFAULT_SAMPLE_RATE: u32 = 44100; // number of samples per second

/// Default sound font file is embedded in the binary (6MB)
const TIMIDITY_SOUND_FONT: &[u8] = include_bytes!("../../resources/TimGM6mb.sf2");

enum Transport {
    Stopped,
    Active {
        stream: cpal::Stream,
        state: StreamState,
    },
}

enum StreamState {
    Playing,
    Paused,
}

pub struct AudioPlayer {
    transport: Transport,
    initial_tempo: u32,
    sequencer: Arc<Mutex<MidiSequencer>>,
    /// Lock-free playback parameters.
    player_params: Arc<MidiPlayerParams>,
    synthesizer: Arc<Mutex<MidiOutput>>,
    sound_font: Arc<SoundFont>,
    /// Latest tick reached by the audio callback, and the UI wake-up signal.
    current_tick: Arc<AtomicU32>,
    beat_notify: Arc<Notify>,
    /// Why the current stream died, set by its error callback. Each stream
    /// gets its own, so a late error of a closed one goes nowhere.
    stream_failure: Arc<OnceLock<cpal::Error>>,
    timeline: Rc<PlaybackTimeline>,
}

impl AudioPlayer {
    pub fn new(
        song: &Song,
        tempo_percentage: u32,
        sound_font_file: Option<PathBuf>,
        current_tick: Arc<AtomicU32>,
        beat_notify: Arc<Notify>,
        timeline: Rc<PlaybackTimeline>,
    ) -> Result<Self, AudioPlayerError> {
        let start_tick = timeline.start_tick();
        let initial_tempo = timeline.tempo_at(start_tick).unwrap_or(song.tempo.value);
        let player_params = Arc::new(MidiPlayerParams::new(initial_tempo, tempo_percentage));

        let events = MidiBuilder::new().build_for_timeline(song, &timeline);

        let sound_font = if let Some(ref sound_font_file) = sound_font_file {
            let mut sf2 = File::open(sound_font_file).map_err(|e| {
                AudioPlayerError::SoundFontFileError(format!("{}: {e}", sound_font_file.display()))
            })?;
            SoundFont::new(&mut sf2).map_err(|e| {
                AudioPlayerError::SoundFontLoadError(format!("{}: {e}", sound_font_file.display()))
            })?
        } else {
            let mut sf2 = TIMIDITY_SOUND_FONT;
            SoundFont::new(&mut sf2)
                .map_err(|e| AudioPlayerError::SoundFontLoadError(format!("embedded: {e}")))?
        };
        let sound_font = Arc::new(sound_font);
        let synthesizer = Self::make_synthesizer(sound_font.clone(), DEFAULT_SAMPLE_RATE)?;

        // the channel setup at `FIRST_TICK` is applied when the stream opens:
        // playing from there would wait a silent beat for the first measure
        let mut sequencer = MidiSequencer::new(events);
        sequencer.set_tick(start_tick);

        let synthesizer = Arc::new(Mutex::new(MidiOutput::new(synthesizer)));
        let sequencer = Arc::new(Mutex::new(sequencer));
        Ok(Self {
            transport: Transport::Stopped,
            initial_tempo,
            sequencer,
            player_params,
            synthesizer,
            sound_font,
            current_tick,
            beat_notify,
            stream_failure: Arc::default(),
            timeline,
        })
    }

    fn make_synthesizer(
        sound_font: Arc<SoundFont>,
        sample_rate: u32,
    ) -> Result<Synthesizer, AudioPlayerError> {
        let mut synthesizer_settings = SynthesizerSettings::new(sample_rate as i32);
        // MIDI events take effect on the next synth block. Eight frames is
        // RustySynth's smallest supported block.
        synthesizer_settings.block_size = 8;
        Synthesizer::new(&sound_font, &synthesizer_settings)
            .map_err(|e| AudioPlayerError::SynthesizerError(e.to_string()))
    }

    pub const fn is_playing(&self) -> bool {
        matches!(
            self.transport,
            Transport::Active {
                state: StreamState::Playing,
                ..
            }
        )
    }

    pub fn is_track_solo(&self, track_id: usize) -> bool {
        self.player_params.is_track_solo(track_id)
    }

    /// Whether the track will be heard: not muted, and soloed if any is.
    pub fn is_track_audible(&self, track_id: usize) -> bool {
        self.player_params.is_track_audible(track_id)
    }

    /// Whether playback reached the end of the song.
    pub fn is_finished(&self) -> bool {
        self.player_params.is_finished()
    }

    pub fn set_metronome(&self, enabled: bool) {
        log::info!("Metronome enabled: {enabled}");
        self.player_params.set_metronome(enabled);
    }

    pub fn set_count_in(&self, enabled: bool) {
        log::info!("Count-in enabled: {enabled}");
        self.player_params.set_count_in(enabled);
    }

    /// Ask for a count-in over the measure currently under the cursor.
    fn request_count_in(&self) {
        let current_tick = self.current_tick.load(Ordering::Relaxed);
        if let Some((total, beat)) = self.timeline.count_in(current_tick) {
            self.player_params.request_count_in(total, beat);
        }
    }

    pub fn is_track_muted(&self, track_id: usize) -> bool {
        self.player_params.is_track_muted(track_id)
    }

    pub fn toggle_track_mute(&self, track_id: usize) {
        self.player_params.toggle_track_mute(track_id);
    }

    pub fn toggle_track_solo(&self, track_id: usize) {
        let enabled = !self.player_params.is_track_solo(track_id);
        log::info!(
            "{} solo on track {track_id}",
            if enabled { "Enable" } else { "Disable" }
        );
        self.player_params.toggle_track_solo(track_id);
    }

    pub fn set_tempo_percentage(&self, new_tempo_percentage: u32) {
        self.player_params
            .set_tempo_percentage(new_tempo_percentage);
    }

    /// Loop the given measures, returning the first one that plays, where
    /// each pass starts. Clears the loop when none of them ever plays.
    pub fn set_measure_loop(&self, start_measure: usize, end_measure: usize) -> Option<usize> {
        let Some(measure_loop) = self.timeline.loop_range(start_measure, end_measure) else {
            log::warn!("Cannot loop measures {start_measure}..={end_measure}: never played");
            self.sequencer.lock().unwrap().clear_loop();
            return None;
        };
        let MeasureLoop {
            first_measure,
            start_tick,
            end_tick,
        } = measure_loop;
        log::info!(
            "Loop measures {start_measure}..={end_measure} (ticks {start_tick}..{end_tick})"
        );
        let start_tempo = self.tempo_at(start_tick);
        self.sequencer
            .lock()
            .unwrap()
            .set_loop(start_tick, end_tick, start_tempo);
        Some(first_measure)
    }

    pub fn clear_measure_loop(&self) {
        self.sequencer.lock().unwrap().clear_loop();
    }

    #[cfg(test)]
    pub fn master_volume(&self) -> f32 {
        self.player_params.master_volume()
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.player_params.set_master_volume(volume);
    }

    /// Keep the callback from playing the new tick before we have cleared
    /// the previous notes and controllers. Lock in the same order as render.
    fn seek(&self, tick: u32, cursor: u32) {
        let mut sequencer = self.sequencer.lock().unwrap();
        sequencer.set_tick(tick);
        self.synthesizer.lock().unwrap().silence();
        self.player_params.set_finished(false);
        self.player_params.set_tempo(self.tempo_at(tick));
        self.current_tick.store(cursor, Ordering::Relaxed);
    }

    pub fn stop(&mut self) {
        // Dropping the stream stops callbacks before resetting the cursor.
        self.transport = Transport::Stopped;
        self.stream_failure = Arc::default();
        self.seek(self.timeline.start_tick(), FIRST_TICK);
        self.beat_notify.notify_one();
    }

    /// Deal with an error that ended the stream, if any. Returns why playback
    /// stopped, when it did.
    ///
    /// A stream to rebuild, as when Windows changes its default device, is
    /// reopened on the default device and plays on. Without its device, as
    /// when it is unplugged, the player stops. Either way the position is
    /// kept, for playing again to resume from there.
    pub fn handle_stream_failure(&mut self) -> Option<String> {
        let failure = self.stream_failure.get()?.clone();
        let was_playing = self.is_playing();
        self.transport = Transport::Stopped;
        self.stream_failure = Arc::default();
        // the notes ringing at the time must not come back with the next stream
        self.synthesizer.lock().unwrap().silence();
        if failure.kind() != cpal::ErrorKind::StreamInvalidated {
            Some(failure.to_string())
        } else if was_playing {
            self.open_stream().err()
        } else {
            // the next play opens a new stream anyway
            None
        }
    }

    /// Play on a new stream to the default device.
    fn open_stream(&mut self) -> Result<(), String> {
        self.stream_failure = Arc::default();
        let stream = new_output_stream(
            self.sequencer.clone(),
            self.player_params.clone(),
            self.synthesizer.clone(),
            self.sound_font.clone(),
            self.current_tick.clone(),
            self.beat_notify.clone(),
            self.stream_failure.clone(),
        )
        .map_err(|e| format!("Failed to create audio stream: {e}"))?;
        self.transport = Transport::Active {
            stream,
            state: StreamState::Playing,
        };
        Ok(())
    }

    #[cfg(test)]
    pub fn fail_stream(&self, error: &cpal::Error) {
        on_stream_error(error, &self.stream_failure, &self.beat_notify);
    }

    /// Failed transitions leave the transport in its previous state.
    pub fn toggle_play(&mut self) -> Result<(), String> {
        if !self.is_playing() && self.player_params.count_in_enabled() {
            self.request_count_in();
        }
        let result = match &mut self.transport {
            Transport::Stopped => self.open_stream(),
            Transport::Active { stream, state } => match state {
                StreamState::Playing => stream
                    .pause()
                    .map(|()| *state = StreamState::Paused)
                    .map_err(|e| format!("Failed to pause audio stream: {e}")),
                StreamState::Paused => stream
                    .play()
                    .map(|()| *state = StreamState::Playing)
                    .map_err(|e| format!("Failed to resume audio stream: {e}")),
            },
        };
        result.inspect_err(|_| {
            self.player_params.take_count_in_request();
        })
    }

    fn tempo_at(&self, tick: u32) -> u32 {
        self.timeline.tempo_at(tick).unwrap_or(self.initial_tempo)
    }

    /// Move to the same expanded playback tick as the tablature.
    pub fn seek_to(&self, tick: u32) {
        self.seek(tick, tick);
    }
}

/// Send the events of one playback step to the synthesizer.
fn play_events(
    events: &[MidiEvent],
    tick: u32,
    output: &mut MidiOutput,
    player_params: &MidiPlayerParams,
    current_tick: &AtomicU32,
    beat_notify: &Notify,
) {
    if !events.is_empty() {
        // debug level: runs on the real-time audio thread
        log::debug!("---> tick {tick} ({} events)", events.len());
    }
    if events.iter().any(MidiEvent::is_note_event) {
        current_tick.store(tick, Ordering::Release);
        beat_notify.notify_one();
    }
    for event in events {
        output.send(event, player_params);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AudioPlayerError {
    #[error("audio device not found")]
    CpalDeviceNotFound,
    #[error("no output configuration found: {0}")]
    CpalOutputConfigNotFound(cpal::Error),
    #[error("failed to open sound font file: {0}")]
    SoundFontFileError(String),
    #[error("failed to load sound font: {0}")]
    SoundFontLoadError(String),
    #[error("failed to create synthesizer: {0}")]
    SynthesizerError(String),
    #[error("failed to create audio stream: {0}")]
    StreamError(String),
}

/// Whether an error calls for closing its stream. The others are glitches the stream
/// recovers from, or notices such as a rerouting to another device.
const fn ends_stream(kind: cpal::ErrorKind) -> bool {
    matches!(
        kind,
        cpal::ErrorKind::DeviceNotAvailable
            | cpal::ErrorKind::StreamInvalidated
            | cpal::ErrorKind::HostUnavailable
    )
}

/// Keep the error that ended the stream, and wake the UI up to handle it.
fn on_stream_error(error: &cpal::Error, failure: &OnceLock<cpal::Error>, beat_notify: &Notify) {
    log::error!("an error occurred on stream: {error}");
    if ends_stream(error.kind()) {
        // the first error is the cause, the next ones its consequences
        let _ = failure.set(error.clone());
        beat_notify.notify_one();
    }
}

fn new_output_stream(
    sequencer: Arc<Mutex<MidiSequencer>>,
    player_params: Arc<MidiPlayerParams>,
    synthesizer: Arc<Mutex<MidiOutput>>,
    sound_font: Arc<SoundFont>,
    current_tick: Arc<AtomicU32>,
    beat_notify: Arc<Notify>,
    stream_failure: Arc<OnceLock<cpal::Error>>,
) -> Result<cpal::Stream, AudioPlayerError> {
    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else {
        return Err(AudioPlayerError::CpalDeviceNotFound);
    };

    let config = device
        .default_output_config()
        .map_err(AudioPlayerError::CpalOutputConfigNotFound)?;

    if !config.sample_format().is_float() {
        return Err(AudioPlayerError::StreamError(format!(
            "Unsupported sample format {}",
            config.sample_format()
        )));
    }
    let stream_config: cpal::StreamConfig = config.into();
    let sample_rate = stream_config.sample_rate;
    let channel_count = usize::from(stream_config.channels).max(1);

    log::info!("Audio output stream config: {stream_config:?}");

    {
        let sequencer_guard = sequencer.lock().unwrap();
        let mut synthesizer_guard = synthesizer.lock().unwrap();
        if synthesizer_guard.synth.get_sample_rate() != sample_rate as i32 {
            // A newly opened device can use a different sample rate.
            *synthesizer_guard =
                MidiOutput::new(AudioPlayer::make_synthesizer(sound_font, sample_rate)?);
        }
        prime_synthesizer(&sequencer_guard, &mut synthesizer_guard.synth);
    }

    let failure_notify = beat_notify.clone();
    let mut renderer = StreamRenderer::new(
        sequencer,
        player_params,
        synthesizer,
        current_tick,
        beat_notify,
        sample_rate,
        channel_count,
    );
    let err_fn =
        move |error: cpal::Error| on_stream_error(&error, &stream_failure, &failure_notify);
    let stream = device.build_output_stream(
        stream_config,
        move |output: &mut [f32], info: &cpal::OutputCallbackInfo| {
            renderer.render(output, info.timestamp());
        },
        err_fn,
        None, // blocking stream
    );
    let stream = stream.map_err(|e| AudioPlayerError::StreamError(e.to_string()))?;
    stream
        .play()
        .map_err(|e| AudioPlayerError::StreamError(e.to_string()))?;
    Ok(stream)
}

/// Apply the channel setup events at `FIRST_TICK`, so that seeking to a
/// measure before playing already sounds with the right instruments.
fn prime_synthesizer(sequencer: &MidiSequencer, synthesizer: &mut Synthesizer) {
    sequencer
        .events()
        .iter()
        .take_while(|event| event.tick == FIRST_TICK)
        .for_each(|event| {
            if let MidiEventType::MidiMessage(channel, command, data1, data2) = event.event {
                synthesizer.process_midi_message(channel, command, data1, data2);
            }
        });
}

/// The audio callback's state: steps the sequencer, plays its events and
/// renders the synthesizer into the device buffer.
struct StreamRenderer {
    sequencer: Arc<Mutex<MidiSequencer>>,
    player_params: Arc<MidiPlayerParams>,
    synthesizer: Arc<Mutex<MidiOutput>>,
    current_tick: Arc<AtomicU32>,
    beat_notify: Arc<Notify>,
    /// Render buffers, reused across calls.
    left: Vec<f32>,
    right: Vec<f32>,
    channel_count: usize,
    sample_rate: u32,
    count_in: CountIn,
    /// When the device will have played the callback buffer containing the end.
    finish_after: Option<cpal::StreamInstant>,
}

impl StreamRenderer {
    fn new(
        sequencer: Arc<Mutex<MidiSequencer>>,
        player_params: Arc<MidiPlayerParams>,
        synthesizer: Arc<Mutex<MidiOutput>>,
        current_tick: Arc<AtomicU32>,
        beat_notify: Arc<Notify>,
        sample_rate: u32,
        channel_count: usize,
    ) -> Self {
        // The buffers hold 0.1 second of audio,
        // e.g. 4410 samples at 44100 Hz
        let channel_sample_count = (sample_rate / 10) as usize;
        Self {
            sequencer,
            player_params,
            synthesizer,
            current_tick,
            beat_notify,
            left: vec![0_f32; channel_sample_count],
            right: vec![0_f32; channel_sample_count],
            channel_count,
            sample_rate,
            count_in: CountIn::default(),
            finish_after: None,
        }
    }

    fn render(&mut self, output: &mut [f32], timestamp: cpal::OutputStreamTimestamp) {
        let capacity = self.left.len() * self.channel_count;
        let frames = output.len() / self.channel_count;
        let duration = Duration::from_secs_f64(frames as f64 / f64::from(self.sample_rate));
        let buffer_end = timestamp.playback + duration;
        for chunk in output.chunks_mut(capacity) {
            self.render_chunk(chunk, timestamp.callback, buffer_end);
        }
    }

    fn render_chunk(
        &mut self,
        output: &mut [f32],
        now: cpal::StreamInstant,
        buffer_end: cpal::StreamInstant,
    ) {
        let player_params = &self.player_params;
        let frames = output.len() / self.channel_count;
        let mut sequencer_guard = self.sequencer.lock().unwrap();
        let mut synthesizer_guard = self.synthesizer.lock().unwrap();

        synthesizer_guard.set_audible(player_params.audible_tracks());

        let rate = player_params.tick_rate(self.sample_rate);
        if let Some((total_ticks, beat_ticks)) = player_params.take_count_in_request() {
            self.count_in = CountIn::new(total_ticks, beat_ticks, rate);
        }
        let mut rendered = 0;
        while let Some((count, click)) = self.count_in.take_frames(frames - rendered, rate) {
            self.finish_after = None;
            if click {
                // same layered click as the metronome
                for key in METRONOME_KEYS {
                    synthesizer_guard
                        .synth
                        .note_on(9, key, i32::from(METRONOME_VELOCITY));
                }
            }
            let end = rendered + count;
            synthesizer_guard.synth.render(
                &mut self.left[rendered..end],
                &mut self.right[rendered..end],
            );
            rendered = end;
        }
        while rendered < frames {
            if !sequencer_guard.is_exhausted() {
                self.finish_after = None;
            } else if !player_params.is_finished() {
                match self.finish_after {
                    Some(deadline) if now >= deadline => {
                        player_params.set_finished(true);
                        self.beat_notify.notify_one();
                    }
                    None => self.finish_after = Some(buffer_end),
                    _ => {}
                }
            }
            let rate = player_params.tick_rate(self.sample_rate);
            let count = sequencer_guard.frames_until_event(frames - rendered, rate);
            let end = rendered + count;
            synthesizer_guard.synth.render(
                &mut self.left[rendered..end],
                &mut self.right[rendered..end],
            );
            rendered = end;

            let step = sequencer_guard.step(rate, count);
            let events = sequencer_guard.events();
            if let Some(range) = step.events {
                play_events(
                    &events[range],
                    step.tick,
                    &mut synthesizer_guard,
                    player_params,
                    &self.current_tick,
                    &self.beat_notify,
                );
            }
            if let Some(restart) = step.restart {
                synthesizer_guard.silence();
                player_params.set_tempo(restart.tempo);
                player_params.set_finished(false);
                play_events(
                    &events[restart.events],
                    sequencer_guard.get_tick(),
                    &mut synthesizer_guard,
                    player_params,
                    &self.current_tick,
                    &self.beat_notify,
                );
            }
        }

        let master_volume = player_params.master_volume();

        // Drop locks
        drop(sequencer_guard);
        drop(synthesizer_guard);

        write_frames(
            output,
            &self.left[..frames],
            &self.right[..frames],
            self.channel_count,
            master_volume,
        );
    }
}

/// Interleave rendered stereo samples into the device's frame layout.
///
/// Mono devices get a downmix, channels beyond stereo are zeroed.
/// Frames past the rendered samples are silenced explicitly: the output
/// buffer is not guaranteed to be zeroed and would replay stale samples.
fn write_frames(
    output: &mut [f32],
    left: &[f32],
    right: &[f32],
    channel_count: usize,
    master_volume: f32,
) {
    let rendered = left.len().min(right.len());
    let mut frames = output.chunks_exact_mut(channel_count);
    for (i, frame) in frames.by_ref().enumerate() {
        let (l, r) = if i < rendered {
            (left[i] * master_volume, right[i] * master_volume)
        } else {
            (0.0, 0.0)
        };
        match frame {
            [mono] => *mono = (l + r) / 2.0,
            [first, second, rest @ ..] => {
                *first = l;
                *second = r;
                rest.fill(0.0);
            }
            [] => {}
        }
    }
    // leftover samples when the buffer is not a whole number of frames
    frames.into_remainder().fill(0.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::midi_event::EventSource::Track;

    #[test]
    fn the_first_note_follows_the_count_in_inside_the_same_buffer() {
        let font = test_sound_font();
        for buffer in [127, 1024, 4800] {
            let mut renderer = test_renderer(
                &font,
                48_000,
                vec![MidiEvent::new_note_on(1000, Track(0), 60, 100, 0)],
            );
            renderer.player_params.request_count_in(3840, 960);
            let mut frames = 0;
            let mut samples = vec![0.0; buffer * 2];
            while frames + buffer <= 96_000 {
                renderer.render(&mut samples, timestamp(0, 0));
                frames += buffer;
            }
            assert_eq!(renderer.current_tick.load(Ordering::Relaxed), 0);
            renderer.render(&mut samples, timestamp(0, 0));
            let expected = 1000 + ((frames + buffer - 96_000) / 25) as u32;
            assert_eq!(renderer.sequencer.lock().unwrap().get_tick(), expected);
            assert_eq!(renderer.current_tick.load(Ordering::Relaxed), 1000);
        }
    }

    #[test]
    fn write_frames_stereo_applies_volume() {
        let left = [1.0, 0.5];
        let right = [-1.0, 0.25];
        let mut output = [9.0_f32; 4];
        write_frames(&mut output, &left, &right, 2, 0.5);
        assert_eq!(output, [0.5, -0.5, 0.25, 0.125]);
    }

    #[test]
    fn write_frames_mono_downmixes() {
        let left = [1.0, 0.5];
        let right = [0.5, 0.25];
        let mut output = [9.0_f32; 2];
        write_frames(&mut output, &left, &right, 1, 1.0);
        assert_eq!(output, [0.75, 0.375]);
    }

    #[test]
    fn write_frames_zeroes_extra_channels() {
        let left = [1.0];
        let right = [0.5];
        // 4-channel device: one frame, extra channels silenced
        let mut output = [9.0_f32; 4];
        write_frames(&mut output, &left, &right, 4, 1.0);
        assert_eq!(output, [1.0, 0.5, 0.0, 0.0]);
    }

    #[test]
    fn write_frames_silences_unrendered_tail() {
        let left = [1.0];
        let right = [0.5];
        // device asks for 3 frames but only 1 was rendered:
        // the stale tail must be silenced, not replayed
        let mut output = [9.0_f32; 6];
        write_frames(&mut output, &left, &right, 2, 1.0);
        assert_eq!(output, [1.0, 0.5, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn write_frames_zeroes_partial_frame_remainder() {
        let left = [1.0];
        let right = [0.5];
        // 5 samples on a stereo device: the dangling half-frame is silenced
        let mut output = [9.0_f32; 5];
        write_frames(&mut output, &left, &right, 2, 1.0);
        assert_eq!(output, [1.0, 0.5, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn metronome_click_produces_sound() {
        fn click_energy(sound_font: &Arc<SoundFont>, with_channel_setup: bool) -> f32 {
            let settings = Arc::new(SynthesizerSettings::new(44100));
            let mut synth = Synthesizer::new(sound_font, &settings).unwrap();
            if with_channel_setup {
                synth.process_midi_message(9, 0xB0, 0x00, 0); // bank select (drum bank 128)
                synth.process_midi_message(9, 0xC0, 0, 0); // program 0
            }
            for key in METRONOME_KEYS {
                synth.note_on(9, key, i32::from(METRONOME_VELOCITY));
            }
            let mut l = vec![0f32; 4410];
            let mut r = vec![0f32; 4410];
            synth.render(&mut l, &mut r);
            l.iter().map(|s| s.abs()).sum()
        }

        let mut sf2: &[u8] = TIMIDITY_SOUND_FONT;
        let sound_font = Arc::new(SoundFont::new(&mut sf2).unwrap());

        // fresh channel 9 is percussion by default
        assert!(
            click_energy(&sound_font, false) > 0.01,
            "no sound on fresh percussion channel"
        );
        // ... and stays audible after the app's channel 9 setup
        // (bank select 0 + program 0, like a drum track)
        assert!(
            click_energy(&sound_font, true) > 0.01,
            "no sound after channel 9 setup"
        );
    }

    #[test]
    fn metronome_events_flow_through_the_sequencer() {
        use crate::audio::midi_builder::MidiBuilder;
        use crate::audio::midi_sequencer::MidiSequencer;
        use crate::parser::song_parser_tests::parse_gp_file;

        let song = parse_gp_file("test-files/Demo v5.gp5").unwrap();
        let tempo = song.tempo.value;
        let events = MidiBuilder::new().build_for_song(&song);
        let params = MidiPlayerParams::new(tempo, 100);
        params.set_metronome(true);

        let mut sequencer = MidiSequencer::new(events);
        sequencer.advance(TickRate::new(tempo, DEFAULT_SAMPLE_RATE), 0); // init
        let mut clicks = 0;
        for _ in 0..2000 {
            sequencer.advance(
                params.tick_rate(DEFAULT_SAMPLE_RATE),
                (DEFAULT_SAMPLE_RATE / 10) as usize,
            );
            let Some(events) = sequencer.get_next_events() else {
                break;
            };
            for midi_event in events {
                let audible = params.audible_tracks().contains(midi_event.source);
                if audible && matches!(midi_event.event, MidiEventType::NoteOn(9, 75, _)) {
                    clicks += 1;
                }
            }
        }
        assert!(clicks > 50, "expected metronome clicks, got {clicks}");
    }

    fn test_sound_font() -> Arc<SoundFont> {
        let mut sf2 = TIMIDITY_SOUND_FONT;
        Arc::new(SoundFont::new(&mut sf2).unwrap())
    }

    fn test_renderer(
        font: &Arc<SoundFont>,
        sample_rate: u32,
        events: Vec<MidiEvent>,
    ) -> StreamRenderer {
        let mut sequence = MidiSequencer::new(events);
        sequence.set_tick(1000);
        StreamRenderer::new(
            Arc::new(Mutex::new(sequence)),
            Arc::new(MidiPlayerParams::new(120, 100)),
            Arc::new(Mutex::new(MidiOutput::new(
                AudioPlayer::make_synthesizer(font.clone(), sample_rate).unwrap(),
            ))),
            Arc::new(AtomicU32::new(0)),
            Arc::new(Notify::new()),
            sample_rate,
            2,
        )
    }

    fn timestamp(callback_ms: u64, playback_ms: u64) -> cpal::OutputStreamTimestamp {
        cpal::OutputStreamTimestamp {
            callback: cpal::StreamInstant::from_millis(callback_ms),
            playback: cpal::StreamInstant::from_millis(playback_ms),
        }
    }

    #[test]
    fn a_muted_note_cannot_release_another_track_on_the_same_key() {
        let font = test_sound_font();
        let render = |muted: bool, unmute_before_release: bool| {
            let mut events = vec![MidiEvent::new_note_on(1000, Track(0), 60, 100, 0)];
            if muted {
                events.extend([
                    MidiEvent::new_note_on(1000, Track(1), 60, 100, 0),
                    MidiEvent::new_note_off(1300, Track(1), 60, 0),
                ]);
            }
            events.push(MidiEvent::new_note_off(2600, Track(0), 60, 0));
            let mut renderer = test_renderer(&font, 48_000, events);
            renderer.player_params.toggle_track_mute(1);
            // 100 ms at 120 BPM advances 192 ticks.
            renderer.render(&mut [0.0; 9600], timestamp(0, 0));
            if unmute_before_release {
                renderer.player_params.toggle_track_mute(1);
            }
            let mut samples = vec![0.0; 48_000];
            renderer.render(&mut samples, timestamp(100, 100));
            samples
        };
        let reference = render(false, false);
        assert!(reference[24_000..].iter().any(|&s| s != 0.0));
        assert!(render(true, false) == reference);
        assert!(render(true, true) == reference);
    }

    #[test]
    fn muting_one_of_two_tracks_holding_a_key_preserves_the_other() {
        let font = test_sound_font();
        let render = |mute| {
            let events = vec![
                MidiEvent::new_note_on(1000, Track(0), 60, 100, 0),
                MidiEvent::new_note_on(1000, Track(1), 60, 100, 0),
                MidiEvent::new_note_off(1300, Track(1), 60, 0),
                MidiEvent::new_note_off(1800, Track(0), 60, 0),
            ];
            let mut renderer = test_renderer(&font, 48_000, events);
            renderer.render(&mut [0.0; 9600], timestamp(0, 0));
            if mute {
                renderer.player_params.toggle_track_mute(1);
            }
            let mut samples = vec![0.0; 96_000];
            renderer.render(&mut samples, timestamp(100, 100));
            samples
        };
        let reference = render(false);
        assert!(render(true) == reference);
        // The key continues to sound until the last owner releases it.
        let energy = |slice: &[f32]| slice.iter().map(|x| x * x).sum::<f32>();
        assert!(energy(&reference[24_000..28_000]) > 10.0 * energy(&reference[92_000..]));
    }

    #[test]
    fn mute_and_solo_restore_pitch_and_expression_before_the_next_note() {
        let font = test_sound_font();
        let render = |solo: bool, effects: bool| {
            let mut events = Vec::new();
            if effects {
                events.extend([
                    MidiEvent::new_midi_message(1000, Track(0), 0, 0xE0, 0, 110),
                    MidiEvent::new_midi_message(1000, Track(0), 0, 0xB0, 11, 40),
                    MidiEvent::new_midi_message(1300, Track(0), 0, 0xE0, 0, 64),
                    MidiEvent::new_midi_message(1300, Track(0), 0, 0xB0, 11, 127),
                ]);
            }
            events.push(MidiEvent::new_note_on(1500, Track(0), 60, 100, 0));
            let mut renderer = test_renderer(&font, 48_000, events);
            let toggle = |params: &MidiPlayerParams| {
                if solo {
                    params.toggle_track_solo(1);
                } else {
                    params.toggle_track_mute(0);
                }
            };
            renderer.render(&mut [0.0; 9600], timestamp(0, 0));
            toggle(&renderer.player_params);
            renderer.render(&mut [0.0; 9600], timestamp(100, 100));
            toggle(&renderer.player_params);
            let mut samples = vec![0.0; 9600];
            renderer.render(&mut samples, timestamp(200, 200));
            samples
        };
        let reference = render(false, false);
        assert!(reference.iter().any(|&s| s != 0.0));
        assert!(render(false, true) == reference);
        assert!(render(true, true) == reference);
    }

    #[test]
    fn unmuting_does_not_let_old_resets_override_another_tracks_effects() {
        let font = test_sound_font();
        let render = |late_resets| {
            let mut events = vec![
                MidiEvent::new_midi_message(1000, Track(0), 0, 0xE0, 0, 90),
                MidiEvent::new_midi_message(1000, Track(0), 0, 0xB0, 11, 40),
                MidiEvent::new_midi_message(1300, Track(1), 0, 0xE0, 0, 110),
                MidiEvent::new_midi_message(1300, Track(1), 0, 0xB0, 11, 60),
            ];
            if late_resets {
                events.extend([
                    MidiEvent::new_midi_message(1400, Track(0), 0, 0xE0, 0, 64),
                    MidiEvent::new_midi_message(1400, Track(0), 0, 0xB0, 11, 127),
                ]);
            }
            events.push(MidiEvent::new_note_on(1500, Track(1), 60, 100, 0));
            let mut renderer = test_renderer(&font, 48_000, events);
            renderer.render(&mut [0.0; 9600], timestamp(0, 0));
            renderer.player_params.toggle_track_mute(0);
            renderer.render(&mut [0.0; 9600], timestamp(100, 100));
            renderer.player_params.toggle_track_mute(0);
            let mut samples = vec![0.0; 9600];
            renderer.render(&mut samples, timestamp(200, 200));
            samples
        };
        let reference = render(false);
        assert!(reference.iter().any(|&s| s != 0.0));
        assert!(render(true) == reference);
    }

    #[test]
    fn finish_waits_for_device_playback_and_a_seek_cancels_the_old_deadline() {
        let font = test_sound_font();
        let mut renderer = test_renderer(
            &font,
            DEFAULT_SAMPLE_RATE,
            vec![
                MidiEvent::new_note_on(1000, Track(0), 60, 100, 0),
                MidiEvent::new_note_off(1001, Track(0), 60, 0),
            ],
        );
        // 200 ms spans two internal chunks. The device starts playing it at 40 ms.
        let mut output = vec![0.0; 2 * DEFAULT_SAMPLE_RATE as usize / 5];
        renderer.render(&mut output, timestamp(0, 40));
        assert!(!renderer.player_params.is_finished());
        let mut small = [0.0; 64];
        renderer.render(&mut small, timestamp(239, 240));
        assert!(!renderer.player_params.is_finished());

        renderer.sequencer.lock().unwrap().set_tick(1000);
        renderer.render(&mut output, timestamp(240, 250));
        assert!(!renderer.player_params.is_finished());
        renderer.render(&mut small, timestamp(449, 450));
        assert!(!renderer.player_params.is_finished());
        renderer.render(&mut small, timestamp(450, 451));
        assert!(renderer.player_params.is_finished());
    }

    #[test]
    fn tempo_changes_render_the_same_audio_across_callback_sizes_and_sample_rates() {
        let font = test_sound_font();
        for sample_rate in [DEFAULT_SAMPLE_RATE, 48_000] {
            // 64 ticks at 120 BPM and 32 ticks at 60 BPM each last 1/30 second.
            let first = sample_rate as usize / 30;
            let second = first * 2;
            let release = second + first / 2;
            let frames = sample_rate as usize / 10;
            let mut left = vec![0.0; frames];
            let mut right = vec![0.0; frames];
            let mut reference = AudioPlayer::make_synthesizer(font.clone(), sample_rate).unwrap();
            reference.render(&mut left[..first], &mut right[..first]);
            reference.note_on(0, 60, 100);
            reference.render(&mut left[first..second], &mut right[first..second]);
            reference.note_off(0, 60);
            reference.note_on(0, 67, 100);
            reference.render(&mut left[second..release], &mut right[second..release]);
            reference.note_off(0, 67);
            reference.render(&mut left[release..], &mut right[release..]);

            for callback_frames in [frames, 127] {
                let mut renderer = test_renderer(
                    &font,
                    sample_rate,
                    vec![
                        MidiEvent::new_note_on(1064, Track(0), 60, 100, 0),
                        MidiEvent::new_tempo_change(1064, 60),
                        MidiEvent::new_note_off(1096, Track(0), 60, 0),
                        MidiEvent::new_note_on(1096, Track(0), 67, 100, 0),
                        MidiEvent::new_note_off(1112, Track(0), 67, 0),
                    ],
                );
                let mut output = vec![0.0; frames * 2];
                for buffer in output.chunks_mut(callback_frames * 2) {
                    renderer.render(buffer, timestamp(0, 0));
                }
                for (i, &frame) in output.as_chunks::<2>().0.iter().enumerate() {
                    assert_eq!(
                        frame,
                        [left[i], right[i]],
                        "frame {i}, buffer {callback_frames}, rate {sample_rate}"
                    );
                }
            }
        }
    }

    #[test]
    fn audible_note_onsets_are_within_seven_frames_of_the_scheduled_frame() {
        let font = test_sound_font();
        for sample_rate in [DEFAULT_SAMPLE_RATE, 48_000] {
            let onset = |ticks| {
                let mut renderer = test_renderer(
                    &font,
                    sample_rate,
                    vec![MidiEvent::new_note_on(1000 + ticks, Track(0), 60, 100, 0)],
                );
                let mut output = [0.0; 512];
                for chunk in output.chunks_mut(22) {
                    renderer.render(chunk, timestamp(0, 0));
                }
                output
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .position(|stereo| stereo.iter().any(|&s| s != 0.0))
                    .unwrap()
            };
            let attack = onset(0);
            for ticks in 1..=8 {
                // At 120 BPM the score advances by 1920 ticks per second.
                let frame = (ticks * sample_rate).div_ceil(1920) as usize;
                let delay = onset(ticks) - attack;
                assert!(
                    (frame..=frame + 7).contains(&delay),
                    "tick {ticks} at {sample_rate} Hz: expected frame {frame}, heard {delay}"
                );
            }
        }
    }

    #[test]
    fn count_in_uses_the_meter_of_the_current_repeat_pass() {
        use crate::parser::model::MeasureHeader;
        let mut first = MeasureHeader {
            repeat_open: true,
            ..Default::default()
        };
        first.time_signature.numerator = 3;
        let second = MeasureHeader {
            start: first.start + first.length(),
            repeat_close: 1,
            ..Default::default()
        };
        let song = Rc::new(Song {
            measure_headers: vec![first, second],
            ..Default::default()
        });
        let timeline = Rc::new(PlaybackTimeline::new(&song.measure_headers));
        let repeat = playback_tick(song.measure_headers[0].start, timeline.order[2].1);
        let tick = Arc::new(AtomicU32::new(repeat - 1));
        let player = AudioPlayer::new(
            &song,
            100,
            None,
            tick.clone(),
            Arc::new(Notify::new()),
            timeline,
        )
        .unwrap();
        player.request_count_in();
        assert_eq!(
            player.player_params.take_count_in_request(),
            Some((4 * 960, 960))
        );
        tick.store(repeat, Ordering::Relaxed);
        player.request_count_in();
        assert_eq!(
            player.player_params.take_count_in_request(),
            Some((3 * 960, 960))
        );
    }

    #[test]
    fn stopping_returns_to_the_first_measure_at_the_song_tempo() {
        use crate::parser::song_parser_tests::parse_gp_file;
        use std::rc::Rc;
        use tokio::sync::Notify;

        let song = parse_gp_file("test-files/Demo v5.gp5").unwrap();
        let tempo = song.tempo.value;
        let first_measure = song.measure_headers[0].start;
        let timeline = Rc::new(PlaybackTimeline::new(&song.measure_headers));
        let current_tick = Arc::new(AtomicU32::new(FIRST_TICK));
        let notify = Arc::new(Notify::new());
        let mut player =
            AudioPlayer::new(&song, 100, None, current_tick, notify, timeline).unwrap();

        // a fresh player plays the first measure right away: the sequencer
        // waits one tick before it, to include its events
        let position = |player: &AudioPlayer| player.sequencer.lock().unwrap().get_tick();
        assert_eq!(position(&player), first_measure - 1);

        // as after a tempo change further in the song
        player.seek_to(player.timeline.seek_tick(10));
        player.player_params.set_tempo(tempo + 40);
        player.stop();
        assert_eq!(position(&player), first_measure - 1);
        assert_eq!(player.player_params.adjusted_tempo(), tempo);
    }

    #[test]
    fn seeking_updates_the_cursor_tick() {
        use crate::parser::song_parser_tests::parse_gp_file;
        use std::rc::Rc;
        use tokio::sync::Notify;

        let mut song = parse_gp_file("test-files/Demo v5.gp5").unwrap();
        song.measure_headers[10]
            .tempo_changes
            .push(crate::parser::model::TempoChange {
                offset: 240,
                bpm: 73,
            });
        let timeline = Rc::new(PlaybackTimeline::new(&song.measure_headers));
        let current_tick = Arc::new(AtomicU32::new(FIRST_TICK));
        let notify = Arc::new(Notify::new());
        let player =
            AudioPlayer::new(&song, 100, None, current_tick.clone(), notify, timeline).unwrap();

        // the count-in resolves the measure signature through the cursor
        // tick: seeking must move it
        player.seek_to(player.timeline.seek_tick(10));
        assert_eq!(
            current_tick.load(Ordering::Relaxed),
            player.timeline.seek_tick(10)
        );

        // beat-level seek lands inside the same measure
        player.seek_to(player.timeline.seek_tick(10) + 480);
        assert_eq!(player.player_params.adjusted_tempo(), 73);
        assert_eq!(
            current_tick.load(Ordering::Relaxed),
            player.timeline.seek_tick(10) + 480
        );
    }
}
