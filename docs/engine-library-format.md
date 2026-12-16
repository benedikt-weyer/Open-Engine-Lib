# Engine DJ library format

Findings from inspecting a real Engine DJ library on an external drive (a Denon SC LIVE 4 standalone-player library, Engine schema 3.0.2). Everything below was observed in that library, either by reading the files directly or by decoding them and cross-checking the result. Where something is inferred rather than verified, it says so.

## Verdict: readable, not encrypted, not obfuscated

| Part | Format | Readable? |
| --- | --- | --- |
| `Database2/*.db` | Plain SQLite 3 (no SQLCipher, no key) | Yes, with any SQLite client |
| Track metadata, playlists, history, smartlists | Ordinary SQL columns, UTF-8 text | Yes |
| Cues, loops, beat grid, waveform | BLOBs: a 4-byte length plus zlib, or raw binary | Yes, after decoding (see below) |
| Album art | 256×256 PNG or JPEG BLOBs in `AlbumArt`, JPEG files in `Artwork/`, or a streaming URL | Yes |
| Overview `.rgb` files | The same zlib BLOB format as the waveform column | Yes |
| `user.profile` | Plain JSON | Yes |
| `.stems` files | Plain MP4 container, one 8-channel AAC stream | Container yes. The packets are encrypted (see [Stems](#stems)) |
| `coredumps/` | zstd-compressed crash dump, journal and a text metadata file | Yes (zstd + ELF core + text) |

I did not find any encryption, DRM or deliberate obfuscation. All 3,285 tracks that had performance data decoded without a single failure, for every BLOB type. The only "opaque" values are 64-bit random-looking integers (`playedIndicator`, `Information.currentPlayedIndiciator`). They are change/play markers, not scrambled data.

The one real catch: BLOB layouts are undocumented by the vendor, and **endianness is mixed**. Most fields are big-endian, but the beat-grid markers and the loops BLOB are little-endian.

## Directory layout

```
<drive>/
├── Engine Library/
│   ├── Database2/
│   │   ├── m.db            main library (tracks, playlists, smartlists, performance data)
│   │   ├── hm.db           history (played sessions)
│   │   ├── sm.db           same schema, empty here (likely streaming/"smart" library)
│   │   ├── stm.db          same schema, empty here (likely streaming library)
│   │   ├── *.db-journal    SQLite rollback journals (0 bytes when closed cleanly)
│   │   └── OverviewData/<database-uuid>/<trackId>.rgb
│   ├── Artwork/<base64url-sha1>.jpg
│   ├── Stems/<originTrackId> <originDatabaseUuid>.stems
│   ├── coredumps/<product>_-_<version>.<commit>/   crash dumps from the player
│   └── user.profile        player settings (JSON)
├── <music folders>/        the audio files, referenced by relative path
├── SoundSwitch/            SoundSwitch lighting projects (*.ssproj, *.plfix), not Engine data
└── System Volume Information/   Windows, not Engine data
```

The names of `sm.db` and `stm.db` are my guess from their position and emptiness. They share the schema, and each holds its own database UUID.

All four databases share the same `Information` table and schema version (3.0.2), and each has its own UUID. `PRAGMA user_version` is `4194305` (`0x400001`) on all of them.

## Database schema (`m.db`)

### `Information`
One row: `uuid`, `schemaVersionMajor/Minor/Patch`, `currentPlayedIndiciator` (sic), `lastRekordBoxLibraryImportReadCounter`.

### `Track`
One row per track, `id` is `AUTOINCREMENT` and never reused (a trigger aborts inserts that would recycle an id). Notable columns:

| Column | Notes |
| --- | --- |
| `path` | Relative to the `Engine Library` folder, e.g. `../House/foo.mp3`. Unique. |
| `filename`, `fileType`, `fileBytes`, `bitrate`, `length` | `length` is in seconds. `fileType` seen: `flac`, `mp3`, `m4a`, `mp4`. |
| `bpm` (integer) / `bpmAnalyzed` (real) | `bpm` is rounded and can differ from the analysed value. Use `bpmAnalyzed`. |
| `key` | Integer 0–23, -1 for none (an unanalysed track). The keys are numbered **along the circle of fifths from C major, each major key followed by its relative minor**: 0 C major, 1 A minor, 2 G major, 3 E minor, 4 D major, 5 B minor, ... 22 F major, 23 D minor (so `key / 2` is the place on the circle, and an odd value is minor; the Camelot number is `(key / 2 + 7) mod 12 + 1`, with `B` for even and `A` for odd values). **Inferred, not stated by Engine**: libKeyFinder's key for 150 tracks of a library, converted by that rule, gave the same number as Engine's for 95 of them (63 %), and most of the others were next to it on the circle; with the number of a key chosen at random, 4 % would match. Engine's own analysis is a different algorithm, so it does not agree always. |
| `rating` | 0–100, mostly in steps of 20 (stars × 20). |
| `title`, `artist`, `album`, `genre`, `comment`, `label`, `composer`, `remixer`, `year` | Plain text. |
| `albumArtId` | Foreign key to `AlbumArt.id` (`ON DELETE RESTRICT`). |
| `dateCreated`, `dateAdded`, `lastEditTime`, `timeLastPlayed` | Unix epoch seconds. |
| `isAnalyzed`, `isBeatGridLocked`, `isPlayed`, `isAvailable`, ... | Booleans as 0/1. |
| `streamingSource`, `uri`, `streamingFlags` | Streaming tracks, e.g. source `TIDAL`, uri `streaming://TIDAL/Track/<id>`. `path` then points at a cached download on the player. |
| `originDatabaseUuid`, `originTrackId` | Which database a track originally came from. Unique together. Tracks keep their origin when libraries are merged, so one database can hold several origin UUIDs. |

Triggers keep `lastEditTime` current, forbid changing or recycling `id`, fill in `originTrackId`/`originDatabaseUuid`, and insert an empty `PerformanceData` row for every new track.

### `PerformanceData`
One row per track (`trackId` is the primary key and a foreign key with cascade). The analysis results are all BLOBs, decoded in the next section.

| Column | Holds | Seen |
| --- | --- | --- |
| `trackData` | Sample rate, sample count, key and three band levels (see [below](#trackdata-44-or-68-bytes-decompressed-big-endian)) | NULL only for an unanalysed track |
| `overviewWaveFormData` | The coarse overview waveform in three bands | NULL only for an unanalysed track |
| `beatData` | The beatgrid, as analysed and as adjusted | NULL only for an unanalysed track |
| `quickCues` | The eight cue pads | NULL for an unanalysed track, and for some streaming tracks |
| `loops` | The eight loop pads | As `quickCues`, and for more streaming tracks |
| `thirdPartySourceId` (integer) | Nothing is known about it: no table refers to it | NULL in every row of the four libraries looked at (6,419 rows, streaming tracks included) |
| `activeOnLoadLoops` (integer) | Looks like a flag. Open Engine Lib doesn't touch it. | `0` for every analysed track, NULL for every unanalysed one |

#### Analysed and not analysed
A track can be in the library without being analysed. `Track.isAnalyzed` and the row's contents agree:

- **Not analysed** (`isAnalyzed = 0`): the `PerformanceData` row exists (the insert trigger above makes it) but is empty: every BLOB and `activeOnLoadLoops` are NULL. The `Track` row has `length`, `bpm` and `bpmAnalyzed` NULL and `key = -1`. This was the case for 9 of 3,123 tracks in one library and 9 of 3,294 in another (the same nine FLAC files of one folder, added on one day), all of them files, not streaming tracks.
- **Analysed** (`isAnalyzed = 1`): `trackData`, `overviewWaveFormData` and `beatData` are always set. `quickCues` and `loops` are set for every analysed file in these two libraries (3,114 tracks in each). Of the 171 TIDAL streaming tracks in the second library, 170 are analysed; of those, 93 have cues but no `loops` and one has neither cues nor loops. (The library the sections below were first decoded from had 11 tracks without `quickCues` and 104 without `loops`, so a file track can lack them too.)
- **The 171st streaming track is `isAnalyzed = 0` but has `trackData`, `overviewWaveFormData` and `beatData`** (and no cues or loops). So the flag is not simply "has a `trackData` blob" for streaming tracks.
- There was no orphan `PerformanceData` row and no track without a row in any of the four libraries.
- The trigger `trigger_PerformanceData_after_update_Track_timestamp` is declared `AFTER UPDATE OF trackData, isAnalyzed, ...` on `PerformanceData`, but `isAnalyzed` is a column of `Track`, not of `PerformanceData`. The trigger fires for the other listed columns, so a change to a blob updates `Track.lastEditTime`; that `isAnalyzed` is listed there looks like a mistake in Engine's schema.

For Open Engine Lib this means: cues and loops cannot be written for an unanalysed track (there is no sample rate to put positions in), and its beatgrid is empty.

### `AlbumArt`
`id`, `hash` (indexed), `albumArt` (BLOB). `Track.albumArtId` points here. Rows come in five kinds, told apart by the SQLite type of `hash` and by what `albumArt` holds:

| Kind | `hash` | `albumArt` | Where the image lives | Rows `m.db` / `hm.db` |
| --- | --- | --- | --- | --- |
| Streaming | text `URI:<hex>` | the text `image://streaming/<percent-encoded cover URL>` | Not stored, fetched from the URL | 165 / 2 |
| In-database PNG | text `<hex>` | 256×256 8-bit RGB PNG | In the BLOB | 1,973 / 162 |
| In-database JPEG | text `<hex>` | 256×256 JPEG | In the BLOB | 0 / 162 |
| On disk | **20-byte BLOB** (raw SHA-1 digest) | NULL | `Artwork/<base64url(hash)>.jpg` | 490 / 448 |
| Empty | NULL | NULL | none | 1 / 1 |

#### How the hash is computed

**Text hex format.** Take the SHA-1 digest, split it into five big-endian 32-bit words, format each word as hex **without zero padding** and concatenate. This is why text hashes are sometimes shorter than 40 characters (in `m.db`: 40 chars on 1,405 rows, 39 on 475, 38 on 81, 37 on 10, 36 on 2). A plain `sha1().hexdigest()` only matches when no word starts with a zero nibble. In Python: `"".join(f"{w:x}" for w in struct.unpack(">5I", hashlib.sha1(data).digest()))`.

**What is hashed, per kind** (checked against the real data):

| Kind | Input to SHA-1 | Verified |
| --- | --- | --- |
| Streaming | The stored `albumArt` text, i.e. the whole `image://streaming/...` string, with `URI:` prepended to the result | 167 of 167 rows |
| In-database JPEG | The stored JPEG bytes | 162 of 162 rows |
| On disk | The original cover image as embedded in the audio file (raw digest, not hex) | 5 of 5 tracks tested |
| In-database PNG | **Not identified** (see below) | 0 matches |

**The PNG rows.** The hash is *not* the SHA-1 of any of these: the stored PNG bytes, the decompressed PNG data with or without filter bytes, the decoded pixels in RGB, BGR, RGBA, BGRA or ARGB order (25 images tested), or the cover embedded in the audio file (0 of 60 tracks).

What I could establish:
- For 317 tracks that appear in both databases with different representations (a PNG row in `m.db`, an on-disk row in `hm.db`), the old text hash and the new raw hash map one to one (308 distinct pairs, no fan-out). So the old hash is a function of the cover image, but of some transformed form of it rather than the original bytes.
- That is consistent with the library having been written by older software that hashed a 256×256 thumbnail it generated, then stored it as a PNG. Two PNGs carry a `CREATOR: gd-jpeg ... quality = 100` text chunk, which suggests the thumbnail started life as a JPEG. This is an inference. I could not reproduce the bytes, because there is no tool here that encodes a JPEG exactly like the original software.
- The three storage schemes look like successive versions of the software: PNG rows, then JPEG rows, then files in `Artwork/`. The same track can show both an old PNG row in `m.db` and a new on-disk row in `hm.db`.

For an implementation: treat text hashes as opaque ids. They can be recomputed for streaming and JPEG rows and for new on-disk rows, but not for old PNG rows, so do not generate or "repair" them.

`Track.albumArt` is the constant string `image://planck/0` on 2,455 tracks and NULL on the rest. `Track.albumArtSourceHash` was NULL on every row.

### Playlists
- `Playlist`: `id`, `title`, `parentListId` (0 = top level), `nextListId` (0 = last sibling), `isPersisted`, `lastEditTime`, `isExplicitlyExported`. Siblings form a **singly linked list** through `nextListId` (unique per parent), not an order column.
- Open Engine Lib adds, renames and deletes playlists in the working copy, relying on the triggers above (the table, its triggers and views were read from a real library; whether a real player is happy with the result has **not** been tried):
  - A new playlist is inserted with `nextListId = 0`, `isPersisted = 1`, `isExplicitlyExported = 1` (what most playlists have; the meaning of these two flags is **inferred**) and `lastEditTime` set to the current UTC time. `trigger_before_insert_List` and `trigger_after_insert_List` then link the former last sibling to it.
  - A rename changes `title` and `lastEditTime`. The paths in `Smartlist.parentPlaylistPath` and `nextPlaylistPath` that start with the old path of the playlist (see `Smartlist` below) are rewritten to the new one.
  - Moving a track within a playlist (`Library::move_track_in_playlist`) only relinks its `PlaylistEntity` rows: the chain is read from `nextEntityId`, the entry is taken out and put in again, and the `nextEntityId` of the entries whose next one changed are written, so every track keeps its entry (a track is told from its entry by `(databaseUuid, trackId)`, or by `trackId` alone when there is no uuid, as when playlists are read). The playlist's `lastEditTime` is set. Not tried on a real player.
  - A move (`Library::move_playlist`, for dragging in the sidebar) changes `parentListId` and `nextListId` by hand, as no trigger does it: the playlist is parked on `nextListId = -(1 + id)` (`UNIQUE (parentListId, nextListId)` allows no two siblings with the same next one), the sibling in front of it is linked to its old next one, the sibling in front of the place it goes to is linked to it, and it gets the new parent and next one; its new parents are marked persisted. Smart playlists name their place by path, so those in or below the moved playlist get the new path (as in a rename), those that stood in front of it are put in front of its old next sibling (as in a delete), and those in front of the playlist it is put before are put in front of it, which is where the drop line was. A smart playlist is not moved, and the smart playlists of a level always stand as a block before the playlist their last one names (or after all), so a playlist dropped at the end of the top level lands above them. As with the other edits, how a real player takes the result has **not** been tried.
  - A delete removes the playlist, everything below it (`trigger_after_delete_List` only deletes the direct children, because SQLite's recursive triggers are off, so Open Engine Lib deletes the whole subtree itself), its `PlaylistEntity` rows and the smart playlists below it. A smart playlist that stood in front of the deleted one is moved in front of the one that came after it. The tracks themselves are not touched.
- `PlaylistEntity`: `id`, `listId`, `trackId`, `databaseUuid`, `nextEntityId` (0 = last track), `membershipReference`. Tracks in a playlist are likewise a linked list, in play order. An entity names its track as `(databaseUuid, trackId)`, which matches the track's `(originDatabaseUuid, originTrackId)`, not necessarily `Track.id`. In the library I inspected the two ids happened to be equal for every track and all 6,264 entities resolved this way, but a reader should resolve through the origin pair (as Open Engine Lib does) because tracks merged in from another database keep their original ids.
- Views `PlaylistPath`, `PlaylistAllParent` and `PlaylistAllChildren` flatten the hierarchy. Triggers keep the lists consistent on insert and delete, and propagate `isPersisted` up and down the tree.

### Open Engine Lib's fields in `Track.comment`
Open Engine Lib keeps fields of its own in the comment, as Mixed In Key keeps the key and energy there (`backend/src/track_tags.rs`). Each field is an item of its own, anywhere in the comment:

```text
item   = "{OEL " key ":" value [ "@" date ] "}"
key    = "energy" | "pos" | "vocal"
value  = 1*2DIGIT                            ; energy: 1 … 10
       | "warm" | "build" | "peak" | "close" ; pos
       | "yes" | "no"                        ; vocal
date   = 6DIGIT                              ; YYMMDD, the UTC day the field last changed
```

e.g. `{OEL energy:6@261216} {OEL pos:peak@261210} {OEL vocal:yes} Purchased at Beatport.com`.

- Everything outside the items is someone else's (Mixed In Key, a shop, the user) and is never read or changed.
- Keys and values are read in any case. An item with another key (a field of a later version) is kept as it is.
- An item of one of these keys with a value or date that is not valid, or a second item of a key, does not count (the track is marked *broken*); the next write of that key replaces it.
- Written, keys and values are lower case. A field's item is replaced where it is; a new one goes after the last item, or in front of the comment if there is none, with a space between; a cleared field's item is taken out with a space next to it.
- A field that gets another value is dated with the day of the change (SQLite's `date('now')`); one that is set to the value it has keeps its date.
- Smart playlists can match them with comment rules, e.g. `comment LIKE '%pos:peak%'`, which Open Engine Lib evaluates. Whether an Engine player evaluates rules on `comment` has **not** been tried.

### `Smartlist`
Keyed by `listUuid`. The rules are JSON text in `rules`, e.g. `{"match":"all","rules":[{"col":"genre","con":"LIKE","param":"'%Techno%'","v":"2.20.0"}],"rv":2}`. Parent and next are referenced by path/UUID instead of integer id.

What Open Engine Lib does with it (the first two points are **observed** on one library with five lists, the rest is **inferred**):
- `parentPlaylistPath` is the parent as the titles from the top, each followed by `;` (empty at the top level), and `nextPlaylistPath` names a regular playlist the same way. `nextListUuid` links to the next smartlist.
- A chain of smartlists ends at `nextListUuid = ''`, with `nextPlaylistPath` naming the regular playlist it stands before (empty: after all of them). Regular playlists cannot point at a smartlist, as `Playlist.nextListId` is an integer.
- `param` is an SQL literal, so text is in single quotes and `LIKE` is SQL `LIKE`. Besides `genre`, the columns `title`, `artist`, `album` and `bpm` are evaluated, with `LIKE`, `NOT LIKE`, `=`, `!=`/`<>` and for `bpm` also `<`, `<=`, `>`, `>=`. Any other rule matches no track. `match` is `all` or `any`.
- Open Engine Lib writes a new smart playlist at the top level with a random version 4 UUID, after the smart playlists that are there (the old last one gets `nextListUuid` set to it and `nextPlaylistPath` cleared, the new one takes over its `nextPlaylistPath`, which keeps the two unique constraints satisfied), `lastEditTime` set to the current UTC time and rules in the form above (`"v":"2.20.0"`, `"rv":2`, text parameters in single quotes). **This has not been tried on a real Engine player**; the working copy is only written to the source when the user syncs.
- A smart playlist can also be made in an ordinary playlist (`parentPlaylistPath` is that playlist's path), after the smart playlists there, the same way. Moving one (`Library::move_smart_playlist`) parks it on a `nextListUuid` nobody else has, links the one in front of it to what it led to (as in a delete), then links it in at the end of the new parent's chain (taking over the old last one's `nextPlaylistPath`, as in a create) or in front of another smart playlist of that parent (whose former predecessor then points at it), and sets its `parentPlaylistPath`. Not tried on a real player either.
- The `Smartlist` table has no tracks of its own: the tracks of a smart playlist are worked out when the library is opened and are not written back.

### Other tables
- `PreparelistEntity`: the prepare list (`trackId`, `trackNumber`).
- `Pack`: `packId`, `changeLogDatabaseUuid`, `changeLogId`, `lastPackTime` (looks like cloud/export pack bookkeeping).
- `ChangeLog` is a view that always returns zero rows.

### `hm.db` (history)
Same tables as `m.db`, but the ones that matter are `Historylist` (`sessionId`, `title`, `startTime`, `timezone`, `originDriveName`, `originDatabaseUuid`, `originListId`, `isDeleted`, `editTime`) and `HistorylistEntity` (`listId`, `trackId`, `startTime`). It also carries its own copy of `Track`, `PerformanceData` and `AlbumArt` for the tracks that were played, so history stays valid even if the main library changes.

## BLOB formats

Common wrapper for `trackData`, `beatData`, `quickCues`, `overviewWaveFormData` (and the `.rgb` files): **4-byte big-endian uncompressed length, then a zlib stream** (starts `78 9c`). `zlib.decompress(blob[4:])` works, and the declared length matched the real length for every row.

`loops` is **not compressed**.

Decoded layouts below are from the library inspected. Field names are mine.

### `trackData` (44 or 68 bytes decompressed, big-endian)
| Offset | Type | Meaning |
| --- | --- | --- |
| 0 | f64 | sample rate (44100.0 for 2,863 of 3,114 tracks; 48000, 88200, 96000, 176400 and 192000 also occur) |
| 8 | i64 | total sample count (divided by the sample rate it matched `Track.length` to within 1.5 s for every track that has a length, in both libraries) |
| 16 | i32 | key (matches `Track.key` for all 3,114 tracks of one library. In the other it differs for 7 of 3,285 tracks, all of them TIDAL streaming tracks) |
| 20 | 3 × f64 | three levels in the range 0 to 1, see below |
| 44 | 3 × f64 | only in the 68-byte form: nearly always zero, see below |

**The three levels (offset 20).** They are `0.0, 0.0, 0.0` for 2,356 of 3,114 tracks (76 %) and filled in for the other 758, in both forms of the blob. Where filled in they are ordered from large to small (first ≥ second ≥ third) for 719 of 758, and range from 0.19 to 0.89, 0.16 to 0.72 and 0.06 to 0.52.

What they are was worked out from tracks whose audio file was on this machine (24 tracks with filled-in levels, and the overview waveform of the 758):

- They follow the three bands of the overview waveform (below): the correlation over the tracks between level *n* and the mean of overview channel *n* was 0.77, 0.73 and 0.64, and between the levels of the same band was higher than across bands (for the maximum of the channel: 0.87, 0.75 and 0.70). None of the statistics tried (mean, median, maximum, percentiles, RMS of the overview channel) gave a constant ratio to the level (the spread of the ratio was 19 % at best, usually 20 to 30 %).
- Against the audio itself (ffmpeg's `astats` after band filters with 250 Hz and 4 kHz as split points), the first level correlated with the loudest 50 ms RMS of the low band at 0.88 and was about 1.19 times it (6 % spread); but it correlated just as well with the same figure for the whole mix (0.88), because the bass dominates these tracks. The third correlated with the high band's figure at 0.80 and with the whole mix's at only 0.32, which does point to the high band. The second correlated with the mid band only weakly (0.44, no better than with the low band or the whole mix). No figure matched any of them exactly.
- The same-named file analysed in two libraries gave 0.656641 and 0.656655 for the first level, the identical second level and 0.242489 and 0.242489 (differing only in the eighth digit) for the third, so they are measured from the audio, not constants.

So they are most likely a summary level of the low, mid and high band of the track (**inferred**; the second one is the weakest evidence). The exact quantity and the split points were **not identified**, and nothing in Open Engine Lib uses them. Why 76 % of the tracks have zeros was not looked into; a zero triple does not mean the track is unanalysed (all of those tracks have every other BLOB).

**The 68-byte form.** 460 of 3,114 tracks have 24 more bytes after the levels (the other 2,654 have 44). They are almost all zero: 458 of the 460 are `0.0, 0.0, 0.0`. The two others (tracks 2943 and 2944, added the same day) have three more values between 0 and 1 (`0.22, 0.44, 0.34` and `0.41, 0.19, 0.39`), not in decreasing order and different from the first three. The 68-byte form belongs to newer imports: every track added since July 2026 has it (425 tracks), and so do 35 of those added in January and February; every track added in December 2025 and March 2026 has 44 bytes. That is consistent with a newer version of Engine writing it, but the version was not looked at: `Information` has the same schema version (3.0.2) for all of them. Open Engine Lib reads only the first 44 bytes and never writes this BLOB.

### `beatData` (decompressed)
| Offset | Type | Meaning |
| --- | --- | --- |
| 0 | f64 BE | sample rate |
| 8 | f64 BE | total samples |
| 16 | u8 | beat grid is set (1) |
| 17 | i64 BE | number of default markers |
| 25 | N × 24 bytes | markers, **little-endian**: f64 sample offset, i64 beat number, i32 beats until next marker, i32 unknown |
| ... | i64 BE | number of adjusted markers, followed by the same marker layout |

Findings about the markers, from the 3,285 tracks of one library:

- Every track has **exactly two markers in each list**: one before the start of the audio and one after its end. The beats between them are not stored, so they have to be assumed evenly spaced.
- The first marker's beat number is a multiple of 4 (3,285 of 3,285; -4 in all that were printed) and its sample offset is negative (3,285 of 3,285), so before the audio starts. Its "beats until next marker" is the difference of the two beat numbers (always), and the last marker's is 0.
- The two lists are identical for 3,263 of 3,285 tracks, so the adjusted grid is a copy of the analysed one unless the user changed it. `isBeatGridLocked` is 1 for 20 tracks.
- The last `i32` of a marker (the one the table calls unknown) is 0 on the first marker of 3,189 tracks. On the last marker it is 0 for 560 tracks, a number under 256 for 2,524 and a large arbitrary number for 201 (186 different values in all). It has no pattern that was found and looks like uninitialised padding. Open Engine Lib ignores it.
- The nine trailing bytes are **one byte (always 0) and a big-endian f64**. The f64 is `0.0` for 3,153 tracks, `-2048.0` for 131 and `-5058.0` for one. `-2048.0` was seen on 99 of 116 `mp4` and 31 of 2,763 44.1 kHz `flac` tracks, one `m4a`, and on no `mp3`. 2,048 samples is the usual priming (encoder delay) of AAC, which the `mp4` tracks presumably are, so this is probably the start offset of the audio in samples. That is **inferred**: it was not compared with the audio. Open Engine Lib does not use it and keeps these bytes as they are.

Open Engine Lib uses the adjusted list (falling back to the analysed one) and draws beats evenly spaced between markers; beat numbers divisible by 4 start a bar, which matches the first marker's number in the tracks I looked at (-4) but is otherwise an assumption. Sanity check: BPM computed from the first and last marker (`60 × sampleRate × Δbeats / Δsamples`) matched `bpmAnalyzed` within 0.6 BPM for 3,265 of 3,284 tracks. The rest are likely variable-tempo grids or grids edited after analysis, which I did not investigate.

### `quickCues` (big-endian)
`i64 count` (8 in every track of a library of 3,294), then per cue: `u8 label length`, label bytes, `f64 sample position`, `4 bytes ARGB colour`. Then a 17-byte tail: `f64`, `u8`, `f64`. These look like the main cue point (adjusted and default) with an override flag.

The eight entries are the eight pads, in order, so an unset pad is still there: an empty label, position `-1.0` and colour `00000000` (26,248 of them in that library, every one exactly like that). The position is in samples of the track's sample rate (`trackData`'s first field); the largest was 0.6 of the track's sample count. A set pad's label is `Cue N` (N is the pad, from 1) until the user renames it, and its colour is one per pad: `fff4d338` (1), `ffef8130` (2), `ffaa55c4` (3), `ffce3239` (4), `ff86c64b` (5), `ff20c670` (6), `ff1571e2` (8). No track had pad 7 set, so its colour is not known. 11 of 3,294 tracks had no `quickCues` at all (NULL), and only 10 had any cue set.

The tail was `bff0000000000000 00 bff0000000000000` (`-1.0`, 0, `-1.0`) for 2,352 tracks, all zeros for 228, and other positions for the rest; Open Engine Lib keeps it as it finds it when it writes the cues, and writes the first form for a track that had no blob.

### `loops` (raw, **little-endian**)
`i64 count` (8), then per loop: `u8 label length`, label bytes, `f64 start`, `f64 end` (both -1.0 when unset), `u8 start-set`, `u8 end-set`, `4 bytes ARGB colour`. The parse consumed every byte of the BLOB exactly, and nothing follows the slots.

As with the cues, the eight entries are the eight loop pads, and an unset one is still there: an empty label, `-1.0` and `-1.0`, both flags 0 and colour `00000000` (25,493 of them in a library of 3,294 tracks, every one exactly like that). Positions are in samples of the track's sample rate. A set loop has both flags 1 (all 27 seen), the label `Loop N` (N is the pad, from 1) until it is renamed, and the same colour per pad as the cues: `fff4d338`, `ffef8130`, `ffaa55c4`, `ffce3239`, `ff86c64b` for pads 1 to 5 (6 to 8 were not set on any track). 104 tracks had no `loops` at all (NULL), the rest are 192 bytes (eight empty slots; a label adds its length), and 17 tracks had any loop set, up to 5. Loops of 1 to 5 seconds were typical. A slot with only one end set was not seen; Open Engine Lib leaves such a slot alone. The column `activeOnLoadLoops` (0, or NULL for 9 tracks) is not touched.

### `overviewWaveFormData` and `OverviewData/*.rgb` (big-endian header)
Header: `i64` (1024), `i64` (1024), `f64` samples per entry (total samples / 1024; this held for all 3,114 tracks of one library, and every blob decompresses to 3,099 bytes). Then 3 bytes per entry. There are 1025 entries for a declared count of 1024: **the last one is the largest value of each band over the first 1,024** (true for all 400 blobs checked; the first entries of the 3,200 read were often `0 0 0`, and the last stretch of a track usually is). That 1025th entry is probably what a player normalises by. The 3 bytes per entry are **the low, mid and high band, in that order**. Checked on the one library track whose audio file was at hand: the amplitude of the first byte over the 1,024 equal slices of the track correlates with the RMS of the audio below about 150 to 400 Hz at 0.99, the second with the RMS between about 150 Hz and 1.5 kHz at 0.98 (0.94 with 200 Hz to 2 kHz, falling to 0.83 when the upper limit is 3 kHz), and the third with the RMS above 1.5 to 2 kHz at 0.97 (0.93 above 4 kHz). The split points are therefore only roughly known, and the filters Engine uses are not. The three channels are not scaled the same: across the 3,114 analysed tracks the mean byte was 90, 65 and 19, and the largest 255, 255 and 122 (so the high band is drawn with less height). For that track the byte divided by 255 was about 1.8 to 2 times the RMS of the low band, 2 times that of the mid band and 1.0 to 1.1 times that of the high band; the scaling was **not** worked out further. Only the one track was checked this way. The `.rgb` overview files use this same layout (see [OverviewData](#overviewdata)), but their entry values are not the same as the database BLOB.

## Files outside the databases

### Artwork

`Artwork/` holds 808 JPEG files, all 256×256 baseline JFIF (749 colour with DPI density, 33 colour with DPCM density, 22 grayscale, 4 with a JPEG comment segment).

- **Filename:** the **SHA-1 digest (20 bytes) of the original cover image as embedded in the audio file, base64url-encoded without padding** (`-` and `_` alphabet, 27 characters, then `.jpg`). I verified this on 5 of 5 tracks by extracting the embedded picture with ffmpeg, hashing it and finding the file.
- **Link to the database:** an `AlbumArt` row whose `hash` is a 20-byte BLOB and whose `albumArt` is NULL. Base64url-encode the `hash` bytes to get the filename. All 490 such rows in `m.db` and all 448 in `hm.db` resolve to an existing file, and every one of the 808 files is referenced by at least one row, so there are no orphans in this library.
- **Image size:** the files are re-encoded thumbnails, not the original images. The in-database PNGs are 256×256 too.
- Both databases can point at the same file, so the 938 rows share the 808 files.

### OverviewData

`Database2/OverviewData/<database-uuid>/<trackId>.rgb`.

- **Folders:** 16 UUID folders, 4 with files and 12 empty. The folder UUID is a database UUID: either the library's own (`Information.uuid` of `m.db` or `hm.db`) or the UUID of a database a track originally came from (`Track.originDatabaseUuid`). `3ea790a9…` held 450 files and is the origin of 3,273 of the 3,294 tracks. `a422b480…` is `m.db` itself (47 files, while only 21 tracks have it as their origin, so I could not explain the rest), and `febbed2a…` is `hm.db` (43 files). The fourth non-empty folder (82 files) matches no database in this library.
- **File name:** the track id **in the database named by the folder**, i.e. `originTrackId` for an origin UUID. That is why a track's `.rgb` cannot be found by `Track.id` alone.
- **Content:** the same format as `PerformanceData.overviewWaveFormData`: 4-byte big-endian length, then zlib, decompressing to 3,099 bytes (24-byte header and 1,025 three-byte entries). The first 24 bytes (header) were identical to the database BLOB. The entry bytes were not: the maximum of each channel is roughly 0.65× the value in the database BLOB, but the shape is similar. My reading is that it is the same waveform with different gain or normalisation, but I did not establish what each one is used for.
- **Coverage:** 622 files in total. 469 matched a track in `m.db` through `(originDatabaseUuid, originTrackId)`, and none was byte-identical to the database BLOB. The other 153 matched no track in `m.db`. I did not check whether they belong to `hm.db`, so I cannot say if they are stale.

### Stems

`Stems/<originTrackId> <originDatabaseUuid>.stems`, 351 files, 8.2 GB, about 13 to 36 MB each.

- **Key:** the name is `originTrackId` and `originDatabaseUuid` from `Track`, separated by a space. All 351 files matched exactly one `Track` row, and all carry the UUID `3ea790a9…`. There is no stems column or table in `m.db`, so the filename is the only link.
- **Container:** plain MP4 (`ftyp` brand `isom`, compatible `iso2`, `mp41`). Top-level boxes in order: `ftyp`, `free`, `mdat`, `moov`. `moov` holds `mvhd`, a single `trak` and `udta`.
  - `trak` has `tkhd`, `edts/elst`, and `mdia` with `mdhd`, `hdlr` (handler `soun`, name `SoundHandler`), `minf/smhd`, `dinf/dref` and `stbl`.
  - `stbl` has `stsd` (one `mp4a` entry: 8 channels, 16-bit field, 44,100 Hz), `stts`, `stsc`, `stsz`, `stco` and `sgpd`/`sbgp` (`roll` grouping).
  - `udta/meta/ilst` holds only the tag `©too = Lavf58.76.100`.
- **Audio:** **one** AAC-LC stream, 44.1 kHz, 8 channels, about 645 kbit/s, same duration as the track. Written with ffmpeg (`Lavf58.76.100`, encoder `Lavc58.134.100`).
- **Channel configuration:** the AudioSpecificConfig has channel configuration 0 and a program config element (PCE) listing five elements: CPE, SCE, CPE, CPE and SCE (3 pairs and 2 mono channels, 8 channels in total). That is only what ffmpeg's encoder wrote for an 8-channel layout. It says nothing about stems: four stereo pairs is what the player's stems feature suggests.
- **No stem metadata:** there are no stem names, colours or order stored in the file, and I found none in the database. Which channels hold drums, bass, melody and vocals is **unknown**.
- **The packets are encrypted.** That is why nothing decodes them (ffmpeg fails with `Prediction is not allowed in AAC-LC` / `Reserved bit set`, Symphonia stops at the PCE, and patching the PCE did not help). What shows it, from file `1` (14,974 packets) and the first six files checked:
  - Every packet size is a multiple of 16 bytes (32 to 3,008), which AAC never produces, and the bytes have an entropy of 7.99999 bits and do not compress.
  - Repeated 16-byte blocks occur (316 distinct repeats in one file, where random data would give none), so the cipher works block by block with no chaining: ECB. The most repeated block is the **last** block of a packet: `177294975e2f12d7bf8bf6484c692071` ends 882 of the 14,974 packets (5.9%, which is the 1/16 of packets whose AAC data is already a whole number of blocks and so gets a full block of padding). Other last blocks repeat as well (`bfeb8ca1…`, `dca54ba3…`, `9fcd09f3…`: a padding of 1 to 15 bytes after an AAC frame's last byte, which is nearly always the same, `END` then zero bits). That fits PKCS#7 padding of each packet.
  - The key is the same in every file: the same `177294975e2f12d7…` block is the most common last block in all 351 files, in the same proportion. It does not depend on the track or the database UUID. Whether it depends on the Denon account or the device that wrote the files is **not known**: all 351 files come from one library and one account, so this cannot tell.
  - The first block of packets 0, 256, 512, … (59 packets in the file) is identical, `e485b014117ae53beb96ded1eb9e4a51`. I did not explain this. It suggests the plaintext start of those packets is the same.
  - The container (the `stsz` sample sizes, the `elst` edit list, the `roll` sample group) describes the encrypted packet sizes, not the AAC ones.
- **Cipher, from outside research:** two public projects have since decrypted these files, [engine-stem-cli](https://github.com/alexgorbatchev/engine-stem-cli) (MIT, Go) and [engine-dj-stems-research](https://github.com/danielkinahan/engine-dj-stems-research) (GPL-2.0, Python). Both agree: each MP4 sample is one AAC access unit, PKCS#7-padded to 16 bytes and encrypted with **AES-128-ECB** with one fixed key that is built into Engine DJ (the desktop app and its `OfflineAnalyzer`, which call FFmpeg's `av_aes_init`). The container stays plaintext; decrypting each sample and rewriting `stsz`/`stco` gives an ordinary 8-channel M4A that ffmpeg decodes (some frames use channel-element tags outside the PCE, so a stock decoder warns, but the audio comes out). The key is **not tied to the account or the device**: the research repo's files come from another user's library (`5041f0d1…`) and their most repeated block is the same `177294975e2f12d7…` as in ours. The stems purchase only unlocks the feature. The key is not written into this repository.
- **Stem order (measured):** the four channel pairs are **vocals, bass, drums, melody**, which is neither of the orders the two projects give (engine-stem-cli: vocals, drums, bass, other; engine-dj-stems-research: drums, bass, melody, vocals). Five files were decrypted and each pair measured below 120 Hz, above 6 kHz, and for how long it is silent (under -45 dB for a second or more). The same on all five: pair 0 has no lows and is silent for long stretches (284 of 348 s in one track), pair 1 has strong lows and almost no highs (-55 to -83 dB), pair 2 has strong lows and the most highs and is rarely silent, pair 3 has weak lows and is almost never silent. Not yet confirmed by ear.
- **Writing them:** ffmpeg 4.4.8 (lavc 58.134.100, the version in Engine's files) encoding 8 channels in its `octagonal` layout writes exactly Engine's AudioSpecificConfig (`1200050848002008c8200e4c61766335382e3133342e31303056e500`); ffmpeg 9 writes a different program config element for the same layout (an SCE before the front CPE and no side element), which Engine's player may map to other channels.
- **Decoding after decrypting:** ffmpeg 9.0.2 decodes a decrypted file to its full length (347.672 s, as the container says) without a single message, so the channel tags outside the PCE that engine-dj-stems-research reports did not show here and nothing drifts. Fewer than 1% of samples had bad padding (the app's limit), and the padding block of the key check is right: Engine's key encrypts sixteen `0x10` to `177294975e2f12d7…`.

### user.profile

JSON, 9.1 KB, one object:

```json
{ "data": { "User": { "childorder": ["Name", "..."], "children": { "<Key>": { "type": 4, "string": "Cue Position" } } } } }
```

`childorder` is the display order of the settings and lists exactly the same 58 keys as `children`. Each entry has a numeric `type` that decides which other field holds the value:

| `type` | Value field | Meaning | Keys (count) |
| --- | --- | --- | --- |
| 0 | `value` (number) | Integer | `TrackEndWarningTime` (1) |
| 1 | `state` (bool) | On/off switch | 21 |
| 4 | `string` | One choice from a fixed list, stored as its display text | 23 |
| 8 | `string` | Free text | `Name` (1) |
| 16 | `color` | `#AARRGGBB` colour | 12 |

The keys, by type:

- **Type 1 (switches):** `OnAirMode`, `NeedleLock`, `ColorizeKey`, `CueToLoopIn`, `SavedLoopBehaviour`, `PausedSavedLoopBehavior`, `LinkBeatJumpLoopSize`, `TimeDisplayMode`, `PadLock`, `IntegrateDemoContent`, `IntegrateSamplerDemoContent`, `DisplayFileName`, `RemoteStartStop`, `PausedHotCueBehaviour`, `PlatterMode`, `MaintainPlayState`, `CensorBehavior`, `MotorizedPlatterTorque`, `TurntableMode`, `StemFxBehavior`, `ShowStemsList`.
- **Type 4 (choices, with the values seen):** `DefaultPlayBackPosition` (`Cue Position`), `LockPlayingDeck` (`On`), `KeyDisplayMode` (`Camelot`), `QuantizeToGrid` (`1`), `LoopOutMode` (`Off`), `SyncMode` (`Beat`), `SyncButtonAction` (`Shift Disable`), `SyncIndicator` (`Beat Phase`), `PitchBendAction`, `PitchBendBehavior`, `KeySyncMode`, `BpmTolerance` (`±3`), `KeyCompatibility`, `DefaultSpeedRange` (`±8`), `DefaultLoopSize` (`4`), `DefaultBeatJump` (`4`), `BPMRange` (`88-175`), `KeyAdjust`, `CollectionBrowseBehavior`, `Product` (`4 Deck Consoles`), `NudgeSensitivity`, `TrackSpeed` (`33 RPM`), `WaveformStyle` (`Tri-Band`).
- **Type 16 (colours):** `PlayerColor1` to `PlayerColor4` and `PlayerColor1A`/`1B` to `4A`/`4B`.

Numbers such as loop size are stored as **strings**, and the allowed values per key are not in the file. The profile is device-specific (`Product`, `TrackSpeed`, platter and turntable keys), so a settings editor should keep unknown keys and types intact.

### coredumps

`coredumps/<ProductName>_-_<version>.<commit>/` (here `SC LIVE 4_-_4.3.4.8e09db28ef`) holds one crash with three files sharing the stem `<process>.<UTC timestamp>`:

| File | Content |
| --- | --- |
| `.metadata` | Plain `KEY=value` text in sections: process (`PID`, `comm`, `signal`, `timestamp`), `# Hardware` (`PRODUCT`, `PCB_REV`, `SERIAL`), `# /etc/az01-release`, `# /etc/os-release`, `# uname -r`, and a `# Planck` JSON block (`Commit`, `ProductCode`, `ProductName`, `Version`, `airAppReleaseType`). |
| `.log.zst` | zstd-compressed system journal of the player, 1,105 lines from kernel boot to the crash. |
| `.core.zst` | zstd-compressed 32-bit ARM ELF core dump of `/usr/SoundSwitch/SoundSwitch -platform offscreen`. |

The crashed process was `SoundSwitch` (the lighting-control app that runs on the player), killed by signal 6 (SIGABRT). The metadata and the log show the player firmware, which is a Buildroot Linux 6.1.111 PREEMPT_RT on ARMv7 with a dm-verity read-only rootfs. These files describe the device, not the library, so a library manager does not need them. The metadata contains the **device serial number** and the log may contain other personal data, so do not publish them or commit them to the repository.

## Gotchas for an implementation

- **Open read-only, or on a copy.** Writing while Engine DJ or the player has the database open risks corruption. The `*.db-journal` files are SQLite rollback journals, so a non-empty one means an interrupted write. A library on a FAT/exFAT drive has no permission protection either.
- **Paths are relative** to the `Engine Library` folder and use `/`. In this library 815 of 3,123 non-streaming tracks did not resolve to an existing file, so a viewer must tolerate missing files (`isAvailable` exists but I did not compare it).
- **Streaming tracks** have `streamingSource` set and a path into the player's own storage, not the drive.
- **Playlist and entity order is a linked list**, not a position column. Writers must also maintain `nextListId`/`nextEntityId` and `isPersisted`, which triggers partly handle.
- **Triggers and ids**: ids are never recycled. Inserting a track must go through SQL so the `PerformanceData` row and origin fields are created.
- **Mixed endianness** in BLOBs, as above.
- **A track can be in the library but not analysed.** Its `PerformanceData` row is empty (see [Analysed and not analysed](#analysed-and-not-analysed)), so every BLOB reader has to accept NULL, and a writer has no sample rate to put cues in.
- **Writing is untested.** I only read. Anything that edits these files should be tried on a copy first, and the BLOB encoders checked byte-for-byte against the originals.

## Method

The four databases were copied to a scratch directory and opened read-only with Python's `sqlite3`. Nothing on the drive was modified. Decoding was cross-checked: beat-grid BPM against `bpmAnalyzed`, sample counts against the track data, and exact-length parsing for the cue and loop BLOBs. The other files were inspected with `ffprobe`/`ffmpeg` (stems, and extracting embedded covers to hash them), `zstd` and `file` (coredumps), and short Python scripts (MP4 boxes, the AAC config, JSON, SHA-1/base64url matching).

### The analysis blobs (second look)
The findings on `PerformanceData` above (unanalysed tracks, the 68-byte `trackData`, the band meaning of the overview and of the levels, the `beatData` markers and tail) came from copies of the `m.db` of four libraries, opened read-only in Python: a library of 3,123 tracks (all files), one of 3,294 tracks (171 TIDAL streaming tracks) and two copies of a library of one track. Nothing in them was modified. The audio files of the large libraries were not on the machine, except 425 tracks of the second one (a folder of downloads) and the one track of the small ones; those were decoded with `ffmpeg` (`astats` after high- and low-pass filters, and raw samples cut into 1,024 slices) and compared with the stored values. That is a small base for the claims about the band levels and the overview scaling, so those are marked as inferred where they are.

### What Open Engine Lib writes when it analyses a track
`Library::apply_analysis` (see [Analysing a track](architecture.md#analysing-a-track)) writes, for a track whose analysis it makes: `beatData` (the layout above: the sample rate and count, the set flag 1, then the same two markers twice: the first at the multiple of 4 before the start of the audio with a negative position, the last at the first beat after its end, the first marker's "beats until next" being the difference of the beat numbers and the rest zeros, and nine zero bytes after), `trackData` (44 bytes, or the form it had, with the sample rate, the sample count and the key; the band levels are kept or zeros), `Track.bpmAnalyzed` and `Track.bpm`, `Track.key`, `Track.isAnalyzed = 1` and `Track.length` when it was empty. The cues and loops are left alone. The overview waveform is written when the track has none, as an approximation (see [Analysing a track](architecture.md#analysing-a-track): 1,024 RMS values of the bands split at 250 Hz and 1.8 kHz, times 1.3, 2.15 and 0.85, and the maxima as the 1025th entry); an overview that is there is kept. The grid has been read back by this program's own decoder, but **not tried in an Engine player or in Engine DJ**.
