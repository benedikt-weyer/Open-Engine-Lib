//! The DJ unit followed over StageLinQ: `StageLinqService` (turning it on and off, watching
//! it) and `FindTracksByPath` of the library service, which finds a deck's track in a library.
//! (The following itself is `crate::dj_unit`.)

use std::time::Duration;

use open_engine_api::v1 as api;
use open_engine_api::v1::stage_linq_service_server::StageLinqService;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};

use super::Service;

/// The playheads move about 30 times a second; a watcher is told at most this often.
const WATCH_INTERVAL: Duration = Duration::from_millis(50);

impl Service {
    /// The tracks of the library a request is about whose files are at `paths` (see
    /// `LibraryService.FindTracksByPath`).
    pub(super) async fn find_tracks_by_path(
        &self,
        paths: Vec<String>,
    ) -> Result<api::FindTracksByPathResponse, Status> {
        let library = self.library()?;
        tokio::task::spawn_blocking(move || api::FindTracksByPathResponse {
            tracks: paths
                .into_iter()
                .map(|path| api::FoundTrack {
                    track_id: crate::dj_unit::find_track(&library.tracks, &path)
                        .map(|index| index as u32),
                    path,
                })
                .collect(),
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))
    }
}

#[tonic::async_trait]
impl StageLinqService for Service {
    type WatchStream = ReceiverStream<Result<api::StageLinqState, Status>>;

    async fn watch(
        &self,
        _: Request<api::WatchStageLinqRequest>,
    ) -> Result<Response<Self::WatchStream>, Status> {
        let service = self.clone();
        let (sender, receiver) = mpsc::channel(4);
        tokio::spawn(async move {
            let unit = &service.0.dj_unit;
            let mut switches = unit.switches();
            loop {
                let mut statuses = unit.statuses();
                if sender.send(Ok(unit.snapshot())).await.is_err() {
                    return;
                }
                tokio::select! {
                    switched = switches.changed() => if switched.is_err() { return },
                    changed = async {
                        match &mut statuses {
                            Some(statuses) => statuses.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        // The follower stopped: it was turned off, which `switches` tells.
                        if changed.is_err() {
                            let _ = switches.changed().await;
                        }
                    }
                }
                tokio::time::sleep(WATCH_INTERVAL).await;
            }
        });
        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    async fn get_state(
        &self,
        _: Request<api::GetStageLinqStateRequest>,
    ) -> Result<Response<api::StageLinqState>, Status> {
        Ok(Response::new(self.0.dj_unit.snapshot()))
    }

    async fn set_enabled(
        &self,
        request: Request<api::SetStageLinqEnabledRequest>,
    ) -> Result<Response<api::StageLinqState>, Status> {
        self.0.dj_unit.set_enabled(request.into_inner().enabled);
        Ok(Response::new(self.0.dj_unit.snapshot()))
    }
}
