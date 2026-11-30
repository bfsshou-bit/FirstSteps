# Jellyfin Music Player

An interactive Rust terminal player for searching and playing music from a
Jellyfin library.

## Setup

Run the player from the project directory:

```powershell
cargo run
```

Enter your Jellyfin server URL and username when prompted. The password is
masked while you type; Backspace edits it and Escape cancels sign-in. Use HTTPS
when sending credentials over an untrusted network.

## Searching and playback

Choose tracks or playlists, then enter a search term or press Enter to browse.
Use `n` for the next results page, `s` to start another search, or `q` to quit.

- Selecting a track queues the whole library, starting with that track and
  continuing in sorted library order, wrapping around.
- Selecting a playlist plays its audio tracks in playlist order.
- Tracks are downloaded to a temporary file before playback; the file is
  removed automatically afterward.
- The playback screen shows a terminal-width progress bar and up to three
  upcoming tracks with their artists.

### Playback controls

| Key | Action |
| --- | --- |
| Space | Pause or resume |
| `n` | Skip to the next queued track |
| `b` | Go to the previous track if under 10 seconds have elapsed; otherwise replay the current track |
| `s` | Shuffle the remaining queue without interrupting playback |
| `q` or Escape | Stop playback |

The player shows the shuffle control when at least two tracks remain. On the
first queued track, `b` replays the current track.

## Dependency credits

The following direct dependencies are used by the project:

- [anyhow](https://crates.io/crates/anyhow) — error handling.
- [crossterm](https://crates.io/crates/crossterm) — terminal input, controls,
  and rendering.
- [fastrand](https://crates.io/crates/fastrand) — shuffling the playback queue.
- [reqwest](https://crates.io/crates/reqwest) — HTTP requests to Jellyfin.
- [rodio](https://crates.io/crates/rodio) — audio playback and decoding.
- [serde](https://crates.io/crates/serde) — serialization and deserialization.
- [tempfile](https://crates.io/crates/tempfile) — temporary files for audio
  playback.
- [serde_json](https://crates.io/crates/serde_json) — JSON handling in tests
  (development dependency).

Thanks to the maintainers and contributors of these projects. See each linked
crate page for its license and attribution details.
