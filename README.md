# Open-Engine-Lib
Open Engine Lib for managing your engine dj library on open source software with focus on linux 

## Usage

Open the app and choose **Open library…**, then pick the `Engine Library` folder (or the drive that contains it). You can also pass the path on the command line: `open-engine-lib /path/to/drive`. The playlists and tracks are shown, the track list shows each track's star rating, whether SoundSwitch has lighting for it, and where its file is, and you can drag the dividers in its header to resize the columns, double-click a track to play it (a DJ-style waveform with the beatgrid scrolls past while it plays, and clicking the strip below it jumps within the track), and **Close library** closes it again. The **File** menu has Open, **Reload from disk** (reads the library from the drive again and replaces the working copy; edits that were not synced are kept aside), Exit and **Save as…**, which clones the library to a new place (your music stays where it is) and continues from there. Right-click a track and choose **Edit energy, set position, vocal…** to give it an energy from 1 to 10, a place in a set (warm-up, build, peak, closer) and whether it has vocals; they are kept in the track's comment as `{OEL energy:6@261216}`-style items next to whatever else is there, and shown in columns of their own ("Sync to…" takes them to another library, leaving the rest of its comments alone). **Detect hot cues** sets pads 1 to 6 from the track's structure on its beatgrid: mix in, breakdown 1, mix out, drop 1, breakdown 2 and drop 2 (only those it finds, and only on empty pads; electronic tracks get most of them, songs mostly just the mix-in). **Detect energy and vocals** finds them from the audio with models of Essentia (energy by a fixed formula of loudness, tempo, spectral flux and the models' arousal, aggressiveness, engagement and relaxedness; the models are non-commercial and not included: get them with `scripts/fetch-essentia-models`). Choose **Edit genre…** to change its genre (the genres the library already has are offered to pick from; smart playlists follow, and "Sync to…" can take the genres to another library). The **Save changes…** button in the sidebar shows how the working copy differs from the library on the drive and can write it there (after backing up what it replaces); **Discard changes…** replaces the working copy by the library instead.

**Analysing a track:** right-click a track and choose **Analyse track** to find its beats and key (a progress toast shows how far it is). This writes a beatgrid, tempo and key to the working copy as Engine would, and the **Analysis** and **Analysis origin** columns of the track list show what a track has and who made it. It needs the weights of Beat This!, which the Nix package installs; when building from source run `scripts/fetch-models` once (see [docs/architecture.md](docs/architecture.md#analysing-a-track)). Which columns the list shows is chosen with the **Columns** button.

**Stems:** a track that Engine has separated into stems (the **Stems** column) can be played from them, with a button in the player for each of drums, bass, melody and vocals to turn it off and on. Engine encrypts its stems files and Open Engine Lib does not come with the key: enter it on the Settings page (it is checked against the stems and kept in your profile; the NixOS module's `settings.stems_key` sets it too, in the world-readable Nix store). Playing stems needs `ffmpeg`, which the Nix package brings along. Right-click a track and choose **Generate stems** to separate it into stems yourself (BS-RoFormer, written as Engine's stems file, so the player can use them too). That takes minutes on the CPU; the flake's `cuda` package (`packages.x86_64-linux.cuda`, unfree) does it on an NVIDIA GPU.

The app never works on your library in place: it copies the databases to a cache (`~/.cache/open-engine-lib`) and reads that. Your music files are played where they are. It is split into a UI, a library process and an audio process that talk over gRPC, see [docs/architecture.md](docs/architecture.md).

**AI assistants (MCP):** `open-engine-mcp` is an MCP server that lets Claude or another assistant search your library, build playlists and smart playlists, rate tracks, set genres, set cues and loops, analyse and play tracks, and save the changes to the library when you ask it to. Add it to Claude Code with `claude mcp add open-engine-lib -- /path/to/open-engine-mcp`. It works on a working copy of its own, separate from the app's; see [docs/mcp.md](docs/mcp.md).

## Configuration

Settings (light/dark theme, the English/German UI language, how the waveform is colored (mono, RGB, 3-band stacked or spectrum, also switchable from a menu next to the waveform) and how tall each frequency band is drawn, and whether the last library is reopened at startup, and with it the playlist, song and position) can be changed on the Settings page. They are kept in profiles, as in iron-file: each is a file in `~/.config/open-engine-lib/profiles/` (or one of the system, see below), the Settings page says which one is in use and makes new ones, and a profile can take what it does not set from another (`base_profile = "/path/to/other.toml"`). Settings from before profiles are moved into a profile called Default.

On NixOS the config can be set declaratively with the flake's module:

```nix
imports = [ inputs.open-engine-lib.nixosModules.default ];
programs.open-engine-lib = {
  enable = true;
  settings.theme = "dark";   # "light" | "dark"
  settings.language = "de";  # "en" | "de"; unset follows the system locale
  settings.waveform_colors = "stacked"; # "mono" | "rgb" | "stacked" | "spectrum" (default: stacked)
  settings.waveform_low_mid_hz = 600;   # where the waveform's low band ends, in Hz (default: 600)
  settings.waveform_mid_high_hz = 4000; # where its high band starts, in Hz (default: 4000)
  settings.waveform_gain_low = 1.0;     # how much each waveform band is amplified; a fixed scale, 1.0 = true level
  settings.waveform_gain_mid = 1.0;
  settings.waveform_gain_high = 1.0;
  settings.waveform_delay_ms = 0;   # delay the waveform to line up with the sound, -500 to 500 ms (default: 0)
  settings.reopen_library = true;   # reopen the last library at startup (default: true)
  settings.restore_position = true; # ...and its playlist, song and position, paused (default: true)
  settings.controller_enabled = true; # control the player from a DJ controller connected over USB (default: true)
  settings.stems_key = "…";         # Engine's stems key, 32 hex digits, to play stems (not included; ends up in the Nix store)
};
```

This generates a read-only profile, `/etc/xdg/open-engine-lib/profiles/nixos.toml` (`programs.open-engine-lib.profileName` names it, "NixOS" by default), which is chosen on the Settings page. Users can still change settings in the app; those changes are saved as their own overlay of the profile in `~/.config/open-engine-lib/profiles/`, which the Settings page can throw away again.
