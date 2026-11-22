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
    pub auto_triggered: bool,
    pub elapsed_sec: f64,
    pub remaining_sec: Option<f64>,
    pub sample_rate: u32,
    pub current_files: Vec<String>,
}

const WAV_PREWRITE_HOLD_BLOCKS: usize = 20; // ~150 ms a 32 kHz/240 am. para NACK fechar buracos

struct PendingWavBlock {
    node_id: String,
    seq: Option<u32>,
    is_plc: bool,
    m1: Vec<i16>,
    m2: Vec<i16>,
    m3: Vec<i16>,
    proc_mono: Vec<i16>,
}

struct ActiveWriters {
    sample_rate: u32,
    started_at: Instant,
    auto_stop_after: Option<Duration>,
    filenames: Vec<String>,
    pending_blocks: VecDeque<PendingWavBlock>,
    w_m1: WavWriter<BufWriter<File>>,
    w_m2: WavWriter<BufWriter<File>>,
    w_m3: WavWriter<BufWriter<File>>,
    w_proc: WavWriter<BufWriter<File>>,
}

fn write_wav_block(w: &mut ActiveWriters, blk: &PendingWavBlock) {
    for &s in &blk.m1 {
        let _ = w.w_m1.write_sample(s);
    }
    for &s in &blk.m2 {
        let _ = w.w_m2.write_sample(s);
    }
    for &s in &blk.m3 {
        let _ = w.w_m3.write_sample(s);
    }
    for &s in &blk.proc_mono {
        let _ = w.w_proc.write_sample(s);
    }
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
        self.start_internal(sample_rate, "gravacao", None)
    }

    /// Inicia gravação automática de evidência NR-15 com duração máxima finita (sem sobrescrever gravação manual ativa).
    pub fn start_auto_evidence(
        &mut self,
        sample_rate: u32,
        max_duration_sec: f64,
        node_tag: &str,
    ) -> Result<RecordingStatus, String> {
        let clean_tag: String = node_tag
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let prefix = if clean_tag.is_empty() {
            "nr15_auto".to_string()
        } else {
            format!("nr15_auto_{}", clean_tag)
        };
        let dur = Duration::from_secs_f64(max_duration_sec.clamp(2.0, 60.0));
        self.start_internal(sample_rate, &prefix, Some(dur))
    }

    fn start_internal(
        &mut self,
        sample_rate: u32,
        prefix: &str,
        auto_stop_after: Option<Duration>,
    ) -> Result<RecordingStatus, String> {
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
            format!("{}_{}_M1_topo.wav", prefix, ts),
            format!("{}_{}_M2_direita.wav", prefix, ts),
            format!("{}_{}_M3_esquerda.wav", prefix, ts),
            format!("{}_{}_processado.wav", prefix, ts),
        ];

        let create = |name: &str| -> Result<WavWriter<BufWriter<File>>, String> {
            let path = self.out_dir.join(name);
            WavWriter::create(&path, spec).map_err(|e| format!("{}: {}", path.display(), e))
        };

        let writers = ActiveWriters {
            sample_rate: sr,
            started_at: Instant::now(),
            auto_stop_after,
            filenames: names.clone(),
            pending_blocks: VecDeque::with_capacity(WAV_PREWRITE_HOLD_BLOCKS + 4),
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
        if let Some(mut w) = self.active.take() {
            while let Some(blk) = w.pending_blocks.pop_front() {
                write_wav_block(&mut w, &blk);
            }
            let _ = w.w_m1.finalize();
            let _ = w.w_m2.finalize();
            let _ = w.w_m3.finalize();
            let _ = w.w_proc.finalize();
        }
        self.status()
    }

    /// Encerra automaticamente caso seja uma evidência cronometrada que atingiu seu limite.
    pub fn check_auto_timeout(&mut self) -> bool {
        let expired = self
            .active
            .as_ref()
            .and_then(|w| w.auto_stop_after.map(|limit| w.started_at.elapsed() >= limit))
            .unwrap_or(false);
        if expired {
            self.stop();
        }
        expired
    }

    /// Substitui bloco PLC ainda no buffer de pré-escrita (~150 ms) por áudio recuperado tardiamente via NACK/FEC.
    pub fn patch_late_block(
        &mut self,
        node_id: &str,
        seq: u32,
        m1: &[i16],
        m2: &[i16],
        m3: &[i16],
        proc_mono: &[i16],
    ) -> bool {
        let Some(ref mut w) = self.active else {
            return false;
        };
        for blk in &mut w.pending_blocks {
            if blk.is_plc && blk.seq == Some(seq) && blk.node_id == node_id {
                blk.m1 = m1.to_vec();
                blk.m2 = m2.to_vec();
                blk.m3 = m3.to_vec();
                blk.proc_mono = proc_mono.to_vec();
                blk.is_plc = false;
                return true;
            }
        }
        false
    }

    #[cfg(test)]
    pub fn push_block(&mut self, sample_rate: u32, m1: &[i16], m2: &[i16], m3: &[i16], proc_mono: &[i16]) {
        self.push_block_with_seq(sample_rate, "", None, false, m1, m2, m3, proc_mono);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_block_with_seq(
        &mut self,
        sample_rate: u32,
        node_id: &str,
        seq: Option<u32>,
        is_plc: bool,
        m1: &[i16],
        m2: &[i16],
        m3: &[i16],
        proc_mono: &[i16],
    ) {
        if self.check_auto_timeout() {
            return;
        }
        let restart_info = self.active.as_ref().and_then(|w| {
            if w.sample_rate != sample_rate {
                Some(w.auto_stop_after)
            } else {
                None
            }
        });
        if let Some(auto_limit) = restart_info {
            let elapsed = self.active.as_ref().map(|w| w.started_at.elapsed()).unwrap_or_default();
            self.stop();
            let rem = auto_limit.and_then(|lim| lim.checked_sub(elapsed));
            let _ = self.start_internal(
                sample_rate,
                if auto_limit.is_some() { "nr15_auto" } else { "gravacao" },
                rem,
            );
        }

        if let Some(ref mut w) = self.active {
            w.pending_blocks.push_back(PendingWavBlock {
                node_id: node_id.to_string(),
                seq,
                is_plc,
                m1: m1.to_vec(),
                m2: m2.to_vec(),
                m3: m3.to_vec(),
                proc_mono: proc_mono.to_vec(),
            });
            let hold = if seq.is_some() { WAV_PREWRITE_HOLD_BLOCKS } else { 0 };
            while w.pending_blocks.len() > hold {
                if let Some(front) = w.pending_blocks.pop_front() {
                    write_wav_block(w, &front);
                }
            }
        }
        let _ = self.check_auto_timeout();
    }

    pub fn status(&self) -> RecordingStatus {
        match &self.active {
            Some(w) => {
                let elapsed = w.started_at.elapsed().as_secs_f64();
                let remaining = w.auto_stop_after.map(|lim| (lim.as_secs_f64() - elapsed).max(0.0));
                RecordingStatus {
                    active: true,
                    auto_triggered: w.auto_stop_after.is_some(),
                    elapsed_sec: elapsed,
                    remaining_sec: remaining,
                    sample_rate: w.sample_rate,
                    current_files: w.filenames.clone(),
                }
            }
            None => RecordingStatus {
                active: false,
                auto_triggered: false,
                elapsed_sec: 0.0,
                remaining_sec: None,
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

    #[test]
    fn test_auto_evidence_wav_stops_after_limit() {
        let dir = std::env::temp_dir().join(format!("detector_auto_wav_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut rec = WavRecorder::new(dir.clone());
        let st = rec.start_auto_evidence(32000, 2.0, "No_A").unwrap();
        assert!(st.active && st.auto_triggered);
        assert!(st.current_files[0].starts_with("nr15_auto_No_A_"));

        let s = vec![500_i16; 240];
        rec.push_block(32000, &s, &s, &s, &s);
        // Força expiração ajustando auto_stop_after para validar parada automática sem sleep longo
        rec.active.as_mut().unwrap().auto_stop_after = Some(Duration::ZERO);
        rec.push_block(32000, &s, &s, &s, &s);
        assert!(!rec.status().active);

        let listed = rec.list_files();
        assert_eq!(listed.len(), 4);
        assert!(listed.iter().all(|f| is_safe_wav_filename(&f.name)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_wav_recorder_patches_plc_block_from_late_nack() {
        let dir = std::env::temp_dir().join(format!("detector_patch_wav_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut rec = WavRecorder::new(dir.clone());
        rec.start(32000).unwrap();

        let real_a = vec![100_i16; 240];
        let plc_bad = vec![0_i16; 240];
        let real_b = vec![7777_i16; 240];

        rec.push_block_with_seq(32000, "Nó A", Some(10), false, &real_a, &real_a, &real_a, &real_a);
        rec.push_block_with_seq(32000, "Nó A", Some(11), true, &plc_bad, &plc_bad, &plc_bad, &plc_bad);
        assert!(rec.patch_late_block("Nó A", 11, &real_b, &real_b, &real_b, &real_b));

        rec.stop();
        let files = rec.list_files();
        let m1_name = files.iter().find(|f| f.name.contains("_M1_topo")).unwrap();
        let reader = hound::WavReader::open(dir.join(&m1_name.name)).unwrap();
        let samples: Vec<i16> = reader.into_samples::<i16>().map(|s| s.unwrap()).collect();
        assert_eq!(samples.len(), 480);
        assert_eq!(&samples[..240], &[100_i16; 240][..]);
        assert_eq!(&samples[240..], &[7777_i16; 240][..]);
        let _ = fs::remove_dir_all(&dir);
    }
}

