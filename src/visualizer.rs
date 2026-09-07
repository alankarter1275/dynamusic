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
    // Setup Stream Config with fast, punchy 1024 FFT and balanced gravity
    let stream_config = StreamConfig {
        channel_count: 1,
        gravity: Some(15.0), // Fast, fluid falloff so bars don't linger in the air
        fft_resolution: 1024,
        refresh_rate: 60,
        processor: ProcessorConfig {
            sampling_rate: 44100,
            frequency_bounds: [40, 12000],
            resolution: Some(8), // exactly 8 bars
            volume: 0.5,
            volume_normalisation: VolumeNormalisation::None, // Even response across all frequencies
            interpolation: Interpolation::Cubic, // Butter-smooth wave transitions
            ..ProcessorConfig::default()
        },
        ..StreamConfig::default()
    };

    let stream = Arc::new(Mutex::new(Stream::new(stream_config)));

    // THREAD 1: 60 FPS Update Loop with CAVA-style Autosens
    let stream_update = stream.clone();
    let bar_targets_update = bar_targets.clone();
    let is_playing_update = is_mpd_playing_thread.clone();

    std::thread::Builder::new()
        .name("audioviz_updater".into())
        .spawn(move || {
            let mut rolling_peak: f64 = 0.8;

            loop {
                let is_playing = is_playing_update.load(Ordering::Relaxed);

                let (frequencies, _did_update) = {
                    let mut s = stream_update.lock().unwrap();
                    if !is_playing {
                        // Push silence to drain internal buffers smoothly
                        s.push_data(vec![0.0; 512]);
                    }
                    s.update();
                    let freqs = s.get_frequencies();
                    (freqs, true)
                };

                if is_playing {
                    if !frequencies.is_empty() && frequencies[0].len() >= 8 {
                        let channel_freqs = &frequencies[0];

                        // Dynamic Autosens (tracks musical peaks to prevent bars from pinning at max)
                        let chunk_max = channel_freqs.iter().map(|f| f.volume as f64).fold(0.0, f64::max);
                        if chunk_max > rolling_peak {
                            rolling_peak += (chunk_max - rolling_peak) * 0.15;
                        } else {
                            rolling_peak = (rolling_peak * 0.995).max(0.3);
                        }

                        // Target height headroom: peak maps to ~10.5px rise (out of 11.5px max)
                        let scale = 10.0 / rolling_peak;

                        if let Ok(mut t) = bar_targets_update.lock() {
                            for i in 0..8 {
                                let vol = channel_freqs[i].volume as f64;
                                let mapped_height = (vol * scale).clamp(0.0, 11.5) + 3.5;
                                t[i] = mapped_height;
                            }
                        }
                    }
                } else {
                    rolling_peak = 0.8;
                    if let Ok(mut t) = bar_targets_update.lock() {
                        for i in 0..8 {
                            t[i] = 3.5;
                        }
                    }
                }

                // Stable 60 FPS tick
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        }).unwrap();

    // THREAD 2: Audio Reader Loop
    std::thread::Builder::new()
        .name("audio_reader".into())
        .stack_size(256 * 1024)
        .spawn(move || {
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

                    // Push audio data to stream buffer
                    if let Ok(mut s) = stream.lock() {
                        s.push_data(hop_samples_f32.clone());
                    }
                }

                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }).unwrap();
}
