use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub fn spawn_audio_thread(
    is_mpd_playing_thread: Arc<AtomicBool>,
    bar_targets: Arc<Mutex<[f64; 8]>>,
) {
    let _ = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
        let input_config = if std::path::Path::new("/tmp/mpd.fifo").exists() {
            "[input]\nmethod = fifo\nsource = /tmp/mpd.fifo\n"
        } else {
            "[input]\nmethod = pipewire\n"
        };

        let config_path = "/tmp/dynamic_island_cava.conf";
        let config_content = format!(
            "[general]\nbars = 8\nframerate = 60\nautosens = 1\novershoot = 20\n{}\n[output]\nmethod = raw\nraw_target = /dev/stdout\ndata_format = binary\nbit_format = 16bit\nchannels = mono\n[smoothing]\nmonstercat = 0\nintegral = 15\ngravity = 160\nnoise_reduction = 30\n",
            input_config
        );
        let _ = std::fs::write(config_path, &config_content);

        let cava_spawned = if let Ok(mut child) = std::process::Command::new("cava").arg("-p").arg(config_path).stdout(std::process::Stdio::piped()).spawn() {
            if let Some(mut stdout) = child.stdout.take() {
                let mut buffer = [0u8; 16];
                use std::io::Read;
                let mut read_ok = false;
                while stdout.read_exact(&mut buffer).is_ok() {
                    read_ok = true;
                    if let Ok(mut t) = bar_targets.lock() {
                        for i in 0..8 {
                            t[i] = (u16::from_ne_bytes([buffer[i * 2], buffer[i * 2 + 1]]) as f64 / 3800.0).clamp(0.0, 11.5) + 3.5;
                        }
                    }
                }
                read_ok
            } else { false }
        } else { false };

        if !cava_spawned {
            if let Ok(mut child) = std::process::Command::new("parec")
                .args(["--channels=1", "--rate=44100", "--format=s16le", "--latency-msec=10"])
                .stdout(std::process::Stdio::piped())
                .spawn()
            {
                if let Some(mut stdout) = child.stdout.take() {
                    use std::io::Read;

                    // Buffer of 512 samples = 1024 bytes (11.6ms chunks)
                    let mut pcm_buf = [0u8; 1024];
                    // 8 musical bands spanning sub-bass to air
                    let freqs: [f64; 8] = [60.0, 130.0, 300.0, 700.0, 1500.0, 3200.0, 6500.0, 12000.0];
                    let mut coeffs = [0.0f64; 8];
                    for i in 0..8 {
                        let omega = 2.0 * std::f64::consts::PI * freqs[i] / 44100.0;
                        coeffs[i] = 2.0 * omega.cos();
                    }
                    let sensitivities: [f64; 8] = [1.25, 1.35, 1.20, 1.15, 1.25, 1.40, 1.65, 1.90];
                    let mut rolling_peak: f64 = 0.15;

                    while stdout.read_exact(&mut pcm_buf).is_ok() {
                        if !is_mpd_playing_thread.load(Ordering::Relaxed) {
                            if let Ok(mut t) = bar_targets.lock() {
                                for i in 0..8 { t[i] = 3.5; }
                            }
                            std::thread::sleep(std::time::Duration::from_millis(50));
                            let mut drain = [0u8; 4096];
                            let _ = stdout.read(&mut drain);
                            continue;
                        }

                        let mut q1 = [0.0f64; 8];
                        let mut q2 = [0.0f64; 8];

                        for chunk in pcm_buf.chunks_exact(2) {
                            let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 / 32768.0;
                            for i in 0..8 {
                                let q0 = coeffs[i] * q1[i] - q2[i] + sample;
                                q2[i] = q1[i];
                                q1[i] = q0;
                            }
                        }

                        let mut magnitudes = [0.0f64; 8];
                        let mut chunk_max: f64 = 0.0;
                        for i in 0..8 {
                            let mag = (q1[i] * q1[i] + q2[i] * q2[i] - q1[i] * q2[i] * coeffs[i]).sqrt() / 256.0;
                            let weighted_mag = mag * sensitivities[i];
                            magnitudes[i] = weighted_mag;
                            if weighted_mag > chunk_max {
                                chunk_max = weighted_mag;
                            }
                        }

                        // Dynamic Automatic Gain Control (Soft AGC):
                        // Adjusts rolling peak so quiet tracks dance lively and loud tracks don't clip flat
                        if chunk_max > rolling_peak {
                            rolling_peak += (chunk_max - rolling_peak) * 0.25;
                        } else {
                            rolling_peak = (rolling_peak * 0.990).max(0.05);
                        }

                        let scale = 11.5 / rolling_peak.max(0.05);
                        let mut raw_bars = [3.5f64; 8];
                        for i in 0..8 {
                            raw_bars[i] = (magnitudes[i] * scale).clamp(0.0, 11.5) + 3.5;
                        }

                        // Liquid neighbor-wave ripple smoothing (Monstercat style)
                        let mut smoothed = raw_bars;
                        for _ in 0..2 {
                            for i in 0..8 {
                                if i > 0 { smoothed[i] = smoothed[i].max(smoothed[i - 1] * 0.65); }
                                if i < 7 { smoothed[i] = smoothed[i].max(smoothed[i + 1] * 0.65); }
                            }
                        }

                        if let Ok(mut t) = bar_targets.lock() {
                            for i in 0..8 {
                                t[i] = smoothed[i];
                            }
                        }
                    }
                }
            }
        }
    });
}
