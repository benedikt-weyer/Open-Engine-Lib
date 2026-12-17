//! The connections: discovery over UDP, a device's directory, and its StateMap and BeatInfo
//! services over TCP.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::codec::{
    self, Announcement, BeatFrame, DISCOVERY_PORT, DecodeError, DirectoryMessage, StateValue, Token,
};

/// How long connecting to a device and hearing its services may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

fn invalid(error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// How this program presents itself to the devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub token: Token,
    /// Shown as the source of the announcements.
    pub source: String,
    pub software_name: String,
    pub software_version: String,
}

impl Identity {
    /// An identity with a token of its own (made from the process id and the time).
    pub fn new(source: &str, software_name: &str, software_version: &str) -> Self {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos());
        let seed = time ^ (u128::from(std::process::id()) << 96);
        Self {
            token: Token::from_seed(seed),
            source: source.to_owned(),
            software_name: software_name.to_owned(),
            software_version: software_version.to_owned(),
        }
    }

    fn announcement(&self, action: &str) -> Announcement {
        Announcement {
            token: self.token,
            source: self.source.clone(),
            action: action.to_owned(),
            software_name: self.software_name.clone(),
            software_version: self.software_version.clone(),
            // No services of our own: we only connect to the devices' ones.
            port: 0,
        }
    }
}

/// The discovery socket: hears the devices' announcements and makes our own.
///
/// Devices answer only programs they see announcing themselves, so [`Discovery::announce`]
/// has to be called about once a second for as long as a device is used.
pub struct Discovery {
    socket: UdpSocket,
    identity: Identity,
}

impl Discovery {
    /// Listens on the discovery port (shared with other programs on this machine).
    pub fn bind(identity: Identity) -> io::Result<Self> {
        use socket2::{Domain, Protocol, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_reuse_address(true)?;
        #[cfg(unix)]
        socket.set_reuse_port(true)?;
        socket.set_broadcast(true)?;
        socket.set_nonblocking(true)?;
        let address = SocketAddr::from((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT));
        socket.bind(&address.into())?;
        Ok(Self {
            socket: UdpSocket::from_std(socket.into())?,
            identity,
        })
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Tells every network this machine is on that we are here ([`codec::HOWDY`]) or are
    /// going ([`codec::EXIT`]). Errors of single networks are ignored; it fails only if
    /// the announcement got out nowhere.
    pub async fn announce(&self, action: &str) -> io::Result<()> {
        let message = self.identity.announcement(action).encode();
        let mut last_error = None;
        let mut sent = false;
        for target in broadcast_addresses() {
            match self
                .socket
                .send_to(&message, (target, DISCOVERY_PORT))
                .await
            {
                Ok(_) => sent = true,
                Err(error) => last_error = Some(error),
            }
        }
        match (sent, last_error) {
            (false, Some(error)) => Err(error),
            _ => Ok(()),
        }
    }

    /// The next announcement of another program, and where it came from.
    pub async fn next(&self) -> io::Result<(Announcement, IpAddr)> {
        let mut buffer = [0; 2048];
        loop {
            let (length, from) = self.socket.recv_from(&mut buffer).await?;
            let Ok(announcement) = Announcement::decode(&buffer[..length]) else {
                continue;
            };
            if announcement.token != self.identity.token {
                return Ok((announcement, from.ip()));
            }
        }
    }
}

/// Where to send announcements: the broadcast address of every IPv4 network this machine is
/// on (a direct cable to a player is often not the network of the default route, which is
/// all a plain 255.255.255.255 would reach), and 255.255.255.255 too.
fn broadcast_addresses() -> Vec<Ipv4Addr> {
    let mut targets: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|interface| !interface.is_loopback())
        .filter_map(|interface| match interface.addr {
            if_addrs::IfAddr::V4(v4) => v4.broadcast,
            _ => None,
        })
        .collect();
    targets.push(Ipv4Addr::BROADCAST);
    targets.sort();
    targets.dedup();
    targets
}

/// The open directory of a device, and the services it listed. The device drops the
/// services' connections when the directory's is closed, so it stays open as long as this is
/// kept.
pub struct Directory {
    pub services: HashMap<String, u16>,
    closed: Option<oneshot::Receiver<io::Error>>,
    reader: JoinHandle<()>,
}

impl Directory {
    /// Connects to the directory of the device at `address` and asks for its services.
    pub async fn connect(address: SocketAddr, token: Token) -> io::Result<Self> {
        tokio::time::timeout(CONNECT_TIMEOUT, Self::open(address, token))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the device did not answer"))?
    }

    async fn open(address: SocketAddr, token: Token) -> io::Result<Self> {
        let mut stream = TcpStream::connect(address).await?;
        stream
            .write_all(&DirectoryMessage::ServicesRequest { token }.encode())
            .await?;

        // The services come one after the other, then the time stamps start.
        let mut buffer = Vec::new();
        let mut services = HashMap::new();
        loop {
            let message = read_directory(&mut stream, &mut buffer).await?;
            match message {
                DirectoryMessage::Service { name, port, .. } => {
                    services.insert(name, port);
                }
                DirectoryMessage::TimeStamp { .. } if !services.is_empty() => break,
                _ => {}
            }
        }

        let (tell, closed) = oneshot::channel();
        let reader = tokio::spawn(async move {
            // What it says from now on is not needed, only that it is still there.
            let error = loop {
                if let Err(error) = read_directory(&mut stream, &mut buffer).await {
                    break error;
                }
            };
            let _ = tell.send(error);
        });
        Ok(Self {
            services,
            closed: Some(closed),
            reader,
        })
    }

    /// The port of a service, or an error that says it is missing.
    pub fn port(&self, service: &str) -> io::Result<u16> {
        self.services.get(service).copied().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("the device has no {service} service"),
            )
        })
    }

    /// Waits until the device closes the directory (it went away), with the reason.
    pub async fn closed(&mut self) -> io::Error {
        match self.closed.take() {
            Some(closed) => closed.await.unwrap_or_else(|_| {
                io::Error::new(io::ErrorKind::ConnectionAborted, "the directory was closed")
            }),
            None => std::future::pending().await,
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

async fn read_directory(
    stream: &mut TcpStream,
    buffer: &mut Vec<u8>,
) -> io::Result<DirectoryMessage> {
    loop {
        if let Some((used, message)) = DirectoryMessage::decode(buffer).map_err(invalid)? {
            buffer.drain(..used);
            return Ok(message);
        }
        fill(stream, buffer).await?;
    }
}

/// Reads more of `stream` into `buffer`; an error once the other side closed it.
async fn fill(stream: &mut TcpStream, buffer: &mut Vec<u8>) -> io::Result<()> {
    let mut chunk = [0; 8192];
    let read = stream.read(&mut chunk).await?;
    if read == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the device closed the connection",
        ));
    }
    buffer.extend_from_slice(&chunk[..read]);
    Ok(())
}

/// A connection to one of a device's services, whose messages are framed by their length.
struct ServiceConnection {
    stream: TcpStream,
    buffer: Vec<u8>,
}

impl ServiceConnection {
    async fn open(address: SocketAddr, token: Token, service: &str) -> io::Result<Self> {
        let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the device did not answer"))??;
        let own_port = stream.local_addr()?.port();
        stream
            .write_all(&codec::service_hello(token, service, own_port))
            .await?;
        Ok(Self {
            stream,
            buffer: Vec::new(),
        })
    }

    async fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.write_all(bytes).await
    }

    /// The body of the next message.
    async fn next(&mut self) -> io::Result<Vec<u8>> {
        loop {
            if let Some((used, body)) = codec::unframe(&self.buffer) {
                let body = body.to_vec();
                self.buffer.drain(..used);
                return Ok(body);
            }
            fill(&mut self.stream, &mut self.buffer).await?;
        }
    }
}

/// The StateMap service: values of the device's state by path (`/Engine/Deck1/Play`...),
/// told when subscribed to and whenever they change.
pub struct StateMap(ServiceConnection);

impl StateMap {
    pub const SERVICE: &'static str = "StateMap";

    pub async fn connect(address: SocketAddr, token: Token) -> io::Result<Self> {
        Ok(Self(
            ServiceConnection::open(address, token, Self::SERVICE).await?,
        ))
    }

    pub async fn subscribe(&mut self, path: &str) -> io::Result<()> {
        self.0.send(&codec::state_map_subscribe(path)).await
    }

    /// The next value told.
    pub async fn next(&mut self) -> io::Result<(String, StateValue)> {
        loop {
            let body = self.0.next().await?;
            if let Some(value) = codec::state_map_value(&body).map_err(invalid)? {
                return Ok(value);
            }
        }
    }
}

/// The BeatInfo service: where every deck's playhead is, many times a second.
pub struct BeatInfo(ServiceConnection);

impl BeatInfo {
    pub const SERVICE: &'static str = "BeatInfo";

    /// Connects and starts the stream.
    pub async fn connect(address: SocketAddr, token: Token) -> io::Result<Self> {
        let mut connection = ServiceConnection::open(address, token, Self::SERVICE).await?;
        connection.send(&codec::beat_info_start()).await?;
        Ok(Self(connection))
    }

    pub async fn next(&mut self) -> io::Result<BeatFrame> {
        loop {
            let body = self.0.next().await?;
            // (Other messages than frames are skipped.)
            if let Ok(frame) = BeatFrame::decode(&body) {
                return Ok(frame);
            }
        }
    }
}
