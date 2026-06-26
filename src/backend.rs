use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::Command;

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

fn send_raw_mpd_cmd(cmd: &str) {
    if let Ok(mut stream) = TcpStream::connect("127.0.0.1:6600") {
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

pub fn start_worker(rx: async_channel::Receiver<BackendCommand>) {
    std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
        while let Ok(cmd) = rx.recv_blocking() {
            match cmd {
                BackendCommand::TogglePlay => {
                    if let Ok(mut client) = mpd::Client::connect("127.0.0.1:6600") {
                        if let Ok(s) = client.status() {
                            if s.state == mpd::State::Play { let _ = client.pause(true); } else { let _ = client.play(); }
                        }
                    }
                }
                BackendCommand::Next => { 
                    if let Ok(mut client) = mpd::Client::connect("127.0.0.1:6600") { let _ = client.next(); } 
                }
                BackendCommand::Prev => { 
                    if let Ok(mut client) = mpd::Client::connect("127.0.0.1:6600") { let _ = client.prev(); } 
                }
                BackendCommand::Seek(time) => {
                    if let Ok(mut client) = mpd::Client::connect("127.0.0.1:6600") {
                        if let Ok(status) = client.status() {
                            if let Some(queue_place) = status.song {
                                let _ = client.seek(queue_place.pos, time as i64);
                            }
                        }
                    }
                }
                BackendCommand::ToggleShuffle => {
                    if let Ok(mut client) = mpd::Client::connect("127.0.0.1:6600") {
                        if let Ok(s) = client.status() { let _ = client.random(!s.random); }
                    }
                }
                BackendCommand::ToggleRepeat => {
                    if let Ok(mut client) = mpd::Client::connect("127.0.0.1:6600") {
                        if let Ok(s) = client.status() {
                            let new_state = !s.single;
                            let _ = client.single(new_state);
                            let _ = client.repeat(true);
                        }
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
                    if let Ok(mut client) = mpd::Client::connect("127.0.0.1:6600") {
                        if let Ok(queue) = client.queue() {
                            let mut found = None;
                            for song in queue.iter() {
                                if song.file == uri { found = song.place; break; }
                            }
                            if let Some(place) = found {
                                send_raw_mpd_cmd(&format!("move {} {}", place.pos, target_pos));
                            } else {
                                send_raw_mpd_cmd(&format!("addid \"{}\"", uri));
                                if let Ok(new_queue) = client.queue() {
                                    let last_pos = new_queue.len().saturating_sub(1);
                                    send_raw_mpd_cmd(&format!("move {} {}", last_pos, target_pos));
                                }
                            }
                        }
                    }
                }
                BackendCommand::PlayNext(uri) => {
                    if let Ok(mut client) = mpd::Client::connect("127.0.0.1:6600") {
                        let status = client.status().ok();
                        let current_pos = status.as_ref().and_then(|s| s.song).map(|p| p.pos).unwrap_or(0);
                        let state = status.as_ref().map(|s| s.state).unwrap_or(mpd::State::Stop);
                        let target_pos = if state == mpd::State::Stop { 0 } else { current_pos + 1 };
                        
                        send_raw_mpd_cmd(&format!("addid \"{}\"", uri.replace("\"", "\\\"")));
                        if let Ok(queue) = client.queue() {
                            let last_pos = queue.len().saturating_sub(1);
                            if last_pos > target_pos as usize {
                                send_raw_mpd_cmd(&format!("move {} {}", last_pos, target_pos));
                            }
                            send_raw_mpd_cmd(&format!("play {}", target_pos));
                        }
                    }
                }
                BackendCommand::ClearAndPlayAlbum(album_name) => {
                    let _ = Command::new("sh")
                        .arg("-c")
                        .arg(format!("mpc clear && mpc findadd album \"{}\" && mpc play", album_name.replace("\"", "\\\"")))
                        .status();
                }
                BackendCommand::CropAndLoadMaster => {
                    let _ = Command::new("sh")
                        .arg("-c")
                        .arg("mpc crop && mpc add \"\"")
                        .status();
                }
                BackendCommand::CropAndLoadPlaylist(name) => {
                    let _ = Command::new("sh")
                        .arg("-c")
                        .arg(format!("mpc crop && mpc load \"{}\"", name.replace("\"", "\\\"")))
                        .status();
                }
                BackendCommand::InsertAlbumNext(album_name) => {
                    if let Ok(mut client) = mpd::Client::connect("127.0.0.1:6600") {
                        let status = client.status().ok();
                        let current_pos = status.as_ref().and_then(|s| s.song).map(|p| p.pos).unwrap_or(0);
                        let state = status.as_ref().map(|s| s.state).unwrap_or(mpd::State::Stop);
                        let target_pos = if state == mpd::State::Stop { 0 } else { current_pos + 1 };
                        
                        let queue_len_before = client.queue().map(|q| q.len()).unwrap_or(0);

                        send_raw_mpd_cmd(&format!("findadd album \"{}\"", album_name.replace("\"", "\\\"")));

                        if let Ok(queue) = client.queue() {
                            let queue_len_after = queue.len();
                            if queue_len_after > queue_len_before {
                                send_raw_mpd_cmd(&format!("move {}:{} {}", queue_len_before, queue_len_after, target_pos));
                            }
                        }
                    }
                }
                BackendCommand::AppendAlbumEnd(album_name) => {
                    send_raw_mpd_cmd(&format!("findadd album \"{}\"", album_name.replace("\"", "\\\"")));
                }
                BackendCommand::SaveQueue(name) => {
                    let safe_name = name.replace("\"", "\\\"");
                    send_raw_mpd_cmd(&format!("rm \"{}\"", safe_name)); 
                    send_raw_mpd_cmd(&format!("save \"{}\"", safe_name));
                }
            }
        }
    }).unwrap();
}

pub fn start_idle_watcher(sender: async_channel::Sender<()>) {
    std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
        use mpd::Idle;
        loop {
            let _ = sender.send_blocking(()); 
            if let Ok(mut client) = mpd::Client::connect("127.0.0.1:6600") {
                loop {
                    match client.idle(&[]) {
                        Ok(idle_guard) => {
                            match idle_guard.get() {
                                Ok(events) => {
                                    if !events.is_empty() { let _ = sender.send_blocking(()); }
                                }
                                Err(_) => break, 
                            }
                        }
                        Err(_) => break, 
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }).unwrap();
}

pub fn fetch_album_art(
    file_path: String,
    current_gen: usize,
    gen_clone: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    art_sender: async_channel::Sender<(bool, String, bool)>,
    next_is_b: bool,
) {
    std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
        let mut hasher = DefaultHasher::new();
        file_path.hash(&mut hasher);

        let absolute_path = format!("{}/Music/{}", std::env::var("HOME").unwrap_or_else(|_| "".to_string()), file_path);
        if let Ok(metadata) = std::fs::metadata(&absolute_path) {
            if let Ok(modified) = metadata.modified() { modified.hash(&mut hasher); }
        }

        let file_hash = hasher.finish();

        let cache_dir = format!("{}/.cache/wayland-widget-covers", std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string()));
        let _ = std::fs::create_dir_all(&cache_dir);
        let cover_path = format!("{}/{}.jpg", cache_dir, file_hash);

        if std::path::Path::new(&cover_path).exists() {
            if gen_clone.load(std::sync::atomic::Ordering::SeqCst) == current_gen {
                let _ = art_sender.send_blocking((true, cover_path, next_is_b));
            }
            return;
        }

        std::thread::sleep(std::time::Duration::from_millis(150));
        if gen_clone.load(std::sync::atomic::Ordering::SeqCst) != current_gen { return; }

        let extract_and_resize = |output: std::process::Output| -> bool {
            if !output.stdout.is_empty() { 
                let temp_path = format!("{}_temp.jpg", cover_path);
                let _ = std::fs::write(&temp_path, &output.stdout); 
                
                let resize_status = Command::new("magick")
                    .args([&temp_path, "-resize", "180x180^", "-gravity", "center", "-extent", "180x180", &cover_path])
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

        if let Ok(out) = Command::new("mpc").args(["readpicture", &file_path]).output() {
            if extract_and_resize(out) { return; }
        }
        if let Ok(out) = Command::new("mpc").args(["albumart", &file_path]).output() {
            if extract_and_resize(out) { return; }
        }

        let _ = art_sender.send_blocking((false, String::new(), next_is_b));
    }).unwrap();
}
