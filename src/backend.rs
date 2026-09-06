use mpd::{Client, Query, Song, Term};
use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub enum BackendCommand {
    TogglePlay,
    Next,
    Prev,
    Seek(f64),
    ToggleShuffle,
    ToggleRepeat,
    PlayQueue(u32),
    MoveQueue(u32, u32),
    DeleteQueue(u32),
    SmartInsert(String, u32),
    PlayNext(String),
    ClearAndPlayAlbum(String),
    CropAndLoadMaster,
    CropAndLoadPlaylist(String),
    InsertAlbumNext(String),
    AppendAlbumEnd(String),
    SaveQueue(String),
}

pub enum MpdStream {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl Read for MpdStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            MpdStream::Tcp(s) => s.read(buf),
            MpdStream::Unix(s) => s.read(buf),
        }
    }
}

impl Write for MpdStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            MpdStream::Tcp(s) => s.write(buf),
            MpdStream::Unix(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            MpdStream::Tcp(s) => s.flush(),
            MpdStream::Unix(s) => s.flush(),
        }
    }
}

pub fn get_mpd_address() -> String {
    let host = std::env::var("MPD_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    if host.starts_with('/') {
        host
    } else {
        let port = std::env::var("MPD_PORT").unwrap_or_else(|_| "6600".to_string());
        format!("{}:{}", host, port)
    }
}

pub fn connect_mpd() -> Result<Client<MpdStream>, mpd::error::Error> {
    let addr = get_mpd_address();
    if addr.starts_with('/') {
        let stream = UnixStream::connect(addr)?;
        Client::new(MpdStream::Unix(stream))
    } else {
        let stream = TcpStream::connect(addr)?;
        Client::new(MpdStream::Tcp(stream))
    }
}

fn send_raw_mpd_cmd(cmd: &str) {
    let addr = get_mpd_address();
    if addr.starts_with('/') {
        if let Ok(mut stream) = UnixStream::connect(addr) {
            if let Ok(clone) = stream.try_clone() {
                let mut reader = BufReader::new(clone);
                let mut buf = String::new();
                let _ = reader.read_line(&mut buf);
                let _ = stream.write_all(format!("{}\n", cmd).as_bytes());
                buf.clear();
                let _ = reader.read_line(&mut buf);
            }
        }
    } else {
        if let Ok(mut stream) = TcpStream::connect(addr) {
            if let Ok(clone) = stream.try_clone() {
                let mut reader = BufReader::new(clone);
                let mut buf = String::new();
                let _ = reader.read_line(&mut buf);
                let _ = stream.write_all(format!("{}\n", cmd).as_bytes());
                buf.clear();
                let _ = reader.read_line(&mut buf);
            }
        }
    }
}

pub fn start_worker(rx: async_channel::Receiver<BackendCommand>) {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut client_opt = connect_mpd().ok();

            while let Ok(cmd) = rx.recv_blocking() {
                if client_opt.is_none() || client_opt.as_mut().unwrap().ping().is_err() {
                    client_opt = connect_mpd().ok();
                }

                if let Some(ref mut client) = client_opt {
                    match cmd {
                        BackendCommand::TogglePlay => {
                            if let Ok(s) = client.status() {
                                if s.state == mpd::State::Play {
                                    let _ = client.pause(true);
                                } else {
                                    let _ = client.play();
                                }
                            }
                        }
                        BackendCommand::Next => {
                            let _ = client.next();
                        }
                        BackendCommand::Prev => {
                            let _ = client.prev();
                        }
                        BackendCommand::Seek(time) => {
                            if let Ok(status) = client.status() {
                                if let Some(queue_place) = status.song {
                                    let _ = client.seek(queue_place.pos, time as i64);
                                }
                            }
                        }
                        BackendCommand::ToggleShuffle => {
                            if let Ok(s) = client.status() {
                                let _ = client.random(!s.random);
                            }
                        }
                        BackendCommand::ToggleRepeat => {
                            if let Ok(s) = client.status() {
                                let new_state = !s.single;
                                let _ = client.single(new_state);
                                let _ = client.repeat(true);
                            }
                        }
                        BackendCommand::PlayQueue(pos) => {
                            send_raw_mpd_cmd(&format!("play {}", pos));
                        }
                        BackendCommand::MoveQueue(from, to) => {
                            send_raw_mpd_cmd(&format!("move {} {}", from, to));
                        }
                        BackendCommand::DeleteQueue(pos) => {
                            send_raw_mpd_cmd(&format!("delete {}", pos));
                        }
                        BackendCommand::SmartInsert(uri, target_pos) => {
                            if let Ok(queue) = client.queue() {
                                let mut found = None;
                                for song in queue.iter() {
                                    if song.file == uri {
                                        found = song.place;
                                        break;
                                    }
                                }
                                if let Some(place) = found {
                                    send_raw_mpd_cmd(&format!("move {} {}", place.pos, target_pos));
                                } else {
                                    send_raw_mpd_cmd(&format!("addid \"{}\"", uri));
                                    if let Ok(new_queue) = client.queue() {
                                        let last_pos = new_queue.len().saturating_sub(1);
                                        send_raw_mpd_cmd(&format!(
                                            "move {} {}",
                                            last_pos, target_pos
                                        ));
                                    }
                                }
                            }
                        }
                        BackendCommand::PlayNext(uri) => {
                            let status = client.status().ok();
                            let current_pos = status
                                .as_ref()
                                .and_then(|s| s.song)
                                .map(|p| p.pos)
                                .unwrap_or(0);
                            let state =
                                status.as_ref().map(|s| s.state).unwrap_or(mpd::State::Stop);
                            let target_pos = if state == mpd::State::Stop {
                                0
                            } else {
                                current_pos + 1
                            };

                            send_raw_mpd_cmd(&format!("addid \"{}\"", uri.replace("\"", "\\\"")));
                            if let Ok(queue) = client.queue() {
                                let last_pos = queue.len().saturating_sub(1);
                                if last_pos > target_pos as usize {
                                    send_raw_mpd_cmd(&format!("move {} {}", last_pos, target_pos));
                                }
                                send_raw_mpd_cmd(&format!("play {}", target_pos));
                            }
                        }
                        BackendCommand::ClearAndPlayAlbum(album_name) => {
                            let _ = client.clear();
                            let mut q = Query::new();
                            let q = q.and(Term::Tag(Cow::Borrowed("Album")), &album_name);
                            let _ = client.findadd(&q);
                            let _ = client.play();
                        }
                        BackendCommand::CropAndLoadMaster => {
                            if let Ok(Some(song)) = client.currentsong() {
                                if let Some(place) = song.place {
                                    let q_len = client.queue().map(|q| q.len()).unwrap_or(0) as u32;
                                    for i in (place.pos + 1..q_len).rev() {
                                        let _ = client.delete(i);
                                    }
                                    for i in (0..place.pos).rev() {
                                        let _ = client.delete(i);
                                    }
                                }
                            }
                            let mut q = Query::new();
                            let q = q.and(Term::Any, "");
                            let _ = client.findadd(&q);
                        }
                        BackendCommand::CropAndLoadPlaylist(name) => {
                            if let Ok(Some(song)) = client.currentsong() {
                                if let Some(place) = song.place {
                                    let q_len = client.queue().map(|q| q.len()).unwrap_or(0) as u32;
                                    for i in (place.pos + 1..q_len).rev() {
                                        let _ = client.delete(i);
                                    }
                                    for i in (0..place.pos).rev() {
                                        let _ = client.delete(i);
                                    }
                                }
                            }
                            let _ = client.load(&name.replace("\"", "\\\""), ..);
                        }
                        BackendCommand::InsertAlbumNext(album_name) => {
                            let status = client.status().ok();
                            let current_pos = status
                                .as_ref()
                                .and_then(|s| s.song)
                                .map(|p| p.pos)
                                .unwrap_or(0);
                            let state =
                                status.as_ref().map(|s| s.state).unwrap_or(mpd::State::Stop);
                            let target_pos = if state == mpd::State::Stop {
                                0
                            } else {
                                current_pos + 1
                            };

                            let queue_len_before = client.queue().map(|q| q.len()).unwrap_or(0);

                            let mut q = Query::new();
                            let q = q.and(Term::Tag(Cow::Borrowed("Album")), &album_name);
                            let _ = client.findadd(&q);

                            if let Ok(queue) = client.queue() {
                                let queue_len_after = queue.len();
                                if queue_len_after > queue_len_before {
                                    send_raw_mpd_cmd(&format!(
                                        "move {}:{} {}",
                                        queue_len_before, queue_len_after, target_pos
                                    ));
                                }
                            }
                        }
                        BackendCommand::AppendAlbumEnd(album_name) => {
                            let mut q = Query::new();
                            let q = q.and(Term::Tag(Cow::Borrowed("Album")), &album_name);
                            let _ = client.findadd(&q);
                        }
                        BackendCommand::SaveQueue(name) => {
                            let safe_name = name.replace("\"", "\\\"");
                            send_raw_mpd_cmd(&format!("rm \"{}\"", safe_name));
                            let _ = client.save(&safe_name);
                        }
                    }
                } else {
                    eprintln!("Failed to connect to MPD in worker thread.");
                }
            }
        })
        .unwrap();
}

pub fn start_idle_watcher(sender: async_channel::Sender<()>) {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            use mpd::Idle;
            loop {
                let _ = sender.send_blocking(());
                if let Ok(mut client) = connect_mpd() {
                    loop {
                        match client.idle(&[]) {
                            Ok(idle_guard) => match idle_guard.get() {
                                Ok(events) => {
                                    if !events.is_empty() {
                                        let _ = sender.send_blocking(());
                                    }
                                }
                                Err(e) => {
                                    eprintln!("MPD idle error: {}", e);
                                    break;
                                }
                            },
                            Err(e) => {
                                eprintln!("MPD idle start error: {}", e);
                                break;
                            }
                        }
                    }
                } else {
                    eprintln!("Idle watcher failed to connect to MPD.");
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        })
        .unwrap();
}

pub fn fetch_album_art(
    file_path: String,
    current_gen: usize,
    gen_clone: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    art_sender: async_channel::Sender<(bool, String, bool)>,
    next_is_b: bool,
) {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut hasher = DefaultHasher::new();
            file_path.hash(&mut hasher);

            let absolute_path = format!(
                "{}/Music/{}",
                std::env::var("HOME").unwrap_or_else(|_| "".to_string()),
                file_path
            );
            if let Ok(metadata) = std::fs::metadata(&absolute_path) {
                if let Ok(modified) = metadata.modified() {
                    modified.hash(&mut hasher);
                }
            }

            let file_hash = hasher.finish();

            let cache_dir = format!(
                "{}/.cache/wayland-widget-covers",
                std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string())
            );
            let _ = std::fs::create_dir_all(&cache_dir);
            let cover_path = format!("{}/{}.jpg", cache_dir, file_hash);

            if std::path::Path::new(&cover_path).exists() {
                if gen_clone.load(std::sync::atomic::Ordering::SeqCst) == current_gen {
                    let _ = art_sender.send_blocking((true, cover_path, next_is_b));
                }
                return;
            }

            std::thread::sleep(std::time::Duration::from_millis(150));
            if gen_clone.load(std::sync::atomic::Ordering::SeqCst) != current_gen {
                return;
            }

            let extract_and_resize = |img_data: &[u8]| -> bool {
                if !img_data.is_empty() {
                    let temp_path = format!("{}_temp.jpg", cover_path);
                    let _ = std::fs::write(&temp_path, img_data);

                    let resize_status = Command::new("magick")
                        .args([
                            &temp_path,
                            "-resize",
                            "180x180^",
                            "-gravity",
                            "center",
                            "-extent",
                            "180x180",
                            &cover_path,
                        ])
                        .status();

                    if resize_status.is_err() || !resize_status.unwrap().success() {
                        let _ = std::fs::rename(&temp_path, &cover_path);
                    } else {
                        let _ = std::fs::remove_file(temp_path);
                    }

                    std::thread::sleep(std::time::Duration::from_millis(15));
                    let _ = art_sender.send_blocking((true, cover_path.clone(), next_is_b));
                    return true;
                }
                false
            };

            if let Ok(mut client) = connect_mpd() {
                if let Ok(data) = client.albumart(&mpd::Song {
                    file: file_path.clone(),
                    name: None,
                    title: None,
                    last_mod: None,
                    artist: None,
                    duration: None,
                    place: None,
                    range: None,
                    tags: Vec::new(),
                }) {
                    if extract_and_resize(&data) {
                        return;
                    }
                }
            }

            // Fallback to mpc readpicture for embedded tags (not supported natively by mpd crate easily)
            if let Ok(out) = Command::new("mpc")
                .args(["readpicture", &file_path])
                .output()
            {
                if !out.stdout.is_empty() {
                    if extract_and_resize(&out.stdout) {
                        return;
                    }
                }
            }

            let _ = art_sender.send_blocking((false, String::new(), next_is_b));
        })
        .unwrap();
}

pub fn cleanup_album_art_cache() {
    let cache_dir = format!(
        "{}/.cache/wayland-widget-covers",
        std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string())
    );
    if let Ok(entries) = fs::read_dir(&cache_dir) {
        let now = SystemTime::now();
        let max_age = std::time::Duration::from_secs(7 * 24 * 60 * 60); // 7 days

        for entry in entries.flatten() {
            if let Ok(metadata) = entry.metadata() {
                if let Ok(modified) = metadata.modified() {
                    if let Ok(age) = now.duration_since(modified) {
                        if age > max_age {
                            let _ = fs::remove_file(entry.path());
                        }
                    }
                }
            }
        }
    }
}
