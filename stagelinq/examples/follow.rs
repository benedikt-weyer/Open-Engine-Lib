//! Follows the first DJ unit on the network and prints its decks once a second:
//! `cargo run -p stagelinq --example follow`.

use stagelinq::{Follower, Identity, Status};

#[tokio::main]
async fn main() {
    let follower = Follower::start(Identity::new("stagelinq-example", "follow", "0.1.0"));
    loop {
        match follower.status() {
            Status::Connected(unit) => {
                println!(
                    "{} ({} {}) at {}",
                    unit.name, unit.software_name, unit.software_version, unit.address
                );
                for deck in &unit.decks {
                    println!(
                        "  deck {}: loaded {} playing {} {:.2} BPM {:.1}/{:.1} s speed {:.3} fader {:.2} | {} - {} | {}",
                        deck.number,
                        deck.loaded,
                        deck.playing,
                        deck.bpm,
                        deck.position,
                        deck.length,
                        deck.speed,
                        deck.fader,
                        deck.artist,
                        deck.title,
                        deck.network_path
                    );
                }
            }
            other => println!("{other:?} (last error: {:?})", follower.last_error()),
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}
