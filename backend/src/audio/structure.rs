//! Hot cues from the structure of a track: where it can be mixed in (A), its breakdowns (B, E)
//! and drops (D, F), and where it can be mixed out (C), found from the audio on the track's
//! beatgrid.
//!
//! The audio is cut into bars (four beats from a beat whose number is divisible by four, as
//! Engine numbers them) and each bar is measured in three bands of a 10 ms spectrogram: below
//! 150 Hz (kick and bass), 150 Hz to 2.5 kHz and 2.5 to 16 kHz, each relative to the loud
//! bars of the track (its 90th percentile), and how much the low band pulses on the beats
//! (its peak at each beat against the middle of the gap after it, in dB). A bar is then
//! *full* (the low band within 5 dB of the loud bars, and the mids within 10 dB), a *break*
//! (no kick: a pulse under 2.5 dB, even if a rumble bass goes on; or no low band to speak of:
//! below -12 dB, or below -6 dB with a pulse under 5 dB), *quiet*, or *beat* (the rest: a kick
//! or bass without the full mix). The low band and the pulse are smoothed
//! over three bars, the states by a majority over five, and runs of a state are sections,
//! whose edges are moved onto the grid counted from the first downbeat of the track (the same
//! one the mix in is on): to an eight-bar boundary if one is at most two bars away (breakdowns
//! and drops almost always start on one, and the smoothing can shift an edge by two bars),
//! else to the nearest four-bar step; a section shorter than four bars is part of the one
//! before.
//!
//! A, the mix in, is on a phrase start: bar 1, 17, 33 and so on (phrases of sixteen bars,
//! counted from the first downbeat of the track). If the track has sound before its first kick
//! (a beatless intro of pads, vocals, atmosphere, or a fill leading in), A is bar 1, so the
//! intro can play over the end of the previous track and the kick arrives in time. If the
//! track starts on the kick, A is the phrase start nearest to the first kick (at an even
//! distance the earlier one). A breakdown is a stretch without the full mix of at least four
//! bars after it with at least two bars of a break or quiet in it (a thinner beat often leads
//! into the break; B is where the break starts), followed by a full section of at least four
//! bars: its drop. B and D are the first such pair, E and F the second. Without a breakdown, D
//! is the first full section if the track builds up to it from at least four bars of beat.
//!
//! C, the mix out, does not care whether there are vocals: it is the first section after the
//! last full one if at least four bars of beat or break follow the full mix (a beat-only
//! outro, or an ending of vocals without the kick; a quiet tail does not count). If the full
//! mix goes on to the end (vocals and bass to the last bar), C is sixteen bars before its end,
//! if that full section is long enough.
//!
//! Every track gets all six cues. One that is not found is estimated (see `complete`): on the
//! eight-bar grid, a drop where the music is loudest, a breakdown where it is quietest before
//! its drop, the mix out sixteen bars before the end, always in the order mix in, breakdown 1,
//! drop 1, breakdown 2, drop 2, mix out.

use std::path::Path;

use realfft::RealFftPlanner;

const RATE: u32 = 44_100;
const HOP: usize = 441;
const FFT: usize = 2048;
const LOW: (f64, f64) = (20.0, 150.0);
const MID: (f64, f64) = (150.0, 2500.0);
const HIGH: (f64, f64) = (2500.0, 16000.0);
/// Drops (and a beat-only intro before a drop without a breakdown) last at least this many
/// bars.
const MIN_SECTION: usize = 4;
/// A breakdown lasts at least this many bars (an intro's can be short).
const MIN_BREAKDOWN: usize = 4;
/// ...with at least this many bars of a break or quiet in it.
const MIN_BREAK_BARS: usize = 2;
/// A bar is full with the low band at least this loud (dB to the loud bars)...
const FULL_LOW: f64 = -5.0;
/// ...and the mids at least this loud.
const FULL_MID: f64 = -10.0;
/// A bar is a break with the low band below this...
const BREAK_LOW: f64 = -12.0;
/// ...or below this with a pulse under `BREAK_PULSE`.
const THIN_LOW: f64 = -6.0;
const BREAK_PULSE: f64 = 5.0;
/// A bar whose kick pulses less than this is a break whatever the bass does (a breakdown that
/// keeps a rumble bass, or drops only the kick).
const KICKLESS_PULSE: f64 = 2.5;
/// An outro (beat or break after the full mix) has at least this many bars.
const MIN_OUTRO: usize = 4;
/// Without an outro, the mix out is this many bars before the end of the full mix.
const OUTRO_BARS: usize = 16;
/// The mix in is on the start of a phrase of this many bars, counted from the first downbeat.
const PHRASE: usize = 16;

/// The cues, as pads: (pad 1 to 6, its label, its colour).
pub const CUES: [(u8, &str, u32); 6] = [
    (1, "Mix in", 0xff86_c64b),
    (2, "Breakdown 1", 0xff15_71e2),
    (3, "Mix out", 0xff86_c64b),
    (4, "Drop 1", 0xffce_3239),
    (5, "Breakdown 2", 0xff15_71e2),
    (6, "Drop 2", 0xffce_3239),
];
const A: usize = 0;
const B: usize = 1;
const C: usize = 2;
const D: usize = 3;
const E: usize = 4;
const F: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Full,
    Beat,
    Break,
    Quiet,
}

/// A beat of the grid: where it is and its number (a bar starts at a multiple of four).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beat {
    pub seconds: f64,
    pub number: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The cues found, by index into `CUES`, with their positions in seconds.
    pub cues: Vec<(usize, f64)>,
    /// The sections: start and end in seconds, and what they are.
    pub sections: Vec<(f64, f64, State)>,
}

/// The beats of a grid of markers (seconds, beat number), evenly spaced between them.
pub fn beats(markers: &[(f64, i64)]) -> Vec<Beat> {
    let mut out = Vec::new();
    for pair in markers.windows(2) {
        let ((s0, b0), (s1, b1)) = (pair[0], pair[1]);
        if b1 <= b0 {
            continue;
        }
        let per_beat = (s1 - s0) / (b1 - b0) as f64;
        for number in b0..b1 {
            out.push(Beat {
                seconds: s0 + (number - b0) as f64 * per_beat,
                number,
            });
        }
    }
    if let Some(&(seconds, number)) = markers.last() {
        out.push(Beat { seconds, number });
    }
    out
}

/// Finds the cues of the audio file at `path` on the beats of its grid.
pub fn analyze(path: &Path, beats: &[Beat]) -> Result<Found, String> {
    let audio = crate::character::decode(path, RATE, 1)?;
    let duration = audio.len() as f64 / f64::from(RATE);
    let bands = band_envelopes(&audio);
    drop(audio);
    let bars = bar_features(&bands, beats, duration);
    if bars.len() < 2 * MIN_SECTION {
        return Err("the track is too short, or its beatgrid covers too little of it".into());
    }
    Ok(find(&bars))
}

/// The energy of each 10 ms frame in the three bands (power).
struct Bands {
    low: Vec<f32>,
    mid: Vec<f32>,
    high: Vec<f32>,
}

fn band_envelopes(audio: &[f32]) -> Bands {
    let frames = if audio.len() >= FFT {
        1 + (audio.len() - FFT) / HOP
    } else {
        0
    };
    let window: Vec<f32> = (0..FFT)
        .map(|i| {
            (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (FFT as f64 - 1.0)).cos()) as f32
        })
        .collect();
    let bin_hz = f64::from(RATE) / FFT as f64;
    let range = |(low, high): (f64, f64)| {
        let first = (low / bin_hz).ceil() as usize;
        let last = ((high / bin_hz).ceil() as usize).min(FFT / 2 + 1);
        first..last
    };
    let (low, mid, high) = (range(LOW), range(MID), range(HIGH));
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT);
    let mut input = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let mut bands = Bands {
        low: Vec::with_capacity(frames),
        mid: Vec::with_capacity(frames),
        high: Vec::with_capacity(frames),
    };
    for frame in 0..frames {
        let start = frame * HOP;
        for (i, slot) in input.iter_mut().enumerate() {
            *slot = audio[start + i] * window[i];
        }
        fft.process(&mut input, &mut spectrum)
            .expect("the buffers are the planned sizes");
        let sum = |bins: &std::ops::Range<usize>| -> f32 {
            spectrum[bins.clone()]
                .iter()
                .map(|value| value.norm_sqr())
                .sum()
        };
        bands.low.push(sum(&low));
        bands.mid.push(sum(&mid));
        bands.high.push(sum(&high));
    }
    bands
}

fn db(power: f64) -> f64 {
    10.0 * power.max(1e-12).log10()
}

/// What is measured of a bar.
#[derive(Debug, Clone, Copy)]
struct Bar {
    start: f64,
    end: f64,
    /// How much the low band peaks on the beats, dB.
    pulse: f64,
    /// Band levels in dB relative to the track's loud bars.
    low: f64,
    mid: f64,
    total: f64,
}

/// Linear-interpolated percentile (as numpy's default).
fn percentile(values: &[f64], percent: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    if sorted.is_empty() {
        return 0.0;
    }
    let at = percent / 100.0 * (sorted.len() - 1) as f64;
    let (below, above) = (at.floor() as usize, at.ceil() as usize);
    sorted[below] + (sorted[above] - sorted[below]) * (at - below as f64)
}

fn median(values: &[f64]) -> f64 {
    percentile(values, 50.0)
}

fn bar_features(bands: &Bands, beats: &[Beat], duration: f64) -> Vec<Bar> {
    let frames = bands.low.len();
    let frame = |seconds: f64| (seconds * f64::from(RATE) / HOP as f64).round() as isize;
    let low_db: Vec<f64> = bands.low.iter().map(|&p| db(f64::from(p))).collect();
    let mean = |values: &[f32], from: usize, to: usize| -> f64 {
        values[from..to].iter().map(|&v| f64::from(v)).sum::<f64>() / (to - from) as f64
    };

    let mut bars = Vec::new();
    let mut raw = Vec::new();
    for (i, beat) in beats.iter().enumerate() {
        if beat.number.rem_euclid(4) != 0 || beat.seconds < 0.0 || beat.seconds >= duration {
            continue;
        }
        if i + 4 >= beats.len() {
            break;
        }
        let (start, end) = (beat.seconds, beats[i + 4].seconds);
        let (from, to) = (
            frame(start).max(0) as usize,
            (frame(end).max(0) as usize).min(frames),
        );
        if to < from + 8 {
            continue;
        }
        let mut pulses = Vec::new();
        for j in 0..4 {
            let (at, next) = (beats[i + j].seconds, beats[i + j + 1].seconds);
            let (a, b) = (frame(at) - 3, frame(at) + 6);
            let (c, d) = (
                frame(at + (next - at) * 0.35),
                frame(at + (next - at) * 0.85),
            );
            if a < 0 || d as usize >= frames || d <= c {
                continue;
            }
            let peak = low_db[a as usize..b as usize]
                .iter()
                .copied()
                .fold(f64::MIN, f64::max);
            pulses.push(peak - median(&low_db[c as usize..d as usize]));
        }
        raw.push([
            db(mean(&bands.low, from, to)),
            db(mean(&bands.mid, from, to)),
            db(mean(&bands.high, from, to)),
        ]);
        bars.push(Bar {
            start,
            end,
            pulse: if pulses.is_empty() {
                0.0
            } else {
                median(&pulses)
            },
            low: 0.0,
            mid: 0.0,
            total: 0.0,
        });
    }
    // Relative to the loud bars.
    let reference: Vec<f64> = (0..3)
        .map(|band| percentile(&raw.iter().map(|r| r[band]).collect::<Vec<_>>(), 90.0))
        .collect();
    for (bar, levels) in bars.iter_mut().zip(&raw) {
        let relative: Vec<f64> = (0..3).map(|band| levels[band] - reference[band]).collect();
        bar.low = relative[0];
        bar.mid = relative[1];
        bar.total = db(relative
            .iter()
            .map(|level| 10f64.powf(level / 10.0))
            .sum::<f64>()
            / 3.0);
    }
    bars
}

/// The state of each bar.
fn classify(bars: &[Bar]) -> Vec<State> {
    let smoothed = |value: fn(&Bar) -> f64, i: usize| {
        let window: Vec<f64> = bars[i.saturating_sub(1)..(i + 2).min(bars.len())]
            .iter()
            .map(value)
            .collect();
        median(&window)
    };
    (0..bars.len())
        .map(|i| {
            let (bar, low, pulse) = (&bars[i], smoothed(|b| b.low, i), smoothed(|b| b.pulse, i));
            if bar.total < -24.0 {
                State::Quiet
            } else if pulse < KICKLESS_PULSE {
                State::Break
            } else if low >= FULL_LOW && bar.mid >= FULL_MID {
                State::Full
            } else if low < BREAK_LOW || (low < THIN_LOW && pulse < BREAK_PULSE) {
                // Without the low band there is no kick, whatever the pulse says.
                State::Break
            } else {
                State::Beat
            }
        })
        .collect()
}

/// The most frequent state of the five bars around each one (removes one-bar blips); a tie
/// keeps the bar's own state if it is among the most frequent, else the earliest of them.
fn smooth(states: &[State]) -> Vec<State> {
    (0..states.len())
        .map(|i| {
            let window = &states[i.saturating_sub(2)..(i + 3).min(states.len())];
            let count = |state: State| window.iter().filter(|&&s| s == state).count();
            let best = window.iter().map(|&s| count(s)).max().unwrap_or(0);
            if count(states[i]) == best {
                states[i]
            } else {
                *window
                    .iter()
                    .find(|&&s| count(s) == best)
                    .expect("not empty")
            }
        })
        .collect()
}

/// Runs of states as (first bar, end bar, state), edges on the grid from `anchor`: an
/// eight-bar boundary at most two bars away, else the nearest four-bar step.
fn sections(states: &[State], anchor: usize) -> Vec<(usize, usize, State)> {
    let states = smooth(states);
    let mut runs: Vec<(usize, usize, State)> = Vec::new();
    let mut start = 0;
    for i in 1..=states.len() {
        if i == states.len() || states[i] != states[start] {
            runs.push((start, i, states[start]));
            start = i;
        }
    }
    let count = states.len();
    for run in runs.iter_mut().skip(1) {
        let offset = run.0 as f64 - anchor as f64;
        let eight = (offset / 8.0).round() * 8.0;
        let snapped = anchor as f64
            + if (offset - eight).abs() <= 2.0 {
                eight
            } else {
                (offset / 4.0).round() * 4.0
            };
        run.0 = (snapped.max(0.0) as usize).min(count);
    }
    for i in 0..runs.len().saturating_sub(1) {
        runs[i].1 = runs[i + 1].0;
    }
    if let Some(last) = runs.last_mut() {
        last.1 = count;
    }
    runs.retain(|run| run.1 > run.0);
    // Short sections are part of the one before; neighbours of one state are one section.
    let mut merged: Vec<(usize, usize, State)> = Vec::new();
    for run in runs {
        match merged.last_mut() {
            Some(last) if last.2 == run.2 || run.1 - run.0 < 4 => last.1 = run.1,
            _ => merged.push(run),
        }
    }
    let mut out: Vec<(usize, usize, State)> = Vec::new();
    for run in merged {
        match out.last_mut() {
            Some(last) if last.2 == run.2 => last.1 = run.1,
            _ => out.push(run),
        }
    }
    out
}

/// How loud a bar is for guessing a cue: its low band and mids, less for a weak kick, so that a
/// drop is loud and a breakdown (with or without a rumble bass) is quiet.
fn energy(bar: &Bar) -> f64 {
    bar.low + bar.mid + (bar.pulse.min(10.0) - 10.0)
}

/// `found` (cue, bar) with every cue of `CUES` that is missing estimated, so that all six are
/// set, in the order mix in, breakdown 1, drop 1, breakdown 2, drop 2, mix out, sorted by cue.
/// An estimate is on the eight-bar grid from the first downbeat: a drop is the loudest eight
/// bars where it can be, a breakdown the quietest eight bars before its drop, the mix out
/// sixteen bars before the end. Found cues are kept; one that would break the order is
/// replaced by an estimate.
fn complete(bars: &[Bar], found: Vec<(usize, usize)>, mix_in: usize) -> Vec<(usize, usize)> {
    let n = bars.len();
    let last = n - 1;
    let get = |cue: usize| found.iter().find(|&&(c, _)| c == cue).map(|&(_, bar)| bar);
    // The mean energy of the eight bars from `start`.
    let window = |start: usize| {
        let end = (start + 8).min(n);
        bars[start..end].iter().map(energy).sum::<f64>() / (end - start).max(1) as f64
    };
    // The eight-bar step in `from..=to` whose window is loudest (or quietest).
    let pick = |from: usize, to: usize, loudest: bool| -> Option<usize> {
        let first = from.div_ceil(8) * 8;
        (first..=to.min(last))
            .step_by(8)
            .map(|bar| (bar, window(bar)))
            .reduce(|best, next| {
                let better = if loudest {
                    next.1 > best.1
                } else {
                    next.1 < best.1
                };
                if better { next } else { best }
            })
            .map(|(bar, _)| bar)
    };
    // A bar between `low` and `high`, on the four-bar grid if one is strictly between them.
    let between = |low: usize, high: usize| {
        let middle = (low + high) / 2;
        let on_grid = middle / 4 * 4;
        if on_grid > low && on_grid < high {
            on_grid
        } else {
            middle.clamp(low.min(high), high)
        }
    };

    let a = get(A).unwrap_or(mix_in).min(last);
    // The mix out comes after every breakdown and drop that was found: found, else sixteen
    // bars before the end on the grid, else eight bars after the last of them.
    let latest = [B, D, E, F]
        .iter()
        .filter_map(|&cue| get(cue))
        .max()
        .unwrap_or(a)
        .max(a);
    let c = get(C).filter(|&c| c > latest).unwrap_or_else(|| {
        let near_end = n.saturating_sub(16) / 8 * 8;
        if near_end > latest {
            near_end
        } else {
            (latest + 8).min(last).max(latest.min(last))
        }
    });
    let d = get(D)
        .filter(|&d| d > a && d < c)
        // (An intro is usually sixteen bars; equally loud places keep the first.)
        .or_else(|| pick(a + 16, c.saturating_sub(16), true))
        .or_else(|| pick(a + 8, c.saturating_sub(8), true))
        .or_else(|| pick(a + 1, c.saturating_sub(1), true))
        .unwrap_or_else(|| between(a, c));
    let b = get(B)
        .filter(|&b| b > a && b < d)
        .or_else(|| pick(a + 1, d.saturating_sub(4), false))
        .unwrap_or_else(|| between(a, d));
    let f = get(F)
        .filter(|&f| f > d && f < c)
        .or_else(|| pick(d + 16, c.saturating_sub(8), true))
        .or_else(|| pick(d + 1, c.saturating_sub(1), true))
        .unwrap_or_else(|| between(d, c));
    let e = get(E)
        .filter(|&e| e > d && e < f)
        .or_else(|| pick(d + 4, f.saturating_sub(4), false))
        .unwrap_or_else(|| between(d, f));
    vec![(A, a), (B, b), (C, c), (D, d), (E, e), (F, f)]
}

/// The bar of the mix in (see the module): bar 1 if there is sound before the first kick, else
/// the phrase start nearest to the first kick.
fn mix_in(states: &[State], first_kick: usize, bars: usize) -> usize {
    let first_sound = states
        .iter()
        .position(|&state| state != State::Quiet)
        .unwrap_or(first_kick);
    if first_sound < first_kick {
        return 0;
    }
    let (down, into) = (first_kick - first_kick % PHRASE, first_kick % PHRASE);
    if into > PHRASE / 2 && down + PHRASE < bars {
        down + PHRASE
    } else {
        down
    }
}

/// The bar of the mix out (see the module): the start of the outro after the last full
/// section, else `OUTRO_BARS` before the end of that section.
fn mix_out(runs: &[(usize, usize, State)], first_kick: usize) -> Option<usize> {
    let last_full = runs
        .iter()
        .filter(|run| run.2 == State::Full)
        .max_by_key(|run| run.1)?;
    // Beat (an outro) or break (vocals without the kick); a quiet tail is not one.
    let outro: Vec<_> = runs
        .iter()
        .filter(|run| run.0 >= last_full.1 && matches!(run.2, State::Beat | State::Break))
        .collect();
    if outro.iter().map(|run| run.1 - run.0).sum::<usize>() >= MIN_OUTRO {
        return Some(outro[0].0);
    }
    // The full mix goes on to the end.
    let at = last_full.1.checked_sub(OUTRO_BARS)?;
    (at > last_full.0 && at > first_kick).then_some(at)
}

fn find(bars: &[Bar]) -> Found {
    let states = classify(bars);
    let first_kick = bars
        .iter()
        .position(|bar| bar.low > -12.0 && bar.pulse > 4.0);
    // (Counted from the first downbeat, like the mix in.)
    let runs = sections(&states, 0);
    let found_sections = runs
        .iter()
        .map(|&(s, e, state)| (bars[s].start, bars[e - 1].end, state))
        .collect();
    // The cues as (cue, bar).
    let mut cues: Vec<(usize, usize)> = Vec::new();
    if bars.is_empty() {
        return Found {
            cues: Vec::new(),
            sections: found_sections,
        };
    }
    // Without a kick the track is counted as starting at its first bar, and every cue is an
    // estimate (see `complete`).
    let Some(first_kick) = first_kick else {
        return Found {
            cues: complete(bars, Vec::new(), 0)
                .into_iter()
                .map(|(cue, bar)| (cue, bars[bar].start))
                .collect(),
            sections: found_sections,
        };
    };
    let a = mix_in(&states, first_kick, bars.len());
    cues.push((A, a));

    let is_drop =
        |run: &(usize, usize, State)| run.2 == State::Full && run.1 - run.0 >= MIN_SECTION;
    // Breakdowns: a stretch of sections without the full mix, of at least eight bars with at
    // least four of a break in it (often a thinner beat leads into the break), followed by a
    // full section of at least eight bars, its drop. B is where its break starts.
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut k = 0;
    while k < runs.len() {
        // (A beat-only intro from the first kick on belongs to the stretch before the first drop.)
        if runs[k].2 == State::Full || runs[k].1 <= first_kick {
            k += 1;
            continue;
        }
        let group_end = runs[k..]
            .iter()
            .position(|run| run.2 == State::Full)
            .map_or(runs.len(), |offset| k + offset);
        let group = &runs[k..group_end];
        let length = group.last().map_or(0, |last| last.1) - group[0].0;
        let breaks: Vec<_> = group
            .iter()
            .filter(|run| matches!(run.2, State::Break | State::Quiet) && run.0 > first_kick)
            .collect();
        let break_bars: usize = breaks.iter().map(|run| run.1 - run.0).sum();
        if length >= MIN_BREAKDOWN
            && break_bars >= MIN_BREAK_BARS
            && let Some(drop) = runs[group_end..].iter().find(|run| is_drop(run))
        {
            pairs.push((breaks[0].0, drop.0));
        }
        k = group_end;
    }
    if let Some(&(breakdown, drop)) = pairs.first() {
        cues.push((B, breakdown));
        cues.push((D, drop));
    } else if let Some(full) = runs.iter().find(|run| run.2 == State::Full)
        && full.0 >= first_kick + MIN_SECTION
    {
        cues.push((D, full.0));
    }
    if let Some(&(breakdown, drop)) = pairs.get(1) {
        cues.push((E, breakdown));
        cues.push((F, drop));
    }
    if let Some(mix_out) = mix_out(&runs, first_kick) {
        cues.push((C, mix_out));
    }
    let cues = complete(bars, cues, a);
    Found {
        cues: cues
            .into_iter()
            .map(|(cue, bar)| (cue, bars[bar].start))
            .collect(),
        sections: found_sections,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(low: f64, mid: f64, pulse: f64) -> Bar {
        Bar {
            start: 0.0,
            end: 0.0,
            pulse,
            low,
            mid,
            total: 0.0,
        }
    }

    /// Bars of a made-up house track: `pattern` gives a state per eight bars.
    fn track(pattern: &str) -> Vec<Bar> {
        let mut bars = Vec::new();
        for c in pattern.chars() {
            let one = match c {
                'F' => bar(0.0, 0.0, 9.0),
                'K' => bar(-6.0, -10.0, 8.0),
                'B' => bar(-20.0, -4.0, 0.0),
                // a breakdown that keeps a rumble bass but drops the kick
                'R' => bar(-2.0, 0.0, 1.0),
                _ => unreachable!(),
            };
            bars.extend(std::iter::repeat_n(one, 8));
        }
        for (i, bar) in bars.iter_mut().enumerate() {
            bar.start = i as f64 * 2.0;
            bar.end = bar.start + 2.0;
        }
        bars
    }

    fn cues(pattern: &str) -> Vec<(usize, f64)> {
        find(&track(pattern)).cues
    }

    /// The cues of `found` that are among `wanted` (the ones a test is about; the others are
    /// estimates).
    fn only(found: Vec<(usize, f64)>, wanted: &[usize]) -> Vec<(usize, f64)> {
        found
            .into_iter()
            .filter(|(cue, _)| wanted.contains(cue))
            .collect()
    }

    #[test]
    fn a_house_track_gets_all_six() {
        // intro (beat), drop, breakdown, drop, breakdown, drop, outro (beat)
        let found = cues("KKFFBBFFBFFKK");
        assert_eq!(
            found,
            [
                (A, 0.0),
                (B, 4.0 * 16.0),
                (C, 11.0 * 16.0),
                (D, 6.0 * 16.0),
                (E, 8.0 * 16.0),
                (F, 9.0 * 16.0),
            ]
        );
    }

    #[test]
    fn a_break_in_the_intro_is_breakdown_1_and_what_follows_drop_1() {
        // beat-only intro, a break, then the first drop
        // (The full mix goes on to the end: the mix out is sixteen bars before it.)
        assert_eq!(
            only(cues("KBFFFF"), &[A, B, C, D]),
            [(A, 0.0), (B, 16.0), (C, 4.0 * 16.0), (D, 2.0 * 16.0)]
        );
    }

    #[test]
    fn a_break_before_the_first_kick_is_no_breakdown() {
        // an ambient start, a beat-only intro, then the drop (the mix in is the very start)
        assert_eq!(
            only(cues("BKFFFF"), &[A, C, D]),
            [(A, 0.0), (C, 4.0 * 16.0), (D, 2.0 * 16.0)]
        );
    }

    #[test]
    fn a_track_that_is_full_from_the_start_gets_no_drop() {
        assert_eq!(only(cues("FFFFFFFF"), &[A, C]), [(A, 0.0), (C, 6.0 * 16.0)]);
    }

    #[test]
    fn a_build_up_without_a_breakdown_is_a_drop() {
        assert_eq!(
            only(cues("KKFFFF"), &[A, C, D]),
            [(A, 0.0), (C, 4.0 * 16.0), (D, 2.0 * 16.0)]
        );
    }

    #[test]
    fn every_track_gets_all_six_in_order() {
        for pattern in [
            "FFFFFFFF",
            "KKFFFF",
            "BBBBBB",
            "KKFFBBFFBFFKK",
            "KF",
            "FFRRFFRRFFKK",
        ] {
            let found = cues(pattern);
            assert_eq!(found.len(), 6, "{pattern}: {found:?}");
            let at = |cue: usize| found.iter().find(|(c, _)| *c == cue).unwrap().1;
            let order = [at(A), at(B), at(D), at(E), at(F), at(C)];
            assert!(
                order.windows(2).all(|pair| pair[0] <= pair[1]),
                "{pattern}: {found:?}"
            );
        }
    }

    #[test]
    fn a_breakdown_with_a_rumble_bass_is_found() {
        // the kick drops out but the bass goes on
        assert_eq!(
            only(cues("KKFFRRFF"), &[B, D]),
            [(B, 4.0 * 16.0), (D, 6.0 * 16.0)]
        );
    }

    #[test]
    fn a_drop_two_bars_off_an_eight_bar_boundary_is_moved_onto_it() {
        // a breakdown from bar 33 that the smoothing ends two bars late, at bar 51 instead of 49
        let mut bars = track("KKFFBBFFFF");
        for bar in &mut bars[48..50] {
            *bar = Bar {
                low: -20.0,
                pulse: 0.0,
                ..*bar
            };
        }
        assert_eq!(only(find(&bars).cues, &[D]), [(D, 48.0 * 2.0)]);
    }

    #[test]
    fn short_dips_are_no_breakdowns() {
        // (Two bars; three, snapped to the four-bar grid, are a short breakdown.)
        let mut bars = track("FFFFFF");
        for bar in &mut bars[20..22] {
            *bar = Bar {
                low: -20.0,
                pulse: 0.0,
                ..*bar
            };
        }
        assert_eq!(
            only(find(&bars).cues, &[A, B, C]),
            [(A, 0.0), (B, 16.0), (C, 4.0 * 16.0)]
        );
    }

    /// `track(pattern)` with the first `silent` bars silent.
    fn after_silence(pattern: &str, silent: usize) -> Vec<Bar> {
        let mut bars = track(pattern);
        for bar in &mut bars[..silent] {
            *bar = Bar {
                low: -40.0,
                mid: -40.0,
                pulse: 0.0,
                total: -40.0,
                ..*bar
            };
        }
        bars
    }

    #[test]
    fn a_kick_after_silence_goes_to_the_nearest_phrase_start() {
        // A kick at bar 9 (index 8) is as far from bar 1 as from bar 17: the earlier one.
        assert_eq!(find(&after_silence("FFFFFF", 8)).cues[0], (A, 0.0));
        // At bar 11 it is nearer to bar 17.
        assert_eq!(find(&after_silence("FFFFFF", 10)).cues[0], (A, 16.0 * 2.0));
    }

    #[test]
    fn a_lead_in_before_the_kick_starts_the_mix_in_at_bar_1() {
        // two bars of a fill (beat) before the kick are sound before it
        let mut bars = track("BBFFFF");
        for bar in &mut bars[14..16] {
            *bar = Bar {
                low: -14.0,
                pulse: 2.0,
                ..*bar
            };
        }
        assert_eq!(find(&bars).cues[0], (A, 0.0));
    }

    #[test]
    fn an_ending_of_vocals_without_the_kick_is_the_mix_out() {
        // intro, drop, breakdown, drop, then vocals alone to the end
        assert_eq!(
            only(cues("KKFFBBFFB"), &[A, B, C, D]),
            [(A, 0.0), (B, 4.0 * 16.0), (C, 8.0 * 16.0), (D, 6.0 * 16.0)]
        );
    }

    #[test]
    fn with_the_full_mix_to_the_end_the_mix_out_is_sixteen_bars_before_it() {
        // vocals and bass to the last bar: nothing tells the outro from the drop
        assert_eq!(
            only(cues("KKFFFFFF"), &[A, C, D]),
            [(A, 0.0), (C, 6.0 * 16.0), (D, 2.0 * 16.0)]
        );
    }

    #[test]
    fn a_quiet_tail_is_no_outro() {
        let mut bars = track("KKFFFFFF");
        let end = bars.len();
        for bar in &mut bars[end - 8..] {
            bar.total = -40.0;
        }
        // The last eight bars are silence: the full mix ends eight bars earlier.
        assert_eq!(only(find(&bars).cues, &[C]), [(C, 5.0 * 16.0)]);
    }

    #[test]
    fn a_short_breakdown_now_counts() {
        // four bars of break between two drops
        let mut bars = track("KKFFFFFFFF");
        for bar in &mut bars[40..44] {
            *bar = Bar {
                low: -20.0,
                pulse: 0.0,
                ..*bar
            };
        }
        let found = find(&bars).cues;
        assert!(found.contains(&(B, 40.0 * 2.0)), "{found:?}");
        assert!(found.contains(&(D, 44.0 * 2.0)), "{found:?}");
    }

    #[test]
    fn beats_are_spread_between_the_markers() {
        let beats = beats(&[(-1.0, -4), (9.0, 16)]);
        assert_eq!(beats.len(), 21);
        assert_eq!(
            beats[4],
            Beat {
                seconds: 1.0,
                number: 0
            }
        );
        assert_eq!(
            beats[20],
            Beat {
                seconds: 9.0,
                number: 16
            }
        );
    }

    #[test]
    fn percentiles_interpolate_like_numpy() {
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 90.0), 3.7);
        assert_eq!(median(&[5.0, 1.0, 3.0]), 3.0);
    }

    /// Writes the cues of each file in `$OPEN_ENGINE_LIB_STRUCTURE_FILES` (lines of
    /// `id<TAB>path<TAB>marker seconds,beat;...`) to `$OPEN_ENGINE_LIB_STRUCTURE_OUT`.
    #[test]
    #[ignore = "reads real audio files"]
    fn cues_of_listed_files() {
        use std::io::Write;
        let list = std::env::var("OPEN_ENGINE_LIB_STRUCTURE_FILES").unwrap();
        let mut out =
            std::fs::File::create(std::env::var("OPEN_ENGINE_LIB_STRUCTURE_OUT").unwrap()).unwrap();
        for line in std::fs::read_to_string(list).unwrap().lines() {
            let mut parts = line.split('\t');
            let (id, path, markers) = (
                parts.next().unwrap(),
                parts.next().unwrap(),
                parts.next().unwrap(),
            );
            let markers: Vec<(f64, i64)> = markers
                .split(';')
                .map(|m| {
                    let (s, b) = m.split_once(',').unwrap();
                    (s.parse().unwrap(), b.parse().unwrap())
                })
                .collect();
            let found = analyze(Path::new(path), &beats(&markers)).unwrap();
            let cues: Vec<String> = found
                .cues
                .iter()
                .map(|(cue, at)| format!("\"{}\": {:.1}", ["A", "B", "C", "D", "E", "F"][*cue], at))
                .collect();
            let sections: Vec<String> = found
                .sections
                .iter()
                .map(|(start, end, state)| format!("[{start:.0}, {end:.0}, \"{state:?}\"]"))
                .collect();
            writeln!(
                out,
                "{{\"id\": {id}, \"cues\": {{{}}}, \"sections\": [{}]}}",
                cues.join(", "),
                sections.join(", ")
            )
            .unwrap();
        }
    }
}
