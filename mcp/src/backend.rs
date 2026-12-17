//! The library process this server starts and talks to, the way the UI does (see
//! `docs/architecture.md`): found next to this program, given a random token, and gone when
//! this program goes, because it watches the pipe on its stdin.
//!
//! It gets a cache of its own (`<cache dir>/open-engine-lib/mcp-libraries`), so that its
//! working copies are never the UI's: the two can have the same library open, and what one
//! changes reaches the other only through the library itself (`SyncToSource`).

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use open_engine_api::v1::GetInfoRequest;
use open_engine_api::v1::backend_service_client::BackendServiceClient;
use open_engine_api::v1::library_service_client::LibraryServiceClient;
use open_engine_api::v1::playback_service_client::PlaybackServiceClient;
use open_engine_api::v1::stage_linq_service_client::StageLinqServiceClient;
use open_engine_api::{API_VERSION, AUTHORIZATION, LIBRARY_SLOT, LISTENING_PREFIX, TOKEN_ENV};
use tonic::metadata::{Ascii, MetadataValue};
use tonic::service::Interceptor;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Channel, Endpoint};
use tonic::{Request, Status};

/// Overrides where to find the backend executable, as for the UI.
const BACKEND_ENV: &str = "OPEN_ENGINE_BACKEND";
const BACKEND_NAME: &str = "open-engine-backend";
/// Where the backend keeps its working copies, as for the UI.
const CACHE_ENV: &str = "OPEN_ENGINE_LIB_CACHE";
/// How long the backend gets to start and report its address.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// The playlist list of a big library can exceed gRPC's 4 MB default.
const MAX_MESSAGE_SIZE: usize = 64 * 1024 * 1024;

/// Adds the token to every request, and says which open library it is about.
#[derive(Clone)]
pub struct Token {
    bearer: MetadataValue<Ascii>,
    library: Option<u64>,
}

impl Interceptor for Token {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        request
            .metadata_mut()
            .insert(AUTHORIZATION, self.bearer.clone());
        if let Some(id) = self.library {
            let value = id
                .to_string()
                .parse()
                .map_err(|_| Status::internal("bad library id"))?;
            request.metadata_mut().insert(LIBRARY_SLOT, value);
        }
        Ok(request)
    }
}

pub type Connection = InterceptedService<Channel, Token>;

struct Process {
    child: Child,
    /// Held open on purpose: the backend exits when the other end closes.
    _stdin: ChildStdin,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The running backend. It stops when this is dropped.
pub struct Backend {
    _process: Arc<Process>,
    channel: Channel,
    bearer: MetadataValue<Ascii>,
}

impl Backend {
    fn token(&self, library: Option<u64>) -> Token {
        Token {
            bearer: self.bearer.clone(),
            library,
        }
    }

    /// The library service, with the requests about the open library `library` (or, if none
    /// is given, the one the backend picks: the Engine library opened last).
    pub fn library(&self, library: Option<u64>) -> LibraryServiceClient<Connection> {
        LibraryServiceClient::with_interceptor(self.channel.clone(), self.token(library))
            .max_decoding_message_size(MAX_MESSAGE_SIZE)
            .max_encoding_message_size(MAX_MESSAGE_SIZE)
    }

    /// The service that follows a DJ unit on the network.
    pub fn stage_linq(&self) -> StageLinqServiceClient<Connection> {
        StageLinqServiceClient::with_interceptor(self.channel.clone(), self.token(None))
    }

    pub fn playback(&self, library: Option<u64>) -> PlaybackServiceClient<Connection> {
        PlaybackServiceClient::with_interceptor(self.channel.clone(), self.token(library))
            .max_decoding_message_size(MAX_MESSAGE_SIZE)
            .max_encoding_message_size(MAX_MESSAGE_SIZE)
    }
}

fn backend_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os(BACKEND_ENV) {
        return Ok(PathBuf::from(path));
    }
    let own = std::env::current_exe().map_err(|error| error.to_string())?;
    let path = own.with_file_name(format!("{BACKEND_NAME}{}", std::env::consts::EXE_SUFFIX));
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "{} not found; build it with `cargo build -p {BACKEND_NAME}`",
            path.display()
        ))
    }
}

/// Where this server's backend keeps its working copies: `$OPEN_ENGINE_LIB_CACHE` if set,
/// else a folder beside the UI's.
pub fn cache_root() -> PathBuf {
    std::env::var_os(CACHE_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::cache_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("open-engine-lib")
                .join("mcp-libraries")
        })
}

/// Starts the backend, connects to it and checks that it speaks our API version.
pub async fn start() -> Result<Backend, String> {
    let path = backend_path()?;

    let mut token_bytes = [0u8; 32];
    getrandom::fill(&mut token_bytes).map_err(|error| error.to_string())?;
    let token: String = token_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    let mut command = Command::new(&path);
    command
        .env(TOKEN_ENV, &token)
        .env(CACHE_ENV, cache_root())
        .stdin(Stdio::piped())
        // Not ours: our stdout is the MCP stream, and the backend's first line is its address.
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start {}: {error}", path.display()))?;
    let stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    // From here on the child is killed if anything below fails or times out.
    let process = Arc::new(Process {
        child,
        _stdin: stdin,
    });

    let line = tokio::time::timeout(
        START_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            BufReader::new(stdout).read_line(&mut line).map(|_| line)
        }),
    )
    .await
    .map_err(|_| "the backend did not start in time".to_owned())?
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    let address = line
        .strip_prefix(LISTENING_PREFIX)
        .map(str::trim)
        .ok_or_else(|| "the backend exited before it was ready".to_owned())?;

    let channel = Endpoint::from_shared(format!("http://{address}"))
        .map_err(|error| error.to_string())?
        .connect_timeout(START_TIMEOUT)
        .connect()
        .await
        .map_err(|error| error.to_string())?;
    let bearer: MetadataValue<Ascii> = format!("Bearer {token}")
        .parse()
        .map_err(|_| "invalid token".to_owned())?;
    let backend = Backend {
        _process: process,
        channel,
        bearer,
    };

    let info = BackendServiceClient::with_interceptor(backend.channel.clone(), backend.token(None))
        .get_info(GetInfoRequest {})
        .await
        .map_err(|status| status.message().to_owned())?
        .into_inner();
    if !info.supported_api_versions.contains(&API_VERSION) {
        return Err(format!(
            "backend {} speaks API version(s) {:?}, but this server needs version {API_VERSION}",
            info.backend_version, info.supported_api_versions
        ));
    }
    Ok(backend)
}
