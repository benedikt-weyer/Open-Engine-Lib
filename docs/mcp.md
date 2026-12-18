# The MCP server

`open-engine-mcp` lets an AI assistant work with an Engine library through the [Model Context Protocol](https://modelcontextprotocol.io). Claude Code, Claude Desktop and other MCP clients can use it. The assistant can search the tracks, build and reorder playlists, write smart playlist rules, rate tracks, set hot cues and saved loops, analyse tracks and play them. When it is asked to, it also writes the changes to the library.

It is a fourth program next to the other three, and a client of the library process just as the UI is:

```
MCP client ── JSON-RPC over stdio ──▶ open-engine-mcp ── gRPC (v1) ──▶ open-engine-backend ──▶ open-engine-audio
(Claude Code, …)                      (mcp/)                           its own, with its own cache
```

- The MCP client starts `open-engine-mcp` and talks to it over the stdio transport: one JSON-RPC message per line on stdin and stdout, with logs on stderr. It speaks MCP versions `2025-11-25`, `2025-06-18`, `2025-03-26` and `2024-11-05`, and offers tools only (no resources or prompts).
- On its first tool call it starts its own `open-engine-backend`, found next to itself (override: `OPEN_ENGINE_BACKEND`). It starts it the way the UI does ([Starting and stopping](architecture.md#starting-and-stopping)), so the backend exits when the server does.
- That backend keeps its working copies in `~/.cache/open-engine-lib/mcp-libraries` (override: `OPEN_ENGINE_LIB_CACHE`), not in the UI's cache. The app and the assistant can therefore have the same library open without editing each other's working copy. What the assistant changes reaches the library only through `save_changes`, and the app sees it after **Reload from disk**. If the app then holds unsaved edits of its own, its **Save changes…** warns that the library was changed by someone else, as it would after Engine DJ changed it.
- The server's code is `mcp/src/`: `main.rs` (the stdio loop), `protocol.rs` (the handshake, `tools/list` and `tools/call`), `tools.rs` (the tools and what each asks the backend) and `backend.rs` (starting the backend and the gRPC clients).

## Setting it up

Build it with the rest (`cargo build` builds it, and the Nix package and the release archives contain it), then register it with the client. For Claude Code:

```sh
claude mcp add open-engine-lib -- /path/to/open-engine-mcp
```

With the Nix package installed it is on the `PATH` as `open-engine-mcp`. Claude Desktop and other clients take it in their JSON configuration:

```json
{ "mcpServers": { "open-engine-lib": { "command": "/path/to/open-engine-mcp" } } }
```

The three executables `open-engine-mcp`, `open-engine-backend` and `open-engine-audio` have to stay in one folder.

## The tools

All answers are compact JSON. Track and playlist ids are the backend's ([they are only good while the library stays open](architecture.md#the-api-and-its-versioning)), and the ids of the playlists after a created, deleted or moved one change. To keep the model from using stale ids, the answers say so. Ratings are given in stars (0 to 5, which Engine keeps as 0 to 100), pads as 1 to 8 and colors as `#RRGGBB`. Every tool that works on a library takes an optional `library_id`. Without it, the tool works on the library opened last.

| Tool | What it does | gRPC |
| --- | --- | --- |
| `list_recent_libraries` | The libraries the app opened lately (its `recent-libraries.toml`), and whether each can be reached | – |
| `open_library`, `open_music_folder` | Open an Engine library or a folder of music (read only) | `OpenLibrary`, `OpenLocalFolder` |
| `list_open_libraries`, `close_library` | Which are open and have unsaved changes; close one | `GetLibraryStatus`, `CloseLibrary` |
| `search_tracks` | Words in title/artist/album/genre/path, artist, album, genre, BPM range, minimum stars, unanalysed only, without a genre, energy range, set position, vocal, within a playlist; sorted and paged | `ListTracks`, `ListPlaylists` |
| `get_track` | Everything about a track, with its cues, loops and playlists | `ListTracks`, `GetCues`, `GetLoops`, `ListPlaylists` |
| `list_playlists`, `get_playlist` | The tree (paths of titles, smart rules) and one playlist's tracks in order | `ListPlaylists`, `ListTracks` |
| `create_playlist` | A playlist, optionally in another and with tracks | `CreatePlaylist`, `SetPlaylistTracks` |
| `add_tracks_to_playlist`, `remove_tracks_from_playlist`, `set_playlist_tracks` | Change an ordinary playlist's tracks and their order | `SetPlaylistTracks` |
| `remove_tracks` | Take tracks out of the library with their analysis and playlist entries (audio files stay) | `RemoveTracks` |
| `rename_playlist`, `move_playlist`, `delete_playlist` | As in the sidebar; smart playlists can be moved into an ordinary playlist (or the top level) and deleted too | `RenamePlaylist`, `MovePlaylist`, `DeletePlaylist` |
| `create_smart_playlist`, `update_smart_playlist` | Smart playlists from rules (`field`, `condition`, `value`), at the top level or in an ordinary playlist (`parent_id`) | `CreateSmartPlaylist`, `UpdateSmartPlaylist` |
| `set_rating` | Stars for several tracks | `SetRating` |
| `set_genre`, `list_genres` | Set the genre of tracks (smart playlists follow); the genres in use and how many tracks have each | `SetGenre`, `ListTracks` |
| `set_track_tags` | Energy (1–20), set position (warmup, build, peak, closer) and vocal, kept as dated `{OEL key:value}` items in the comment (see `docs/engine-library-format.md`) | `SetTrackTags` |
| `detect_cues` | Hot cues from the structure on the beatgrid: pads 1–6 mix in, breakdown 1, mix out, drop 1, breakdown 2, drop 2 (see `docs/architecture.md`); only cues found, only on empty pads unless `overwrite`; paged with `limit` and `offset` | `DetectCues`, `ListTracks`, `ListPlaylists` |
| `detect_track_tags` | Energy and vocals from the audio (Essentia models, see `docs/architecture.md`), written only where a track has none unless `overwrite`; at most `limit` tracks a call, the rest in later calls | `DetectTrackTags`, `ListTracks` |
| `set_cues`, `set_loops` | Set or clear pads, keeping the other pads unless `replace_all` | `GetCues`/`SetCues`, `GetLoops`/`SetLoops` |
| `analyze_track` | Beats, BPM and key, waiting until done | `AnalyzeTrack` |
| `get_unsaved_changes` | What `save_changes` would write, and whether the library is reachable, in use or changed by someone else | `GetLibraryStatus`, `GetSyncDiff` |
| `save_changes` | Write the working copy to the library (backed up first) | `SyncToSource` |
| `discard_changes` | Replace the working copy by the library | `PullFromSource` |
| `sync_to_library` | Make another library (a USB stick's) like the open one, as "Sync to…" does: playlists, and stars, genres, analysis, hot cues and loops, paths, files, stems and SoundSwitch projects as asked; a preview unless `apply`, and `reverse` for the other way | `GetLibrarySyncDiff`, `SyncToLibrary` |
| `play_tracks`, `toggle_pause`, `stop_playback`, `playback_status` | Play on this computer | `Play`, `TogglePause`, `Stop`, `GetStatus` |
| `connect_dj_unit`, `dj_unit_status`, `disconnect_dj_unit` | Follow a DJ unit on the network over StageLinQ (an SC LIVE 4, a Prime player; see `docs/architecture.md`): what its decks do (track, file, playing, tempo, playhead, fader, master) and, if a library is open, each loaded deck's track in it (`library_track`). `connect_dj_unit` waits up to 8 seconds for the unit. Only reads: the unit can't be controlled | `StageLinqService.SetEnabled`/`GetState`, `FindTracksByPath`, `ListTracks` |

`save_changes`, `discard_changes`, `sync_to_library`, `delete_playlist` and `remove_tracks` are marked destructive (`destructiveHint`), so clients ask before they run them. The server's instructions also tell the model to save only when the user asks. The read-only tools are marked `readOnlyHint`.

Each tool that needs tracks fetches the whole list from the backend (`ListTracks`) and filters it in the server, rather than keeping a copy. That is quick on the loopback connection, and it cannot go stale after an edit.

`SetPlaylistTracks` was added to the API for this server (an additive change within `v1`). The UI does not use it.

The server's backend follows a DJ unit on its own, apart from the app's: both can follow the same unit at the same time (each announces itself with a token of its own).

## Tests

`cargo test -p open-engine-mcp` runs the protocol's unit tests and `mcp/tests/stdio.rs`. That test starts the real server, which starts the real backend, over stdio, the way a client does. It opens a library, searches it, builds a playlist, rates a track, checks the unsaved changes and saves them to the library, then sets a genre (which a smart playlist follows) and syncs it to a second library, and puts smart playlists in a folder (one made there, one moved in, one deleted). It needs `open-engine-backend` built next to the server. `cargo build` and `cargo test --workspace` build it.
