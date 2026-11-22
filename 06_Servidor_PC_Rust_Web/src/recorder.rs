//! Gravador multicanal `.WAV` em disco (`hound`) e saída de áudio local opcional via `aplay`
//! com controle explícito de ligar/desligar em tempo real e jitter buffer anti-engasgo.

use hound::{SampleFormat, WavSpec, WavWriter};
use serde::Serialize;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

fn local_timestamp_string() -> String {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        format!(
            "{:04}{:02}{:02}_{:02}{:02}{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RecordingFileInfo {
    pub name: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct RecordingStatus {
    pub active: bool,
    pub elapsed_sec: f64,
    pub sample_rate: u32,
    pub current_files: Vec<String>,
}

struct ActiveWriters {
    sample_rate: u32,
    started_at: Instant,
    filenames: Vec<String>,
    w_m1: WavWriter<BufWriter<File>>,
    w_m2: WavWriter<BufWriter<File>>,
    w_m3: WavWriter<BufWriter<File>>,
    w_proc: WavWriter<BufWriter<File>>,
}

/// Gravador streaming de 4 arquivos `.WAV` mono sincronizados (`M1`, `M2`, `M3` e `Processado`).
pub struct WavRecorder {
    out_dir: PathBuf,
    active: Option<ActiveWriters>,
    last_files: Vec<String>,
}

impl WavRecorder {
    pub fn new(out_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&out_dir);
        Self {
            out_dir,
            active: None,
            last_files: Vec::new(),
        }
    }

    pub fn out_dir(&self) -> &Path {
        &self.out_dir
    }

    pub fn start(&mut self, sample_rate: u32) -> Result<RecordingStatus, String> {
        if self.active.is_some() {
            return Ok(self.status());
        }
        fs::create_dir_all(&self.out_dir).map_err(|e| e.to_string())?;
        let sr = sample_rate.max(8000);
        let ts = local_timestamp_string();
        let spec = WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };

        let names = vec![
            format!("gravacao_{}_M1_topo.wav", ts),
            format!("gravacao_{}_M2_direita.wav", ts),
            format!("gravacao_{}_M3_esquerda.wav", ts),
            format!("gravacao_{}_processado.wav", ts),
        ];

        let create = |name: &str| -> Result<WavWriter<BufWriter<File>>, String> {
            let path = self.out_dir.join(name);
            WavWriter::create(&path, spec).map_err(|e| format!("{}: {}", path.display(), e))
        };

        let writers = ActiveWriters {
            sample_rate: sr,
            started_at: Instant::now(),
            filenames: names.clone(),
            w_m1: create(&names[0])?,
            w_m2: create(&names[1])?,
            w_m3: create(&names[2])?,
            w_proc: create(&names[3])?,
        };
        self.active = Some(writers);
        self.last_files = names;
        Ok(self.status())
    }

    pub fn stop(&mut self) -> RecordingStatus {
        if let Some(w) = self.active.take() {
            let _ = w.w_m1.finalize();
            let _ = w.w_m2.finalize();
            let _ = w.w_m3.finalize();
            let _ = w.w_proc.finalize();
        }
        self.status()
    }

    pub fn push_block(&mut self, sample_rate: u32, m1: &[i16], m2: &[i16], m3: &[i16], proc_mono: &[i16]) {
        let need_restart = self
            .active
            .as_ref()
            .map(|w| w.sample_rate != sample_rate)
            .unwrap_or(false);
        if need_restart {
            self.stop();
            let _ = self.start(sample_rate);
        }

        if let Some(ref mut w) = self.active {
            for &s in m1 {
                let _ = w.w_m1.write_sample(s);
            }
            for &s in m2 {
                let _ = w.w_m2.write_sample(s);
            }
            for &s in m3 {
                let _ = w.w_m3.write_sample(s);
            }
            for &s in proc_mono {
                let _ = w.w_proc.write_sample(s);
            }
        }
    }

    pub fn status(&self) -> RecordingStatus {
        match &self.active {
            Some(w) => RecordingStatus {
                active: true,
                elapsed_sec: w.started_at.elapsed().as_secs_f64(),
                sample_rate: w.sample_rate,
                current_files: w.filenames.clone(),
            },
            None => RecordingStatus {
                active: false,
                elapsed_sec: 0.0,
                sample_rate: 0,
                current_files: self.last_files.clone(),
            },
        }
    }

    pub fn list_files(&self) -> Vec<RecordingFileInfo> {
        let mut items = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.out_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) == Some("wav") {
                    if let (Some(name), Ok(meta)) = (
                        path.file_name().and_then(|s| s.to_str()),
                        entry.metadata(),
                    ) {
                        items.push(RecordingFileInfo {
                            name: name.to_string(),
                            size_bytes: meta.len(),
                        });
                    }
                }
            }
        }
        items.sort_by(|a, b| b.name.cmp(&a.name));
        items
    }
}

/// Valida nome de arquivo `.wav` impedindo travessia de diretórios.
pub fn is_safe_wav_filename(name: &str) -> bool {
    !name.is_empty()
        && name.ends_with(".wav")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

struct AplayChunk {
    sample_rate: u32,
    channels: u16,
    pcm_bytes: Vec<u8>,
}

struct AplayShared {
    enabled: bool,
    shutdown: bool,
    queue: VecDeque<AplayChunk>,
}

/// Saída de áudio local via `aplay` (ALSA/PipeWire) com controle explícito Ligar/Desligar.
pub struct LocalAplayOutput {
    available: bool,
    shared: Arc<(Mutex<AplayShared>, Condvar)>,
    worker: Option<std::thread::JoinHandle<()>>,
}

fn check_aplay_available() -> bool {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in path_var.split(':') {
            let candidate = Path::new(dir).join("aplay");
            if candidate.is_file() {
                return true;
            }
        }
    }
    false
}

fn spawn_aplay(sample_rate: u32, channels: u16) -> Option<Child> {
    Command::new("aplay")
        .args([
            "-q",
            "-f",
            "S16_LE",
            "-c",
            &channels.to_string(),
            "-r",
            &sample_rate.to_string(),
            "-t",
            "raw",
            "--buffer-time=450000",
            "--period-time=40000",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn close_aplay(proc_opt: &mut Option<Child>) {
    if let Some(mut child) = proc_opt.take() {
        drop(child.stdin.take());
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl LocalAplayOutput {
    pub fn new(initial_enabled: bool) -> Self {
        let available = check_aplay_available();
        let shared = Arc::new((
            Mutex::new(AplayShared {
                enabled: initial_enabled && available,
                shutdown: false,
                queue: VecDeque::with_capacity(96),
            }),
            Condvar::new(),
        ));

        let shared_clone = Arc::clone(&shared);
        let worker = std::thread::spawn(move || {
            Self::worker_loop(shared_clone);
        });

        Self {
            available,
            shared,
            worker: Some(worker),
        }
    }

    pub fn is_available(&self) -> bool {
        self.available
    }

    pub fn is_enabled(&self) -> bool {
        self.shared.0.lock().unwrap().enabled
    }

    /// Liga ou desliga imediatamente a saída local `aplay`.
    pub fn set_enabled(&self, enable: bool) {
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock().unwrap();
        let next = enable && self.available;
        if st.enabled != next {
            st.enabled = next;
            if !next {
                st.queue.clear();
            }
            cvar.notify_all();
        }
    }

    pub fn push_pcm(&self, sample_rate: u32, channels: u16, pcm_samples: &[i16]) {
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock().unwrap();
        if !st.enabled || pcm_samples.is_empty() {
            return;
        }
        let mut pcm_bytes = Vec::with_capacity(pcm_samples.len() * 2);
        for &s in pcm_samples {
            pcm_bytes.extend_from_slice(&s.to_le_bytes());
        }
        if st.queue.len() >= 96 {
            st.queue.pop_front();
        }
        st.queue.push_back(AplayChunk {
            sample_rate,
            channels,
            pcm_bytes,
        });
        cvar.notify_one();
    }

    fn worker_loop(shared: Arc<(Mutex<AplayShared>, Condvar)>) {
        const PREBUFFER_MS: usize = 180;
        let (lock, cvar) = &*shared;
        let mut child: Option<Child> = None;
        let mut cur_sr = 0_u32;
        let mut cur_ch = 0_u16;
        let mut prebuf: Vec<u8> = Vec::new();
        let mut warming = true;

        loop {
            let chunk_opt = {
                let mut st = lock.lock().unwrap();
                loop {
                    if st.shutdown {
                        close_aplay(&mut child);
                        return;
                    }
                    if !st.enabled {
                        close_aplay(&mut child);
                        prebuf.clear();
                        warming = true;
                        st = cvar.wait(st).unwrap();
                        continue;
                    }
                    if let Some(item) = st.queue.pop_front() {
                        break Some(item);
                    }
                    let (new_st, wait_res) =
                        cvar.wait_timeout(st, Duration::from_millis(350)).unwrap();
                    st = new_st;
                    if wait_res.timed_out() && st.queue.is_empty() {
                        break None;
                    }
                }
            };

            let chunk = match chunk_opt {
                Some(c) => c,
                None => {
                    if child.is_some() || !prebuf.is_empty() {
                        close_aplay(&mut child);
                        prebuf.clear();
                        warming = true;
                    }
                    continue;
                }
            };

            if chunk.sample_rate != cur_sr || chunk.channels != cur_ch {
                close_aplay(&mut child);
                cur_sr = chunk.sample_rate;
                cur_ch = chunk.channels;
                prebuf.clear();
                warming = true;
            }

            let target_prebuf_bytes =
                (cur_sr as usize) * (cur_ch as usize) * 2 * PREBUFFER_MS / 1000;

            let to_write = if warming {
                prebuf.extend_from_slice(&chunk.pcm_bytes);
                if prebuf.len() < target_prebuf_bytes {
                    continue;
                }
                if child.is_none() {
                    child = spawn_aplay(cur_sr, cur_ch);
                    if child.is_none() {
                        prebuf.clear();
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                }
                warming = false;
                std::mem::take(&mut prebuf)
            } else {
                if child.is_none() {
                    warming = true;
                    prebuf.extend_from_slice(&chunk.pcm_bytes);
                    continue;
                }
                chunk.pcm_bytes
            };

            let write_ok = if let Some(ref mut proc) = child {
                if let Some(ref mut stdin) = proc.stdin {
                    stdin.write_all(&to_write).is_ok()
                } else {
                    false
                }
            } else {
                false
            };

            if !write_ok {
                close_aplay(&mut child);
                prebuf.clear();
                warming = true;
            }
        }
    }
}

impl Drop for LocalAplayOutput {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut st = lock.lock().unwrap();
            st.shutdown = true;
            st.enabled = false;
            st.queue.clear();
            cvar.notify_all();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wav_recorder_creates_4_valid_files() {
        let dir = std::env::temp_dir().join(format!("detector_wav_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut rec = WavRecorder::new(dir.clone());
        let st = rec.start(32000).unwrap();
        assert!(st.active);
        assert_eq!(st.current_files.len(), 4);

        let s = vec![1000_i16; 240];
        rec.push_block(32000, &s, &s, &s, &s);
        let stopped = rec.stop();
        assert!(!stopped.active);

        let listed = rec.list_files();
        assert_eq!(listed.len(), 4);
        for item in &listed {
            assert!(is_safe_wav_filename(&item.name));
            let reader = hound::WavReader::open(dir.join(&item.name)).unwrap();
            assert_eq!(reader.spec().sample_rate, 32000);
            assert_eq!(reader.len(), 240);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

