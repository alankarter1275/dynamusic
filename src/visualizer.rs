use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use audioviz::spectrum::{
    config::{Interpolation, ProcessorConfig, StreamConfig},
    stream::Stream,
};

pub fn spawn_audio_thread(
    is_mpd_playing_thread: Arc<AtomicBool>,
    bar_targets: Arc<Mutex<[f64; 8]>>,
) {
    let _ = std::thread::Builder::new()
        .name("audio_visualizer".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            // Setup Stream Config
            let stream_config = StreamConfig {
                channel_count: 2, // We read stereo, but we'll mix it to mono before pushing
                gravity: Some(3.0), // Controls the falloff speed
                fft_resolution: 2048,
                refresh_rate: 60,
                processor: ProcessorConfig {
                    sampling_rate: 44100,
                    frequency_bounds: [40, 15000],
                    resolution: Some(8), // exactly 8 bars
                    volume: 0.8, // general volume boost
                    interpolation: Interpolation::Step, // precise 8 bins
                    ..ProcessorConfig::default()
                },
                ..StreamConfig::default()
            };

            // We actually only need 1 channel in audioviz if we pre-mix stereo to mono
            let mut mono_config = stream_config.clone();
            mono_config.channel_count = 1;
            
            let mut stream = Stream::new(mono_config);
            
            // Read exactly 1/60th of a second of audio at a time
            // 44100 samples/sec / 60 = 735 samples per channel per frame
            const HOP_SAMPLES: usize = 735;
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
                    let is_playing = is_mpd_playing_thread.load(Ordering::Relaxed);
                    if !is_playing {
                        // When paused, reset bars to 3.5px
                        if let Ok(mut t) = bar_targets.lock() {
                            for i in 0..8 {
                                t[i] = 3.5;
                            }
                        }
                        // push empty data to drain audioviz internal buffers gracefully
                        stream.push_data(vec![0.0; HOP_SAMPLES]);
                        stream.update();
                        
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

                    // Push audio data and process
                    stream.push_data(hop_samples_f32.clone());
                    stream.update();
                    
                    let frequencies = stream.get_frequencies();
                    if frequencies.is_empty() || frequencies[0].len() < 8 {
                        continue; // Wait until enough data is gathered
                    }
                    
                    let channel_freqs = &frequencies[0];
                    
                    if let Ok(mut t) = bar_targets.lock() {
                        for i in 0..8 {
                            // Map volume (typically 0.0 - 1.0) to bar height
                            // Adjust multiplier to get a good visual height up to ~11.5px (so total is 15.0px)
                            let vol = channel_freqs[i].volume as f64;
                            let mapped_height = (vol * 20.0).clamp(0.0, 11.5) + 3.5;
                            t[i] = mapped_height;
                        }
                    }
                }

                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
}
