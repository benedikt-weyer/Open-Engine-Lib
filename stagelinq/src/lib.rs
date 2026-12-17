//! StageLinQ, the protocol over which Denon DJ / Engine DJ units (the SC LIVE 4, Prime
//! players and mixers) tell other programs on the network what they do.
//!
//! The protocol is not published; this follows what the open implementations of it found
//! (chrisle/StageLinq, icedream/go-stagelinq) and was checked on an SC LIVE 4 with Engine OS
//! 5.4. A unit announces itself over UDP broadcast and answers only programs that announce
//! themselves too; it offers its services over TCP: [`StateMap`] (the state of its decks and
//! mixer by path) and [`BeatInfo`] (where every playhead is). It only tells: nothing here
//! controls the unit.
//!
//! - [`codec`]: the wire format, no I/O.
//! - [`net`]: the connections ([`Discovery`], [`Directory`], [`StateMap`], [`BeatInfo`]).
//! - [`follow`]: [`Follower`], which finds a unit, stays connected to it and keeps the state of
//!   its decks ([`Unit`], [`Deck`]).

pub mod codec;
pub mod follow;
pub mod net;

pub use codec::{Announcement, BeatFrame, DeckBeat, StateValue, Token};
pub use follow::{Deck, Follower, MAX_DECKS, Status, Unit};
pub use net::{BeatInfo, Directory, Discovery, Identity, StateMap};

/// The path of a track's file inside the drive it is on, from a deck's network path:
/// `net://<device>/<drive>/Engine-Tracks/A/B.flac` gives `Engine-Tracks/A/B.flac`, and the
/// drive's name. `None` for a path that is not of this form.
pub fn split_network_path(network_path: &str) -> Option<(&str, &str)> {
    let rest = network_path.strip_prefix("net://")?;
    let (_device, rest) = rest.split_once('/')?;
    let (drive, path) = rest.split_once('/')?;
    (!path.is_empty()).then_some((drive, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_path_is_split_into_drive_and_path() {
        assert_eq!(
            split_network_path(
                "net://d39805c9-f600-46c4-89a9-fe99e1fcebee/DJ-MAIN-1TB/Engine-Tracks/Karla Blum/No Fear/1. Karla Blum - No Fear.flac"
            ),
            Some((
                "DJ-MAIN-1TB",
                "Engine-Tracks/Karla Blum/No Fear/1. Karla Blum - No Fear.flac"
            ))
        );
        assert_eq!(split_network_path(""), None);
        assert_eq!(split_network_path("net://device/drive/"), None);
        assert_eq!(split_network_path("/media/x.flac"), None);
    }
}
