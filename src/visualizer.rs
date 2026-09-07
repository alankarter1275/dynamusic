use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use audioviz::spectrum::{
    config::{Interpolation, ProcessorConfig, StreamConfig, VolumeNormalisation},
    stream::Stream,
};

pub fn spawn_audio_thread(
    is_mpd_playing_thread: Arc<AtomicBool>,
    bar_targets: Arc<Mutex<[f64; 8]>>,
) {
    // Setup Stream Config
    let stream_config = StreamConfig {
        channel_count: 2, // We read stereo, but we'll mix it to mono before pushing
        gravity: Some(4.0), // Controls the falloff speed (higher = faster fall)
        fft_resolution: 2048,
        refresh_rate: 60,
        processor: ProcessorConfig {
            sampling_rate: 44100,
            frequency_bounds: [40, 12000],
            resolution: Some(8), // exactly 8 bars
            volume: 1.2, // general volume boost
            volume_normalisation: VolumeNormalisation::Mixture,
            interpolation: Interpolation::Cubic, // smoother transitions between bins
            ..ProcessorConfig::default()
        },
        ..StreamConfig::default()
    };

    let mut mono_config = stream_config.clone();
    mono_config.channel_count = 1;
    
    let stream = Arc::new(Mutex::new(Stream::new(mono_config)));
    
    // THREAD 1: 60 FPS Update Loop
    let stream_update = stream.clone();
    let bar_targets_update = bar_targets.clone();
    let is_playing_update = is_mpd_playing_thread.clone();
    
    std::thread::Builder::new()
        .name("audioviz_updater".into())
        .spawn(move || {
            loop {
                let is_playing = is_playing_update.load(Ordering::Relaxed);
                
                let (frequencies, _did_update) = {
                    let mut s = stream_update.lock().unwrap();
                    if !is_playing {
                        // Push empty data to drain internal buffers gracefully
                        s.push_data(vec![0.0; 735]);
                    }
                    s.update();
                    let freqs = s.get_frequencies();
                    (freqs, true)
                };

                if is_playing {
                    if !frequencies.is_empty() && frequencies[0].len() >= 8 {
                        let channel_freqs = &frequencies[0];
                        if let Ok(mut t) = bar_targets_update.lock() {
                            for i in 0..8 {
                                // Map volume to bar height (3.5px to 15.0px)
                                let vol = channel_freqs[i].volume as f64;
                                let mapped_height = (vol * 18.0).clamp(0.0, 11.5) + 3.5;
                                t[i] = mapped_height;
                            }
                        }
                    }
                } else {
                    if let Ok(mut t) = bar_targets_update.lock() {
                        for i in 0..8 {
                            t[i] = 3.5;
                        }
                    }
                }

                // Sleep to maintain ~60 FPS update rate for smooth gravity
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        }).unwrap();

    // THREAD 2: Audio Reader Loop
    std::thread::Builder::new()
        .name("audio_reader".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            // Read 512 samples at a time for smoother rolling window progression
            const HOP_SAMPLES: usize = 512;
            let mut hop_samples_f32 = vec![0.0f32; HOP_SAMPLES];
            let fifo_path = "/tmp/mpd.fifo";

            loop {
                let reader_is_stereo: bool;
                let mut reader: Box<dyn Read> = if std::path::Path::new(fifo_path).exists() {
                    match std::fs::File::open(fifo_path) {
                        Ok(file) => {
                            reader_is_stereo = true;
                            Box::new(file)
                        }
                        Err(_) => {
                            if let Ok(mut child) = std::process::Command::new("parec")
                                .args(["--channels=1", "--rate=44100", "--format=s16le", "--latency-msec=10"])
                                .stdout(std::process::Stdio::piped())
                                .spawn()
                            {
                                reader_is_stereo = false;
                                Box::new(child.stdout.take().unwrap())
                            } else {
                                std::thread::sleep(std::time::Duration::from_millis(500));
                                continue;
                            }
                        }
                    }
                } else if let Ok(mut child) = std::process::Command::new("parec")
                    .args(["--channels=1", "--rate=44100", "--format=s16le", "--latency-msec=10"])
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                {
                    reader_is_stereo = false;
                    Box::new(child.stdout.take().unwrap())
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                };

                let mut pcm_buf = vec![0u8; if reader_is_stereo { HOP_SAMPLES * 4 } else { HOP_SAMPLES * 2 }];

                while reader.read_exact(&mut pcm_buf).is_ok() {
                    if !is_mpd_playing_thread.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        continue;
                    }

                    // Decode PCM chunk into mono float samples
                    if reader_is_stereo {
                        for (i, chunk) in pcm_buf.chunks_exact(4).enumerate() {
                            let left = i16::from_le_bytes([chunk[0], chunk[1]]) as f32;
                            let right = i16::from_le_bytes([chunk[2], chunk[3]]) as f32;
                            hop_samples_f32[i] = (left + right) / (2.0 * 32768.0);
                        }
                    } else {
                        for (i, chunk) in pcm_buf.chunks_exact(2).enumerate() {
                            hop_samples_f32[i] = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0;
                        }
                    }

                    // Just push the data to the stream buffer, the updater thread will handle FFT
                    if let Ok(mut s) = stream.lock() {
                        s.push_data(hop_samples_f32.clone());
                    }
                }

                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }).unwrap();
}
