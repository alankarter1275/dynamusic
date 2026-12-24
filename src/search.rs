use crate::mpd_client::{
    album_key, escape_mpd_arg, fallback_title, is_current_gen, CmdError, MpdEndpoint, RawMpdConn,
};
use crate::queue::TrackData;
use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::time::Duration;

const EMPTY_BROWSE_LIMIT: usize = 30;
const SEARCH_LIMIT: usize = 40;
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(120);
const MASTER_LIBRARY_TITLE: &str = "󱍙 Master Library (All Songs)";
const MASTER_LIBRARY_SUBTITLE: &str = "Entire Music Collection";
const MASTER_LIBRARY_URI: &str = "master";
const SAVED_PLAYLIST_SUBTITLE: &str = "Saved Playlist";
const SAVED_PLAYLIST_URI: &str = "playlist";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchScope {
    Any,
    Playlist,
    Artist,
    Album,
    Title,
}

impl SearchScope {
    pub fn from_tag(tag: &str) -> Self {
        match tag.trim().to_ascii_lowercase().as_str() {
            "playlist" => Self::Playlist,
            "artist" => Self::Artist,
            "album" => Self::Album,
            "title" => Self::Title,
            _ => Self::Any,
        }
    }

    pub fn as_tag(&self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Playlist => "playlist",
            Self::Artist => "artist",
            Self::Album => "album",
            Self::Title => "title",
        }
    }
}

pub fn build_mpd_search_cmd(scope: SearchScope, query: &str, limit: usize) -> String {
    let trimmed = query.trim();
    if scope == SearchScope::Playlist {
        return "lsplaylists".to_string();
    }
    if trimmed.is_empty() {
        return match scope {
            SearchScope::Artist => "list artist".to_string(),
            SearchScope::Album => "list album group albumartist".to_string(),
            _ => format!("search {} \"\" window 0:{limit}", scope.as_tag()),
        };
    }
    format!(
        "search {} \"{}\" window 0:{limit}",
        scope.as_tag(),
        escape_mpd_arg(trimmed)
    )
}

struct PendingTrack {
    file_uri: String,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    album_artist: Option<String>,
    duration: String,
}

impl PendingTrack {
    fn new(file_uri: &str) -> Self {
        Self {
            file_uri: file_uri.to_string(),
            title: None,
            artist: None,
            album: None,
            album_artist: None,
            duration: "0:00".to_string(),
        }
    }
}

fn format_duration(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn sort_albums(albums: &mut [TrackData]) {
    albums.sort_by(|a, b| {
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then_with(|| {
                a.album_artist
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .cmp(&b.album_artist.as_deref().unwrap_or("").to_lowercase())
            })
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.album_artist.cmp(&b.album_artist))
    });
}

fn flush_track(
    track: PendingTrack,
    scope: SearchScope,
    results: &mut Vec<TrackData>,
    album_map: &mut HashMap<(String, String), TrackData>,
) {
    let title = track
        .title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| fallback_title(&track.file_uri));
    let artist = track
        .artist
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| "Unknown Artist".to_string());
    let album_artist = track.album_artist.filter(|a| !a.is_empty());

    if scope == SearchScope::Album {
        let Some(album_name) = track.album.filter(|a| !a.is_empty()) else {
            return;
        };
        let key = album_key(&album_name, album_artist.as_deref());
        let entry = album_map.entry(key).or_insert_with(|| TrackData {
            title: album_name.clone(),
            artist: album_artist.clone().unwrap_or(artist),
            duration: String::new(),
            file_uri: String::new(),
            is_playing: false,
            queue_pos: None,
            track_count: Some(0),
            album: Some(album_name),
            album_artist,
        });
        entry.track_count = Some(entry.track_count.unwrap_or(0) + 1);
    } else {
        results.push(TrackData {
            title,
            artist,
            duration: track.duration,
            file_uri: track.file_uri,
            is_playing: false,
            queue_pos: None,
            track_count: None,
            album: track.album,
            album_artist,
        });
    }
}

fn parse_playlist_response(lines: &[String], query: &str) -> Vec<TrackData> {
    let mut playlists = Vec::new();
    for line in lines {
        if line == "OK" || line.starts_with("ACK ") {
            break;
        }
        if let Some(name) = line.strip_prefix("playlist: ") {
            if !name.is_empty() {
                playlists.push(TrackData {
                    title: name.to_string(),
                    // Keep artist empty during fuzzy matching so queries never match the subtitle.
                    artist: String::new(),
                    duration: String::new(),
                    file_uri: SAVED_PLAYLIST_URI.to_string(),
                    is_playing: false,
                    queue_pos: None,
                    track_count: None,
                    album: None,
                    album_artist: None,
                });
            }
        }
    }

    let mut ranked = rank_fuzzy(playlists, query);
    for item in &mut ranked {
        item.artist = SAVED_PLAYLIST_SUBTITLE.to_string();
    }

    let mut out = Vec::with_capacity(ranked.len() + 1);
    out.push(TrackData {
        title: MASTER_LIBRARY_TITLE.to_string(),
        artist: MASTER_LIBRARY_SUBTITLE.to_string(),
        duration: String::new(),
        file_uri: MASTER_LIBRARY_URI.to_string(),
        is_playing: false,
        queue_pos: None,
        track_count: None,
        album: None,
        album_artist: None,
    });
    out.extend(ranked);
    out
}

fn parse_artist_list(lines: &[String]) -> Vec<TrackData> {
    let mut seen = HashSet::new();
    let mut artists = Vec::new();
    for line in lines {
        if line == "OK" || line.starts_with("ACK ") {
            break;
        }
        if let Some(name) = line.strip_prefix("Artist: ") {
            if !name.is_empty() && seen.insert(name.to_string()) {
                artists.push(TrackData {
                    title: name.to_string(),
                    artist: "Artist".to_string(),
                    duration: String::new(),
                    file_uri: name.to_string(),
                    is_playing: false,
                    queue_pos: None,
                    track_count: None,
                    album: None,
                    album_artist: None,
                });
            }
        }
    }
    artists.sort_by(|a, b| {
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then_with(|| a.title.cmp(&b.title))
    });
    artists
}

fn insert_listed_album(
    album_map: &mut HashMap<(String, String), TrackData>,
    album: String,
    album_artist: Option<String>,
) {
    if album.is_empty() {
        return;
    }
    let normalized_artist = album_artist.filter(|a| !a.is_empty());
    let key = album_key(&album, normalized_artist.as_deref());
    album_map.entry(key).or_insert_with(|| TrackData {
        title: album.clone(),
        artist: normalized_artist
            .clone()
            .unwrap_or_else(|| "Unknown Artist".to_string()),
        duration: String::new(),
        file_uri: String::new(),
        is_playing: false,
        queue_pos: None,
        track_count: None,
        album: Some(album),
        album_artist: normalized_artist,
    });
}

fn parse_album_list(lines: &[String]) -> Vec<TrackData> {
    let mut album_map: HashMap<(String, String), TrackData> = HashMap::new();
    // MPD's `list album group albumartist` emits AlbumArtist before Album(s),
    // while some callers/mocks may emit Album before AlbumArtist.
    let mut artist_first: Option<bool> = None;
    let mut current_artist: Option<String> = None;
    let mut pending_album: Option<String> = None;

    for line in lines {
        if line == "OK" || line.starts_with("ACK ") {
            break;
        }
        if let Some(val) = line.strip_prefix("AlbumArtist: ") {
            let _ = artist_first.get_or_insert(true);
            current_artist = (!val.is_empty()).then(|| val.to_string());
        } else if let Some(val) = line.strip_prefix("Album: ") {
            let mode_artist_first = *artist_first.get_or_insert(false);
            if mode_artist_first {
                insert_listed_album(&mut album_map, val.to_string(), current_artist.clone());
            } else {
                if let Some(prev_album) = pending_album.take() {
                    insert_listed_album(&mut album_map, prev_album, current_artist.take());
                }
                pending_album = Some(val.to_string());
                current_artist = None;
            }
        }
    }

    if let Some(last_album) = pending_album.take() {
        insert_listed_album(&mut album_map, last_album, current_artist.take());
    }

    let mut albums: Vec<TrackData> = album_map.into_values().collect();
    sort_albums(&mut albums);
    albums
}

pub fn parse_track_response(lines: &[String], scope: SearchScope, query: &str) -> Vec<TrackData> {
    if scope == SearchScope::Playlist {
        return parse_playlist_response(lines, query);
    }

    let has_file_entries = lines.iter().any(|l| l.starts_with("file: "));
    if !has_file_entries {
        return match scope {
            SearchScope::Artist => parse_artist_list(lines),
            SearchScope::Album => parse_album_list(lines),
            _ => Vec::new(),
        };
    }

    let mut results = Vec::new();
    let mut album_map: HashMap<(String, String), TrackData> = HashMap::new();
    let mut current: Option<PendingTrack> = None;

    for line in lines {
        if line == "OK" || line.starts_with("ACK ") {
            if let Some(track) = current.take() {
                flush_track(track, scope, &mut results, &mut album_map);
            }
            break;
        }

        if let Some(file_uri) = line.strip_prefix("file: ") {
            if let Some(track) = current.take() {
                flush_track(track, scope, &mut results, &mut album_map);
            }
            current = Some(PendingTrack::new(file_uri));
        } else if let Some(track) = current.as_mut() {
            if let Some(val) = line.strip_prefix("Title: ") {
                track.title = Some(val.to_string());
            } else if let Some(val) = line.strip_prefix("Artist: ") {
                track.artist = Some(val.to_string());
            } else if let Some(val) = line.strip_prefix("AlbumArtist: ") {
                track.album_artist = (!val.is_empty()).then(|| val.to_string());
            } else if let Some(val) = line.strip_prefix("Album: ") {
                track.album = (!val.is_empty()).then(|| val.to_string());
            } else if let Some(val) = line.strip_prefix("Time: ") {
                if let Ok(secs) = val.parse::<u64>() {
                    track.duration = format_duration(secs);
                }
            }
        }
    }

    if let Some(track) = current.take() {
        flush_track(track, scope, &mut results, &mut album_map);
    }

    if scope == SearchScope::Album {
        let mut albums: Vec<TrackData> = album_map.into_values().collect();
        sort_albums(&mut albums);
        albums
    } else {
        results
    }
}

fn best_metadata_score(matcher: &SkimMatcherV2, item: &TrackData, needle: &str) -> Option<i64> {
    [
        Some(item.title.as_str()),
        Some(item.artist.as_str()),
        item.album.as_deref(),
        item.album_artist.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(|field| matcher.fuzzy_match(field, needle))
    .max()
}

pub fn rank_fuzzy(items: Vec<TrackData>, query: &str) -> Vec<TrackData> {
    let needle = query.trim();
    if needle.is_empty() {
        return items;
    }

    let matcher = SkimMatcherV2::default();
    let mut scored: Vec<(i64, usize, TrackData)> = items
        .into_iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let best = best_metadata_score(&matcher, &item, needle)?;
            Some((best, idx, item))
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, item)| item).collect()
}

fn rank_fuzzy_preserving(items: Vec<TrackData>, query: &str) -> Vec<TrackData> {
    let needle = query.trim();
    if needle.is_empty() {
        return items;
    }

    let matcher = SkimMatcherV2::default();
    let mut matched: Vec<(u8, i64, usize, TrackData)> = Vec::new();
    let mut unmatched: Vec<TrackData> = Vec::new();

    for (idx, item) in items.into_iter().enumerate() {
        if let Some(score) = best_metadata_score(&matcher, &item, needle) {
            matched.push((2, score, idx, item));
        } else if let Some(score) = matcher.fuzzy_match(&item.file_uri, needle) {
            matched.push((1, score, idx, item));
        } else {
            unmatched.push(item);
        }
    }

    matched.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    let mut out: Vec<TrackData> = matched.into_iter().map(|(_, _, _, item)| item).collect();
    out.extend(unmatched);
    out
}

fn execute_search_cmd(
    conn_opt: &mut Option<RawMpdConn>,
    ep: &MpdEndpoint,
    cmd: &str,
) -> Result<Vec<String>, String> {
    if conn_opt.is_none() {
        *conn_opt = Some(RawMpdConn::connect(ep)?);
    }

    let first_attempt = match conn_opt.as_mut() {
        Some(conn) => conn.send_cmd_lines(cmd),
        None => return Err("MPD search connection unavailable".to_string()),
    };

    match first_attempt {
        Ok(lines) => Ok(lines),
        Err(CmdError::Ack(ack)) => Err(ack),
        Err(CmdError::Io(_)) => {
            *conn_opt = None;
            let mut conn = RawMpdConn::connect(ep)?;
            let res = conn.send_cmd_lines(cmd);
            match res {
                Ok(lines) => {
                    *conn_opt = Some(conn);
                    Ok(lines)
                }
                Err(CmdError::Ack(ack)) => {
                    *conn_opt = Some(conn);
                    Err(ack)
                }
                Err(CmdError::Io(err)) => Err(err),
            }
        }
    }
}

pub fn start_search_worker(
    ep: MpdEndpoint,
    rx: async_channel::Receiver<(usize, SearchScope, String)>,
    gen: Arc<AtomicUsize>,
    res_tx: async_channel::Sender<(usize, Vec<TrackData>)>,
) {
    let spawn_result = std::thread::Builder::new()
        .name("dynamusic-search".to_string())
        .spawn(move || {
            let mut conn_opt: Option<RawMpdConn> = None;

            while let Ok((mut my_gen, mut scope, mut query)) = rx.recv_blocking() {
                std::thread::sleep(SEARCH_DEBOUNCE);
                while let Ok((g, s, q)) = rx.try_recv() {
                    my_gen = g;
                    scope = s;
                    query = q;
                }

                if !is_current_gen(&gen, my_gen) {
                    continue;
                }

                let limit = if query.trim().is_empty() {
                    EMPTY_BROWSE_LIMIT
                } else {
                    SEARCH_LIMIT
                };
                let cmd = build_mpd_search_cmd(scope, &query, limit);

                let results = match execute_search_cmd(&mut conn_opt, &ep, &cmd) {
                    Ok(lines) => {
                        let parsed = parse_track_response(&lines, scope, &query);
                        if scope == SearchScope::Playlist {
                            parsed
                        } else {
                            rank_fuzzy_preserving(parsed, &query)
                        }
                    }
                    Err(err) => {
                        eprintln!("dynamusic: MPD search failed ({cmd}): {err}");
                        Vec::new()
                    }
                };

                if !is_current_gen(&gen, my_gen) {
                    continue;
                }

                if res_tx.send_blocking((my_gen, results)).is_err() {
                    break;
                }
            }
        });

    if let Err(err) = spawn_result {
        eprintln!("dynamusic: failed to spawn search worker thread: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;

    #[test]
    fn test_build_mpd_search_cmd_pages_and_escapes() {
        assert_eq!(build_mpd_search_cmd(SearchScope::Artist, "", 30), "list artist");
        assert_eq!(
            build_mpd_search_cmd(SearchScope::Album, "", 30),
            "list album group albumartist"
        );
        assert!(
            build_mpd_search_cmd(SearchScope::Title, r#"foo"bar\n"#, 40).contains(r#"foo\"bar\\n"#)
        );
        assert!(build_mpd_search_cmd(SearchScope::Any, "rock", 40).contains("window 0:40"));
    }

    #[test]
    fn test_parse_track_response_groups_same_album_by_artist() {
        let lines: Vec<String> = [
            "file: a/1.flac", "Title: One", "Artist: A", "AlbumArtist: A", "Album: Hits", "Time: 180",
            "file: b/1.flac", "Title: Two", "Artist: B", "AlbumArtist: B", "Album: Hits", "Time: 200",
            "file: a/2.flac", "Title: Three", "Artist: A", "AlbumArtist: A", "Album: Hits", "Time: 150",
            "OK",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let res = parse_track_response(&lines, SearchScope::Album, "");
        assert_eq!(res.len(), 2);
        let a = res.iter().find(|t| t.album_artist.as_deref() == Some("A")).unwrap();
        assert_eq!(a.track_count, Some(2));
    }

    #[test]
    fn test_rank_fuzzy_matches_non_contiguous_chars() {
        let mk = |title: &str| TrackData {
            title: title.into(),
            artist: "Art".into(),
            duration: "3:00".into(),
            file_uri: title.into(),
            is_playing: false,
            queue_pos: None,
            track_count: None,
            album: None,
            album_artist: None,
        };
        let ranked = rank_fuzzy(vec![mk("Completely Different"), mk("Bohemian Rhapsody")], "bhmsd");
        assert_eq!(ranked[0].title, "Bohemian Rhapsody");
    }

    #[test]
    fn test_empty_artist_list_parses_names() {
        let lines = vec![
            "Artist: Radiohead".to_string(),
            "Artist: Portishead".to_string(),
            "OK".to_string(),
        ];
        let res = parse_track_response(&lines, SearchScope::Artist, "");
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].title, "Portishead"); // sorted
    }

    #[test]
    fn test_search_scope_roundtrip_and_default() {
        for (tag, expected) in [
            ("any", SearchScope::Any),
            ("playlist", SearchScope::Playlist),
            ("artist", SearchScope::Artist),
            ("album", SearchScope::Album),
            ("title", SearchScope::Title),
            ("  ALBUM  ", SearchScope::Album),
            ("unknown", SearchScope::Any),
        ] {
            assert_eq!(SearchScope::from_tag(tag), expected);
        }
        assert_eq!(SearchScope::Any.as_tag(), "any");
        assert_eq!(SearchScope::Playlist.as_tag(), "playlist");
        assert_eq!(SearchScope::Artist.as_tag(), "artist");
        assert_eq!(SearchScope::Album.as_tag(), "album");
        assert_eq!(SearchScope::Title.as_tag(), "title");
    }

    #[test]
    fn test_playlist_scope_lists_master_first_and_fuzzy_filters_by_name() {
        let lines: Vec<String> = [
            "playlist: Chill Vibes",
            "playlist: Late Night Jazz",
            "playlist: Workout Mix",
            "OK",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        let all = parse_track_response(&lines, SearchScope::Playlist, "");
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].file_uri, "master");
        assert!(all[0].title.contains("Master Library (All Songs)"));

        // Must match playlist name, not the synthetic "Saved Playlist" subtitle.
        let no_subtitle_match = parse_track_response(&lines, SearchScope::Playlist, "saved");
        assert_eq!(no_subtitle_match.len(), 1);
        assert_eq!(no_subtitle_match[0].file_uri, "master");

        let filtered = parse_track_response(&lines, SearchScope::Playlist, "ltjz");
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].file_uri, "master");
        assert_eq!(filtered[1].title, "Late Night Jazz");
        assert_eq!(filtered[1].artist, "Saved Playlist");
    }

    #[test]
    fn test_parse_list_album_group_albumartist_both_orders() {
        let mpd_order: Vec<String> = [
            "AlbumArtist: Artist A",
            "Album: Hits",
            "Album: B-Sides",
            "AlbumArtist: Artist B",
            "Album: Hits",
            "OK",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let res = parse_track_response(&mpd_order, SearchScope::Album, "");
        assert_eq!(res.len(), 3);
        assert_eq!(res[0].title, "B-Sides");
        assert_eq!(res[0].album_artist.as_deref(), Some("Artist A"));
        assert_eq!(res[1].title, "Hits");
        assert_eq!(res[1].album_artist.as_deref(), Some("Artist A"));
        assert_eq!(res[2].title, "Hits");
        assert_eq!(res[2].album_artist.as_deref(), Some("Artist B"));

        let album_first: Vec<String> = [
            "Album: Hits",
            "AlbumArtist: Artist A",
            "Album: Hits",
            "AlbumArtist: Artist B",
            "OK",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let res2 = parse_track_response(&album_first, SearchScope::Album, "");
        assert_eq!(res2.len(), 2);
        assert!(res2.iter().any(|t| t.album_artist.as_deref() == Some("Artist A")));
        assert!(res2.iter().any(|t| t.album_artist.as_deref() == Some("Artist B")));
    }

    #[test]
    fn test_rank_fuzzy_preserves_order_when_query_empty() {
        let mk = |title: &str| TrackData {
            title: title.into(),
            artist: "Art".into(),
            duration: "3:00".into(),
            file_uri: title.into(),
            is_playing: false,
            queue_pos: None,
            track_count: None,
            album: None,
            album_artist: None,
        };
        let ranked = rank_fuzzy(vec![mk("Zebra"), mk("Alpha")], "   ");
        assert_eq!(ranked[0].title, "Zebra");
        assert_eq!(ranked[1].title, "Alpha");
    }

    #[test]
    fn test_search_worker_drops_stale_generation_results() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (started_tx, started_rx) = async_channel::bounded::<()>(1);

        let srv = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.write_all(b"OK MPD 0.23.5\n").unwrap();
            stream.flush().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let cmd = line.trim_end_matches(['\r', '\n']);
                let reply = if cmd.contains("\"slow\"") {
                    let _ = started_tx.send_blocking(());
                    std::thread::sleep(Duration::from_millis(200));
                    "file: slow.flac\nTitle: Slow Song\nArtist: Old\nTime: 100\nOK\n"
                } else {
                    "file: fast.flac\nTitle: Fast Song\nArtist: New\nTime: 200\nOK\n"
                };
                reader.get_mut().write_all(reply.as_bytes()).unwrap();
                reader.get_mut().flush().unwrap();
            }
        });

        let ep = MpdEndpoint {
            address: addr.to_string(),
            is_unix: false,
            password: None,
        };
        let gen = Arc::new(AtomicUsize::new(1));
        let (req_tx, req_rx) = async_channel::unbounded();
        let (res_tx, res_rx) = async_channel::unbounded();

        start_search_worker(ep, req_rx, Arc::clone(&gen), res_tx);

        req_tx
            .send_blocking((1, SearchScope::Title, "slow".to_string()))
            .unwrap();
        // Wait until the slow request is actually in flight on the mock MPD socket.
        started_rx
            .recv_blocking()
            .expect("mock MPD should receive slow query");

        // Advance generation and enqueue newer query while slow query is still running.
        gen.store(2, Ordering::SeqCst);
        req_tx
            .send_blocking((2, SearchScope::Title, "fast".to_string()))
            .unwrap();
        drop(req_tx);

        let mut received = Vec::new();
        while let Ok(item) = res_rx.recv_blocking() {
            received.push(item);
        }
        srv.join().unwrap();

        assert_eq!(received.len(), 1);
        assert_eq!(received[0].0, 2);
        assert_eq!(received[0].1.len(), 1);
        assert_eq!(received[0].1[0].title, "Fast Song");
    }

    #[test]
    fn test_search_worker_any_scope_preserves_other_tag_matches_and_ranks_title_first() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let srv = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.write_all(b"OK MPD 0.23.5\n").unwrap();
            stream.flush().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() > 0 {
                let reply = concat!(
                    "file: misc/01.flac\nTitle: Nightfall\nArtist: Band\nAlbum: Echoes\nDate: 1999\nTime: 210\n",
                    "file: archive/1999/02.flac\nTitle: B-Side\nArtist: Other\nAlbum: Vault\nTime: 180\n",
                    "file: pop/03.flac\nTitle: 1999\nArtist: Prince\nAlbum: Hits\nTime: 240\n",
                    "OK\n",
                );
                reader.get_mut().write_all(reply.as_bytes()).unwrap();
                reader.get_mut().flush().unwrap();
            }
        });

        let ep = MpdEndpoint {
            address: addr.to_string(),
            is_unix: false,
            password: None,
        };
        let gen = Arc::new(AtomicUsize::new(1));
        let (req_tx, req_rx) = async_channel::unbounded();
        let (res_tx, res_rx) = async_channel::unbounded();

        start_search_worker(ep, req_rx, Arc::clone(&gen), res_tx);
        req_tx
            .send_blocking((1, SearchScope::Any, "1999".to_string()))
            .unwrap();
        drop(req_tx);

        let (res_gen, tracks) = res_rx.recv_blocking().unwrap();
        srv.join().unwrap();

        assert_eq!(res_gen, 1);
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].title, "1999");
        assert_eq!(tracks[1].title, "B-Side");
        assert_eq!(tracks[2].title, "Nightfall");
    }

    #[test]
    fn test_search_worker_drops_queued_stale_generation_before_exec() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let ep = MpdEndpoint {
            address: addr.to_string(),
            is_unix: false,
            password: None,
        };
        drop(listener);

        let gen = Arc::new(AtomicUsize::new(1));
        let (req_tx, req_rx) = async_channel::unbounded();
        let (res_tx, res_rx) = async_channel::unbounded();

        // Enqueue a gen-1 query, then bump generation (simulating clear/collapse) before worker wakes.
        req_tx
            .send_blocking((1, SearchScope::Title, "stale".to_string()))
            .unwrap();
        gen.store(2, Ordering::SeqCst);
        drop(req_tx);

        start_search_worker(ep, req_rx, Arc::clone(&gen), res_tx);

        let mut received = Vec::new();
        while let Ok(item) = res_rx.recv_blocking() {
            received.push(item);
        }
        assert!(
            received.is_empty(),
            "stale gen-1 query must be dropped instead of tagged with gen 2"
        );
    }
}
