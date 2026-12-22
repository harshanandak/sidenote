use super::{El, Palette, RecordingStatus, State, roles};
use crate::ui::widgets::{ASK_HEIGHT, ButtonRole, button};
use rune::{Icon, el, icon, text};

const HEIGHT: f32 = crate::ui::kit::tokens::Size::LIVE_PILL;
/// Height of the recording capsule: the Ask bar's height, so the capsule
/// and the bar share one baseline and one top edge.
pub(super) const CAPSULE_HEIGHT: f32 = ASK_HEIGHT;
pub(super) const MARK_SIZE: f32 = 22.0;
const GLYPH_SIZE: f32 = 14.0;
const GLYPH_OFFSET: f32 = (MARK_SIZE - GLYPH_SIZE) / 2.0;
pub(super) const LEADING: f32 = 8.0;
const TRAILING: f32 = 10.0;
const TIMER_START: f32 = LEADING + MARK_SIZE + 6.0;
const SAMPLE_WIDTH: f32 = 77.0;

macro_rules! wave_frame_icon {
    ($name:expr, $d:expr) => {
        Icon {
            name: $name,
            view: 15.0,
            body: concat!(r#"<path transform="translate(-0.796 -2.5)" d=""#, $d, r#"" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#),
        }
    };
}

pub(super) const WAVE_FRAME_COUNT: usize = 60;

static WAVE_FRAMES: [Icon; WAVE_FRAME_COUNT] = [
    wave_frame_icon!(
        "recording-pill-wave",
        "M3.00 10.00 L3.42 9.89 L3.83 9.49 L4.25 8.99 L4.66 8.72 L5.08 8.88 L5.50 9.44 L5.91 10.13 L6.33 10.79 L6.74 11.39 L7.16 11.84 L7.58 12.05 L7.99 11.90 L8.41 11.28 L8.82 10.20 L9.24 8.91 L9.66 7.89 L10.07 7.65 L10.49 8.21 L10.91 9.15 L11.32 9.87 L11.74 10.06 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-1",
        "M3.00 10.00 L3.42 9.89 L3.83 9.37 L4.25 8.61 L4.66 8.06 L5.08 8.10 L5.50 8.79 L5.91 9.79 L6.33 10.75 L6.74 11.60 L7.16 12.26 L7.58 12.66 L7.99 12.69 L8.41 12.21 L8.82 11.06 L9.24 9.33 L9.66 7.72 L10.07 7.09 L10.49 7.55 L10.91 8.58 L11.32 9.59 L11.74 10.02 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-2",
        "M3.00 10.00 L3.42 9.94 L3.83 9.41 L4.25 8.53 L4.66 7.78 L5.08 7.61 L5.50 8.23 L5.91 9.31 L6.33 10.41 L6.74 11.38 L7.16 12.15 L7.58 12.68 L7.99 12.88 L8.41 12.65 L8.82 11.80 L9.24 10.20 L9.66 8.31 L10.07 7.24 L10.49 7.42 L10.91 8.33 L11.32 9.36 L11.74 9.95 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-3",
        "M3.00 10.00 L3.42 10.01 L3.83 9.57 L4.25 8.64 L4.66 7.74 L5.08 7.37 L5.50 7.80 L5.91 8.84 L6.33 9.98 L6.74 11.00 L7.16 11.83 L7.58 12.43 L7.99 12.76 L8.41 12.74 L8.82 12.22 L9.24 11.00 L9.66 9.21 L10.07 7.78 L10.49 7.59 L10.91 8.29 L11.32 9.23 L11.74 9.88 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-4",
        "M3.00 10.00 L3.42 10.08 L3.83 9.78 L4.25 8.86 L4.66 7.83 L5.08 7.25 L5.50 7.47 L5.91 8.39 L6.33 9.52 L6.74 10.60 L7.16 11.47 L7.58 12.13 L7.99 12.55 L8.41 12.68 L8.82 12.41 L9.24 11.58 L9.66 10.09 L10.07 8.50 L10.49 7.91 L10.91 8.34 L11.32 9.18 L11.74 9.83 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-5",
        "M3.00 10.00 L3.42 10.15 L3.83 10.02 L4.25 9.11 L4.66 7.89 L5.08 7.06 L5.50 7.04 L5.91 7.82 L6.33 8.96 L6.74 10.18 L7.16 11.21 L7.58 11.97 L7.99 12.47 L8.41 12.72 L8.82 12.64 L9.24 12.08 L9.66 10.87 L10.07 9.21 L10.49 8.23 L10.91 8.38 L11.32 9.12 L11.74 9.78 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-6",
        "M3.00 10.00 L3.42 10.22 L3.83 10.32 L4.25 9.46 L4.66 7.98 L5.08 6.83 L5.50 6.52 L5.91 7.09 L6.33 8.21 L6.74 9.63 L7.16 10.94 L7.58 11.90 L7.99 12.54 L8.41 12.89 L8.82 12.96 L9.24 12.62 L9.66 11.66 L10.07 9.98 L10.49 8.59 L10.91 8.42 L11.32 9.06 L11.74 9.74 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-7",
        "M3.00 10.00 L3.42 10.27 L3.83 10.62 L4.25 10.02 L4.66 8.32 L5.08 6.79 L5.50 6.18 L5.91 6.49 L6.33 7.40 L6.74 8.88 L7.16 10.47 L7.58 11.72 L7.99 12.52 L8.41 12.98 L8.82 13.16 L9.24 13.00 L9.66 12.33 L10.07 10.82 L10.49 9.16 L10.91 8.58 L11.32 9.05 L11.74 9.72 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-8",
        "M3.00 10.00 L3.42 10.28 L3.83 10.81 L4.25 10.65 L4.66 9.05 L5.08 7.16 L5.50 6.21 L5.91 6.24 L6.33 6.86 L6.74 8.14 L7.16 9.80 L7.58 11.28 L7.99 12.26 L8.41 12.83 L8.82 13.09 L9.24 13.07 L9.66 12.66 L10.07 11.47 L10.49 9.87 L10.91 8.95 L11.32 9.13 L11.74 9.72 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-9",
        "M3.00 10.00 L3.42 10.27 L3.83 10.88 L4.25 11.10 L4.66 9.97 L5.08 7.94 L5.50 6.60 L5.91 6.31 L6.33 6.65 L6.74 7.61 L7.16 9.11 L7.58 10.66 L7.99 11.80 L8.41 12.48 L8.82 12.82 L9.24 12.90 L9.66 12.66 L10.07 11.80 L10.49 10.47 L10.91 9.43 L11.32 9.31 L11.74 9.74 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-10",
        "M3.00 10.00 L3.42 10.26 L3.83 10.90 L4.25 11.39 L4.66 10.80 L5.08 8.89 L5.50 7.14 L5.91 6.49 L6.33 6.54 L6.74 7.19 L7.16 8.45 L7.58 10.01 L7.99 11.32 L8.41 12.15 L8.82 12.58 L9.24 12.74 L9.66 12.63 L10.07 11.98 L10.49 10.88 L10.91 9.86 L11.32 9.51 L11.74 9.78 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-11",
        "M3.00 10.00 L3.42 10.25 L3.83 10.95 L4.25 11.68 L4.66 11.59 L5.08 9.90 L5.50 7.68 L5.91 6.55 L6.33 6.28 L6.74 6.64 L7.16 7.66 L7.58 9.26 L7.99 10.86 L8.41 11.98 L8.82 12.58 L9.24 12.83 L9.66 12.80 L10.07 12.27 L10.49 11.27 L10.91 10.22 L11.32 9.69 L11.74 9.81 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-12",
        "M3.00 10.00 L3.42 10.24 L3.83 11.00 L4.25 11.94 L4.66 12.34 L5.08 11.14 L5.50 8.46 L5.91 6.65 L6.33 6.01 L6.74 6.07 L7.16 6.77 L7.58 8.26 L7.99 10.22 L8.41 11.79 L8.82 12.68 L9.24 13.07 L9.66 13.13 L10.07 12.65 L10.49 11.69 L10.91 10.59 L11.32 9.87 L11.74 9.83 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-13",
        "M3.00 10.00 L3.42 10.21 L3.83 10.99 L4.25 12.04 L4.66 12.81 L5.08 12.32 L5.50 9.78 L5.91 7.18 L6.33 6.02 L6.74 5.79 L7.16 6.14 L7.58 7.27 L7.99 9.26 L8.41 11.29 L8.82 12.57 L9.24 13.16 L9.66 13.32 L10.07 12.91 L10.49 11.99 L10.91 10.91 L11.32 10.08 L11.74 9.88 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-14",
        "M3.00 10.00 L3.42 10.14 L3.83 10.87 L4.25 11.97 L4.66 12.92 L5.08 12.99 L5.50 11.22 L5.91 8.33 L6.33 6.50 L6.74 5.88 L7.16 5.95 L7.58 6.67 L7.99 8.29 L8.41 10.43 L8.82 12.08 L9.24 12.93 L9.66 13.23 L10.07 12.91 L10.49 12.08 L10.91 11.07 L11.32 10.25 L11.74 9.95 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-15",
        "M3.00 10.00 L3.42 10.07 L3.83 10.66 L4.25 11.74 L4.66 12.79 L5.08 13.20 L5.50 12.19 L5.91 9.74 L6.33 7.43 L6.74 6.31 L7.16 6.07 L7.58 6.46 L7.99 7.61 L8.41 9.49 L8.82 11.32 L9.24 12.46 L9.66 12.94 L10.07 12.74 L10.49 12.01 L10.91 11.11 L11.32 10.35 L11.74 10.01 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-16",
        "M3.00 10.00 L3.42 10.01 L3.83 10.45 L4.25 11.49 L4.66 12.64 L5.08 13.30 L5.50 12.84 L5.91 10.97 L6.33 8.51 L6.74 6.84 L7.16 6.22 L7.58 6.30 L7.99 7.06 L8.41 8.61 L8.82 10.53 L9.24 11.97 L9.66 12.70 L10.07 12.65 L10.49 12.01 L10.91 11.16 L11.32 10.43 L11.74 10.05 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-17",
        "M3.00 10.00 L3.42 9.95 L3.83 10.27 L4.25 11.30 L4.66 12.60 L5.08 13.52 L5.50 13.49 L5.91 12.15 L6.33 9.66 L6.74 7.35 L7.16 6.24 L7.58 6.00 L7.99 6.41 L8.41 7.61 L8.82 9.62 L9.24 11.53 L9.66 12.65 L10.07 12.81 L10.49 12.21 L10.91 11.33 L11.32 10.54 L11.74 10.08 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-18",
        "M3.00 10.00 L3.42 9.90 L3.83 10.08 L4.25 11.07 L4.66 12.54 L5.08 13.70 L5.50 14.02 L5.91 13.23 L6.33 11.09 L6.74 8.14 L7.16 6.34 L7.58 5.76 L7.99 5.84 L8.41 6.60 L8.82 8.42 L9.24 10.83 L9.66 12.54 L10.07 13.00 L10.49 12.48 L10.91 11.56 L11.32 10.67 L11.74 10.13 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-19",
        "M3.00 10.00 L3.42 9.86 L3.83 9.87 L4.25 10.69 L4.66 12.23 L5.08 13.61 L5.50 14.20 L5.91 13.83 L6.33 12.40 L6.74 9.51 L7.16 6.91 L7.58 5.82 L7.99 5.62 L8.41 5.99 L8.82 7.28 L9.24 9.69 L9.66 12.00 L10.07 12.92 L10.49 12.59 L10.91 11.69 L11.32 10.77 L11.74 10.16 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-20",
        "M3.00 10.00 L3.42 9.84 L3.83 9.72 L4.25 10.25 L4.66 11.63 L5.08 13.16 L5.50 13.99 L5.91 13.93 L6.33 13.10 L6.74 10.98 L7.16 8.11 L7.58 6.35 L7.99 5.77 L8.41 5.85 L8.82 6.65 L9.24 8.52 L9.66 10.99 L10.07 12.44 L10.49 12.44 L10.91 11.68 L11.32 10.79 L11.74 10.18 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-21",
        "M3.00 10.00 L3.42 9.84 L3.83 9.63 L4.25 9.90 L4.66 10.96 L5.08 12.45 L5.50 13.50 L5.91 13.73 L6.33 13.32 L6.74 11.95 L7.16 9.52 L7.58 7.29 L7.99 6.21 L8.41 5.99 L8.82 6.41 L9.24 7.70 L9.66 9.86 L10.07 11.68 L10.49 12.11 L10.91 11.57 L11.32 10.77 L11.74 10.18 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-22",
        "M3.00 10.00 L3.42 9.83 L3.83 9.56 L4.25 9.64 L4.66 10.44 L5.08 11.85 L5.50 13.07 L5.91 13.56 L6.33 13.47 L6.74 12.64 L7.16 10.75 L7.58 8.32 L7.99 6.70 L8.41 6.11 L8.82 6.20 L9.24 7.03 L9.66 8.81 L10.07 10.89 L10.49 11.79 L10.91 11.51 L11.32 10.79 L11.74 10.20 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-23",
        "M3.00 10.00 L3.42 9.80 L3.83 9.44 L4.25 9.37 L4.66 10.01 L5.08 11.39 L5.50 12.82 L5.91 13.57 L6.33 13.76 L6.74 13.33 L7.16 11.93 L7.58 9.42 L7.99 7.15 L8.41 6.09 L8.82 5.88 L9.24 6.30 L9.66 7.65 L10.07 9.97 L10.49 11.50 L10.91 11.53 L11.32 10.86 L11.74 10.23 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-24",
        "M3.00 10.00 L3.42 9.76 L3.83 9.30 L4.25 9.08 L4.66 9.55 L5.08 10.89 L5.50 12.49 L5.91 13.52 L6.33 13.95 L6.74 13.85 L7.16 12.98 L7.58 10.80 L7.99 7.93 L8.41 6.22 L8.82 5.67 L9.24 5.76 L9.66 6.59 L10.07 8.76 L10.49 10.97 L10.91 11.48 L11.32 10.92 L11.74 10.26 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-25",
        "M3.00 10.00 L3.42 9.75 L3.83 9.22 L4.25 8.87 L4.66 9.14 L5.08 10.27 L5.50 11.89 L5.91 13.14 L6.33 13.83 L6.74 13.98 L7.16 13.54 L7.58 12.05 L7.99 9.26 L8.41 6.82 L8.82 5.79 L9.24 5.60 L9.66 6.01 L10.07 7.65 L10.49 10.07 L10.91 11.20 L11.32 10.89 L11.74 10.27 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-26",
        "M3.00 10.00 L3.42 9.76 L3.83 9.21 L4.25 8.77 L4.66 8.87 L5.08 9.72 L5.50 11.12 L5.91 12.44 L6.33 13.33 L6.74 13.73 L7.16 13.59 L7.58 12.71 L7.99 10.64 L8.41 8.00 L8.82 6.36 L9.24 5.80 L9.66 5.91 L10.07 7.06 L10.49 9.14 L10.91 10.67 L11.32 10.76 L11.74 10.26 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-27",
        "M3.00 10.00 L3.42 9.77 L3.83 9.23 L4.25 8.74 L4.66 8.70 L5.08 9.32 L5.50 10.47 L5.91 11.69 L6.33 12.69 L6.74 13.28 L7.16 13.40 L7.58 12.93 L7.99 11.57 L8.41 9.32 L8.82 7.28 L9.24 6.26 L9.66 6.05 L10.07 6.82 L10.49 8.47 L10.91 10.08 L11.32 10.55 L11.74 10.23 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-28",
        "M3.00 10.00 L3.42 9.78 L3.83 9.20 L4.25 8.62 L4.66 8.45 L5.08 8.94 L5.50 9.98 L5.91 11.16 L6.33 12.22 L6.74 12.98 L7.16 13.31 L7.58 13.15 L7.99 12.28 L8.41 10.45 L8.82 8.20 L9.24 6.69 L9.66 6.13 L10.07 6.58 L10.49 7.92 L10.91 9.53 L11.32 10.33 L11.74 10.20 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-29",
        "M3.00 10.00 L3.42 9.78 L3.83 9.13 L4.25 8.40 L4.66 8.04 L5.08 8.40 L5.50 9.46 L5.91 10.75 L6.33 11.95 L6.74 12.87 L7.16 13.39 L7.58 13.47 L7.99 12.97 L8.41 11.55 L8.82 9.19 L9.24 7.10 L9.66 6.10 L10.07 6.27 L10.49 7.37 L10.91 8.93 L11.32 10.07 L11.74 10.17 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-30",
        "M3.00 10.00 L3.42 9.80 L3.83 9.10 L4.25 8.21 L4.66 7.63 L5.08 7.80 L5.50 8.84 L5.91 10.26 L6.33 11.60 L6.74 12.68 L7.16 13.38 L7.58 13.66 L7.99 13.46 L8.41 12.51 L8.82 10.41 L9.24 7.83 L9.66 6.27 L10.07 6.13 L10.49 7.01 L10.91 8.42 L11.32 9.73 L11.74 10.12 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-31",
        "M3.00 10.00 L3.42 9.85 L3.83 9.15 L4.25 8.19 L4.66 7.44 L5.08 7.39 L5.50 8.28 L5.91 9.69 L6.33 11.08 L6.74 12.24 L7.16 13.07 L7.58 13.52 L7.99 13.55 L8.41 13.01 L8.82 11.51 L9.24 9.03 L9.66 6.91 L10.07 6.30 L10.49 6.94 L10.91 8.16 L11.32 9.42 L11.74 10.03 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-32",
        "M3.00 10.00 L3.42 9.93 L3.83 9.32 L4.25 8.33 L4.66 7.48 L5.08 7.25 L5.50 7.92 L5.91 9.18 L6.33 10.49 L6.74 11.63 L7.16 12.51 L7.58 13.08 L7.99 13.30 L8.41 13.05 L8.82 12.11 L9.24 10.24 L9.66 8.01 L10.07 6.86 L10.49 7.13 L10.91 8.13 L11.32 9.26 L11.74 9.94 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-33",
        "M3.00 10.00 L3.42 10.01 L3.83 9.54 L4.25 8.55 L4.66 7.61 L5.08 7.19 L5.50 7.64 L5.91 8.74 L6.33 9.98 L6.74 11.09 L7.16 11.97 L7.58 12.60 L7.99 12.95 L8.41 12.92 L8.82 12.38 L9.24 11.09 L9.66 9.14 L10.07 7.63 L10.49 7.45 L10.91 8.19 L11.32 9.19 L11.74 9.87 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-34",
        "M3.00 10.00 L3.42 10.09 L3.83 9.76 L4.25 8.75 L4.66 7.64 L5.08 7.01 L5.50 7.23 L5.91 8.21 L6.33 9.46 L6.74 10.67 L7.16 11.64 L7.58 12.35 L7.99 12.79 L8.41 12.93 L8.82 12.65 L9.24 11.75 L9.66 10.10 L10.07 8.34 L10.49 7.72 L10.91 8.22 L11.32 9.11 L11.74 9.81 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-35",
        "M3.00 10.00 L3.42 10.17 L3.83 10.03 L4.25 8.98 L4.66 7.64 L5.08 6.74 L5.50 6.69 L5.91 7.51 L6.33 8.80 L6.74 10.21 L7.16 11.39 L7.58 12.25 L7.99 12.80 L8.41 13.06 L8.82 12.98 L9.24 12.38 L9.66 11.01 L10.07 9.08 L10.49 8.00 L10.91 8.21 L11.32 9.03 L11.74 9.76 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-36",
        "M3.00 10.00 L3.42 10.23 L3.83 10.34 L4.25 9.42 L4.66 7.85 L5.08 6.65 L5.50 6.33 L5.91 6.90 L6.33 8.07 L6.74 9.60 L7.16 11.01 L7.58 12.05 L7.99 12.71 L8.41 13.08 L8.82 13.14 L9.24 12.80 L9.66 11.79 L10.07 9.97 L10.49 8.48 L10.91 8.33 L11.32 9.01 L11.74 9.73 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-37",
        "M3.00 10.00 L3.42 10.26 L3.83 10.59 L4.25 10.02 L4.66 8.40 L5.08 6.92 L5.50 6.32 L5.91 6.63 L6.33 7.53 L6.74 8.94 L7.16 10.45 L7.58 11.63 L7.99 12.40 L8.41 12.84 L8.82 13.02 L9.24 12.86 L9.66 12.21 L10.07 10.77 L10.49 9.20 L10.91 8.64 L11.32 9.08 L11.74 9.73 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-38",
        "M3.00 10.00 L3.42 10.25 L3.83 10.71 L4.25 10.54 L4.66 9.20 L5.08 7.53 L5.50 6.63 L5.91 6.66 L6.33 7.27 L6.74 8.42 L7.16 9.84 L7.58 11.07 L7.99 11.93 L8.41 12.44 L8.82 12.69 L9.24 12.67 L9.66 12.28 L10.07 11.24 L10.49 9.89 L10.91 9.11 L11.32 9.24 L11.74 9.75 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-39",
        "M3.00 10.00 L3.42 10.24 L3.83 10.76 L4.25 10.92 L4.66 9.98 L5.08 8.28 L5.50 7.06 L5.91 6.78 L6.33 7.11 L6.74 7.99 L7.16 9.27 L7.58 10.54 L7.99 11.49 L8.41 12.08 L8.82 12.39 L9.24 12.46 L9.66 12.25 L10.07 11.50 L10.49 10.38 L10.91 9.53 L11.32 9.42 L11.74 9.78 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-40",
        "M3.00 10.00 L3.42 10.23 L3.83 10.82 L4.25 11.23 L4.66 10.69 L5.08 9.04 L5.50 7.47 L5.91 6.84 L6.33 6.89 L6.74 7.52 L7.16 8.66 L7.58 10.01 L7.99 11.14 L8.41 11.88 L8.82 12.28 L9.24 12.42 L9.66 12.32 L10.07 11.73 L10.49 10.76 L10.91 9.88 L11.32 9.58 L11.74 9.80 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-41",
        "M3.00 10.00 L3.42 10.22 L3.83 10.84 L4.25 11.46 L4.66 11.34 L5.08 9.92 L5.50 8.04 L5.91 6.99 L6.33 6.73 L6.74 7.08 L7.16 8.02 L7.58 9.38 L7.99 10.71 L8.41 11.66 L8.82 12.19 L9.24 12.42 L9.66 12.40 L10.07 11.93 L10.49 11.06 L10.91 10.18 L11.32 9.74 L11.74 9.83 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-42",
        "M3.00 10.00 L3.42 10.18 L3.83 10.77 L4.25 11.49 L4.66 11.70 L5.08 10.77 L5.50 8.95 L5.91 7.55 L6.33 6.95 L6.74 7.01 L7.16 7.65 L7.58 8.81 L7.99 10.14 L8.41 11.23 L8.82 11.90 L9.24 12.21 L9.66 12.26 L10.07 11.90 L10.49 11.18 L10.91 10.40 L11.32 9.91 L11.74 9.88 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-43",
        "M3.00 10.00 L3.42 10.10 L3.83 10.53 L4.25 11.15 L4.66 11.50 L5.08 11.10 L5.50 9.90 L5.91 8.64 L6.33 7.85 L6.74 7.64 L7.16 7.95 L7.58 8.69 L7.99 9.67 L8.41 10.58 L8.82 11.22 L9.24 11.56 L9.66 11.66 L10.07 11.44 L10.49 10.96 L10.91 10.41 L11.32 10.04 L11.74 9.95 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-44",
        "M3.00 10.00 L3.42 10.07 L3.83 10.46 L4.25 11.12 L4.66 11.65 L5.08 11.55 L5.50 10.57 L5.91 9.21 L6.33 8.15 L6.74 7.66 L7.16 7.72 L7.58 8.28 L7.99 9.19 L8.41 10.20 L8.82 11.00 L9.24 11.47 L9.66 11.66 L10.07 11.49 L10.49 11.04 L10.91 10.51 L11.32 10.12 L11.74 9.98 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-45",
        "M3.00 10.00 L3.42 10.03 L3.83 10.36 L4.25 11.03 L4.66 11.70 L5.08 11.87 L5.50 11.17 L5.91 9.87 L6.33 8.60 L6.74 7.81 L7.16 7.60 L7.58 7.93 L7.99 8.71 L8.41 9.74 L8.82 10.69 L9.24 11.33 L9.66 11.64 L10.07 11.53 L10.49 11.11 L10.91 10.59 L11.32 10.18 L11.74 10.00 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-46",
        "M3.00 10.00 L3.42 10.00 L3.83 10.25 L4.25 10.88 L4.66 11.65 L5.08 12.05 L5.50 11.66 L5.91 10.53 L6.33 9.18 L6.74 8.12 L7.16 7.62 L7.58 7.69 L7.99 8.27 L8.41 9.24 L8.82 10.29 L9.24 11.11 L9.66 11.57 L10.07 11.56 L10.49 11.17 L10.91 10.66 L11.32 10.24 L11.74 10.02 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-47",
        "M3.00 10.00 L3.42 9.98 L3.83 10.14 L4.25 10.70 L4.66 11.51 L5.08 12.11 L5.50 12.01 L5.91 11.13 L6.33 9.83 L6.74 8.57 L7.16 7.78 L7.58 7.57 L7.99 7.91 L8.41 8.73 L8.82 9.81 L9.24 10.79 L9.66 11.43 L10.07 11.56 L10.49 11.23 L10.91 10.72 L11.32 10.28 L11.74 10.04 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-48",
        "M3.00 10.00 L3.42 9.95 L3.83 10.03 L4.25 10.50 L4.66 11.31 L5.08 12.05 L5.50 12.21 L5.91 11.62 L6.33 10.49 L6.74 9.14 L7.16 8.09 L7.58 7.59 L7.99 7.67 L8.41 8.27 L8.82 9.28 L9.24 10.37 L9.66 11.21 L10.07 11.51 L10.49 11.27 L10.91 10.78 L11.32 10.32 L11.74 10.06 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-49",
        "M3.00 10.00 L3.42 9.94 L3.83 9.94 L4.25 10.30 L4.66 11.06 L5.08 11.89 L5.50 12.27 L5.91 11.96 L6.33 11.09 L6.74 9.79 L7.16 8.54 L7.58 7.75 L7.99 7.55 L8.41 7.90 L8.82 8.75 L9.24 9.87 L9.66 10.88 L10.07 11.39 L10.49 11.29 L10.91 10.84 L11.32 10.36 L11.74 10.07 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-50",
        "M3.00 10.00 L3.42 9.92 L3.83 9.87 L4.25 10.11 L4.66 10.78 L5.08 11.64 L5.50 12.21 L5.91 12.16 L6.33 11.56 L6.74 10.45 L7.16 9.11 L7.58 8.06 L7.99 7.57 L8.41 7.65 L8.82 8.27 L9.24 9.32 L9.66 10.45 L10.07 11.19 L10.49 11.26 L10.91 10.88 L11.32 10.40 L11.74 10.09 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-51",
        "M3.00 10.00 L3.42 9.91 L3.83 9.81 L4.25 9.95 L4.66 10.50 L5.08 11.35 L5.50 12.04 L5.91 12.22 L6.33 11.90 L6.74 11.03 L7.16 9.76 L7.58 8.51 L7.99 7.73 L8.41 7.53 L8.82 7.89 L9.24 8.77 L9.66 9.93 L10.07 10.89 L10.49 11.17 L10.91 10.90 L11.32 10.44 L11.74 10.10 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-52",
        "M3.00 10.00 L3.42 9.90 L3.83 9.76 L4.25 9.81 L4.66 10.24 L5.08 11.02 L5.50 11.80 L5.91 12.16 L6.33 12.09 L6.74 11.50 L7.16 10.40 L7.58 9.08 L7.99 8.04 L8.41 7.55 L8.82 7.64 L9.24 8.28 L9.66 9.36 L10.07 10.48 L10.49 11.01 L10.91 10.89 L11.32 10.47 L11.74 10.11 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-53",
        "M3.00 10.00 L3.42 9.89 L3.83 9.71 L4.25 9.69 L4.66 10.01 L5.08 10.70 L5.50 11.49 L5.91 12.01 L6.33 12.16 L6.74 11.84 L7.16 10.98 L7.58 9.72 L7.99 8.49 L8.41 7.71 L8.82 7.52 L9.24 7.89 L9.66 8.79 L10.07 9.99 L10.49 10.76 L10.91 10.83 L11.32 10.48 L11.74 10.13 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-54",
        "M3.00 10.00 L3.42 9.88 L3.83 9.67 L4.25 9.58 L4.66 9.80 L5.08 10.39 L5.50 11.17 L5.91 11.78 L6.33 12.11 L6.74 12.03 L7.16 11.44 L7.58 10.35 L7.99 9.05 L8.41 8.02 L8.82 7.54 L9.24 7.63 L9.66 8.29 L10.07 9.45 L10.49 10.43 L10.91 10.72 L11.32 10.48 L11.74 10.14 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-55",
        "M3.00 10.00 L3.42 9.87 L3.83 9.63 L4.25 9.48 L4.66 9.62 L5.08 10.12 L5.50 10.84 L5.91 11.51 L6.33 11.97 L6.74 12.10 L7.16 11.76 L7.58 10.92 L7.99 9.68 L8.41 8.47 L8.82 7.70 L9.24 7.51 L9.66 7.89 L10.07 8.92 L10.49 10.03 L10.91 10.55 L11.32 10.45 L11.74 10.14 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-56",
        "M3.00 10.00 L3.42 9.87 L3.83 9.59 L4.25 9.39 L4.66 9.46 L5.08 9.87 L5.50 10.53 L5.91 11.21 L6.33 11.77 L6.74 12.06 L7.16 11.95 L7.58 11.37 L7.99 10.30 L8.41 9.03 L8.82 8.01 L9.24 7.53 L9.66 7.63 L10.07 8.45 L10.49 9.59 L10.91 10.32 L11.32 10.39 L11.74 10.14 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-57",
        "M3.00 10.00 L3.42 9.87 L3.83 9.55 L4.25 9.29 L4.66 9.29 L5.08 9.64 L5.50 10.25 L5.91 10.92 L6.33 11.52 L6.74 11.93 L7.16 12.03 L7.58 11.69 L7.99 10.85 L8.41 9.64 L8.82 8.46 L9.24 7.70 L9.66 7.51 L10.07 8.09 L10.49 9.16 L10.91 10.04 L11.32 10.30 L11.74 10.13 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-58",
        "M3.00 10.00 L3.42 9.87 L3.83 9.52 L4.25 9.19 L4.66 9.13 L5.08 9.42 L5.50 9.99 L5.91 10.64 L6.33 11.26 L6.74 11.75 L7.16 12.00 L7.58 11.88 L7.99 11.29 L8.41 10.24 L8.82 9.00 L9.24 8.01 L9.66 7.54 L10.07 7.85 L10.49 8.78 L10.91 9.74 L11.32 10.18 L11.74 10.12 L12.15 10.00"
    ),
    wave_frame_icon!(
        "recording-pill-wave-59",
        "M3.00 10.00 L3.42 9.88 L3.83 9.51 L4.25 9.11 L4.66 8.96 L5.08 9.19 L5.50 9.73 L5.91 10.37 L6.33 10.99 L6.74 11.54 L7.16 11.89 L7.58 11.95 L7.99 11.60 L8.41 10.78 L8.82 9.60 L9.24 8.44 L9.66 7.70 L10.07 7.74 L10.49 8.50 L10.91 9.45 L11.32 10.03 L11.74 10.09 L12.15 10.00"
    ),
];
static LINE: Icon = Icon {
    name: "recording-pill-line",
    view: 15.0,
    body: r#"<path transform="translate(-0.796 -2.5)"
        d="M3 10 L12.153 10"
        fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static TIP: Icon = Icon {
    name: "recording-pill-tip",
    view: 15.0,
    body: r#"<path transform="translate(-0.796 -2.5)" d="M12.153 10 H14.153"
        fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
static PAUSE_BARS: Icon = Icon {
    name: "recording-pill-pause",
    view: 24.0,
    body: r#"<g fill="currentColor"><rect x="5" y="3" width="5" height="18" rx="1.6"/><rect x="14" y="3" width="5" height="18" rx="1.6"/></g>"#,
};
static PLAY_MARK: Icon = Icon {
    name: "recording-pill-play",
    view: 24.0,
    body: r#"<g fill="currentColor"><path d="M3 5.0329L3 18.9671C3 21.2763 5.53435 22.736 7.59662 21.6145L20.4086 14.6474C22.5305 13.4935 22.5305 10.5065 20.4086 9.35258L7.59661 2.38548C5.53435 1.26402 3 2.72368 3 5.0329Z"/></g>"#,
};

pub(super) fn wave_icon(p: Palette, status: RecordingStatus) -> El {
    wave_frame(0, p, status)
}

pub(super) fn wave_frame(frame: usize, p: Palette, status: RecordingStatus) -> El {
    let icon_def = &WAVE_FRAMES[frame];
    icon(icon_def, MARK_SIZE)
        .key(icon_def.name)
        .color(if status == RecordingStatus::Unknown {
            p.warn
        } else {
            p.ink
        })
}

pub(super) fn tip_icon(p: Palette, status: RecordingStatus) -> El {
    let wave = matches!(
        status,
        RecordingStatus::Recording | RecordingStatus::Unknown
    );
    icon(&TIP, MARK_SIZE).color(p.warn.alpha(if wave { 1.0 } else { 0.6 }))
}

pub(super) fn pause_bars(p: Palette) -> El {
    el().key(PAUSE_BARS.name)
        .size(MARK_SIZE, MARK_SIZE)
        .a11y_hidden()
        .inert()
        .child(
            icon(&PAUSE_BARS, GLYPH_SIZE)
                .color(p.ink)
                .absolute(GLYPH_OFFSET, GLYPH_OFFSET),
        )
}

fn play_mark(p: Palette, height: f32) -> El {
    el().key("recording-pill-mark")
        .size(MARK_SIZE, MARK_SIZE)
        .a11y_hidden()
        .inert()
        .child(
            icon(&PLAY_MARK, GLYPH_SIZE)
                .key(PLAY_MARK.name)
                .color(p.ink)
                .absolute(GLYPH_OFFSET, GLYPH_OFFSET),
        )
        .absolute(LEADING, (height - MARK_SIZE) / 2.0)
}

fn idle_mark(p: Palette, height: f32) -> El {
    el().key("recording-pill-mark")
        .size(MARK_SIZE, MARK_SIZE)
        .a11y_hidden()
        .inert()
        .child(
            icon(&LINE, MARK_SIZE)
                .key(LINE.name)
                .color(p.ink)
                .absolute(0.0, 0.0),
        )
        .child(tip_icon(p, RecordingStatus::Paused).absolute(0.0, 0.0))
        .absolute(LEADING, (height - MARK_SIZE) / 2.0)
}

fn mark(p: Palette, status: RecordingStatus, height: f32) -> El {
    let wave = matches!(
        status,
        RecordingStatus::Recording | RecordingStatus::Unknown
    );
    if !wave {
        return play_mark(p, height);
    }
    el().key("recording-pill-mark")
        .size(MARK_SIZE, MARK_SIZE)
        .a11y_hidden()
        .inert()
        .child(wave_icon(p, status).absolute(0.0, 0.0))
        .child(tip_icon(p, status).absolute(0.0, 0.0))
        .absolute(LEADING, (height - MARK_SIZE) / 2.0)
}

pub(super) fn held_logo(p: Palette, status: RecordingStatus) -> El {
    el().size(HEIGHT, HEIGHT).child(mark(p, status, HEIGHT))
}

fn logo_button(
    p: Palette,
    key: &'static str,
    label: &'static str,
    help: &'static str,
    child: El,
) -> El {
    button("", key, ButtonRole::Ghost, p)
        .size(HEIGHT, CAPSULE_HEIGHT)
        .radius(HEIGHT / 2.0)
        .px(0.0)
        .label(label)
        .help(help)
        .help_above()
        .child(child)
}

pub(super) fn logo(p: Palette, paused: bool, status: RecordingStatus) -> El {
    if paused {
        logo_button(
            p,
            "meeting-resume",
            "Resume",
            "Resume",
            mark(p, status, CAPSULE_HEIGHT),
        )
    } else {
        logo_button(
            p,
            "meeting-pause",
            "Pause recording",
            "Pause",
            mark(p, status, CAPSULE_HEIGHT),
        )
    }
}

/// The pre-recording capsule: the same mark, flat and without a timer.
pub(super) fn start_logo(p: Palette) -> El {
    logo_button(
        p,
        "meeting-start",
        "Start recording",
        "Start recording",
        idle_mark(p, CAPSULE_HEIGHT),
    )
}

/// A capsule containing only its logo control.
pub(super) fn logo_only(logo: El, p: Palette) -> El {
    crate::ui::kit::live_pill::live_capsule([logo], p)
        .key("recording-logo-pill")
        .box_shadow(crate::ui::kit::tokens::Elevation::edge_fade(p.bg))
        .transition(rune::Transition::none())
}

/// What a press on the capsule's clock does.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum TimeTap {
    /// Opens the live meeting.
    OpenLive,
    /// Resumes the paused meeting.
    Resume(String),
    /// Swallows the press so the focused Ask draft keeps focus.
    KeepFocus,
    /// Leaves the press to an enclosing pressable.
    PassThrough,
}

pub(super) fn view(
    p: Palette,
    status: RecordingStatus,
    elapsed: String,
    logo: El,
    tap: TimeTap,
) -> El {
    let open_live = tap == TimeTap::OpenLive;
    let resume_tap = matches!(tap, TimeTap::Resume(_));
    let style = roles::CONTROL.bold().style().lh(16.0).tracking(0.0);
    let (text_width, _) = rune::text::measure(&elapsed, &[], style, None);
    let natural_width = TIMER_START + text_width + TRAILING;
    let (width, style) = if elapsed.len() <= 5 {
        let tracking = (SAMPLE_WIDTH - natural_width).min(0.0) / elapsed.chars().count() as f32;
        (SAMPLE_WIDTH, style.tracking(tracking))
    } else {
        (natural_width, style)
    };
    let time_label = if open_live {
        "Open the live meeting"
    } else if resume_tap {
        "Resume"
    } else {
        ""
    };
    let time = text(elapsed)
        .key("recording-pill-time")
        .font(style)
        .color(match status {
            RecordingStatus::Recording => p.ink,
            RecordingStatus::Unknown => p.warn,
            _ => p.soft,
        })
        .label(time_label)
        .help(time_label)
        .preserve_focus_on_press(true);
    let time = match tap {
        TimeTap::OpenLive => time.on_press(|s: &mut State| s.open_live()),
        TimeTap::Resume(id) => time.on_press(move |s: &mut State| {
            if let Some(live) = s.live.as_mut() {
                live.generate_refused = None;
            }
            s.meeting_resume_for(Some(id.as_str()));
        }),
        TimeTap::KeepFocus => time.on_press(|_: &mut State| {}),
        TimeTap::PassThrough => time,
    };
    crate::ui::kit::live_pill::live_capsule([logo, time], p)
        .key("recording-logo-pill")
        .w(width)
        .gap(TIMER_START - HEIGHT)
        .box_shadow(crate::ui::kit::tokens::Elevation::edge_fade(p.bg))
        .transition(rune::Transition::none())
}

#[cfg(test)]
mod tests {
    use super::{
        CAPSULE_HEIGHT, LINE, PAUSE_BARS, PLAY_MARK, SAMPLE_WIDTH, TimeTap, WAVE_FRAMES, logo, view,
    };
    use crate::ui::{State, live::RecordingStatus, theme};
    use rune::{Cx, Env, Runtime, row, text::TextSystem};

    #[test]
    fn paused_line_is_straight_from_x3_to_the_tip() {
        assert!(LINE.body.contains(r#"d="M3 10 L12.153 10""#));
        assert_eq!(LINE.body.matches(" d=\"").count(), 1);
    }

    #[test]
    fn wave_has_no_hooked_left_end_and_joins_tip_on_every_frame() {
        for frame in &WAVE_FRAMES {
            assert!(
                frame.body.contains(r#"d="M3.00 10.00 "#),
                "{} left end",
                frame.name
            );
            assert!(
                frame.body.contains(r#" L12.15 10.00""#),
                "{} tip join",
                frame.name
            );
            assert!(!frame.body.contains("M2.438"), "{}", frame.name);
            assert!(!frame.body.contains("10.883"), "{}", frame.name);
        }
        assert_ne!(WAVE_FRAMES[0].body, WAVE_FRAMES[5].body);
        assert_ne!(WAVE_FRAMES[0].body, WAVE_FRAMES[WAVE_FRAMES.len() - 1].body);
    }

    #[test]
    fn pause_and_play_icons_are_filled_shapes() {
        assert!(PAUSE_BARS.body.contains(r#"fill="currentColor""#));
        assert_eq!(PAUSE_BARS.body.matches("<rect ").count(), 2);
        assert!(PLAY_MARK.body.contains(r#"fill="currentColor""#));
        assert_eq!(PLAY_MARK.body.matches("<path ").count(), 1);
    }

    #[test]
    fn capsule_keeps_one_size_across_states_and_resume_label() {
        fn recording_view(_: &State, _: &mut Cx<State>) -> super::El {
            let p = theme::palette(false);
            row().items_start().child(view(
                p,
                RecordingStatus::Recording,
                "12:40".into(),
                logo(p, false, RecordingStatus::Recording),
                TimeTap::KeepFocus,
            ))
        }
        fn paused_view(_: &State, _: &mut Cx<State>) -> super::El {
            let p = theme::palette(false);
            row().items_start().child(view(
                p,
                RecordingStatus::Paused,
                "12:40".into(),
                logo(p, true, RecordingStatus::Paused),
                TimeTap::KeepFocus,
            ))
        }
        let mut sizes = Vec::new();
        for (paused, view_fn) in [
            (
                false,
                recording_view as fn(&State, &mut Cx<State>) -> super::El,
            ),
            (true, paused_view as fn(&State, &mut Cx<State>) -> super::El),
        ] {
            let mut rt = Runtime::with_text(
                State::new(),
                view_fn,
                (200.0, 80.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.frame(0.0);
            let rect = rt.presented("recording-logo-pill").unwrap().0;
            sizes.push((rect[2], rect[3]));
            if paused {
                let btn = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some("meeting-resume"))
                    .unwrap();
                assert_eq!(btn.label.as_deref(), Some("Resume"));
                assert_eq!(btn.help.as_deref(), Some("Resume"));
            }
        }
        assert_eq!(sizes[0], (SAMPLE_WIDTH, CAPSULE_HEIGHT));
        assert_eq!(sizes[1], sizes[0]);
    }
}
