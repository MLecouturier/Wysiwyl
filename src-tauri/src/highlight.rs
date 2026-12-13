//! Synth highlight: a static picture of what a synthesizer will play for
//! every pixel of the grid, painted over the image to help choosing the
//! zones.
//!
//! The command returns a raw RGBA buffer at the *grid* resolution (not the
//! displayed image's), which the main window paints on a full-size canvas.
//! Everything it shows comes from the very functions the metronome thread
//! plays with — [`mono_note_for`], [`effective_note_for`],
//! [`pick_note_length_kind`] — so the picture cannot drift from the sound.
//!
//! Two modes:
//!
//! - **Note**: each pixel takes the hue of the note it will play — the centre
//!   of the band of image hues the engine maps to that note, so the color read
//!   at a pixel is exactly what that pixel plays, and two pixels playing the
//!   same note share a color. Range filters and the scale are part of that
//!   band (selecting the bass range spreads the whole hue circle over A0–B2,
//!   like the ruler under the hue-shift slider), and so is the hue shift: the
//!   painted hue is the *image's* own, the shift moves which pixels land on
//!   the note. In the sector mappings the whole pitch class shares the hue of
//!   its sector and the octave is read from the saturation (ascending sectors
//!   raise it with the octave, descending sectors lower it). A silent pixel
//!   (muted by hand, fully transparent, or polyphonic with every channel
//!   disabled) is a neutral dark grey. The chance draw is *not* represented:
//!   it is re-rolled on every step, so it has no static answer (the picture
//!   shows the note the pixel would play).
//! - **Rhythm**: each pixel is a grey level of the note length the engine
//!   picks for it (sixteenth = black … whole = white), on an absolute scale
//!   independent of which lengths are enabled. The ternary (triplet) factor
//!   does not change the nuance: only the *base* duration does, exactly like
//!   playback, where the shape of the step changes but the order of the
//!   durations does not. Mute and alpha are ignored here: the engine picks a
//!   duration for a silenced pixel too.
//!
//! This state is purely visual and ephemeral: nothing is persisted, and the
//! projection window never receives it.

use crate::config::ConfigState;
use crate::error::{err, AppError};
use crate::image_processing::rgba_ipc_response_raw;
use crate::locks::MutexExt;
use crate::metronome::{
    effective_note_for, luma_to_level, mono_note_for, pick_note_length_kind, pitches_of_class,
    pixel_hue, pixel_luma, HueSectors, NoteRanges, MAX_CLASS_PITCHES,
};
use crate::state::{ImageState, NoteLength, NoteMapping, SynthConfig, SynthMode, SynthState};
use crate::zone::Zone;
use image::GenericImageView;
use serde::Deserialize;
use tauri::{AppHandle, Manager};

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

/// Saturation of a note's hue. Vivid enough to read as a color, muted enough
/// that the note identity stays comfortable on a grid of thousands of cells.
const NOTE_HIGHLIGHT_SATURATION: f32 = 0.70;

/// Brightness of a note's hue: constant for every pixel, in both mappings.
const NOTE_HIGHLIGHT_VALUE: f32 = 0.85;

/// Half-span of the saturation variation across the octaves of one pitch
/// class (sector mappings): the lowest octave sits at
/// `NOTE_HIGHLIGHT_SATURATION - NOTE_HIGHLIGHT_OCTAVE_SPAN`, the highest at
/// `NOTE_HIGHLIGHT_SATURATION + NOTE_HIGHLIGHT_OCTAVE_SPAN`.
const NOTE_HIGHLIGHT_OCTAVE_SPAN: f32 = 0.25;

/// Level of a pixel that plays nothing in the note highlight: a neutral dark
/// grey, readable on any image and clearly outside the note palette.
const NOTE_HIGHLIGHT_SILENT_LEVEL: u8 = 40;

/// Absolute grey scale of the rhythm highlight, one level per note length.
/// A sixteenth is black, a whole note white; the values do not depend on
/// which lengths are enabled (a single enabled length therefore paints one
/// flat shade).
const RHYTHM_SIXTEENTH_LEVEL: u8 = 0;
const RHYTHM_EIGHTH_LEVEL: u8 = 64;
const RHYTHM_QUARTER_LEVEL: u8 = 128;
const RHYTHM_HALF_LEVEL: u8 = 192;
const RHYTHM_WHOLE_LEVEL: u8 = 255;

// ---------------------------------------------------------------------------
// Modes
// ---------------------------------------------------------------------------

/// What the highlight shows. Serialized in `snake_case`, matching the
/// frontend's own state strings ("note" / "rhythm").
#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HighlightMode {
    /// Hue of the note each pixel plays.
    Note,
    /// Grey level of the duration each pixel plays.
    Rhythm,
}

// ---------------------------------------------------------------------------
// Note highlight
// ---------------------------------------------------------------------------

/// Probes taken along the axis a pixel value travels on (the hue circle for a
/// monophonic synth, the channel value for a polyphonic voice): a 0.25° step.
/// The narrowest band the mapping can produce is one of the 128 equal notes of
/// the full range (~2.8°), so every note the engine can play is reached by at
/// least ten probes.
const NOTE_PROBES: usize = 1440;

/// The band of pixel values that plays each note, as the centre of its widest
/// stretch, probed from the engine's own mapping: the color a note is painted
/// with is derived from a pixel value that provably plays it — range filters,
/// scale, tonic and hue shift are all accounted for, and none of the mapping is
/// duplicated here.
struct NoteBands {
    centres: [f32; 128], // position along the axis, 0–1
    known: [bool; 128],
}

impl NoteBands {
    /// Probes `note_at` around the axis. A band is a maximal run of
    /// consecutive probes playing the same note; the circle closes on itself
    /// for the hue axis, so a band may wrap around 0°/360°.
    fn probe(mut note_at: impl FnMut(f32) -> u8) -> Self {
        let sample = |index: usize| -> u8 { note_at((index as f32 + 0.5) / NOTE_PROBES as f32) };
        let samples: Vec<u8> = (0..NOTE_PROBES).map(sample).collect();

        // Widest run found for each note, as (start, length), walked over two
        // laps so a run straddling the seam is measured in one piece.
        let mut best = [(0usize, 0usize); 128];
        let mut index = 0;
        while index < 2 * NOTE_PROBES {
            let note = samples[index % NOTE_PROBES] as usize;
            let mut length = 1;
            while length < NOTE_PROBES && samples[(index + length) % NOTE_PROBES] as usize == note {
                length += 1;
            }
            // Runs are visited from their start, which is in the first lap
            // (a wrapped one included); the second lap only measures them.
            if index < NOTE_PROBES && length > best[note].1 {
                best[note] = (index, length);
            }
            index += length;
        }

        let mut bands = Self {
            centres: [0.0; 128],
            known: [false; 128],
        };
        for (note, &(start, length)) in best.iter().enumerate() {
            if length == 0 {
                continue;
            }
            let middle = (start + length / 2) % NOTE_PROBES;
            bands.centres[note] = (middle as f32 + 0.5) / NOTE_PROBES as f32;
            bands.known[note] = true;
        }
        bands
    }

    /// Axis position (0–1) whose pixel value plays `note`.
    fn position(&self, note: u8) -> Option<f32> {
        let note = note as usize;
        self.known[note].then_some(self.centres[note])
    }
}

/// Range filter of the voice the highlight shows (see [`pixel_note`]).
fn shown_voice(config: &SynthConfig) -> Option<[bool; 3]> {
    match config.mode {
        SynthMode::Monophonic => Some(config.mono_note_range),
        SynthMode::Polyphonic => {
            let index = (0..3).find(|&i| config.channel_enabled[i])?;
            Some(config.voice_note_ranges[index])
        }
    }
}

/// Colors the notes of one highlight picture: the hue each note is painted
/// with, and the mapping it was probed from.
///
/// Built once per request (a few thousand engine calls), then queried per
/// pixel: the per-pixel loop only looks a note up.
struct NotePainter<'a> {
    config: &'a SynthConfig,
    bounds: &'a [(u8, u8); 3],
    toggles: [bool; 3],
    bands: NoteBands,
    /// Monophonic sector mapping: the hue encodes the pitch class (the octave
    /// lives in the saturation), so it is not probed per note.
    sectors: bool,
}

impl<'a> NotePainter<'a> {
    fn new(config: &'a SynthConfig, bounds: &'a [(u8, u8); 3]) -> Self {
        let toggles = shown_voice(config).unwrap_or([false; 3]);
        let bands = match config.mode {
            SynthMode::Monophonic => NoteBands::probe(|position| {
                mono_note_for(config, Some(position * 360.0), bounds, &toggles)
            }),
            SynthMode::Polyphonic => {
                NoteBands::probe(|position| effective_note_for(config, position, bounds, &toggles))
            }
        };
        Self {
            config,
            bounds,
            toggles,
            bands,
            sectors: config.mode == SynthMode::Monophonic
                && config.note_mapping != NoteMapping::Linear,
        }
    }

    /// Hue, saturation and value of a note. The hue is a *pixel* value — the
    /// centre of the band that plays the note, hue shift excluded (the axis is
    /// the image's own), matching the ruler under the hue-shift slider: two
    /// pixels playing the same note share a color, and the color read at a
    /// pixel is exactly what the engine makes it play.
    fn hsv(&self, note: u8) -> (f32, f32, f32) {
        if self.sectors {
            let descending = self.config.note_mapping == NoteMapping::SectorsDescending;
            if let Some(hsv) = self.sector_hsv(note, descending) {
                return hsv;
            }
        }
        // Last resort (a note the shown voice cannot produce, which the sector
        // mapping's own fallback can hand out on a range too narrow for the
        // scale): its equal share of the circle.
        let position = self
            .bands
            .position(note)
            .unwrap_or_else(|| (note as f32 + 0.5) / 128.0);
        (
            position * 360.0,
            NOTE_HIGHLIGHT_SATURATION,
            NOTE_HIGHLIGHT_VALUE,
        )
    }

    /// Sector-mapping color of a note: `None` when the note has no sector (a
    /// pitch class absent from the scale, which the fallback of the sector
    /// mapping can produce on a range too narrow for the scale).
    fn sector_hsv(&self, note: u8, descending: bool) -> Option<(f32, f32, f32)> {
        let sectors = HueSectors::new(&self.config.scale, self.config.scale_root);
        let pitch_class = note % 12;
        let sector = sectors
            .as_slice()
            .iter()
            .find(|sector| sector.pitch_class == pitch_class)?;
        // Centre of the sector, brought back to the image's own hue axis: the
        // hue shift is what moved the sector on the slider.
        let hue = ((sector.start + sector.end) / 2.0 - f64::from(self.config.hue_shift))
            .rem_euclid(360.0) as f32;

        // Rank of the note among the octaves of its class inside the enabled
        // ranges (exactly the list the sector mapping picks from), centred in
        // its band so a single octave sits on the base saturation.
        let ranges = NoteRanges::new(self.bounds, &self.toggles);
        let (pitches, count): ([u8; MAX_CLASS_PITCHES], usize) =
            pitches_of_class(pitch_class, &ranges);
        let octaves = &pitches[..count];
        let rank = octaves.iter().position(|&pitch| pitch == note)?;
        let position = (rank as f32 + 0.5) / count as f32;
        let position = if descending { 1.0 - position } else { position };
        let saturation = (NOTE_HIGHLIGHT_SATURATION
            + NOTE_HIGHLIGHT_OCTAVE_SPAN * (position - 0.5) * 2.0)
            .clamp(0.0, 1.0);
        Some((hue, saturation, NOTE_HIGHLIGHT_VALUE))
    }
}

/// The note the engine plays for a pixel. Monophonic: the hue of the pixel
/// through the synth's mapping. Polyphonic: a single pixel cannot show a chord,
/// so the *first enabled voice* (R, then G, then B) is shown — the order the
/// card lists them in — and the other voices stay readable in the card's
/// pixel-info panel and the channel overlay. `None` means the pixel sounds
/// nothing (every voice disabled).
fn pixel_note(config: &SynthConfig, bounds: &[(u8, u8); 3], r: u8, g: u8, b: u8) -> Option<u8> {
    match config.mode {
        SynthMode::Monophonic => {
            let toggles = config.mono_note_range;
            Some(mono_note_for(config, pixel_hue(r, g, b), bounds, &toggles))
        }
        SynthMode::Polyphonic => {
            let index = (0..3).find(|&i| config.channel_enabled[i])?;
            let toggles = config.voice_note_ranges[index];
            let value = [r, g, b][index];
            Some(effective_note_for(
                config,
                value as f32 / 255.0,
                bounds,
                &toggles,
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Rhythm highlight
// ---------------------------------------------------------------------------

/// Grey level of a note length on the absolute rhythm scale (independent of
/// which lengths are enabled, of the ternary factor and of the direction).
pub(crate) fn length_grey_level(length: NoteLength) -> u8 {
    match length {
        NoteLength::Sixteenth => RHYTHM_SIXTEENTH_LEVEL,
        NoteLength::Eighth => RHYTHM_EIGHTH_LEVEL,
        NoteLength::Quarter => RHYTHM_QUARTER_LEVEL,
        NoteLength::Half => RHYTHM_HALF_LEVEL,
        NoteLength::Whole => RHYTHM_WHOLE_LEVEL,
    }
}

/// Grey level of a pixel in the rhythm highlight: the base note length the
/// engine would pick from its brightness (`note_length_reversed` included),
/// even when no length is enabled (the engine then plays plain quarter-note
/// steps).
pub(crate) fn rhythm_grey_level(config: &SynthConfig, luma: f32) -> u8 {
    length_grey_level(pick_note_length_kind(config, luma_to_level(luma)))
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// HSV (hue in degrees, saturation and value in 0–1) to 8-bit RGB.
fn hsv_to_rgb(hue: f32, saturation: f32, value: f32) -> [u8; 3] {
    let sector = hue.rem_euclid(360.0) / 60.0;
    let saturation = saturation.clamp(0.0, 1.0);
    let value = value.clamp(0.0, 1.0);
    let chroma = value * saturation;
    let x = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let (r, g, b) = match sector as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let lift = value - chroma;
    let channel = |c: f32| ((c + lift) * 255.0).round().clamp(0.0, 255.0) as u8;
    [channel(r), channel(g), channel(b)]
}

/// Colour of one pixel of the highlight (opaque RGBA).
///
/// `manual_mute` is the synth's silence zone covering this pixel. In the note
/// highlight it paints the pixel neutral, like a fully transparent one; in
/// the rhythm highlight it is ignored (the duration is picked for silenced
/// pixels too, see the module documentation).
fn highlight_pixel_color(
    config: &SynthConfig,
    painter: &NotePainter,
    mode: HighlightMode,
    pixel: [u8; 4],
    manual_mute: bool,
) -> [u8; 4] {
    let [r, g, b, a] = pixel;
    match mode {
        HighlightMode::Rhythm => {
            let level = rhythm_grey_level(config, pixel_luma(r, g, b));
            [level, level, level, 255]
        }
        HighlightMode::Note => {
            let silent = [NOTE_HIGHLIGHT_SILENT_LEVEL; 3];
            if manual_mute || a == 0 {
                return [silent[0], silent[1], silent[2], 255];
            }
            let Some(note) = pixel_note(config, painter.bounds, r, g, b) else {
                return [silent[0], silent[1], silent[2], 255];
            };
            let (hue, saturation, value) = painter.hsv(note);
            let [r, g, b] = hsv_to_rgb(hue, saturation, value);
            [r, g, b, 255]
        }
    }
}

/// The manual silence of every cell of the grid, flattened row by row: the
/// per-pixel form of `pixel_in_zones`, so the bulk loop does not walk the
/// zone list once per pixel.
fn mute_mask(zones: &[Zone], width: usize, height: usize) -> Vec<bool> {
    let mut mask = vec![false; width.saturating_mul(height)];
    if width == 0 || height == 0 {
        return mask;
    }
    for zone in zones {
        for run in &zone.runs {
            let y = run.y as usize;
            if y >= height {
                continue;
            }
            let x0 = (run.x0 as usize).min(width - 1);
            let x1 = (run.x1 as usize).min(width - 1);
            for x in x0..=x1 {
                mask[y * width + x] = true;
            }
        }
    }
    mask
}

/// Renders the whole highlight grid: `rgba` is the processed grid's flat RGBA
/// buffer (the very pixels the metronome reads), `width` × `height` its
/// dimensions. Returns a flat RGBA buffer of the same size.
pub(crate) fn highlight_buffer(
    config: &SynthConfig,
    mode: HighlightMode,
    bounds: &[(u8, u8); 3],
    mute_zones: &[Zone],
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return Vec::new(); // defensive: no grid, nothing to paint
    }
    // The note → colour table is built once for the whole picture.
    let painter = NotePainter::new(config, bounds);
    let muted = mute_mask(mute_zones, w, h);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let index = y * w + x;
            let source = index * 4;
            let pixel = [
                rgba[source],
                rgba[source + 1],
                rgba[source + 2],
                rgba[source + 3],
            ];
            let color = highlight_pixel_color(config, &painter, mode, pixel, muted[index]);
            out[source..source + 4].copy_from_slice(&color);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Command
// ---------------------------------------------------------------------------

/// Highlights, for one synth, what each pixel of the grid will play.
///
/// Returns the raw IPC envelope of an image response (12-byte header + flat
/// RGBA, decoded by `decodePixelResponse` on the frontend) at the grid
/// resolution. Reads the *live* state — the processed image the metronome
/// reads (image LFOs included) and the synth's current configuration (hue
/// shift LFO included), so the picture always matches what is heard.
///
/// The work runs on a blocking thread and copies the grid out under the
/// locks, the computation itself happening outside them: the metronome thread
/// must never wait for a visualization.
#[tauri::command]
pub async fn get_synth_highlight_buffer(
    app: AppHandle,
    id: u32,
    mode: HighlightMode,
) -> Result<tauri::ipc::Response, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        // Configuration first: it is never held with the image or the synths
        // (see locks.rs).
        let bounds = app
            .state::<ConfigState>()
            .config
            .lock_safe()
            .note_range_bounds;

        // Image then synths, in the mandated order (see locks.rs).
        let (config, mute_zones, width, height, rgba) = {
            let image_state = app.state::<ImageState>();
            let synth_state = app.state::<SynthState>();
            let image = image_state.processed.lock_safe();
            let image = image.as_ref().ok_or_else(|| err("no_processed_image"))?;
            let synths = synth_state.synths.lock_safe();
            let synth = synths
                .get(&id)
                .ok_or_else(|| err("synth_not_found").with_param("id", id))?;
            let (width, height) = image.dimensions();
            (
                synth.config.clone(),
                synth.mute_zones.clone(),
                width,
                height,
                image.to_rgba8().into_raw(),
            )
        };

        let buffer = highlight_buffer(&config, mode, &bounds, &mute_zones, width, height, &rgba);
        Ok(rgba_ipc_response_raw(width, height, buffer))
    })
    .await
    .map_err(|e| err("processing_failed").with_param("details", e))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Scale;
    use std::collections::BTreeSet;

    const BOUNDS: [(u8, u8); 3] = [(21, 47), (48, 71), (72, 108)];
    const NO_FILTER: [bool; 3] = [false, false, false];
    const BASS_ONLY: [bool; 3] = [true, false, false];

    fn config() -> SynthConfig {
        SynthConfig::default()
    }

    fn bass_config() -> SynthConfig {
        SynthConfig {
            mono_note_range: BASS_ONLY,
            ..SynthConfig::default()
        }
    }

    fn major() -> Scale {
        Scale {
            name: "Major".to_string(),
            notes: vec![0, 2, 4, 5, 7, 9, 11],
        }
    }

    fn sector_config(mapping: NoteMapping) -> SynthConfig {
        SynthConfig {
            mode: SynthMode::Monophonic,
            note_mapping: mapping,
            scale: major(),
            scale_root: 0,
            note_lengths: vec![NoteLength::Quarter],
            ..SynthConfig::default()
        }
    }

    fn painter_for(config: &SynthConfig) -> NotePainter<'_> {
        NotePainter::new(config, &BOUNDS)
    }

    /// Every note the monophonic mapping of `config` can produce, found by
    /// scanning the hue circle (the references the round-trip tests use).
    fn producible_notes(config: &SynthConfig, toggles: [bool; 3]) -> Vec<u8> {
        let mut seen = BTreeSet::new();
        for probe in 0..NOTE_PROBES {
            let hue = (probe as f32 + 0.5) / NOTE_PROBES as f32 * 360.0;
            seen.insert(mono_note_for(config, Some(hue), &BOUNDS, &toggles));
        }
        seen.into_iter().collect()
    }

    /// Hue of a painted RGB colour, read back with the engine's own hue
    /// analysis (rounded to the degree).
    fn hue_of(color: [u8; 4]) -> f32 {
        let hue = pixel_hue(color[0], color[1], color[2]).expect("a note colour is never grey");
        hue.round()
    }

    fn saturation_of(color: [u8; 4]) -> f32 {
        let (r, g, b) = (
            color[0] as f32 / 255.0,
            color[1] as f32 / 255.0,
            color[2] as f32 / 255.0,
        );
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        if max <= f32::EPSILON {
            0.0
        } else {
            (max - min) / max
        }
    }

    // --- Note highlight: the painted hue is what the engine plays ---

    #[test]
    fn the_painted_hue_plays_the_note() {
        // The central invariant: a pixel painted with a note's hue makes the
        // engine play that very note — whatever the range filters, the scale
        // and the hue shift.
        let mut shifted = config();
        shifted.hue_shift = 120;
        let mut scaled = config();
        scaled.scale = major();
        let mut both = shifted.clone();
        both.scale = major();
        let mut narrow = bass_config();
        narrow.hue_shift = 30;

        for config in [config(), bass_config(), shifted, scaled, both, narrow] {
            let painter = painter_for(&config);
            let toggles = config.mono_note_range;
            for note in producible_notes(&config, toggles) {
                let (hue, _, _) = painter.hsv(note);
                assert_eq!(
                    mono_note_for(&config, Some(hue), &BOUNDS, &toggles),
                    note,
                    "the hue {hue} painted for note {note} does not play it"
                );
            }
        }
    }

    #[test]
    fn a_range_filter_spreads_the_hue_circle_over_its_notes() {
        // Regression: with only the bass range (A0–B2) selected, the whole
        // hue circle is remapped onto 21…47, so the picture must sweep the
        // circle (red near A0 … red near B2) instead of the few green/yellow
        // degrees of a note's absolute MIDI position.
        let config = bass_config();
        let painter = painter_for(&config);
        let a0 = painter.hsv(21).0;
        let b2 = painter.hsv(47).0;
        assert!(a0 < 30.0, "A0 should sit in the red/orange hues, got {a0}");
        assert!(b2 > 330.0, "B2 should close the circle, got {b2}");
        // Every note in between walks forward through the circle
        let mut previous = a0;
        for note in 22..=47u8 {
            let hue = painter.hsv(note).0;
            assert!(
                hue > previous,
                "note {note} does not follow note {}",
                note - 1
            );
            previous = hue;
        }
        // Without a filter, the same note keeps its own share of the circle
        let open_config = SynthConfig::default();
        let open = painter_for(&open_config);
        assert!((open.hsv(21).0 - 60.5).abs() < 1.0);
    }

    #[test]
    fn the_hue_shift_rotates_the_painted_hues() {
        // The painted hue is the image's own: shifting the mapping by 90°
        // moves every note's hue back by 90° (and it still plays the note).
        let plain = config();
        let shifted = SynthConfig {
            hue_shift: 90,
            ..config()
        };
        let before = painter_for(&plain);
        let after = painter_for(&shifted);
        for note in [0u8, 24, 60, 96, 127] {
            let delta = (before.hsv(note).0 - after.hsv(note).0).rem_euclid(360.0);
            assert!(
                (delta - 90.0).abs() < 1.0,
                "note {note}: a 90° shift moved its hue by {delta}°"
            );
        }
    }

    #[test]
    fn the_linear_mapping_gives_every_note_its_own_hue() {
        let config = config();
        let painter = painter_for(&config);
        let hues: Vec<u16> = (0..=127u8)
            .map(|note| painter.hsv(note).0.round() as u16)
            .collect();
        for pair in hues.windows(2) {
            assert_ne!(pair[0], pair[1], "two consecutive notes share a hue");
        }
        assert_eq!(
            hues.iter().collect::<std::collections::HashSet<_>>().len(),
            128
        );
    }

    #[test]
    fn the_linear_highlight_keeps_saturation_and_value_constant() {
        let config = config();
        let painter = painter_for(&config);
        for note in [0u8, 24, 60, 100, 127] {
            let (_, saturation, value) = painter.hsv(note);
            assert!((saturation - NOTE_HIGHLIGHT_SATURATION).abs() < f32::EPSILON);
            assert!((value - NOTE_HIGHLIGHT_VALUE).abs() < f32::EPSILON);
        }
    }

    // --- Note highlight: sector mappings ---

    #[test]
    fn a_pitch_class_shares_one_hue_across_its_octaves() {
        for mapping in [
            NoteMapping::SectorsAscending,
            NoteMapping::SectorsDescending,
        ] {
            let config = sector_config(mapping);
            let sectors = HueSectors::new(&config.scale, config.scale_root);
            let tonic = sectors
                .as_slice()
                .iter()
                .find(|sector| sector.pitch_class == 0)
                .expect("the major scale holds its tonic");
            let expected = (tonic.start + tonic.end) / 2.0;
            let painter = painter_for(&config);
            for octave in [24u8, 48, 72, 96] {
                let (hue, _, _) = painter.hsv(octave);
                assert!(
                    (f64::from(hue) - expected).abs() < 1e-4,
                    "note {octave} left its sector hue"
                );
            }
        }
    }

    #[test]
    fn the_sector_hue_plays_the_class_of_the_note() {
        // Consistency with the engine: painted with the highlight hue of a
        // note of the scale, a pixel makes the engine play a note of that
        // pitch class (the colour encodes the class, the saturation the
        // octave). Holds with the hue shift too, since the hue is the image's.
        for mapping in [
            NoteMapping::SectorsAscending,
            NoteMapping::SectorsDescending,
        ] {
            for shift in [0u16, 45, 210] {
                let config = SynthConfig {
                    hue_shift: shift,
                    ..sector_config(mapping)
                };
                let painter = painter_for(&config);
                for note in 0..=127u8 {
                    if !config.scale.notes.contains(&(note % 12)) {
                        continue; // off-scale: the fallback paints it
                    }
                    let (hue, _, _) = painter.hsv(note);
                    let played = mono_note_for(&config, Some(hue), &BOUNDS, &NO_FILTER);
                    assert_eq!(
                        played % 12,
                        note % 12,
                        "note {note} ({mapping:?}, shift {shift}) is painted as another class"
                    );
                }
            }
        }
    }

    #[test]
    fn the_octave_raises_or_lowers_the_saturation_with_the_mapping_direction() {
        let ascending = sector_config(NoteMapping::SectorsAscending);
        let descending = sector_config(NoteMapping::SectorsDescending);
        // Low and high C
        let low = 24u8;
        let high = 96u8;
        let up = painter_for(&ascending);
        let down = painter_for(&descending);
        let low_sat = up.hsv(low).1;
        let high_sat = up.hsv(high).1;
        assert!(high_sat > low_sat, "ascending sectors must brighten upward");
        let low_sat = down.hsv(low).1;
        let high_sat = down.hsv(high).1;
        assert!(high_sat < low_sat, "descending sectors must darken upward");
        // The variation stays inside a readable band
        for mapping in [
            NoteMapping::SectorsAscending,
            NoteMapping::SectorsDescending,
        ] {
            let config = sector_config(mapping);
            let painter = painter_for(&config);
            for note in 0..=127u8 {
                let (_, saturation, _) = painter.hsv(note);
                assert!(saturation > 0.2 && saturation < 1.0);
            }
        }
    }

    #[test]
    fn a_single_octave_sits_on_the_base_saturation() {
        // Narrow bass filter (24–35): a single C in range, so no octave to
        // spread the saturation over
        let config = bass_config();
        let bounds: [(u8, u8); 3] = [(24, 35), (48, 71), (72, 108)];
        let painter = NotePainter::new(&config, &bounds);
        let (_, saturation, _) = painter.hsv(24);
        assert!((saturation - NOTE_HIGHLIGHT_SATURATION).abs() < 1e-6);
    }

    #[test]
    fn an_off_scale_note_falls_back_to_its_share_of_the_circle() {
        // 25 is not in the major scale: the sector mapping never paints it, so
        // the last-resort color is its equal share of the circle.
        let config = sector_config(NoteMapping::SectorsAscending);
        let painter = painter_for(&config);
        let (hue, saturation, _) = painter.hsv(25);
        assert!((hue - (25.5 / 128.0) * 360.0).abs() < 1e-3);
        assert!((saturation - NOTE_HIGHLIGHT_SATURATION).abs() < f32::EPSILON);
    }

    // --- Note highlight: pixels ---

    #[test]
    fn a_silent_pixel_is_neutral_grey() {
        let config = config();
        let painter = painter_for(&config);
        let grey = [NOTE_HIGHLIGHT_SILENT_LEVEL; 3];
        // Manually muted
        let painted = highlight_pixel_color(
            &config,
            &painter,
            HighlightMode::Note,
            [255, 0, 0, 255],
            true,
        );
        assert_eq!(painted, [grey[0], grey[1], grey[2], 255]);
        // Fully transparent
        let painted = highlight_pixel_color(
            &config,
            &painter,
            HighlightMode::Note,
            [255, 0, 0, 0],
            false,
        );
        assert_eq!(painted, [grey[0], grey[1], grey[2], 255]);
        // Polyphonic with every channel disabled
        let poly = SynthConfig {
            mode: SynthMode::Polyphonic,
            channel_enabled: [false, false, false],
            ..SynthConfig::default()
        };
        let painter = painter_for(&poly);
        let painted = highlight_pixel_color(
            &poly,
            &painter,
            HighlightMode::Note,
            [255, 0, 0, 255],
            false,
        );
        assert_eq!(painted, [grey[0], grey[1], grey[2], 255]);
    }

    #[test]
    fn the_pixel_colour_is_the_one_of_the_note_the_engine_plays() {
        // A red pixel in the linear mapping, with the bass filter on: the
        // painted colour is the hue of the note A0-ish the engine derives,
        // nowhere near the pixel's own red by accident of an absolute scale.
        let config = bass_config();
        let painter = painter_for(&config);
        let pixel = [255u8, 0, 0, 255];
        let note = mono_note_for(&config, pixel_hue(255, 0, 0), &BOUNDS, &BASS_ONLY);
        let painted = highlight_pixel_color(&config, &painter, HighlightMode::Note, pixel, false);
        assert_eq!(painted[3], 255);
        let (hue, _, _) = painter.hsv(note);
        assert!((hue_of(painted) - hue.round()).abs() <= 1.0);
        assert!((saturation_of(painted) - NOTE_HIGHLIGHT_SATURATION).abs() < 0.02);
    }

    #[test]
    fn the_polyphonic_highlight_follows_the_first_enabled_voice() {
        let poly = SynthConfig {
            mode: SynthMode::Polyphonic,
            scale: major(),
            channel_enabled: [true, true, true],
            ..SynthConfig::default()
        };
        // A pure green pixel: the red voice reads 0, the green one the top of
        // the range, so showing G rather than R must change the colour.
        let green = [0u8, 255, 0, 255];
        let with_red = {
            let painter = painter_for(&poly);
            highlight_pixel_color(&poly, &painter, HighlightMode::Note, green, false)
        };
        let without_red = SynthConfig {
            channel_enabled: [false, true, true],
            ..poly.clone()
        };
        let painted = {
            let painter = painter_for(&without_red);
            highlight_pixel_color(&without_red, &painter, HighlightMode::Note, green, false)
        };
        assert_ne!(with_red, painted);
        // And the shown note is the green voice's one
        let note = effective_note_for(&without_red, 1.0, &BOUNDS, &NO_FILTER);
        let (hue, saturation, value) = painter_for(&without_red).hsv(note);
        assert_eq!(&painted[..3], &hsv_to_rgb(hue, saturation, value)[..]);
    }

    #[test]
    fn the_polyphonic_axis_ignores_the_hue_shift() {
        // The hue shift is a monophonic setting: the polyphonic voices read a
        // channel value, so the picture must not rotate with it.
        let poly = SynthConfig {
            mode: SynthMode::Polyphonic,
            ..SynthConfig::default()
        };
        let shifted = SynthConfig {
            hue_shift: 90,
            ..poly.clone()
        };
        let plain = painter_for(&poly);
        let rotated = painter_for(&shifted);
        for note in [0u8, 40, 100] {
            assert_eq!(plain.hsv(note).0, rotated.hsv(note).0);
        }
        // The channel axis spreads the range exactly like the open hue circle
        assert!((plain.hsv(40).0 - (40.5 / 128.0) * 360.0).abs() < 1.0);
    }

    // --- Rhythm highlight ---

    #[test]
    fn the_rhythm_scale_is_absolute() {
        assert_eq!(length_grey_level(NoteLength::Sixteenth), 0);
        assert_eq!(length_grey_level(NoteLength::Eighth), 64);
        assert_eq!(length_grey_level(NoteLength::Quarter), 128);
        assert_eq!(length_grey_level(NoteLength::Half), 192);
        assert_eq!(length_grey_level(NoteLength::Whole), 255);
    }

    #[test]
    fn the_picked_length_matches_the_engine_on_every_brightness() {
        let config = SynthConfig {
            note_lengths: vec![
                NoteLength::Sixteenth,
                NoteLength::Quarter,
                NoteLength::Whole,
            ],
            ..SynthConfig::default()
        };
        for level in 0..=127u8 {
            let kind = pick_note_length_kind(&config, level);
            // The engine's beats for that level are exactly this length's
            let expected = match kind {
                NoteLength::Whole => 4.0,
                NoteLength::Half => 2.0,
                NoteLength::Quarter => 1.0,
                NoteLength::Eighth => 0.5,
                NoteLength::Sixteenth => 0.25,
            };
            assert_eq!(crate::metronome::pick_note_length(&config, level), expected);
        }
    }

    #[test]
    fn a_single_enabled_length_paints_one_flat_shade() {
        let config = SynthConfig {
            note_lengths: vec![NoteLength::Half],
            ..SynthConfig::default()
        };
        for level in 0..=127u8 {
            let luma = level as f32 * 255.0 / 127.0;
            assert_eq!(rhythm_grey_level(&config, luma), 192);
        }
    }

    #[test]
    fn the_ternary_factor_does_not_change_the_nuance() {
        let binary = SynthConfig {
            note_lengths: vec![NoteLength::Eighth, NoteLength::Whole],
            ..SynthConfig::default()
        };
        let ternary = SynthConfig {
            note_length_ternary: true,
            ..binary.clone()
        };
        for level in 0..=127u8 {
            let luma = level as f32 * 255.0 / 127.0;
            assert_eq!(
                rhythm_grey_level(&ternary, luma),
                rhythm_grey_level(&binary, luma),
                "the triplet factor moved the grey level of brightness {level}"
            );
        }
    }

    #[test]
    fn reversed_note_lengths_flip_the_shade() {
        let forward = SynthConfig {
            note_lengths: vec![NoteLength::Sixteenth, NoteLength::Whole],
            ..SynthConfig::default()
        };
        let reversed = SynthConfig {
            note_length_reversed: true,
            ..forward.clone()
        };
        // Darkest band: shortest forward, longest reversed
        assert_eq!(rhythm_grey_level(&forward, 0.0), 0);
        assert_eq!(rhythm_grey_level(&reversed, 0.0), 255);
        // Brightest band: the other way round
        assert_eq!(rhythm_grey_level(&forward, 255.0), 255);
        assert_eq!(rhythm_grey_level(&reversed, 255.0), 0);
    }

    #[test]
    fn the_rhythm_highlight_ignores_mute_and_alpha() {
        let config = config();
        let painter = painter_for(&config);
        let expected = rhythm_grey_level(&config, 200.0);
        let pixel = [200u8, 200, 200, 0];
        for muted in [false, true] {
            assert_eq!(
                highlight_pixel_color(&config, &painter, HighlightMode::Rhythm, pixel, muted),
                [expected, expected, expected, 255]
            );
        }
    }

    // --- Buffer ---

    #[test]
    fn the_buffer_paints_every_pixel_of_the_grid() {
        let config = SynthConfig {
            note_lengths: vec![NoteLength::Quarter],
            ..SynthConfig::default()
        };
        // 2×1 grid: a red pixel and a green one, plus a silence zone over the
        // first cell (which must come out neutral)
        let rgba: Vec<u8> = vec![255, 0, 0, 255, 0, 255, 0, 255];
        let buffer = highlight_buffer(&config, HighlightMode::Note, &BOUNDS, &[], 2, 1, &rgba);
        assert_eq!(buffer.len(), 8);
        assert_eq!(buffer[3], 255); // opaque
        assert_eq!(buffer[7], 255);
        assert_ne!(&buffer[..3], &buffer[4..7]); // two distinct notes

        let zones = vec![crate::zone::Zone::from_rect(0, 0, 0, 1, 1)];
        let buffer = highlight_buffer(&config, HighlightMode::Note, &BOUNDS, &zones, 2, 1, &rgba);
        let grey = [NOTE_HIGHLIGHT_SILENT_LEVEL; 3];
        assert_eq!(&buffer[..3], &grey);
        assert_ne!(&buffer[4..7], &grey); // the other cell keeps its note
    }

    #[test]
    fn the_buffer_drops_empty_grids_instead_of_panicking() {
        let config = config();
        assert!(highlight_buffer(&config, HighlightMode::Note, &BOUNDS, &[], 0, 4, &[]).is_empty());
        // A truncated buffer is refused too (defensive)
        assert!(highlight_buffer(
            &config,
            HighlightMode::Note,
            &BOUNDS,
            &[],
            2,
            2,
            &[0, 0, 0, 255]
        )
        .is_empty());
    }

    #[test]
    fn the_mute_mask_covers_the_silenced_cells() {
        use crate::zone::Zone;
        let zones = vec![Zone::from_rect(0, 1, 1, 1, 1)];
        let mask = mute_mask(&zones, 3, 3);
        assert_eq!(mask.len(), 9);
        assert!(mask[4]); // (x=1, y=1)
        assert!(!mask[0]);
        assert_eq!(mask.iter().filter(|muted| **muted).count(), 1);
        // Out-of-grid runs are clipped, never out of bounds
        let huge = vec![Zone::from_rect(0, 0, 0, 9, 9)];
        let mask = mute_mask(&huge, 2, 2);
        assert_eq!(mask, vec![true; 4]);
    }
}
