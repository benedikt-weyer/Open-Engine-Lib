//! Where Open Engine Lib looks for the files of its models (Beat This!, Essentia's, the stems
//! model) and for the programs it runs (ffmpeg, ONNX Runtime). The analyses themselves are the
//! `dj-audio-analysis` crate's, which is told these places.

use std::path::PathBuf;

/// The folder inside a data folder that holds the models.
const MODELS_FOLDER: &str = "models";
/// The folder that Open Engine Lib keeps its data in, inside a data folder.
const APP_FOLDER: &str = "open-engine-lib";

/// The folders to look for the models in, best first: `$OPEN_ENGINE_LIB_MODELS`, `models`
/// next to the executable, the `share` folder of the install the executable is in, and the
/// user's and the system's data folders.
pub fn model_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("OPEN_ENGINE_LIB_MODELS") {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(exe) = std::env::current_exe().ok().and_then(|exe| {
        // (The path may be a link into a store: look next to the file itself as well.)
        exe.canonicalize().ok().or(Some(exe))
    }) && let Some(bin) = exe.parent()
    {
        dirs.push(bin.join(MODELS_FOLDER));
        if let Some(prefix) = bin.parent() {
            dirs.push(prefix.join("share").join(APP_FOLDER).join(MODELS_FOLDER));
        }
    }
    if let Some(data) = dirs::data_dir() {
        dirs.push(data.join(APP_FOLDER).join(MODELS_FOLDER));
    }
    if let Some(system) = std::env::var_os("XDG_DATA_DIRS") {
        dirs.extend(
            std::env::split_paths(&system).map(|dir| dir.join(APP_FOLDER).join(MODELS_FOLDER)),
        );
    }
    dirs
}

/// Where ffmpeg is: `$OPEN_ENGINE_LIB_FFMPEG`, else the one the build was told of (the Nix
/// package names its own), else `ffmpeg` on the `PATH`.
fn ffmpeg() -> PathBuf {
    std::env::var_os("OPEN_ENGINE_LIB_FFMPEG")
        .map(PathBuf::from)
        .or_else(|| option_env!("OPEN_ENGINE_LIB_FFMPEG").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("ffmpeg"))
}

/// Where ffmpeg 4.4 is, which Engine encodes its stems with: `$OPEN_ENGINE_LIB_FFMPEG4`, else
/// the one the build was told of, else the other one.
fn ffmpeg4() -> PathBuf {
    std::env::var_os("OPEN_ENGINE_LIB_FFMPEG4")
        .map(PathBuf::from)
        .or_else(|| option_env!("OPEN_ENGINE_LIB_FFMPEG4").map(PathBuf::from))
        .unwrap_or_else(ffmpeg)
}

/// Tells the `dj-audio` crates which ffmpeg to use. Called once, before anything is played or
/// analysed.
pub fn use_ffmpeg() {
    dj_audio_analysis::decode::set_ffmpeg(ffmpeg());
    dj_audio_playback::ffmpeg::set_ffmpeg(ffmpeg());
    dj_audio_playback::ffmpeg::set_ffmpeg4(ffmpeg4());
}

#[cfg(test)]
mod tests {
    /// The waveform's defaults are the crate's and the API's (which the UI shows): the same.
    #[test]
    fn the_waveform_defaults_agree_with_the_api() {
        use dj_audio_analysis::waveform;
        assert_eq!(
            waveform::DEFAULT_LOW_MID_HZ,
            open_engine_api::WAVEFORM_LOW_MID_HZ
        );
        assert_eq!(
            waveform::DEFAULT_MID_HIGH_HZ,
            open_engine_api::WAVEFORM_MID_HIGH_HZ
        );
        assert_eq!(
            waveform::MIN_SPLIT_HZ,
            open_engine_api::WAVEFORM_MIN_SPLIT_HZ
        );
        assert_eq!(
            waveform::MAX_SPLIT_HZ,
            open_engine_api::WAVEFORM_MAX_SPLIT_HZ
        );
        assert_eq!(waveform::MAX_GAIN, open_engine_api::WAVEFORM_MAX_GAIN);
        for gain in [
            open_engine_api::WAVEFORM_GAIN_LOW,
            open_engine_api::WAVEFORM_GAIN_MID,
            open_engine_api::WAVEFORM_GAIN_HIGH,
        ] {
            assert_eq!(waveform::DEFAULT_GAIN, gain);
        }
    }
}
