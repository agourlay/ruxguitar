//! Assign synthesizer channels and initialize each track's controllers.
use super::{CC_EXPRESSION, MAX_CHANNELS, MidiBuilder, Output};
use crate::audio::midi_event::{FIRST_TICK, MidiEvent};
use crate::parser::model::{MidiChannel, Song, Track};

// MIDI control change numbers. The coarse (MSB) controllers are the ones that
// matter here: their LSB counterparts leave the coarse byte at its default,
// which silently ignores the setting.
pub(super) const CC_BANK_SELECT: i32 = 0x00;
pub(super) const CC_VOLUME: i32 = 0x07;
const CC_PAN: i32 = 0x0A;
const CC_REVERB: i32 = 0x5B;
const CC_CHORUS: i32 = 0x5D;

pub(super) const PERCUSSION_CHANNEL: u8 = 9;

pub(super) fn allocate_channels(song: &Song) -> Vec<Option<MidiChannel>> {
    let mut track_channels: Vec<Option<MidiChannel>> = song
        .tracks
        .iter()
        .enumerate()
        .map(|(track_id, track)| track_midi_channel(song, track_id, track))
        .collect();
    route_main_channels(track_channels.iter_mut().flatten());
    route_effect_channels(track_channels.iter_mut().flatten());
    track_channels
}

impl MidiBuilder {
    /// Emit a control change (0xB0) for the given controller number, on
    /// both of the track's channels.
    pub(super) fn add_control_change(
        &mut self,
        output: Output,
        tick: u32,
        controller: i32,
        value: i32,
    ) {
        for channel in output.setup_channels() {
            self.add_event(MidiEvent::new_midi_message(
                tick,
                output.source,
                channel,
                0xB0,
                controller,
                value,
            ));
        }
    }

    pub(super) fn add_program_selection(&mut self, output: Output, tick: u32, program: i32) {
        for channel in output.setup_channels() {
            self.add_event(MidiEvent::new_midi_message(
                tick,
                output.source,
                channel,
                0xC0,
                program,
                0,
            ));
        }
    }

    /// Set the pitch bend range to 12 semitones through RPN 0/0.
    fn add_pitch_bend_range(&mut self, output: Output, tick: u32) {
        // RPN MSB: select RPN group (usually 0)
        self.add_control_change(output, tick, 0x65, 0);
        // RPN LSB: select RPN 0/0 (pitch bend sensitivity)
        self.add_control_change(output, tick, 0x64, 0);
        // Data entry MSB: the range in semitones
        self.add_control_change(output, tick, 0x06, 12);
        // Data entry LSB: cents (usually 0)
        self.add_control_change(output, tick, 0x26, 0);
    }

    pub(super) fn add_track_channel_midi_control(
        &mut self,
        track_id: u8,
        midi_channel: &MidiChannel,
    ) {
        // publish MIDI control messages for the track channels at the start
        let tick = FIRST_TICK;
        let output = Output::for_channel(track_id, midi_channel);
        let mut control = |controller, value| {
            self.add_control_change(output, tick, controller, value);
        };
        control(CC_VOLUME, i32::from(midi_channel.volume));
        control(CC_PAN, i32::from(midi_channel.balance));
        control(CC_EXPRESSION, 127);
        control(CC_CHORUS, i32::from(midi_channel.chorus));
        control(CC_REVERB, i32::from(midi_channel.reverb));
        // phaser and tremolo are left out: the synthesizer has neither
        control(CC_BANK_SELECT, bank_select(midi_channel));
        self.add_program_selection(output, tick, midi_channel.instrument);
        self.add_pitch_bend_range(output, tick);
    }
}

/// The MIDI channel a track plays on, or `None` when the song does not define
/// it, in which case the track is skipped like in TuxGuitar.
fn track_midi_channel(song: &Song, track_id: usize, track: &Track) -> Option<MidiChannel> {
    let Some(midi_channel) = song
        .midi_channels
        .iter()
        .find(|c| c.channel_id == track.channel_id)
    else {
        log::warn!(
            "midi channel {} not found for track {track_id} - skipping track",
            track.channel_id
        );
        return None;
    };
    Some(midi_channel.clone())
}

/// The bank select value of a channel. A synthesizer plays the percussion
/// channel from the drum bank (128) on its own and adds the selected bank to
/// it, so drums select 0; other banks are capped to a valid MIDI value.
pub(super) fn bank_select(midi_channel: &MidiChannel) -> i32 {
    if midi_channel.is_percussion() {
        0
    } else {
        i32::from(midi_channel.bank.min(127))
    }
}

/// Bring every track's main channel within the synthesizer's 16 channels.
///
/// GP files can use up to 64 channels (four ports of 16). An out-of-range
/// channel takes the first channel no other track uses, and the tracks sharing
/// it keep sharing its replacement. When none is left, it falls back to the
/// last channel, sharing it with the tracks already there.
pub(super) fn route_main_channels<'a>(channels: impl Iterator<Item = &'a mut MidiChannel>) {
    let mut channels: Vec<&mut MidiChannel> = channels.collect();
    let mut taken: Vec<u8> = channels
        .iter()
        .map(|c| c.channel_id)
        .filter(|&c| c < MAX_CHANNELS)
        .collect();
    taken.push(PERCUSSION_CHANNEL);

    // (file channel, synthesizer channel) of the out-of-range channels
    let mut moved: Vec<(u8, u8)> = Vec::new();
    for channel in &mut channels {
        let file_channel = channel.channel_id;
        if file_channel < MAX_CHANNELS {
            continue;
        }
        let routed = if let Some(&(_, routed)) = moved.iter().find(|(f, _)| *f == file_channel) {
            routed
        } else {
            let routed = if channel.is_percussion() {
                PERCUSSION_CHANNEL
            } else if let Some(free) = (0..MAX_CHANNELS).find(|c| !taken.contains(c)) {
                taken.push(free);
                free
            } else {
                log::warn!("no free midi channel left for channel {file_channel}");
                MAX_CHANNELS - 1
            };
            moved.push((file_channel, routed));
            routed
        };
        channel.channel_id = routed;
    }
}

/// Set the effect channel of each track's channel.
///
/// Like TuxGuitar's `GMChannelRouter`, the effect channel must not be shared
/// with another track, or its pitch bends and program would reach that track's
/// notes. The file's choices are kept when free, then the channels left
/// without one get the first free channel, else their main channel (their
/// effects then bend the whole channel). Percussion never bends, so it keeps a
/// single channel. Tracks sharing a main channel share its effect channel.
pub(super) fn route_effect_channels<'a>(channels: impl Iterator<Item = &'a mut MidiChannel>) {
    let mut channels: Vec<&mut MidiChannel> = channels.collect();
    let mut taken: Vec<u8> = channels.iter().map(|c| c.channel_id).collect();
    taken.push(PERCUSSION_CHANNEL);
    let is_free = |channel: u8, taken: &[u8]| {
        channel < MAX_CHANNELS && channel != PERCUSSION_CHANNEL && !taken.contains(&channel)
    };

    // (main, effect) for each main channel, in track order
    let mut routes: Vec<(u8, Option<u8>)> = Vec::new();
    for channel in &channels {
        let main = channel.channel_id;
        if routes.iter().any(|(m, _)| *m == main) {
            continue;
        }
        let effect = if channel.is_percussion() {
            Some(main)
        } else if is_free(channel.effect_channel_id, &taken) {
            taken.push(channel.effect_channel_id);
            Some(channel.effect_channel_id)
        } else {
            None
        };
        routes.push((main, effect));
    }
    for (main, effect) in &mut routes {
        if effect.is_none() {
            let free = (0..MAX_CHANNELS).find(|&c| is_free(c, &taken));
            taken.extend(free);
            *effect = Some(free.unwrap_or(*main));
        }
    }

    for channel in &mut channels {
        if let Some(&(_, Some(effect))) = routes.iter().find(|(m, _)| *m == channel.channel_id) {
            channel.effect_channel_id = effect;
        }
    }
}
