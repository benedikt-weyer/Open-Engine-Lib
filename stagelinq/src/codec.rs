//! The wire format: how StageLinQ's messages are laid out in bytes, with no I/O.
//!
//! Everything is big-endian. A string is its length in bytes (`u32`) followed by UTF-16BE.
//! A token is 16 bytes that tell one program on the network from another.
//!
//! - Discovery (UDP, port [`DISCOVERY_PORT`]): `airD`, the token, the source name, the action
//!   ([`HOWDY`] or [`EXIT`]), the software's name and version, and the TCP port of its
//!   directory (`u16`; 0 for a program that offers no services).
//! - The directory (TCP, the port of the announcement) has no length prefix: each message is a
//!   `u32` id, then 0: a service (token, name, port), 1: a time stamp (two tokens, `u64`),
//!   2: a request for the services (token).
//! - A service's connection (TCP, the port the directory gave) starts with what the
//!   connecting side sends: `u32` 0, its token, the service's name and its own port. From then
//!   on every message is its length (`u32`) followed by that many bytes.
//! - StateMap: `smaa`, a `u32` type and then for 0x0000_07d2 (subscribe, sent) the path and a
//!   `u32` interval (0: every change), for 0 (a value, received) the path and the value as JSON,
//!   for 0x0000_07d1 the path being subscribed to and more that is not needed here.
//! - BeatInfo: `u32` 0 starts the stream (sent); each frame received is a `u32` id (2), a
//!   `u64` clock (nanoseconds of the device's clock), the number of decks (`u32`), per deck the
//!   beat, the beats of the track and the tempo (`f64` each), then per deck the playhead in
//!   samples (`f64`).

use std::fmt;

/// The UDP port StageLinQ devices announce themselves on.
pub const DISCOVERY_PORT: u16 = 51337;
/// The action of an announcement of a program that is there.
pub const HOWDY: &str = "DISCOVERER_HOWDY_";
/// The action of an announcement of a program that is going away.
pub const EXIT: &str = "DISCOVERER_EXIT_";

const DISCOVERY_MAGIC: &[u8; 4] = b"airD";
const STATE_MAP_MAGIC: &[u8; 4] = b"smaa";
const STATE_MAP_SUBSCRIBE: u32 = 0x0000_07d2;
const STATE_MAP_VALUE: u32 = 0;
const BEAT_INFO_FRAME: u32 = 2;

/// Why bytes could not be read as a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// The message ends before it should.
    Short,
    /// It is not the kind of message it should be (another magic, an unknown id).
    Unexpected(String),
    /// A string that is not UTF-16.
    BadString,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("the message is cut short"),
            Self::Unexpected(what) => write!(f, "unexpected message: {what}"),
            Self::BadString => f.write_str("a string that is not UTF-16"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Tells one program on the network from another.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Token(pub [u8; 16]);

impl Token {
    /// A token made from `seed` (the process id and the time, say), so that two programs on
    /// one machine have different ones. The first byte is kept below 0x80: devices have been
    /// seen to ignore programs whose token starts with a set high bit.
    pub fn from_seed(seed: u128) -> Self {
        // A simple mixer (SplitMix64 on both halves), enough to spread a seed over the bytes.
        let mix = |mut z: u64| {
            z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        let high = mix(seed as u64 ^ (seed >> 64) as u64);
        let low = mix(high ^ (seed >> 64) as u64);
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&high.to_be_bytes());
        bytes[8..].copy_from_slice(&low.to_be_bytes());
        bytes[0] &= 0x7f;
        Self(bytes)
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// Writes the parts of a message.
#[derive(Default)]
pub(crate) struct Writer(Vec<u8>);

impl Writer {
    pub fn bytes(mut self, bytes: &[u8]) -> Self {
        self.0.extend_from_slice(bytes);
        self
    }

    pub fn u16(self, value: u16) -> Self {
        self.bytes(&value.to_be_bytes())
    }

    pub fn u32(self, value: u32) -> Self {
        self.bytes(&value.to_be_bytes())
    }

    pub fn string(self, value: &str) -> Self {
        let encoded: Vec<u8> = value.encode_utf16().flat_map(u16::to_be_bytes).collect();
        self.u32(encoded.len() as u32).bytes(&encoded)
    }

    pub fn finish(self) -> Vec<u8> {
        self.0
    }

    /// The message with its length in front, as the services frame them.
    pub fn framed(self) -> Vec<u8> {
        let mut framed = (self.0.len() as u32).to_be_bytes().to_vec();
        framed.extend_from_slice(&self.0);
        framed
    }
}

/// Reads the parts of a message.
pub(crate) struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn bytes(&mut self, count: usize) -> Result<&'a [u8], DecodeError> {
        if self.0.len() < count {
            return Err(DecodeError::Short);
        }
        let (taken, rest) = self.0.split_at(count);
        self.0 = rest;
        Ok(taken)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        Ok(self.bytes(N)?.try_into().expect("N bytes"))
    }

    pub fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    pub fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    pub fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    pub fn f64(&mut self) -> Result<f64, DecodeError> {
        Ok(f64::from_be_bytes(self.array()?))
    }

    pub fn token(&mut self) -> Result<Token, DecodeError> {
        Ok(Token(self.array()?))
    }

    pub fn string(&mut self) -> Result<String, DecodeError> {
        let length = self.u32()? as usize;
        let bytes = self.bytes(length)?;
        let (pairs, rest) = bytes.as_chunks::<2>();
        if !rest.is_empty() {
            return Err(DecodeError::BadString);
        }
        let units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
        String::from_utf16(&units).map_err(|_| DecodeError::BadString)
    }
}

/// What a program says of itself on the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    pub token: Token,
    /// The name of the unit ("scx4" for an SC LIVE 4) or of the program.
    pub source: String,
    /// [`HOWDY`] or [`EXIT`].
    pub action: String,
    /// What runs ("JP20" for the SC LIVE 4's player, "OfflineAnalyzer" for its analyser).
    pub software_name: String,
    pub software_version: String,
    /// The TCP port of its directory, 0 if it offers no services.
    pub port: u16,
}

impl Announcement {
    pub fn encode(&self) -> Vec<u8> {
        Writer::default()
            .bytes(DISCOVERY_MAGIC)
            .bytes(&self.token.0)
            .string(&self.source)
            .string(&self.action)
            .string(&self.software_name)
            .string(&self.software_version)
            .u16(self.port)
            .finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        if reader.bytes(4)? != DISCOVERY_MAGIC {
            return Err(DecodeError::Unexpected("not a discovery message".into()));
        }
        Ok(Self {
            token: reader.token()?,
            source: reader.string()?,
            action: reader.string()?,
            software_name: reader.string()?,
            software_version: reader.string()?,
            port: reader.u16()?,
        })
    }

    /// The program is going away.
    pub fn is_exit(&self) -> bool {
        self.action == EXIT
    }
}

/// A message of the directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryMessage {
    /// One of the services of the device and its port.
    Service {
        token: Token,
        name: String,
        port: u16,
    },
    TimeStamp {
        token: Token,
        other: Token,
        time: u64,
    },
    /// Someone asks for the services.
    ServicesRequest { token: Token },
}

impl DirectoryMessage {
    pub(crate) const SERVICE: u32 = 0;
    pub(crate) const TIME_STAMP: u32 = 1;
    pub(crate) const SERVICES_REQUEST: u32 = 2;

    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Service { token, name, port } => Writer::default()
                .u32(Self::SERVICE)
                .bytes(&token.0)
                .string(name)
                .u16(*port),
            Self::TimeStamp { token, other, time } => Writer::default()
                .u32(Self::TIME_STAMP)
                .bytes(&token.0)
                .bytes(&other.0)
                .bytes(&time.to_be_bytes()),
            Self::ServicesRequest { token } => Writer::default()
                .u32(Self::SERVICES_REQUEST)
                .bytes(&token.0),
        }
        .finish()
    }

    /// How many bytes the message at the start of `bytes` has, and the message; `None` while
    /// it is not all there yet.
    pub fn decode(bytes: &[u8]) -> Result<Option<(usize, Self)>, DecodeError> {
        let mut reader = Reader::new(bytes);
        let message = (|| {
            Ok(match reader.u32()? {
                Self::SERVICE => Self::Service {
                    token: reader.token()?,
                    name: reader.string()?,
                    port: reader.u16()?,
                },
                Self::TIME_STAMP => Self::TimeStamp {
                    token: reader.token()?,
                    other: reader.token()?,
                    time: reader.u64()?,
                },
                Self::SERVICES_REQUEST => Self::ServicesRequest {
                    token: reader.token()?,
                },
                other => {
                    return Err(DecodeError::Unexpected(format!(
                        "directory message {other}"
                    )));
                }
            })
        })();
        match message {
            Ok(message) => Ok(Some((bytes.len() - reader.0.len(), message))),
            Err(DecodeError::Short) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// What the connecting side says first on a service's connection.
pub fn service_hello(token: Token, service: &str, port: u16) -> Vec<u8> {
    Writer::default()
        .u32(0)
        .bytes(&token.0)
        .string(service)
        .u16(port)
        .finish()
}

/// The length of the framed message at the start of `bytes` and its body, `None` while it is
/// not all there yet.
pub fn unframe(bytes: &[u8]) -> Option<(usize, &[u8])> {
    let length = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    let body = bytes.get(4..4 + length)?;
    Some((4 + length, body))
}

/// Asks the StateMap for the value at `path`, now and whenever it changes.
pub fn state_map_subscribe(path: &str) -> Vec<u8> {
    Writer::default()
        .bytes(STATE_MAP_MAGIC)
        .u32(STATE_MAP_SUBSCRIBE)
        .string(path)
        .u32(0)
        .framed()
}

/// A value of the StateMap, as its JSON says.
#[derive(Debug, Clone, PartialEq)]
pub enum StateValue {
    Number(f64),
    Bool(bool),
    Text(String),
    /// Anything else, as the JSON it came as.
    Other(String),
}

impl StateValue {
    /// Reads the JSON the StateMap sends: an object with `value` (a number), `state` (a
    /// boolean) or `string`, and a `type`.
    pub fn from_json(json: &str) -> Self {
        let Ok(serde_json::Value::Object(object)) = serde_json::from_str(json) else {
            return Self::Other(json.to_owned());
        };
        if let Some(text) = object.get("string").and_then(|v| v.as_str()) {
            Self::Text(text.to_owned())
        } else if let Some(state) = object.get("state").and_then(|v| v.as_bool()) {
            Self::Bool(state)
        } else if let Some(value) = object.get("value").and_then(|v| v.as_f64()) {
            Self::Number(value)
        } else {
            Self::Other(json.to_owned())
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(value) => Some(*value),
            Self::Bool(state) => Some(f64::from(u8::from(*state))),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(state) => Some(*state),
            Self::Number(value) => Some(*value != 0.0),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }
}

/// The body of a StateMap message: a value at a path, or `None` for the other kinds.
pub fn state_map_value(body: &[u8]) -> Result<Option<(String, StateValue)>, DecodeError> {
    let mut reader = Reader::new(body);
    if reader.bytes(4)? != STATE_MAP_MAGIC {
        return Err(DecodeError::Unexpected("not a StateMap message".into()));
    }
    if reader.u32()? != STATE_MAP_VALUE {
        return Ok(None);
    }
    let path = reader.string()?;
    let json = reader.string()?;
    Ok(Some((path, StateValue::from_json(&json))))
}

/// Starts the BeatInfo stream.
pub fn beat_info_start() -> Vec<u8> {
    Writer::default().u32(0).framed()
}

/// One deck in a BeatInfo frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DeckBeat {
    /// The beat the playhead is at, counted from the track's first beat (fractional).
    pub beat: f64,
    /// How many beats the track has.
    pub total_beats: f64,
    /// The tempo the deck plays at.
    pub bpm: f64,
    /// The playhead, in samples of the track.
    pub samples: f64,
}

/// What BeatInfo says many times a second: where every deck is.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BeatFrame {
    /// The device's clock when it was measured, in nanoseconds.
    pub clock: u64,
    pub decks: Vec<DeckBeat>,
}

impl BeatFrame {
    pub fn decode(body: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(body);
        let id = reader.u32()?;
        if id != BEAT_INFO_FRAME {
            return Err(DecodeError::Unexpected(format!("BeatInfo message {id}")));
        }
        let clock = reader.u64()?;
        let count = reader.u32()? as usize;
        // (Bounded: a broken count would ask for a huge vector.)
        if count > 16 {
            return Err(DecodeError::Unexpected(format!("{count} decks")));
        }
        let mut decks = Vec::with_capacity(count);
        for _ in 0..count {
            decks.push(DeckBeat {
                beat: reader.f64()?,
                total_beats: reader.f64()?,
                bpm: reader.f64()?,
                samples: 0.0,
            });
        }
        for deck in &mut decks {
            deck.samples = reader.f64()?;
        }
        Ok(Self { clock, decks })
    }

    #[cfg(test)]
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::default()
            .u32(BEAT_INFO_FRAME)
            .bytes(&self.clock.to_be_bytes())
            .u32(self.decks.len() as u32);
        for deck in &self.decks {
            writer = writer
                .bytes(&deck.beat.to_be_bytes())
                .bytes(&deck.total_beats.to_be_bytes())
                .bytes(&deck.bpm.to_be_bytes());
        }
        for deck in &self.decks {
            writer = writer.bytes(&deck.samples.to_be_bytes());
        }
        writer.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn strings_are_utf16_with_their_length_in_bytes() {
        let bytes = Writer::default().string("Hé").finish();
        assert_eq!(bytes, [0, 0, 0, 4, 0, b'H', 0, 0xe9]);
        assert_eq!(Reader::new(&bytes).string().unwrap(), "Hé");
        assert_eq!(
            Reader::new(&[0, 0, 0, 3, 0, 1, 2]).string(),
            Err(DecodeError::BadString)
        );
    }

    #[test]
    fn an_announcement_reads_back_as_written() {
        let announcement = Announcement {
            token: Token([7; 16]),
            source: "scx4".into(),
            action: HOWDY.into(),
            software_name: "JP20".into(),
            software_version: "5.4.0".into(),
            port: 41503,
        };
        let bytes = announcement.encode();
        assert_eq!(&bytes[..4], b"airD");
        assert_eq!(Announcement::decode(&bytes).unwrap(), announcement);
        assert!(!announcement.is_exit());
        assert_eq!(
            Announcement::decode(&bytes[..bytes.len() - 1]),
            Err(DecodeError::Short)
        );
    }

    #[test]
    fn reads_the_directory_as_an_sc_live_4_sends_it() {
        // The start of what a real SC LIVE 4 sent: its request for our services, then its
        // StateMap service.
        let bytes = hex(concat!(
            "00000002d39805c9f60046c489a9fe99e1fcebee",
            "00000000d39805c9f60046c489a9fe99e1fcebee",
            "0000001000530074006100740065004d00610070a2d3",
        ));
        let (used, first) = DirectoryMessage::decode(&bytes).unwrap().unwrap();
        assert!(matches!(first, DirectoryMessage::ServicesRequest { .. }));
        let (_, second) = DirectoryMessage::decode(&bytes[used..]).unwrap().unwrap();
        assert_eq!(
            second,
            DirectoryMessage::Service {
                token: Token(hex("d39805c9f60046c489a9fe99e1fcebee").try_into().unwrap()),
                name: "StateMap".into(),
                port: 41683,
            }
        );
        // Half a message waits for the rest.
        assert_eq!(DirectoryMessage::decode(&bytes[used..used + 10]), Ok(None));
    }

    #[test]
    fn directory_messages_read_back_as_written() {
        for message in [
            DirectoryMessage::ServicesRequest {
                token: Token([1; 16]),
            },
            DirectoryMessage::Service {
                token: Token([2; 16]),
                name: "BeatInfo".into(),
                port: 42633,
            },
            DirectoryMessage::TimeStamp {
                token: Token([3; 16]),
                other: Token([4; 16]),
                time: 123_456,
            },
        ] {
            let bytes = message.encode();
            assert_eq!(
                DirectoryMessage::decode(&bytes).unwrap(),
                Some((bytes.len(), message))
            );
        }
    }

    #[test]
    fn state_map_values_of_each_kind() {
        let value = |path: &str, json: &str| {
            Writer::default()
                .bytes(b"smaa")
                .u32(0)
                .string(path)
                .string(json)
                .finish()
        };
        let read = |bytes: Vec<u8>| state_map_value(&bytes).unwrap().unwrap();
        assert_eq!(
            read(value(
                "/Engine/Deck1/CurrentBPM",
                r#"{"type":0,"value":132.19}"#
            )),
            (
                "/Engine/Deck1/CurrentBPM".into(),
                StateValue::Number(132.19)
            )
        );
        assert_eq!(
            read(value("/Engine/Deck1/Play", r#"{"state":true,"type":1}"#)).1,
            StateValue::Bool(true)
        );
        assert_eq!(
            read(value(
                "/Engine/Deck1/Track/SongName",
                r#"{"string":"No Fear","type":8}"#
            ))
            .1,
            StateValue::Text("No Fear".into())
        );
        assert!(matches!(
            read(value("/x", "nonsense")).1,
            StateValue::Other(_)
        ));

        // A subscription's acknowledgement is not a value.
        let ack = Writer::default()
            .bytes(b"smaa")
            .u32(0x7d1)
            .string("/x")
            .finish();
        assert_eq!(state_map_value(&ack), Ok(None));
    }

    #[test]
    fn a_subscription_is_framed() {
        let bytes = state_map_subscribe("/A");
        let (used, body) = unframe(&bytes).unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(&body[..4], b"smaa");
        assert_eq!(&body[4..8], &0x7d2u32.to_be_bytes());
        assert_eq!(unframe(&bytes[..bytes.len() - 1]), None);
        assert_eq!(beat_info_start(), [0, 0, 0, 4, 0, 0, 0, 0]);
    }

    #[test]
    fn beat_frames_read_back_as_written() {
        let frame = BeatFrame {
            clock: 335_541_912_075_040,
            decks: vec![
                DeckBeat {
                    beat: 12.5,
                    total_beats: 554.0,
                    bpm: 132.19,
                    samples: 441_000.0,
                },
                DeckBeat::default(),
            ],
        };
        assert_eq!(BeatFrame::decode(&frame.encode()).unwrap(), frame);
        assert!(BeatFrame::decode(&[0, 0, 0, 1]).is_err());
    }

    #[test]
    fn tokens_differ_by_seed_and_keep_the_high_bit_clear() {
        let a = Token::from_seed(1);
        let b = Token::from_seed(2);
        assert_ne!(a, b);
        for seed in 0..100 {
            assert!(Token::from_seed(seed).0[0] < 0x80);
        }
    }
}
