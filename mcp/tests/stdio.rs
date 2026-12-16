//! Starts the real MCP server, which starts the real backend, and talks to it over stdio the
//! way an MCP client does. Needs `open-engine-backend` built next to it: `cargo test
//! --workspace` builds it (the backend has tests of its own), and so does `cargo build`.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

const SCHEMA: &str = "
    CREATE TABLE Track (id INTEGER PRIMARY KEY, title TEXT, artist TEXT, album TEXT,
        genre TEXT, bpmAnalyzed REAL, bpm INTEGER, length INTEGER, path TEXT,
        streamingSource TEXT, originDatabaseUuid TEXT, originTrackId INTEGER, albumArtId INTEGER,
        rating INTEGER, comment TEXT, UNIQUE (originDatabaseUuid, originTrackId), UNIQUE (path));
    CREATE TABLE Playlist (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT,
        parentListId INTEGER, isPersisted BOOLEAN, nextListId INTEGER,
        lastEditTime DATETIME, isExplicitlyExported BOOLEAN,
        UNIQUE (title, parentListId), UNIQUE (parentListId, nextListId));
    CREATE TRIGGER trigger_before_insert_List BEFORE INSERT ON Playlist
    FOR EACH ROW BEGIN
        UPDATE Playlist SET nextListId = -(1 + nextListId)
        WHERE nextListId = NEW.nextListId AND parentListId = NEW.parentListId;
    END;
    CREATE TRIGGER trigger_after_insert_List AFTER INSERT ON Playlist
    FOR EACH ROW BEGIN
        UPDATE Playlist SET nextListId = NEW.id
        WHERE nextListId = -(1 + NEW.nextListId) AND parentListId = NEW.parentListId;
    END;
    CREATE TABLE PlaylistEntity (id INTEGER PRIMARY KEY AUTOINCREMENT, listId INTEGER,
        trackId INTEGER, databaseUuid TEXT, nextEntityId INTEGER, membershipReference INTEGER,
        UNIQUE (listId, databaseUuid, trackId));
    CREATE TRIGGER trigger_before_delete_PlaylistEntity BEFORE DELETE ON PlaylistEntity
    WHEN OLD.trackId > 0 BEGIN
        UPDATE PlaylistEntity SET nextEntityId = OLD.nextEntityId
        WHERE nextEntityId = OLD.id AND listId = OLD.listId;
    END;
    CREATE TABLE Smartlist (listUuid TEXT NOT NULL PRIMARY KEY, title TEXT,
        parentPlaylistPath TEXT, nextPlaylistPath TEXT, nextListUuid TEXT, rules TEXT,
        lastEditTime DATETIME, UNIQUE (title, parentPlaylistPath),
        UNIQUE (parentPlaylistPath, nextPlaylistPath, nextListUuid));
    INSERT INTO Track (id, title, artist, genre, bpmAnalyzed, length, path, originDatabaseUuid,
                       originTrackId, rating) VALUES
        (1, 'Sunrise', 'Ana', 'Deep House', 122.0, 361, '../Music/sunrise.flac', 'db', 1, 80),
        (2, 'Warehouse', 'Bo', 'Techno', 132.0, 402, '../Music/warehouse.flac', 'db', 2, 0),
        (3, 'Late Night', 'Ana', 'House', 124.0, 298, '../Music/late.flac', 'db', 3, 60);
    INSERT INTO Playlist (id, title, parentListId, isPersisted, nextListId) VALUES
        (1, 'Gigs', 0, 1, 0);";

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Client {
    fn start(temp: &Path) -> Self {
        let server = PathBuf::from(env!("CARGO_BIN_EXE_open-engine-mcp"));
        let backend = server.with_file_name(format!(
            "open-engine-backend{}",
            std::env::consts::EXE_SUFFIX
        ));
        assert!(
            backend.is_file(),
            "{} is not built: run `cargo build -p open-engine-backend` first",
            backend.display()
        );
        let mut child = Command::new(server)
            .env("OPEN_ENGINE_LIB_CACHE", temp.join("cache"))
            .env("OPEN_ENGINE_LIB_DATA", temp.join("origins-data"))
            .env("XDG_STATE_HOME", temp.join("state"))
            .env("XDG_DATA_HOME", temp.join("data"))
            .env("XDG_DATA_DIRS", temp.join("system-data"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
            next_id: 0,
        }
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"));
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    /// Calls a tool that has to succeed: its answer.
    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        let result = &reply["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(result["isError"], false, "{name}: {text}");
        serde_json::from_str(text).unwrap()
    }

    /// Calls a tool that has to fail: why.
    fn failing_tool(&mut self, name: &str, arguments: Value) -> String {
        let reply = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn titles(tracks: &Value) -> Vec<String> {
    tracks
        .as_array()
        .unwrap()
        .iter()
        .map(|track| track["title"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn builds_a_playlist_and_saves_it_to_the_library() {
    let temp =
        TempDir(std::env::temp_dir().join(format!("open-engine-mcp-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&temp.0);
    let library = temp.0.join("stick").join("Engine Library");
    std::fs::create_dir_all(library.join("Database2")).unwrap();
    let database = library.join("Database2/m.db");
    rusqlite::Connection::open(&database)
        .unwrap()
        .execute_batch(SCHEMA)
        .unwrap();
    let mut client = Client::start(&temp.0);

    let hello = client.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "test", "version": "0"}}),
    );
    assert_eq!(hello["result"]["serverInfo"]["name"], "open-engine-lib");
    client.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    assert!(
        client
            .failing_tool("search_tracks", json!({}))
            .contains("open_library")
    );
    let opened = client.tool("open_library", json!({"path": temp.0.join("stick")}));
    assert_eq!(opened["tracks"], 3);
    assert_eq!(opened["playlists"], 1);

    let found = client.tool("search_tracks", json!({"artist": "ana", "sort_by": "bpm"}));
    assert_eq!(found["total"], 2);
    assert_eq!(titles(&found["tracks"]), ["Sunrise", "Late Night"]);
    assert_eq!(found["tracks"][0]["stars"], 4.0);
    assert_eq!(found["tracks"][0]["length"], "6:01");
    let fast = client.tool("search_tracks", json!({"bpm_min": 123, "genre": "house"}));
    assert_eq!(titles(&fast["tracks"]), ["Late Night"]);
    let (sunrise, warehouse, late) = (0, 1, 2);

    // A playlist in "Gigs" with two tracks, one more put in front, one taken out.
    let gigs = client.tool("list_playlists", json!({}))["playlists"][0]["id"].clone();
    let created = client.tool(
        "create_playlist",
        json!({"title": "Friday", "parent_id": gigs, "track_ids": [late, sunrise]}),
    );
    assert_eq!(created["path"], "Gigs / Friday");
    assert_eq!(created["tracks"], 2);
    let friday = created["playlist_id"].clone();
    let added = client.tool(
        "add_tracks_to_playlist",
        json!({"playlist_id": friday, "track_ids": [warehouse, late], "before_track_id": sunrise}),
    );
    assert_eq!(added["added"], 1);
    assert_eq!(added["already_in_playlist"], json!([late]));
    let shown = client.tool("get_playlist", json!({"playlist_id": friday}));
    assert_eq!(
        titles(&shown["tracks"]),
        ["Late Night", "Warehouse", "Sunrise"]
    );
    client.tool(
        "remove_tracks_from_playlist",
        json!({"playlist_id": friday, "track_ids": [sunrise]}),
    );
    client.tool("set_rating", json!({"track_ids": [warehouse], "stars": 5}));
    let track = client.tool("get_track", json!({"track_id": warehouse}));
    assert_eq!(track["stars"], 5.0);
    assert_eq!(track["in_playlists"][0]["path"], "Gigs / Friday");

    // Nothing reached the library yet.
    let changes = client.tool("get_unsaved_changes", json!({}));
    assert_eq!(changes["has_unsaved_changes"], true);
    assert_eq!(changes["tracks_changed"], 1);
    assert!(
        changes["playlists_changed"].as_u64().unwrap() >= 1,
        "{changes}"
    );
    let in_library = |sql: &str| -> i64 {
        rusqlite::Connection::open(&database)
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(in_library("SELECT COUNT(*) FROM Playlist"), 1);

    client.tool("save_changes", json!({}));
    assert_eq!(
        in_library("SELECT COUNT(*) FROM Playlist WHERE title = 'Friday'"),
        1
    );
    assert_eq!(in_library("SELECT rating FROM Track WHERE id = 2"), 100);
    assert_eq!(
        in_library(
            "SELECT COUNT(*) FROM PlaylistEntity JOIN Playlist ON Playlist.id = listId \
             WHERE Playlist.title = 'Friday'"
        ),
        2
    );
    let after = client.tool("list_open_libraries", json!({}));
    assert_eq!(after["libraries"][0]["has_unsaved_changes"], false);

    // A copy of the library as it is now, on another stick, to sync genres to.
    let other = temp.0.join("other").join("Engine Library");
    std::fs::create_dir_all(other.join("Database2")).unwrap();
    std::fs::copy(&database, other.join("Database2/m.db")).unwrap();

    // Warehouse becomes Deep House, and a smart playlist on the genre has it.
    let genres = client.tool("list_genres", json!({}));
    assert_eq!(
        genres["genres"][0],
        json!({"genre": "Deep House", "tracks": 1})
    );
    let set = client.tool(
        "set_genre",
        json!({"track_ids": [warehouse], "genre": " Deep House "}),
    );
    assert_eq!(set["changed"], 1);
    let genres = client.tool("list_genres", json!({}));
    assert_eq!(
        genres["genres"][0],
        json!({"genre": "Deep House", "tracks": 2})
    );
    let deep = client.tool(
        "create_smart_playlist",
        json!({"title": "Deep", "rules": [{"field": "genre", "condition": "LIKE", "value": "%deep%"}]}),
    );
    assert_eq!(deep["tracks"], 2);
    let found = client.tool("search_tracks", json!({"genre": "deep house"}));
    assert_eq!(titles(&found["tracks"]), ["Sunrise", "Warehouse"]);

    // To the other stick: first only what would change, then done.
    let sync = json!({"target_path": temp.0.join("other"), "playlists": false, "genres": true});
    let preview = client.tool("sync_to_library", sync.clone());
    assert_eq!(preview["tracks_changed"], 1, "{preview}");
    assert_eq!(
        preview["changed_tracks"][0]["fields"][0],
        json!({"field": "genre", "now": "Techno", "becomes": "Deep House"})
    );
    let in_other = |sql: &str| -> String {
        rusqlite::Connection::open(other.join("Database2/m.db"))
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(in_other("SELECT genre FROM Track WHERE id = 2"), "Techno");
    let mut apply = sync;
    apply["apply"] = json!(true);
    let done = client.tool("sync_to_library", apply);
    assert_eq!(done["tracks_changed"], 1, "{done}");
    assert_eq!(
        in_other("SELECT genre FROM Track WHERE id = 2"),
        "Deep House"
    );
    assert_eq!(
        in_other("SELECT COUNT(*) || '' FROM Smartlist"),
        "0",
        "the playlists were left alone"
    );

    // Smart playlists in a folder: one made there, one moved in, one deleted.
    let folder = client.tool("create_playlist", json!({"title": "Genres"}));
    assert_eq!(folder["path"], "Genres");
    let techno = client.tool(
        "create_smart_playlist",
        json!({"title": "Techno", "parent_id": folder["playlist_id"],
               "rules": [{"field": "genre", "condition": "LIKE", "value": "Techno"}]}),
    );
    assert_eq!(techno["path"], "Genres / Techno");
    let playlists = client.tool("list_playlists", json!({}))["playlists"].clone();
    let id_of = |playlists: &Value, path: &str| {
        playlists
            .as_array()
            .unwrap()
            .iter()
            .find(|list| list["path"] == path)
            .unwrap_or_else(|| panic!("no {path} in {playlists}"))["id"]
            .clone()
    };
    let moved = client.tool(
        "move_playlist",
        json!({"playlist_id": id_of(&playlists, "Deep"),
               "parent_id": id_of(&playlists, "Genres"),
               "before_id": id_of(&playlists, "Genres / Techno")}),
    );
    assert_eq!(moved["path"], "Genres / Deep");
    let playlists = client.tool("list_playlists", json!({}))["playlists"].clone();
    let in_genres: Vec<&str> = playlists
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|list| list["path"].as_str())
        .filter(|path| path.starts_with("Genres /"))
        .collect();
    assert_eq!(in_genres, ["Genres / Deep", "Genres / Techno"]);
    client.tool(
        "delete_playlist",
        json!({"playlist_id": id_of(&playlists, "Genres / Techno")}),
    );
    let playlists = client.tool("list_playlists", json!({}))["playlists"].clone();
    assert!(
        playlists
            .as_array()
            .unwrap()
            .iter()
            .all(|list| list["path"] != "Genres / Techno")
    );
    client.tool("save_changes", json!({}));
    let in_library_text = |sql: &str| -> String {
        rusqlite::Connection::open(&database)
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(
        in_library_text("SELECT parentPlaylistPath FROM Smartlist WHERE title = 'Deep'"),
        "Genres;"
    );

    // The tracks without a genre.
    client.tool("set_genre", json!({"track_ids": [late], "genre": ""}));
    let untagged = client.tool("search_tracks", json!({"without_genre": true}));
    assert_eq!(titles(&untagged["tracks"]), ["Late Night"]);

    // Energy, set position and vocal, in the comment.
    let tagged = client.tool(
        "set_track_tags",
        json!({"track_ids": [sunrise, late], "energy": 7, "set_position": "peak", "vocal": "yes"}),
    );
    assert_eq!(tagged["changed"], 2);
    let high = client.tool("search_tracks", json!({"energy_min": 7}));
    assert_eq!(titles(&high["tracks"]), ["Sunrise", "Late Night"]);
    assert_eq!(high["tracks"][0]["set_position"], "peak");
    let without = client.tool("search_tracks", json!({"set_position": "none"}));
    assert_eq!(titles(&without["tracks"]), ["Warehouse"]);
    let instrumental = client.tool("search_tracks", json!({"vocal": "no"}));
    assert_eq!(instrumental["total"], 0);
    let track = client.tool("get_track", json!({"track_id": sunrise}));
    assert_eq!(track["energy"], 7);
    assert!(track["energy_changed"].as_str().is_some(), "{track}");
    assert!(
        track["comment"]
            .as_str()
            .unwrap()
            .starts_with("{OEL energy:7@"),
        "{track}"
    );
    // One field changes, the others stay.
    client.tool(
        "set_track_tags",
        json!({"track_ids": [late], "vocal": "none"}),
    );
    let track = client.tool("get_track", json!({"track_id": late}));
    assert_eq!(
        (track["energy"].clone(), track.get("vocal")),
        (json!(7), None)
    );
    let peak = client.tool(
        "create_smart_playlist",
        json!({"title": "Peak", "rules": [{"field": "comment", "condition": "LIKE", "value": "%pos:peak%"}]}),
    );
    assert_eq!(peak["tracks"], 2);
    assert!(
        client
            .failing_tool("set_track_tags", json!({"track_ids": [late], "energy": 11}))
            .contains("10")
    );
    client.tool("save_changes", json!({}));
    assert!(
        in_library_text("SELECT comment FROM Track WHERE id = 1").starts_with("{OEL energy:7@")
    );
}
