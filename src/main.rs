use std::io::{self, Seek, SeekFrom, Write};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, queue,
    style::Print,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::blocking::Response;
use rodio::{Decoder, OutputStream, Sink};
use serde::{Deserialize, Serialize};

const PAGE_SIZE: usize = 25;

struct Jellyfin {
    client: Client,
    base_url: Url,
    access_token: String,
    user_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct LoginRequest<'a> {
    username: &'a str,
    pw: &'a str,
}

#[derive(Serialize)]
struct PlaybackInfoRequest {}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LoginResponse {
    access_token: Option<String>,
    user: Option<User>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct User {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ItemsResponse<T> {
    items: Vec<T>,
    #[serde(default)]
    total_record_count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Playlist {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlaybackInfo {
    #[serde(default)]
    media_sources: Vec<MediaSource>,
    error_code: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MediaSource {
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Track {
    id: String,
    name: String,
    #[serde(rename = "Type")]
    item_type: Option<String>,
    #[serde(default)]
    artists: Vec<String>,
    album: Option<String>,
    run_time_ticks: Option<u64>,
}

impl Track {
    fn artist_label(&self) -> String {
        if self.artists.is_empty() {
            "Unknown artist".to_owned()
        } else {
            self.artists.join(", ")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaybackAction {
    Finished,
    Stop,
    Next,
    Replay,
    Previous,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    println!("Jellyfin Music Player\nSign in to your server.");
    let Some(server) = prompt_required("Jellyfin server URL (e.g. http://localhost:8096): ")?
    else {
        return Ok(());
    };
    let Some(username) = prompt_required("Username: ")? else {
        return Ok(());
    };
    let Some(password) = prompt_password_masked()? else {
        return Ok(());
    };
    if password.is_empty() {
        bail!("Password cannot be empty");
    }

    let base_url = Url::parse(&format!("{}/", server.trim_end_matches('/')))
        .context("Server URL must be a valid HTTP or HTTPS URL")?;
    if !matches!(base_url.scheme(), "http" | "https") {
        bail!("JELLYFIN_URL must use HTTP or HTTPS");
    }

    let client = Client::builder()
        .user_agent("FirstSteps-Jellyfin-Music/0.1")
        .build()
        .context("Could not create HTTP client")?;
    let response = client
        .post(base_url.join("Users/AuthenticateByName")?)
        .header("Authorization", authorization_header(None))
        .json(&LoginRequest {
            username: &username,
            pw: &password,
        })
        .send()
        .context("Could not connect to Jellyfin for sign-in")?;
    let login: LoginResponse = ensure_success(response, "Jellyfin sign-in")?
        .json()
        .context("Jellyfin returned an invalid sign-in response")?;
    let access_token = login
        .access_token
        .context("Jellyfin sign-in response did not include an access token")?;
    let user = login
        .user
        .context("Jellyfin sign-in response did not include a user")?;

    let jellyfin = Jellyfin {
        client,
        base_url,
        access_token,
        user_id: user.id,
    };

    println!(
        "Connected to Jellyfin. Search tracks or playlists; leave the search blank to browse."
    );
    'search: loop {
        let Some(mode) = prompt("Search [t]racks or [p]laylists (q to quit): ")? else {
            break;
        };
        if mode.eq_ignore_ascii_case("q") {
            return Ok(());
        }

        let Some(query) = prompt("Search text (press Enter to browse): ")? else {
            return Ok(());
        };
        match mode.to_ascii_lowercase().as_str() {
            "t" | "track" | "tracks" => {
                let mut start_index = 0;
                loop {
                    let response = jellyfin.find_tracks(&query, start_index)?;
                    if response.items.is_empty() {
                        println!("No tracks found.");
                        break;
                    }

                    println!(
                        "\nTracks {}-{} of {}",
                        start_index + 1,
                        start_index + response.items.len(),
                        response.total_record_count
                    );
                    for (index, track) in response.items.iter().enumerate() {
                        println!(
                            "{:>2}. {} — {}{}",
                            index + 1,
                            track.name,
                            track.artist_label(),
                            track
                                .album
                                .as_deref()
                                .map(|album| format!(" ({album})"))
                                .unwrap_or_default()
                        );
                    }

                    let Some(choice) = prompt(
                        "\nTrack number, n for next page, s for new search, or q to quit: ",
                    )?
                    else {
                        return Ok(());
                    };
                    match choice.to_ascii_lowercase().as_str() {
                        "q" => return Ok(()),
                        "s" => continue 'search,
                        "n" => {
                            if start_index + response.items.len() >= response.total_record_count {
                                println!("There are no more tracks.");
                            } else {
                                start_index += response.items.len();
                            }
                        }
                        _ => match choice.parse::<usize>() {
                            Ok(number) if (1..=response.items.len()).contains(&number) => {
                                jellyfin.play_search_selection(&response.items[number - 1])?;
                            }
                            _ => println!("Enter a listed track number, n, s, or q."),
                        },
                    }
                }
            }
            "p" | "playlist" | "playlists" => {
                let mut start_index = 0;
                loop {
                    let response = jellyfin.find_playlists(&query, start_index)?;
                    if response.items.is_empty() {
                        println!("No playlists found.");
                        break;
                    }

                    println!(
                        "\nPlaylists {}-{} of {}",
                        start_index + 1,
                        start_index + response.items.len(),
                        response.total_record_count
                    );
                    for (index, playlist) in response.items.iter().enumerate() {
                        println!("{:>2}. {}", index + 1, playlist.name);
                    }

                    let Some(choice) = prompt(
                        "\nPlaylist number, n for next page, s for new search, or q to quit: ",
                    )?
                    else {
                        return Ok(());
                    };
                    match choice.to_ascii_lowercase().as_str() {
                        "q" => return Ok(()),
                        "s" => continue 'search,
                        "n" => {
                            if start_index + response.items.len() >= response.total_record_count {
                                println!("There are no more playlists.");
                            } else {
                                start_index += response.items.len();
                            }
                        }
                        _ => match choice.parse::<usize>() {
                            Ok(number) if (1..=response.items.len()).contains(&number) => {
                                jellyfin.play_playlist(&response.items[number - 1])?;
                            }
                            _ => println!("Enter a listed playlist number, n, s, or q."),
                        },
                    }
                }
            }
            _ => println!("Enter t for tracks, p for playlists, or q to quit."),
        }
    }

    Ok(())
}

fn ensure_success(response: Response, action: &str) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }

    let body = response
        .text()
        .with_context(|| format!("Could not read {action} error response"))?;
    let detail = if body.trim().is_empty() {
        "empty error response".to_owned()
    } else {
        body
    };
    bail!("{action} returned HTTP {status}: {detail}")
}

fn authorization_header(token: Option<&str>) -> String {
    let client = r#"MediaBrowser Client="FirstSteps", Device="Terminal", DeviceId="FirstSteps-Rust-Music", Version="0.1.0""#;
    match token {
        Some(token) => format!(r#"{client}, Token="{token}""#),
        None => client.to_owned(),
    }
}

impl Jellyfin {
    fn find_tracks(&self, search: &str, start_index: usize) -> Result<ItemsResponse<Track>> {
        self.find_items(search, start_index, "Audio", "track search")
    }

    fn find_playlists(&self, search: &str, start_index: usize) -> Result<ItemsResponse<Playlist>> {
        self.find_items(search, start_index, "Playlist", "playlist search")
    }

    fn all_tracks(&self) -> Result<Vec<Track>> {
        let mut tracks = Vec::new();
        let mut start_index = 0;

        loop {
            let page = self.find_tracks("", start_index)?;
            if page.items.is_empty() {
                break;
            }

            let page_len = page.items.len();
            let total_record_count = page.total_record_count;
            tracks.extend(page.items);
            start_index += page_len;
            if total_record_count > 0 && start_index >= total_record_count {
                break;
            }
        }

        Ok(tracks)
    }

    fn play_search_selection(&self, selected: &Track) -> Result<()> {
        let mut tracks = self.all_tracks()?;
        rotate_tracks_to_selected(&mut tracks, &selected.id)?;
        self.play_queue(tracks, "Library")
    }

    fn find_items<T: for<'de> Deserialize<'de>>(
        &self,
        search: &str,
        start_index: usize,
        item_type: &str,
        action: &str,
    ) -> Result<ItemsResponse<T>> {
        let mut url = self.base_url.join("Items")?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("IncludeItemTypes", item_type)
                .append_pair("Recursive", "true")
                .append_pair("SortBy", "SortName")
                .append_pair("SortOrder", "Ascending")
                .append_pair("Limit", &PAGE_SIZE.to_string())
                .append_pair("StartIndex", &start_index.to_string())
                .append_pair("UserId", &self.user_id);
            if !search.trim().is_empty() {
                query.append_pair("SearchTerm", search.trim());
            }
        }

        let response = self
            .client
            .get(url)
            .header(
                "Authorization",
                authorization_header(Some(&self.access_token)),
            )
            .send()
            .with_context(|| format!("Could not fetch Jellyfin {action} results"))?;
        ensure_success(response, &format!("Jellyfin {action}"))?
            .json()
            .with_context(|| format!("Jellyfin returned an invalid {action} result"))
    }

    fn playlist_tracks(&self, playlist: &Playlist) -> Result<Vec<Track>> {
        let mut tracks = Vec::new();
        let mut start_index = 0;

        loop {
            let mut url = self.base_url.join("Playlists")?;
            url.path_segments_mut()
                .map_err(|_| {
                    anyhow::anyhow!("JELLYFIN_URL cannot be used to build a playlist URL")
                })?
                .push(&playlist.id)
                .push("Items");
            url.query_pairs_mut()
                .append_pair("UserId", &self.user_id)
                .append_pair("StartIndex", &start_index.to_string())
                .append_pair("Limit", &PAGE_SIZE.to_string());

            let response = self
                .client
                .get(url)
                .header(
                    "Authorization",
                    authorization_header(Some(&self.access_token)),
                )
                .send()
                .context("Could not fetch playlist contents from Jellyfin")?;
            let page: ItemsResponse<Track> =
                ensure_success(response, "Jellyfin playlist contents")?
                    .json()
                    .context("Jellyfin returned invalid playlist contents")?;
            if page.items.is_empty() {
                break;
            }

            let page_len = page.items.len();
            tracks.extend(page.items);
            start_index += page_len;
            if start_index >= page.total_record_count {
                break;
            }
        }

        Ok(tracks)
    }

    fn play_playlist(&self, playlist: &Playlist) -> Result<()> {
        let tracks: Vec<_> = self
            .playlist_tracks(playlist)?
            .into_iter()
            .filter(|track| {
                track
                    .item_type
                    .as_deref()
                    .is_none_or(|item_type| item_type.eq_ignore_ascii_case("Audio"))
            })
            .collect();

        self.play_queue(tracks, &format!("Playlist '{}'", playlist.name))
    }

    fn play_queue(&self, mut tracks: Vec<Track>, queue_name: &str) -> Result<()> {
        if tracks.is_empty() {
            println!("{queue_name} has no playable audio tracks.");
            return Ok(());
        }

        println!("{queue_name} queue ({} audio tracks).", tracks.len());
        let mut index = 0;
        while index < tracks.len() {
            let action = {
                let (played, up_next) = tracks.split_at_mut(index + 1);
                self.play(&played[index], Some(up_next), index > 0)?
            };
            match action {
                PlaybackAction::Finished | PlaybackAction::Next => index += 1,
                PlaybackAction::Previous => index = index.saturating_sub(1),
                PlaybackAction::Replay => {}
                PlaybackAction::Stop => break,
            }
        }
        Ok(())
    }

    fn play(
        &self,
        track: &Track,
        up_next: Option<&mut [Track]>,
        has_previous: bool,
    ) -> Result<PlaybackAction> {
        let mut playback_info_url = self.base_url.join("Items")?;
        playback_info_url
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("JELLYFIN_URL cannot be used to build a playback URL"))?
            .push(&track.id)
            .push("PlaybackInfo");
        playback_info_url
            .query_pairs_mut()
            .append_pair("UserId", &self.user_id);

        let response = self
            .client
            .post(playback_info_url)
            .header(
                "Authorization",
                authorization_header(Some(&self.access_token)),
            )
            .json(&PlaybackInfoRequest {})
            .send()
            .context("Could not request playback information from Jellyfin")?;
        let playback_info: PlaybackInfo =
            ensure_success(response, "Jellyfin playback information")?
                .json()
                .context("Jellyfin returned invalid playback information")?;
        let media_source = playback_info
            .media_sources
            .into_iter()
            .next()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Jellyfin reports no playable media source for '{}'{}",
                    track.name,
                    playback_info
                        .error_code
                        .map(|code| format!(" (error code: {code})"))
                        .unwrap_or_default()
                )
            })?;
        let media_source_id = media_source
            .id
            .context("Jellyfin playback information did not include a media source ID")?;

        let mut url = self.base_url.join("Audio")?;
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("JELLYFIN_URL cannot be used to build an audio URL"))?
            .push(&track.id)
            .push("stream");
        url.query_pairs_mut()
            .append_pair("UserId", &self.user_id)
            .append_pair("MediaSourceId", &media_source_id)
            .append_pair("Container", "mp3")
            .append_pair("AudioCodec", "mp3");

        println!("Loading {}...", track.name);
        let response = self
            .client
            .get(url)
            .header(
                "Authorization",
                authorization_header(Some(&self.access_token)),
            )
            .send()
            .context("Could not request the audio stream")?;
        let mut response = ensure_success(response, "Jellyfin audio stream")?;

        let mut audio_file =
            tempfile::tempfile().context("Could not create temporary audio file")?;
        io::copy(&mut response, &mut audio_file).context("Could not download the audio stream")?;
        audio_file
            .seek(SeekFrom::Start(0))
            .context("Could not prepare audio for playback")?;
        let decoder = Decoder::new(audio_file).context("Unsupported or invalid audio format")?;
        let (_stream, stream_handle) =
            OutputStream::try_default().context("Could not open the system audio output")?;
        let sink = Sink::try_new(&stream_handle).context("Could not create audio player")?;
        sink.append(decoder);
        sink.play();
        let artists = track.artist_label();
        println!(
            "Playing: {} — {} [{}]",
            track.name,
            artists,
            track
                .run_time_ticks
                .map(format_duration)
                .unwrap_or_else(|| "duration unknown".to_owned())
        );
        let can_skip = up_next.as_deref().is_some_and(|queue| !queue.is_empty());
        play_with_controls(
            &sink,
            track
                .run_time_ticks
                .map(|ticks| Duration::from_secs(ticks / 10_000_000)),
            &format!("{} — {}", track.name, artists),
            up_next,
            can_skip,
            has_previous,
        )
    }
}

fn play_with_controls(
    sink: &Sink,
    duration: Option<Duration>,
    title: &str,
    mut up_next: Option<&mut [Track]>,
    can_skip: bool,
    has_previous: bool,
) -> Result<PlaybackAction> {
    let screen_guard = AlternateScreenGuard::enter()?;
    let guard = RawModeGuard::enable()?;
    let playback_result = (|| {
        let mut action = PlaybackAction::Finished;
        render_playback_screen(
            title,
            up_next.as_deref(),
            can_skip,
            has_previous,
            sink.get_pos(),
            duration,
            "Playing",
        )?;
        while !sink.empty() {
            render_progress_row(sink.get_pos(), duration, playback_status(sink))?;

            if event::poll(Duration::from_millis(200))
                .context("Could not check for playback controls")?
            {
                match event::read().context("Could not read playback control")? {
                    Event::Resize(_, _) => render_playback_screen(
                        title,
                        up_next.as_deref(),
                        can_skip,
                        has_previous,
                        sink.get_pos(),
                        duration,
                        playback_status(sink),
                    )?,
                    Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                        KeyCode::Char(' ') if sink.is_paused() => sink.play(),
                        KeyCode::Char(' ') => sink.pause(),
                        KeyCode::Char('s' | 'S') => {
                            let shuffled = up_next.as_deref_mut().is_some_and(|queue| {
                                if queue.len() > 1 {
                                    fastrand::shuffle(queue);
                                    true
                                } else {
                                    false
                                }
                            });
                            if shuffled {
                                render_playback_screen(
                                    title,
                                    up_next.as_deref(),
                                    can_skip,
                                    has_previous,
                                    sink.get_pos(),
                                    duration,
                                    playback_status(sink),
                                )?;
                            }
                        }
                        KeyCode::Char('q' | 'Q') | KeyCode::Esc => {
                            sink.stop();
                            action = PlaybackAction::Stop;
                            break;
                        }
                        KeyCode::Char('n' | 'N') if can_skip => {
                            sink.stop();
                            action = PlaybackAction::Next;
                            break;
                        }
                        KeyCode::Char('b' | 'B') => {
                            action = rewind_action(sink.get_pos(), has_previous);
                            sink.stop();
                            break;
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
        let position = match action {
            PlaybackAction::Finished => duration.unwrap_or_else(|| sink.get_pos()),
            _ => sink.get_pos(),
        };
        render_playback_screen(
            title,
            up_next.as_deref(),
            can_skip,
            has_previous,
            position,
            duration,
            match action {
                PlaybackAction::Stop => "Stopped",
                PlaybackAction::Next => "Skipped",
                PlaybackAction::Replay => "Replaying",
                PlaybackAction::Previous => "Previous track",
                PlaybackAction::Finished => "Finished",
            },
        )?;
        Ok(action)
    })();
    let restore_result = guard.restore();
    let screen_restore_result = screen_guard.restore();
    println!();
    io::stdout()
        .flush()
        .context("Could not finish playback controls")?;
    restore_result?;
    screen_restore_result?;
    playback_result
}

fn render_playback_screen(
    title: &str,
    up_next: Option<&[Track]>,
    can_skip: bool,
    has_previous: bool,
    position: Duration,
    duration: Option<Duration>,
    status: &str,
) -> Result<()> {
    let width = usize::from(
        terminal::size()
            .context("Could not determine terminal width")?
            .0,
    );
    let title = format!("Now playing: {title}");
    let title: String = title.chars().take(width.saturating_sub(1)).collect();
    let progress = progress_line(position, duration, status, width);
    let rewind_label = if has_previous {
        "B: previous/replay"
    } else {
        "B: replay"
    };
    let can_shuffle = up_next.is_some_and(|queue| queue.len() > 1);
    let mut control_labels = vec!["Space: pause/resume", rewind_label];
    if can_skip {
        control_labels.push("N: next");
    }
    if can_shuffle {
        control_labels.push("S: shuffle");
    }
    control_labels.push("Q/Esc: stop");
    let controls = control_labels.join(" | ");
    let controls: String = controls.chars().take(width.saturating_sub(1)).collect();
    let mut stdout = io::stdout();
    queue!(
        stdout,
        MoveTo(0, 0),
        Clear(ClearType::All),
        Print(title),
        MoveTo(0, 1),
        Print(progress),
    )
    .context("Could not render playback progress")?;
    queue!(stdout, MoveTo(0, 2), Print(controls)).context("Could not render playback controls")?;
    for (row, line) in (3..).zip(queue_display_lines(up_next, width)) {
        queue!(stdout, MoveTo(0, row), Print(line))
            .context("Could not render the upcoming track queue")?;
    }
    stdout.flush().context("Could not update playback progress")
}

fn queue_display_lines(queue: Option<&[Track]>, width: usize) -> Vec<String> {
    let Some(queue) = queue else {
        return Vec::new();
    };

    let mut lines = vec!["Up next:".to_owned()];
    if queue.is_empty() {
        lines.push("  End of playlist".to_owned());
    } else {
        lines.extend(queue.iter().take(3).enumerate().map(|(index, track)| {
            format!("  {}. {} — {}", index + 1, track.name, track.artist_label())
        }));
    }
    lines
        .into_iter()
        .map(|line| line.chars().take(width.saturating_sub(1)).collect())
        .collect()
}

fn playback_status(sink: &Sink) -> &'static str {
    if sink.is_paused() {
        "Paused"
    } else {
        "Playing"
    }
}

fn rewind_action(position: Duration, has_previous: bool) -> PlaybackAction {
    if has_previous && position < Duration::from_secs(10) {
        PlaybackAction::Previous
    } else {
        PlaybackAction::Replay
    }
}

fn render_progress_row(position: Duration, duration: Option<Duration>, status: &str) -> Result<()> {
    let width = usize::from(
        terminal::size()
            .context("Could not determine terminal width")?
            .0,
    );
    let progress = progress_line(position, duration, status, width);
    let mut stdout = io::stdout();
    queue!(
        stdout,
        MoveTo(0, 1),
        Clear(ClearType::CurrentLine),
        Print(progress)
    )
    .context("Could not render playback progress")?;
    stdout.flush().context("Could not update playback progress")
}

fn progress_line(
    position: Duration,
    duration: Option<Duration>,
    status: &str,
    terminal_width: usize,
) -> String {
    let available_width = terminal_width.saturating_sub(1);
    let time = match duration.filter(|duration| !duration.is_zero()) {
        Some(duration) => format!(
            "{} / {}",
            format_clock(position.min(duration)),
            format_clock(duration)
        ),
        None => format!("{} / --:--", format_clock(position)),
    };
    let full_suffix = format!(" {time} [{status}]");
    let short_status = match status {
        "Playing" => ">",
        "Paused" => "||",
        "Stopped" => "x",
        "Finished" => "Done",
        _ => status,
    };
    let short_suffix = format!(" {time} {short_status}");
    let suffix = if available_width >= full_suffix.len() + 2 {
        full_suffix
    } else {
        short_suffix
    };
    if available_width < suffix.len() + 2 {
        let minimal_suffix = format!(" {} {}", format_clock(position), short_status);
        if available_width < minimal_suffix.len() + 2 {
            return minimal_suffix.chars().take(available_width).collect();
        }
        return progress_line_with_suffix(position, duration, &minimal_suffix, available_width);
    }

    progress_line_with_suffix(position, duration, &suffix, available_width)
}

fn progress_line_with_suffix(
    position: Duration,
    duration: Option<Duration>,
    suffix: &str,
    available_width: usize,
) -> String {
    let bar_width = available_width - suffix.len();
    let inner_width = bar_width - 2;
    let filled = duration
        .filter(|duration| !duration.is_zero())
        .map(|duration| {
            ((position.min(duration).as_secs_f64() / duration.as_secs_f64()) * inner_width as f64)
                .floor() as usize
        })
        .unwrap_or(0)
        .min(inner_width);

    format!(
        "<{}{}>{suffix}",
        "=".repeat(filled),
        "-".repeat(inner_width - filled)
    )
}

fn format_clock(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn prompt(message: &str) -> Result<Option<String>> {
    print!("{message}");
    io::stdout().flush().context("Could not write prompt")?;
    let mut input = String::new();
    let bytes_read = io::stdin()
        .read_line(&mut input)
        .context("Could not read input")?;
    Ok((bytes_read != 0).then(|| input.trim().to_owned()))
}

fn prompt_required(message: &str) -> Result<Option<String>> {
    loop {
        let Some(value) = prompt(message)? else {
            return Ok(None);
        };
        if !value.trim().is_empty() {
            return Ok(Some(value.trim().to_owned()));
        }
        println!("This field cannot be empty.");
    }
}

fn prompt_password_masked() -> Result<Option<String>> {
    print!("Password: ");
    io::stdout()
        .flush()
        .context("Could not write password prompt")?;
    let guard = RawModeGuard::enable()?;
    let password = read_password_chars();
    let restore_result = guard.restore();
    println!();
    io::stdout()
        .flush()
        .context("Could not finish password prompt")?;
    restore_result?;
    password.context("Could not read password")
}

fn read_password_chars() -> Result<Option<String>> {
    let mut password = String::new();
    loop {
        let Event::Key(key) = event::read().context("Could not read password input")? else {
            continue;
        };
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            continue;
        }

        match key.code {
            KeyCode::Enter => return Ok(Some(password)),
            KeyCode::Esc => return Ok(None),
            KeyCode::Backspace => {
                if password.pop().is_some() {
                    print!("\x08 \x08");
                    io::stdout()
                        .flush()
                        .context("Could not update password mask")?;
                }
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Ok(None);
            }
            KeyCode::Char(character) if !character.is_control() => {
                password.push(character);
                print!("*");
                io::stdout()
                    .flush()
                    .context("Could not update password mask")?;
            }
            _ => {}
        }
    }
}

struct RawModeGuard {
    active: bool,
}

struct AlternateScreenGuard {
    active: bool,
}

impl AlternateScreenGuard {
    fn enter() -> Result<Self> {
        execute!(io::stdout(), EnterAlternateScreen, Hide)
            .context("Could not open playback display")?;
        Ok(Self { active: true })
    }

    fn restore(mut self) -> Result<()> {
        execute!(io::stdout(), Show, LeaveAlternateScreen)
            .context("Could not restore terminal display")?;
        self.active = false;
        Ok(())
    }
}

impl Drop for AlternateScreenGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = execute!(io::stdout(), Show, LeaveAlternateScreen);
        }
    }
}

impl RawModeGuard {
    fn enable() -> Result<Self> {
        crossterm::terminal::enable_raw_mode()
            .context("Could not enable interactive input mode")?;
        Ok(Self { active: true })
    }

    fn restore(mut self) -> Result<()> {
        crossterm::terminal::disable_raw_mode().context("Could not restore terminal input mode")?;
        self.active = false;
        Ok(())
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }
}

fn format_duration(ticks: u64) -> String {
    let total_seconds = ticks / 10_000_000;
    format!("{}:{:02}", total_seconds / 60, total_seconds % 60)
}

fn rotate_tracks_to_selected(tracks: &mut [Track], selected_track_id: &str) -> Result<()> {
    let selected_index = tracks
        .iter()
        .position(|track| track.id == selected_track_id)
        .ok_or_else(|| anyhow::anyhow!("Selected track was not found in the library."))?;
    tracks.rotate_left(selected_index);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        ItemsResponse, LoginRequest, PlaybackAction, PlaybackInfoRequest, Playlist, Track,
        authorization_header, format_duration, progress_line, queue_display_lines, rewind_action,
        rotate_tracks_to_selected,
    };
    use reqwest::Url;
    use std::time::Duration;

    #[test]
    fn formats_track_duration_from_jellyfin_ticks() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(65 * 10_000_000), "1:05");
    }

    #[test]
    fn serializes_login_fields_for_jellyfin() {
        let request = LoginRequest {
            username: "listener",
            pw: "secret",
        };
        let json = serde_json::to_value(request).unwrap();
        assert_eq!(json["Username"], "listener");
        assert_eq!(json["Pw"], "secret");
    }

    #[test]
    fn includes_access_token_in_authorization_header() {
        assert_eq!(
            authorization_header(Some("token-value")),
            r#"MediaBrowser Client="FirstSteps", Device="Terminal", DeviceId="FirstSteps-Rust-Music", Version="0.1.0", Token="token-value""#
        );
    }

    #[test]
    fn serializes_empty_playback_info_request_as_an_object() {
        assert_eq!(
            serde_json::to_value(PlaybackInfoRequest {}).unwrap(),
            serde_json::json!({})
        );
    }

    #[test]
    fn deserializes_playlist_search_results_and_audio_items() {
        let playlists: ItemsResponse<Playlist> = serde_json::from_value(serde_json::json!({
            "Items": [{"Id": "playlist-id", "Name": "Favorites"}],
            "TotalRecordCount": 1
        }))
        .unwrap();
        let track: Track = serde_json::from_value(serde_json::json!({
            "Id": "track-id",
            "Name": "Song",
            "Type": "Audio"
        }))
        .unwrap();

        assert_eq!(playlists.items[0].id, "playlist-id");
        assert_eq!(playlists.items[0].name, "Favorites");
        assert_eq!(track.item_type.as_deref(), Some("Audio"));
    }

    #[test]
    fn rewind_selects_previous_track_only_before_ten_seconds() {
        assert_eq!(
            rewind_action(Duration::from_millis(9_999), true),
            PlaybackAction::Previous
        );
        assert_eq!(
            rewind_action(Duration::from_secs(10), true),
            PlaybackAction::Replay
        );
        assert_eq!(
            rewind_action(Duration::from_secs(3), false),
            PlaybackAction::Replay
        );
    }

    #[test]
    fn playback_queue_shows_at_most_three_upcoming_tracks() {
        let tracks: Vec<Track> = serde_json::from_value(serde_json::json!([
            {"Id": "1", "Name": "First", "Artists": ["Artist One"]},
            {"Id": "2", "Name": "Second"},
            {"Id": "3", "Name": "Third", "Artists": ["Artist Three"]},
            {"Id": "4", "Name": "Fourth"}
        ]))
        .unwrap();

        assert_eq!(
            queue_display_lines(Some(&tracks), 40),
            [
                "Up next:",
                "  1. First — Artist One",
                "  2. Second — Unknown artist",
                "  3. Third — Artist Three"
            ]
        );
        assert_eq!(
            queue_display_lines(Some(&[]), 40),
            ["Up next:", "  End of playlist"]
        );
    }

    #[test]
    fn library_queue_starts_with_selected_track_and_wraps() {
        let mut tracks: Vec<Track> = serde_json::from_value(serde_json::json!([
            {"Id": "a", "Name": "Alpha"},
            {"Id": "b", "Name": "Bravo"},
            {"Id": "c", "Name": "Charlie"}
        ]))
        .unwrap();
        let selected = Track {
            id: "b".to_owned(),
            name: "Bravo".to_owned(),
            item_type: Some("Audio".to_owned()),
            artists: Vec::new(),
            album: None,
            run_time_ticks: None,
        };

        rotate_tracks_to_selected(&mut tracks, &selected.id).unwrap();

        assert_eq!(
            tracks
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            ["b", "c", "a"]
        );
    }

    #[test]
    fn builds_playback_info_url_without_extra_path_segments() {
        let base_url = Url::parse("http://jellyfin.local:8096/").unwrap();
        let mut url = base_url.join("Items").unwrap();
        url.path_segments_mut()
            .unwrap()
            .push("1234567890abcdef1234567890abcdef")
            .push("PlaybackInfo");

        assert_eq!(
            url.as_str(),
            "http://jellyfin.local:8096/Items/1234567890abcdef1234567890abcdef/PlaybackInfo"
        );
    }

    #[test]
    fn builds_audio_stream_url_without_extra_path_segments() {
        let base_url = Url::parse("http://jellyfin.local:8096/").unwrap();
        let mut url = base_url.join("Audio").unwrap();
        url.path_segments_mut()
            .unwrap()
            .push("1234567890abcdef1234567890abcdef")
            .push("stream");

        assert_eq!(
            url.as_str(),
            "http://jellyfin.local:8096/Audio/1234567890abcdef1234567890abcdef/stream"
        );
    }

    #[test]
    fn progress_line_fills_terminal_width_and_shows_elapsed_time() {
        let line = progress_line(
            Duration::from_secs(30),
            Some(Duration::from_secs(60)),
            "Playing",
            50,
        );
        let half_bar = format!("<{}{}>", "=".repeat(12), "-".repeat(13));

        assert_eq!(line.chars().count(), 49);
        assert!(line.starts_with(&half_bar));
        assert!(line.ends_with(" 0:30 / 1:00 [Playing]"));
    }

    #[test]
    fn progress_line_handles_unknown_duration_and_paused_state() {
        let line = progress_line(Duration::from_secs(12), None, "Paused", 40);

        assert_eq!(line.chars().count(), 39);
        assert!(line.ends_with(" 0:12 / --:-- [Paused]"));
    }

    #[test]
    fn progress_line_compacts_labels_to_fit_narrow_terminal() {
        let line = progress_line(
            Duration::from_secs(30),
            Some(Duration::from_secs(60)),
            "Playing",
            20,
        );

        assert_eq!(line.chars().count(), 19);
        assert!(line.ends_with(" 0:30 / 1:00 >"));
    }
}
