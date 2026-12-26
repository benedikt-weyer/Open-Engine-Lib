//! The Open Engine Lib library process. The UI starts it, so it is not meant to be run by
//! hand: it reads the Engine library, serving the gRPC API in `open-engine-api` on a
//! loopback port. Playing tracks and decoding audio for waveforms is the audio process's
//! job (`open-engine-audio`, `src/audio/`): this process starts it and passes the UI's
//! requests on to it, so the UI only ever talks to this process.
//!
//! Startup contract with the UI:
//! - the secret every request must carry as a bearer token is in `OPEN_ENGINE_BACKEND_TOKEN`,
//! - once listening, the backend prints `LISTENING <address>` on stdout (and nothing
//!   else there afterwards; logs go to stderr),
//! - it exits when its stdin is closed, which is how it notices that the UI is gone.

mod audio_client;
mod controller;
mod dj_unit;
mod engine_api;
mod folder_import;
mod mirror;
mod name_order;
mod repair;
mod service;
mod slot;
mod soundswitch_sync;
mod track_sync;

use std::path::PathBuf;
use std::process::ExitCode;

// Reading and writing the libraries is a crate of its own, shared with Open DJ Lighting:
// https://github.com/benedikt-weyer/engine-library
use engine_library::{
    cache, cues, library, loops, new_library, origins, progress, save, smartlist, sync,
    track_analysis, track_tags,
};
use open_engine_api::server::{self, Authorize};
use open_engine_api::v1::backend_service_server::BackendServiceServer;
use open_engine_api::v1::controller_service_server::ControllerServiceServer;
use open_engine_api::v1::library_service_server::LibraryServiceServer;
use open_engine_api::v1::playback_service_server::PlaybackServiceServer;
use open_engine_api::v1::stage_linq_service_server::StageLinqServiceServer;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::transport::Server;

/// The largest request the backend accepts. A `Play` request lists every track id of
/// a queue, so this is generous.
const MAX_MESSAGE_SIZE: usize = 64 * 1024 * 1024;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("open-engine-backend: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Where the working copies of the libraries live: `$OPEN_ENGINE_LIB_CACHE`, else the user cache
/// dir.
fn library_cache() -> PathBuf {
    std::env::var_os("OPEN_ENGINE_LIB_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::cache_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("open-engine-lib")
                .join("libraries")
        })
}

/// Where earlier versions kept the origins of all libraries: in `$OPEN_ENGINE_LIB_DATA`, else the
/// user data dir. It is only read now, to take over what it has.
fn legacy_origins() -> PathBuf {
    std::env::var_os("OPEN_ENGINE_LIB_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("open-engine-lib")
        })
        .join(origins::FILE)
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let authorize = Authorize::from_env()?;
    origins::set_legacy_path(legacy_origins());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;

    // (Without audio the library can still be read; playing says why it cannot.)
    let audio = audio_client::start().await;
    if let Err(error) = &audio {
        eprintln!("open-engine-backend: no audio: {error}");
    }
    let service = service::Service::new(audio, library_cache(), controller::Controller::discover());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    server::when_stdin_closes(move || {
        let _ = stop.send(());
    });
    server::announce(address)?;

    Server::builder()
        .add_service(authorize.protect(BackendServiceServer::new(service.clone())))
        .add_service(slot::Routed(authorize.protect(
            LibraryServiceServer::new(service.clone()).max_decoding_message_size(MAX_MESSAGE_SIZE),
        )))
        .add_service(slot::Routed(authorize.protect(
            PlaybackServiceServer::new(service.clone()).max_decoding_message_size(MAX_MESSAGE_SIZE),
        )))
        .add_service(authorize.protect(ControllerServiceServer::new(service.clone())))
        .add_service(authorize.protect(StageLinqServiceServer::new(service)))
        .serve_with_incoming_shutdown(TcpListenerStream::new(listener), async {
            let _ = stopped.await;
        })
        .await?;
    Ok(())
}
