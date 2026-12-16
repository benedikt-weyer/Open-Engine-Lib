//! The character of a track: its energy (1 to 10) and whether it has vocals.
//!
//! Both come from models of Essentia (Music Technology Group, UPF Barcelona), run with ONNX
//! Runtime: Discogs-EffNet and MSD-MusiCNN make embeddings of the track's mel spectrogram,
//! small heads on them say how aggressive, engaging, relaxed and vocal each few seconds are,
//! and DEAM's head how aroused (calm to excited). The models are licensed CC BY-NC-SA 4.0,
//! so they are not shipped: they are looked for in an `essentia` folder of the models
//! folders (`analysis::model_dirs`).
//!
//! The mel spectrogram is Essentia's `TensorflowInputMusiCNN`, done again here: 16 kHz mono,
//! frames of 512 samples every 256 (the first one centred on the first sample, as
//! `FrameCutter` cuts them), a symmetric Hann window, the magnitude spectrum, 96 Slaney mel
//! bands of the power spectrum (triangles in Hz, normalised to unit area, up to 8 kHz), and
//! `log10(1 + 10000 x)`. EffNet takes patches of 128 frames every 62, MusiCNN of 187 every 93
//! (the frames at the end that fill no patch are dropped, as Essentia does).
//!
//! The energy is a fixed formula, fitted to no one's ratings: seven features (loudness, how
//! fast the spectrum changes, tempo, arousal, aggressiveness, engagement, and how relaxed it is
//! the other way round), each standardised by its mean and spread over a mixed library
//! (`NORMS`), averaged, and turned into 1 to 10 by where that average falls among those of the
//! mixed library (as a normal distribution): each step of the scale holds about a tenth of
//! such a library. Vocals are there if the voice head finds them in enough of the track.

use std::path::{Path, PathBuf};

use ort::session::Session;
use ort::value::Tensor;
use realfft::RealFftPlanner;

/// The folder of the models folders the models are in.
pub const FOLDER: &str = "essentia";
const EFFNET: &str = "discogs-effnet-bsdynamic-1.onnx";
const MUSICNN: &str = "msd-musicnn-1.onnx";
/// The heads, with the index of the class that counts.
const AROUSAL: (&str, usize) = ("deam-msd-musicnn-2.onnx", 1);
const AGGRESSIVE: (&str, usize) = ("mood_aggressive-discogs-effnet-1.onnx", 0);
const ENGAGEMENT: (&str, usize) = ("engagement_regression-discogs-effnet-1.onnx", 0);
const RELAXED: (&str, usize) = ("mood_relaxed-discogs-effnet-1.onnx", 1);
const VOICE: (&str, usize) = ("voice_instrumental-discogs-effnet-1.onnx", 1);
/// Every file that has to be there.
pub const MODEL_FILES: [&str; 7] = [
    EFFNET,
    MUSICNN,
    AROUSAL.0,
    AGGRESSIVE.0,
    ENGAGEMENT.0,
    RELAXED.0,
    VOICE.0,
];

const RATE: u32 = 16_000;
const FRAME: usize = 512;
const HOP: usize = 256;
const BANDS: usize = 96;
const BINS: usize = FRAME / 2 + 1;
const EFFNET_PATCH: (usize, usize) = (128, 62);
const MUSICNN_PATCH: (usize, usize) = (187, 93);
/// Patches given to a model at a time: all of a track's at once take gigabytes.
const BATCH: usize = 16;

/// The low-level features are measured at this rate.
const LOW_RATE: u32 = 44_100;
const FLUX_FRAME: usize = 2048;
const FLUX_HOP: usize = 1024;

/// A track has vocals if the voice head's mean over the track is at least this.
pub const VOCAL_THRESHOLD: f64 = 0.35;

/// What was found.
#[derive(Debug, Clone, PartialEq)]
pub struct Character {
    /// 1 to 10.
    pub energy: u8,
    /// The average of the standardised features the energy is made of.
    pub score: f64,
    pub vocal: bool,
    /// The voice head's mean over the track, 0 to 1.
    pub voice: f64,
    pub features: Features,
}

/// The features of a track. The model scores are means over its patches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Features {
    /// Integrated loudness (EBU R128), LUFS; `None` for silence.
    pub loudness: Option<f64>,
    /// The mean spectral flux (how much the magnitude spectrum changes from one frame to the
    /// next, L2), of frames of 2048 samples at 44.1 kHz.
    pub flux: f64,
    /// The tempo the library has for the track, if it has one.
    pub bpm: Option<f64>,
    /// DEAM's arousal, 1 to 9.
    pub arousal: f64,
    pub aggressive: f64,
    pub engagement: f64,
    pub relaxed: f64,
}

/// Mean and spread of each feature over a mixed library (127 tracks of funk, rock, pop and
/// dance, measured with this code), and whether more of it means more energy.
struct Norm {
    mean: f64,
    spread: f64,
    sign: f64,
}

const NORMS: Norms = Norms {
    loudness: Norm {
        mean: -11.4364,
        spread: 3.1064,
        sign: 1.0,
    },
    flux: Norm {
        mean: 88.5689,
        spread: 31.1939,
        sign: 1.0,
    },
    bpm: Norm {
        mean: 118.3255,
        spread: 15.9294,
        sign: 1.0,
    },
    arousal: Norm {
        mean: 6.0485,
        spread: 0.6679,
        sign: 1.0,
    },
    aggressive: Norm {
        mean: 0.1728,
        spread: 0.2294,
        sign: 1.0,
    },
    engagement: Norm {
        mean: 0.8522,
        spread: 0.0973,
        sign: 1.0,
    },
    relaxed: Norm {
        mean: 0.2374,
        spread: 0.1881,
        sign: -1.0,
    },
    // The spread of the average of the standardised features over that library.
    score_spread: 0.5665,
};

struct Norms {
    loudness: Norm,
    flux: Norm,
    bpm: Norm,
    arousal: Norm,
    aggressive: Norm,
    engagement: Norm,
    relaxed: Norm,
    score_spread: f64,
}

impl Features {
    /// The average of the standardised features (those that are known).
    pub fn score(&self) -> f64 {
        let z = |value: f64, norm: &Norm| norm.sign * (value - norm.mean) / norm.spread;
        let parts: Vec<f64> = [
            self.loudness.map(|value| z(value, &NORMS.loudness)),
            Some(z(self.flux, &NORMS.flux)),
            self.bpm.map(|value| z(value, &NORMS.bpm)),
            Some(z(self.arousal, &NORMS.arousal)),
            Some(z(self.aggressive, &NORMS.aggressive)),
            Some(z(self.engagement, &NORMS.engagement)),
            Some(z(self.relaxed, &NORMS.relaxed)),
        ]
        .into_iter()
        .flatten()
        .collect();
        parts.iter().sum::<f64>() / parts.len() as f64
    }
}

/// The energy, 1 to 10, of a score: where it falls among those of the mixed library.
pub fn energy(score: f64) -> u8 {
    let share = normal_cdf(score / NORMS.score_spread);
    (1.0 + (share * 10.0).floor()).clamp(1.0, 10.0) as u8
}

/// The standard normal distribution function (Abramowitz and Stegun 26.2.17; the error is
/// below 1e-7).
fn normal_cdf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.231_641_9 * x.abs());
    let poly = t
        * (0.319_381_530
            + t * (-0.356_563_782
                + t * (1.781_477_937 + t * (-1.821_255_978 + t * 1.330_274_429))));
    let tail = (-x * x / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt() * poly;
    if x >= 0.0 { 1.0 - tail } else { tail }
}

/// The folder that has all the models, from `dirs` (the models folders).
pub fn find_models(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .map(|dir| dir.join(FOLDER))
        .find(|dir| MODEL_FILES.iter().all(|file| dir.join(file).is_file()))
}

/// Finds the character of the audio file at `path`. `bpm` is the tempo the library has for
/// it, if it has one.
pub fn analyze(path: &Path, models: &Path, bpm: Option<f64>) -> Result<Character, String> {
    let audio = decode(path, RATE, 1)?;
    let frames = mel_frames(&audio);
    drop(audio);
    let count = frames.len() / BANDS;
    let effnet_patches = patch_starts(count, EFFNET_PATCH);
    let musicnn_patches = patch_starts(count, MUSICNN_PATCH);
    if effnet_patches.is_empty() || musicnn_patches.is_empty() {
        return Err("the track is too short to say".into());
    }

    let effnet = embeddings(
        &models.join(EFFNET),
        &frames,
        &effnet_patches,
        EFFNET_PATCH.0,
        1280,
    )?;
    let musicnn = embeddings(
        &models.join(MUSICNN),
        &frames,
        &musicnn_patches,
        MUSICNN_PATCH.0,
        200,
    )?;
    drop(frames);
    let head = |(file, class): (&str, usize), embeddings: &(Vec<f32>, usize)| {
        head_mean(&models.join(file), class, embeddings)
    };
    let voice = head(VOICE, &effnet)?;

    let low = decode(path, LOW_RATE, 2)?;
    let loudness = loudness(&low)?;
    let flux = flux(&low);
    drop(low);

    let features = Features {
        loudness,
        flux,
        bpm: bpm.filter(|bpm| *bpm > 0.0),
        arousal: head(AROUSAL, &musicnn)?,
        aggressive: head(AGGRESSIVE, &effnet)?,
        engagement: head(ENGAGEMENT, &effnet)?,
        relaxed: head(RELAXED, &effnet)?,
    };
    let score = features.score();
    Ok(Character {
        energy: energy(score),
        score,
        vocal: voice >= VOCAL_THRESHOLD,
        voice,
        features,
    })
}

/// The audio of the file at `path`, at `rate`, with `channels` interleaved, as ffmpeg
/// decodes and resamples it.
pub(crate) fn decode(path: &Path, rate: u32, channels: u32) -> Result<Vec<f32>, String> {
    if !path.is_file() {
        return Err(format!("there is no file at {}", path.display()));
    }
    let output = std::process::Command::new(crate::stems::ffmpeg())
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:a:0",
            "-f",
            "f32le",
            "-acodec",
            "pcm_f32le",
            "-ac",
        ])
        .arg(channels.to_string())
        .arg("-ar")
        .arg(rate.to_string())
        .arg("pipe:1")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("could not start ffmpeg: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "ffmpeg could not decode {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output
        .stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect())
}

/// Essentia's `TensorflowInputMusiCNN` of 16 kHz mono audio: `BANDS` values per frame, the
/// frames one after the other.
pub fn mel_frames(audio: &[f32]) -> Vec<f32> {
    let filters = mel_filters();
    let window: Vec<f32> = (0..FRAME)
        .map(|i| {
            (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (FRAME as f64 - 1.0)).cos())
                as f32
        })
        .collect();
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FRAME);
    let mut input = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let mut power = vec![0.0f32; BINS];

    // As `FrameCutter` cuts them: the first frame is centred on the first sample, and frames
    // go on while they start inside the audio; what is outside is zeros.
    let half = (FRAME / 2) as isize;
    let count = (audio.len() + FRAME / 2).div_ceil(HOP);
    let mut out = Vec::with_capacity(count * BANDS);
    for frame in 0..count {
        let start = frame as isize * HOP as isize - half;
        for (i, slot) in input.iter_mut().enumerate() {
            let at = start + i as isize;
            let sample = if at >= 0 && (at as usize) < audio.len() {
                audio[at as usize]
            } else {
                0.0
            };
            *slot = sample * window[i];
        }
        fft.process(&mut input, &mut spectrum)
            .expect("the buffers are the planned sizes");
        for (bin, value) in spectrum.iter().enumerate() {
            power[bin] = value.norm_sqr();
        }
        for (first, weights) in &filters {
            let band: f32 = weights
                .iter()
                .zip(&power[*first..])
                .map(|(weight, power)| weight * power)
                .sum();
            out.push((1.0 + 10_000.0 * band).log10());
        }
    }
    out
}

/// Slaney's mel scale (linear below 1 kHz, logarithmic above), as Essentia has it.
fn hz_to_mel(hz: f64) -> f64 {
    let log_step = 6.4f64.ln() / 27.0;
    if hz < 1000.0 {
        hz * 3.0 / 200.0
    } else {
        15.0 + (hz / 1000.0).ln() / log_step
    }
}

fn mel_to_hz(mel: f64) -> f64 {
    let log_step = 6.4f64.ln() / 27.0;
    if mel < 15.0 {
        mel * 200.0 / 3.0
    } else {
        1000.0 * ((mel - 15.0) * log_step).exp()
    }
}

/// The mel filters of Essentia's `MelBands` as `TensorflowInputMusiCNN` sets it up: for each
/// band its first bin and the weights from there.
fn mel_filters() -> Vec<(usize, Vec<f32>)> {
    let high = f64::from(RATE) / 2.0;
    let step = (hz_to_mel(high) - hz_to_mel(0.0)) / (BANDS + 1) as f64;
    let edges: Vec<f64> = (0..BANDS + 2)
        .map(|i| mel_to_hz(hz_to_mel(0.0) + i as f64 * step))
        .collect();
    let bin_hz = high / (BINS - 1) as f64;
    (0..BANDS)
        .map(|band| {
            let (low, mid, top) = (edges[band], edges[band + 1], edges[band + 2]);
            let first = (low / bin_hz).ceil() as usize;
            let last = ((top / bin_hz).floor() as usize).min(BINS - 1);
            let area = (top - low) / 2.0;
            let weights = (first..=last)
                .map(|bin| {
                    let hz = bin as f64 * bin_hz;
                    let weight = if hz < mid {
                        (hz - low) / (mid - low)
                    } else {
                        (top - hz) / (top - mid)
                    };
                    (weight / area) as f32
                })
                .collect();
            (first, weights)
        })
        .collect()
}

/// Where the patches of `size` frames every `hop` start, of `count` frames.
fn patch_starts(count: usize, (size, hop): (usize, usize)) -> Vec<usize> {
    if count < size {
        return Vec::new();
    }
    (0..=count - size).step_by(hop).collect()
}

/// A model of the models folder, on the CPU, giving its memory back after each run.
fn session(model: &Path) -> Result<Session, String> {
    let runtime = crate::separate::runtime()?;
    // (Several tracks are analysed at the same time: four threads each.)
    let threads = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(4);
    Session::builder(runtime)
        .map_err(|error| error.to_string())?
        .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
        .map_err(|error| error.to_string())?
        .with_intra_threads(threads)
        .map_err(|error| error.to_string())?
        .commit_from_file(model)
        .map_err(|error| format!("could not load {}: {error}", model.display()))
}

/// The embeddings (`width` values each) of the patches starting at `starts`, of `size` frames
/// each, from the model at `model`; and how many there are.
fn embeddings(
    model: &Path,
    frames: &[f32],
    starts: &[usize],
    size: usize,
    width: usize,
) -> Result<(Vec<f32>, usize), String> {
    let mut session = session(model)?;
    let input = session.inputs()[0].name().to_owned();
    let mut out = Vec::with_capacity(starts.len() * width);
    for batch in starts.chunks(BATCH) {
        let mut data = Vec::with_capacity(batch.len() * size * BANDS);
        for &start in batch {
            data.extend_from_slice(&frames[start * BANDS..(start + size) * BANDS]);
        }
        let tensor = Tensor::from_array(([batch.len(), size, BANDS], data))
            .map_err(|error| error.to_string())?;
        let outputs = session
            .run(ort::inputs![input.as_str() => tensor])
            .map_err(|error| format!("{} failed: {error}", model.display()))?;
        let (_, values) = outputs["embeddings"]
            .try_extract_tensor::<f32>()
            .map_err(|error| error.to_string())?;
        out.extend_from_slice(values);
    }
    Ok((out, starts.len()))
}

/// The mean over the patches of the head at `model`'s output `class`.
fn head_mean(
    model: &Path,
    class: usize,
    (embeddings, count): &(Vec<f32>, usize),
) -> Result<f64, String> {
    let mut session = session(model)?;
    let input = session.inputs()[0].name().to_owned();
    let width = embeddings.len() / count;
    let tensor = Tensor::from_array(([*count, width], embeddings.clone()))
        .map_err(|error| error.to_string())?;
    let outputs = session
        .run(ort::inputs![input.as_str() => tensor])
        .map_err(|error| format!("{} failed: {error}", model.display()))?;
    let (shape, values) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|error| error.to_string())?;
    let classes = shape[1] as usize;
    let sum: f64 = values
        .chunks_exact(classes)
        .map(|row| f64::from(row[class]))
        .sum();
    Ok(sum / *count as f64)
}

/// Integrated loudness (EBU R128) of interleaved stereo at 44.1 kHz; `None` for silence.
fn loudness(stereo: &[f32]) -> Result<Option<f64>, String> {
    let mut meter = ebur128::EbuR128::new(2, LOW_RATE, ebur128::Mode::I)
        .map_err(|error| format!("{error:?}"))?;
    meter
        .add_frames_f32(stereo)
        .map_err(|error| format!("{error:?}"))?;
    let loudness = meter
        .loudness_global()
        .map_err(|error| format!("{error:?}"))?;
    Ok(loudness.is_finite().then_some(loudness))
}

/// The mean spectral flux of interleaved stereo at 44.1 kHz, made mono: the L2 distance of the
/// magnitude spectra of frames that follow each other (Hann, 2048 samples every 1024). Silent
/// frames are left out.
fn flux(stereo: &[f32]) -> f64 {
    let mono: Vec<f32> = stereo
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[left, right]| (left + right) / 2.0)
        .collect();
    if mono.len() < FLUX_FRAME {
        return 0.0;
    }
    let window: Vec<f32> = (0..FLUX_FRAME)
        .map(|i| {
            (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / FLUX_FRAME as f64).cos()) as f32
        })
        .collect();
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FLUX_FRAME);
    let mut input = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let mut previous: Option<Vec<f32>> = None;
    let (mut sum, mut count) = (0.0f64, 0usize);
    for start in (0..=mono.len() - FLUX_FRAME).step_by(FLUX_HOP) {
        for (i, slot) in input.iter_mut().enumerate() {
            *slot = mono[start + i] * window[i];
        }
        fft.process(&mut input, &mut spectrum)
            .expect("the buffers are the planned sizes");
        let magnitude: Vec<f32> = spectrum.iter().map(|value| value.norm()).collect();
        if magnitude.iter().map(|m| m * m).sum::<f32>() < 1e-10 {
            previous = None;
            continue;
        }
        if let Some(previous) = &previous {
            let distance: f32 = magnitude
                .iter()
                .zip(previous)
                .map(|(now, before)| (now - before) * (now - before))
                .sum();
            sum += f64::from(distance.sqrt());
            count += 1;
        }
        previous = Some(magnitude);
    }
    if count == 0 { 0.0 } else { sum / count as f64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mel_filters_are_essentias() {
        let filters = mel_filters();
        assert_eq!(filters.len(), BANDS);
        // Unit area: each triangle's weights times the bin width add up to one.
        let bin_hz = 8000.0 / (BINS - 1) as f32;
        for (band, (_, weights)) in filters.iter().enumerate().skip(10) {
            let area: f32 = weights.iter().sum::<f32>() * bin_hz;
            assert!((area - 1.0).abs() < 0.1, "band {band}: {area}");
        }
        // Slaney's scale is linear below 1 kHz.
        assert!((mel_to_hz(hz_to_mel(440.0)) - 440.0).abs() < 1e-9);
        assert!((mel_to_hz(hz_to_mel(5000.0)) - 5000.0).abs() < 1e-6);
    }

    #[test]
    fn frames_are_cut_as_essentia_cuts_them() {
        // 3,443,627 samples make 13,453 frames in Essentia.
        let count = (3_443_627usize + 256).div_ceil(256);
        assert_eq!(count, 13_453);
        assert_eq!(mel_frames(&[0.0; 1000]).len() / BANDS, 5);
    }

    #[test]
    fn patches_drop_what_fills_none() {
        assert_eq!(patch_starts(127, EFFNET_PATCH), Vec::<usize>::new());
        assert_eq!(patch_starts(128, EFFNET_PATCH), [0]);
        assert_eq!(patch_starts(252, EFFNET_PATCH), [0, 62, 124]);
    }

    #[test]
    fn the_energy_spreads_over_the_scale() {
        assert_eq!(energy(-10.0), 1);
        assert_eq!(energy(10.0), 10);
        assert_eq!(
            energy(0.0),
            6,
            "the middle of the library is the lower edge of 6"
        );
        assert!((normal_cdf(0.0) - 0.5).abs() < 1e-7);
        assert!((normal_cdf(1.96) - 0.975).abs() < 1e-3);
    }

    /// Compares `mel_frames` with Essentia's `TensorflowInputMusiCNN` on the same audio:
    /// `$OPEN_ENGINE_LIB_MEL_CHECK` holds `audio.f32` (16 kHz mono) and `essentia_mel.f32`
    /// (its frames), as little-endian floats.
    #[test]
    #[ignore = "needs a dump of Essentia's output"]
    fn mel_frames_match_essentia() {
        let dir = PathBuf::from(std::env::var("OPEN_ENGINE_LIB_MEL_CHECK").unwrap());
        let read = |name: &str| -> Vec<f32> {
            std::fs::read(dir.join(name))
                .unwrap()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes))
                .collect()
        };
        let (audio, theirs) = (read("audio.f32"), read("essentia_mel.f32"));
        let ours = mel_frames(&audio);
        assert_eq!(ours.len(), theirs.len(), "the same number of frames");
        let (mut worst, mut sum) = (0.0f32, 0.0f64);
        for (a, b) in ours.iter().zip(&theirs) {
            worst = worst.max((a - b).abs());
            sum += f64::from((a - b).abs());
        }
        let mean = sum / ours.len() as f64;
        eprintln!("largest difference {worst}, mean {mean}");
        assert!(worst < 1e-3, "largest difference {worst}");
    }

    /// Writes the character of each file listed in `$OPEN_ENGINE_LIB_CHARACTER_FILES` (one
    /// `id<TAB>bpm<TAB>path` per line) to `$OPEN_ENGINE_LIB_CHARACTER_OUT` as JSON lines.
    /// Needs the models, ONNX Runtime and ffmpeg.
    #[test]
    #[ignore = "reads real audio files with the Essentia models"]
    fn character_of_listed_files() {
        use std::io::Write;
        let list = std::env::var("OPEN_ENGINE_LIB_CHARACTER_FILES").unwrap();
        let out = std::env::var("OPEN_ENGINE_LIB_CHARACTER_OUT").unwrap();
        let models = find_models(&crate::analysis::model_dirs()).expect("the models");
        let mut out = std::fs::File::create(out).unwrap();
        for line in std::fs::read_to_string(list).unwrap().lines() {
            let mut parts = line.splitn(3, '\t');
            let (id, bpm, path) = (
                parts.next().unwrap(),
                parts.next().unwrap().parse::<f64>().ok(),
                parts.next().unwrap(),
            );
            match analyze(Path::new(path), &models, bpm) {
                Ok(found) => {
                    let f = found.features;
                    writeln!(
                        out,
                        "{{\"id\": {id}, \"energy\": {}, \"score\": {}, \"voice\": {}, \
                         \"loudness\": {}, \"flux\": {}, \"bpm\": {}, \"arousal\": {}, \
                         \"aggressive\": {}, \"engagement\": {}, \"relaxed\": {}}}",
                        found.energy,
                        found.score,
                        found.voice,
                        f.loudness.map_or("null".into(), |v| v.to_string()),
                        f.flux,
                        f.bpm.map_or("null".into(), |v| v.to_string()),
                        f.arousal,
                        f.aggressive,
                        f.engagement,
                        f.relaxed
                    )
                    .unwrap();
                }
                Err(error) => writeln!(out, "{{\"id\": {id}, \"error\": {error:?}}}").unwrap(),
            }
        }
    }
}
