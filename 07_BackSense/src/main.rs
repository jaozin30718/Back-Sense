//! Servidor principal BackSense v2.0 (NoiseSense Multi-Nó + Detector Acústico 3× INMP441):
//! - Ingestão Dual-Protocolo UDP (`DET3` + `AuraSpartial 25B`) + PTP (`:5007`) + Serial + Simulador 2D
//! - Motor SRP-PHAT 360° + Triangulação Cruzada Multi-Nó + Mapa de Calor dB/SPL
//! - Pipeline DSP por nó selecionado (Beamformer, HPF/LPF/Notch, Extração STFT, Gate, AGC, Limiter)
//! - Persistência SQLite (`backsense.db`) para histórico Leq e alertas NR-15 / ISO 45001
//! - Servidor Web Axum + WebSockets (`/ws/telemetry`, `/ws/audio`)

mod db;
mod dereverb;
mod dsp;
mod mqtt;
mod profiles;
mod protocol;
mod recorder;
mod room;
mod spectral;
mod tdoa;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, Query, State,
    },
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

use db::{
    energy_leq_db, nr15_dose_8h_pct, nr15_max_exposure_minutes, NoiseDatabase, ReportsData,
};
use dsp::{AudioDspEngine, DspConfig, DspMetrics, SpectrumAnalyzer};
use mqtt::{spawn_mqtt_services, MqttAppEvent, MqttBrokerState, MqttTelemetrySnapshot};
use profiles::{is_safe_profile_filename, AudioProfile, AudioProfileInfo, ProfileStore};
use protocol::{
    build_bscm_bytes, build_bsnk_bytes, detect_lan_ipv4, list_serial_ports, run_ptp_server,
    run_serial_source_blocking, run_server_beacon, run_simulator_source, run_udp_source,
    AudioPacket, InboundDatagram, InboundFrame, InputKind, NetworkStats, RemoteOpcode,
    SequenceTracker, SimSignalType, SourceConfig, TrackerOutput, BSSR_DISCOVERY_PORT,
};
use recorder::{is_safe_wav_filename, LocalAplayOutput, RecordingFileInfo, RecordingStatus, WavRecorder};
use room::{
    normalize_node_id, wrap_deg_360, ActiveNodeRay, NodePlacement, RoomConfig,
    TriangulatedSource, TriangulationTracker,
};
use tdoa::{ArrayMount, DoaAlgorithm, TdoaEngine, TdoaEstimate};

#[derive(Debug, Clone, Copy, Default, Serialize)]
struct MicMetrics {
    rms: f64,
    peak: i16,
    dbfs: f64,
    clipped: bool,
}

const INDEX_HTML: &str = include_str!("../static/index.html");
const CONFIG_ROOM_HTML: &str = include_str!("../static/config_room.html");
const STYLE_CSS: &str = include_str!("../static/style.css");
const APP_JS: &str = include_str!("../static/app.js");
const CONFIG_ROOM_JS: &str = include_str!("../static/config_room.js");

#[derive(Debug, Clone, Serialize)]
struct NodeTelemetry {
    node_id: String,
    online: bool,
    protocol: String,
    sample_rate: u32,
    pps: f64,
    loss_pct: f64,
    x: f64,
    y: f64,
    z: f64,
    mount: ArrayMount,
    mode: String,
    direction: f64,
    rms: f64,
    dbfs: f64,
    spl_db: f64,
    spl_peak_db: f64,
    dom_freq_hz: f64,
    band_db: [f64; 3],
    local_angle_deg: f64,
    world_angle_deg: f64,
    elevation_deg: f64,
    confidence: f64,
    srp_contrast: f64,
    active: bool,
    paused: bool,
    codec_mode: String,
    gain_db: i8,
    rssi_dbm: i8,
    peers_count: u8,
    led_blinking: bool,
    mqtt_connected: bool,
    srp_energy_db: Vec<f32>,
}

#[derive(Debug, Clone, Serialize)]
struct Nr15Summary {
    max_spl_db: f64,
    avg_spl_db: f64,
    dose_8h_pct: f64,
    max_exposure_min: Option<f64>,
    level: &'static str,
    online_count: usize,
    total_count: usize,
}

#[derive(Debug, Clone, Serialize)]
struct TdoaTelemetry {
    algorithm: DoaAlgorithm,
    mount: ArrayMount,
    sector_180: bool,
    angle_deg: f64,
    raw_angle_deg: f64,
    elevation_deg: f64,
    t12_us: f64,
    t13_us: f64,
    t23_us: f64,
    closure_err_us: f64,
    confidence: f64,
    srp_contrast: f64,
    srp_polar: Vec<f32>,
    srp_energy_db: Vec<f32>,
    adaptive_floor_rms: f64,
    onset_detected: bool,
    noise_weighted: bool,
    active: bool,
}

#[derive(Debug, Clone, Serialize)]
struct WaveformPayload {
    m1: Vec<i16>,
    m2: Vec<i16>,
    m3: Vec<i16>,
    processed: Vec<i16>,
}

#[derive(Debug, Clone, Serialize)]
struct TelemetrySnapshot {
    selected_node: String,
    nodes: Vec<NodeTelemetry>,
    triangulated_sources: Vec<TriangulatedSource>,
    nr15: Nr15Summary,
    network: NetworkStats,
    mics: [MicMetrics; 3],
    dsp_metrics: DspMetrics,
    tdoa: TdoaTelemetry,
    waveform: WaveformPayload,
    spectrum_db: Vec<f32>,
    noise_spectrum_db: Vec<f32>,
    nyquist_hz: f64,
    aplay_available: bool,
    aplay_enabled: bool,
    recording: RecordingStatus,
    room_config: RoomConfig,
    source_config: SourceConfig,
    dsp_config: DspConfig,
    serial_ports: Vec<String>,
    mqtt: MqttTelemetrySnapshot,
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum ClientCommand {
    SetDsp { config: DspConfig },
    SetSource { config: SourceConfig },
    SetSimParams {
        #[serde(default)]
        source_x: Option<f64>,
        #[serde(default)]
        source_y: Option<f64>,
        #[serde(default)]
        angle_deg: Option<f64>,
        auto_orbit: Option<bool>,
        signal: SimSignalType,
        snr_db: f64,
    },
    SelectNode { node_id: String },
    SetAplay { enabled: bool },
    CaptureNoiseProfile { duration_sec: Option<f64> },
    ClearNoiseProfile,
    StartRecording,
    StopRecording,
    SaveRoomConfig { config: RoomConfig },
    RemoteControl {
        target_node: String,
        action: String,
        #[serde(default)]
        value: i32,
    },
    SetMqttExternal {
        addr: String,
    },
    FlushReports,
    RefreshPorts,
}

struct ActiveSourceTask {
    stop_flag: Arc<AtomicBool>,
    join_async: Option<tokio::task::JoinHandle<()>>,
    join_blocking: Option<std::thread::JoinHandle<()>>,
}

impl ActiveSourceTask {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.join_async.take() {
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_millis(600), h).await;
            });
        }
        if let Some(h) = self.join_blocking.take() {
            std::thread::spawn(move || {
                let _ = h.join();
            });
        }
    }
}

#[derive(Debug, Clone)]
struct MqttNodeStatus {
    updated_at: Instant,
    online: bool,
    paused: Option<bool>,
    codec_adpcm: Option<bool>,
    gain_db: Option<i8>,
    rssi_dbm: Option<i8>,
    peers_count: Option<u8>,
    led_blinking: Option<bool>,
}

struct AppState {
    room_path: PathBuf,
    room_config: Arc<RwLock<RoomConfig>>,
    dsp_config: RwLock<DspConfig>,
    source_config: Arc<RwLock<SourceConfig>>,
    selected_node: RwLock<String>,
    db: Arc<NoiseDatabase>,
    recorder: Mutex<WavRecorder>,
    profiles: Mutex<ProfileStore>,
    aplay: LocalAplayOutput,
    telemetry_tx: broadcast::Sender<String>,
    audio_tx: broadcast::Sender<Vec<u8>>,
    pkt_tx: mpsc::Sender<InboundDatagram>,
    nack_tx: Mutex<Option<mpsc::Sender<(std::net::SocketAddr, Vec<u8>)>>>,
    node_peers: RwLock<BTreeMap<String, std::net::SocketAddr>>,
    mqtt_nodes_online: RwLock<BTreeMap<String, Instant>>,
    mqtt_nodes_status: RwLock<BTreeMap<String, MqttNodeStatus>>,
    mqtt: Arc<MqttBrokerState>,
    remote_cmd_seq: AtomicU32,
    active_source: Mutex<Option<ActiveSourceTask>>,
    ptp_task: Mutex<Option<ActiveSourceTask>>,
    latest_snapshot: RwLock<Option<TelemetrySnapshot>>,
    capture_noise_req: Mutex<Option<f64>>,
    clear_noise_req: AtomicBool,
    flush_reports_req: AtomicBool,
}

impl AppState {
    fn ensure_ptp_running(&self, ptp_port: u16) {
        let mut guard = self.ptp_task.lock().unwrap();
        if guard.is_none() {
            let stop_flag = Arc::new(AtomicBool::new(false));
            let s = Arc::clone(&stop_flag);
            let h = tokio::spawn(async move {
                run_ptp_server(ptp_port, s).await;
            });
            *guard = Some(ActiveSourceTask {
                stop_flag,
                join_async: Some(h),
                join_blocking: None,
            });
        }
    }

    fn switch_source(&self, mut new_cfg: SourceConfig) {
        new_cfg.default_node_id = normalize_node_id(&new_cfg.default_node_id);
        {
            let mut active = self.active_source.lock().unwrap();
            if let Some(mut old) = active.take() {
                old.stop();
            }
        }
        {
            let mut cfg_w = self.source_config.write().unwrap();
            *cfg_w = new_cfg.clone();
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let tx = self.pkt_tx.clone();
        let stop_clone = Arc::clone(&stop_flag);

        let task = match new_cfg.kind {
            InputKind::Stopped => {
                *self.nack_tx.lock().unwrap() = None;
                None
            }
            InputKind::Udp => {
                self.ensure_ptp_running(new_cfg.ptp_port);
                let node = new_cfg.default_node_id.clone();
                let port = new_cfg.udp_port;
                let (nack_tx, nack_rx) = mpsc::channel::<(std::net::SocketAddr, Vec<u8>)>(64);
                *self.nack_tx.lock().unwrap() = Some(nack_tx);
                let h = tokio::spawn(async move {
                    run_udp_source(port, node, tx, nack_rx, stop_clone).await;
                });
                Some(ActiveSourceTask {
                    stop_flag,
                    join_async: Some(h),
                    join_blocking: None,
                })
            }
            InputKind::Serial => {
                *self.nack_tx.lock().unwrap() = None;
                let dev = new_cfg.serial_device.clone();
                let baud = new_cfg.serial_baud;
                let node = new_cfg.default_node_id.clone();
                let h = std::thread::Builder::new()
                    .name("serial-reader".to_string())
                    .spawn(move || {
                        run_serial_source_blocking(dev, baud, node, tx, stop_clone);
                    })
                    .ok();
                Some(ActiveSourceTask {
                    stop_flag,
                    join_async: None,
                    join_blocking: h,
                })
            }
            InputKind::Simulator => {
                *self.nack_tx.lock().unwrap() = None;
                let cfg_ref = Arc::clone(&self.source_config);
                let room_ref = Arc::clone(&self.room_config);
                let h = tokio::spawn(async move {
                    run_simulator_source(cfg_ref, room_ref, tx, stop_clone).await;
                });
                Some(ActiveSourceTask {
                    stop_flag,
                    join_async: Some(h),
                    join_blocking: None,
                })
            }
        };

        *self.active_source.lock().unwrap() = task;
    }

    fn update_room_config(&self, new_room: RoomConfig) {
        let clean = new_room.sanitized();
        if let Err(e) = clean.save(&self.room_path) {
            eprintln!("[Galpão] Falha ao salvar room_config.json: {}", e);
        }
        *self.room_config.write().unwrap() = clean;
    }
}

fn push_ring_slice(ring: &mut VecDeque<f32>, data: &[f32], cap: usize) {
    for &v in data {
        if ring.len() >= cap {
            ring.pop_front();
        }
        ring.push_back(v);
    }
}

fn push_ring_i16(ring: &mut VecDeque<i16>, data: &[i16], cap: usize) {
    for &v in data {
        if ring.len() >= cap {
            ring.pop_front();
        }
        ring.push_back(v);
    }
}

fn decimate_ring(ring: &VecDeque<i16>, out_len: usize) -> Vec<i16> {
    if ring.is_empty() || out_len == 0 {
        return vec![0; out_len];
    }
    let n = ring.len();
    let step = (n as f64) / (out_len as f64);
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let idx = ((i as f64) * step).floor() as usize;
        out.push(ring[idx.min(n - 1)]);
    }
    out
}

/// Analisa frequência dominante e bandas graves/médios/agudos (80-400 / 400-3000 / 3000-10000 Hz) por nó.
fn analyze_node_spectrum(samples: &[f32], sample_rate: u32) -> (f64, [f64; 3]) {
    const N: usize = 512;
    if samples.len() < 128 || sample_rate == 0 {
        return (0.0, [-90.0; 3]);
    }
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(N);
    let mut buf = vec![Complex::new(0.0_f64, 0.0); N];
    let start = samples.len().saturating_sub(N);
    let slice = &samples[start..];
    for (i, &s) in slice.iter().enumerate() {
        let w = 0.5 * (1.0 - (2.0 * std::f64::consts::PI * (i as f64) / ((slice.len() - 1).max(1) as f64)).cos());
        buf[i] = Complex::new(((s as f64) / 32768.0) * w, 0.0);
    }
    fft.process(&mut buf);

    let bin_hz = (sample_rate as f64) / (N as f64);
    let mut dom_freq = 0.0_f64;
    let mut max_mag = 0.0_f64;
    let mut band_sq = [0.0_f64; 3];
    let mut band_cnt = [0usize; 3];

    for k in 1..(N / 2) {
        let freq = (k as f64) * bin_hz;
        let raw_mag = buf[k].norm() / (N as f64 * 0.25);
        // Ponderação acústica tipo A: rejeita zumbido elétrico de 60..188 Hz do barramento I2S
        let w_a = (freq / (freq + 250.0)).powi(2);
        let mag = raw_mag * w_a;
        if mag > max_mag && freq >= 200.0 {
            max_mag = mag;
            dom_freq = freq;
        }
        let b_idx = if (80.0..400.0).contains(&freq) {
            Some(0)
        } else if (400.0..3000.0).contains(&freq) {
            Some(1)
        } else if (3000.0..=10000.0).contains(&freq) {
            Some(2)
        } else {
            None
        };
        if let Some(bi) = b_idx {
            band_sq[bi] += mag * mag;
            band_cnt[bi] += 1;
        }
    }

    let mut bands_db = [-90.0; 3];
    for bi in 0..3 {
        if band_cnt[bi] > 0 {
            let rms_b = (band_sq[bi] / (band_cnt[bi] as f64)).sqrt();
            bands_db[bi] = (20.0 * rms_b.max(3.16e-5).log10()).clamp(-90.0, 0.0);
        }
    }
    (dom_freq, bands_db)
}

const SPL_TIME_CONST_S: f64 = 0.30;      // Opção B: constante de tempo 300 ms em energia linear
const BAND_TIME_CONST_S: f64 = 0.35;     // Suavização das bandas espectrais (Graves/Médios/Agudos)
const PEAK_HOLD_SECS: f64 = 1.50;        // Retenção de pico no visor antes do decaimento
const PEAK_DECAY_DB_PER_SEC: f64 = 10.0; // Queda suave do indicador de pico após retenção

#[derive(Debug, Clone, Copy, Default)]
struct BiquadSec {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl BiquadSec {
    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn mag_at(&self, w_rad: f64) -> f64 {
        let c1 = w_rad.cos();
        let s1 = (-w_rad).sin();
        let c2 = (2.0 * w_rad).cos();
        let s2 = (-2.0 * w_rad).sin();
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = self.b1 * s1 + self.b2 * s2;
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = self.a1 * s1 + self.a2 * s2;
        (nr * nr + ni * ni).sqrt() / (dr * dr + di * di).sqrt().max(1e-18)
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// Medidor por canal com cascata Biquad de ponderação A normativa (IEC 61672 Classe 1,
/// ganho exato de 0,0 dB em 1 kHz e rejeição de DC/sub-graves), preservando estado entre blocos.
#[derive(Debug, Clone, Default)]
struct ChannelHpMeter {
    sections: [BiquadSec; 3],
    gain_1khz: f64,
    configured_sr: u32,
    initialized: bool,
}

impl ChannelHpMeter {
    fn analog_pair_to_biquad(
        b2: f64,
        b1: f64,
        b0: f64,
        a2: f64,
        a1: f64,
        a0: f64,
        fs: f64,
    ) -> BiquadSec {
        let k = 2.0 * fs;
        let k2 = k * k;
        let d0 = a2 * k2 + a1 * k + a0;
        BiquadSec {
            b0: (b2 * k2 + b1 * k + b0) / d0,
            b1: (2.0 * b0 - 2.0 * b2 * k2) / d0,
            b2: (b2 * k2 - b1 * k + b0) / d0,
            a1: (2.0 * a0 - 2.0 * a2 * k2) / d0,
            a2: (a2 * k2 - a1 * k + a0) / d0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn configure(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8000);
        if self.configured_sr == sr {
            return;
        }
        let fs = sr as f64;
        let pi = std::f64::consts::PI;
        // Polos analógicos exatos da ponderação A conforme IEC 61672-1
        const F1: f64 = 20.598997;
        const F2: f64 = 107.65265;
        const F3: f64 = 737.86223;
        const F4: f64 = 12194.217;

        let wp1 = 2.0 * fs * (pi * F1 / fs).tan();
        let wp2 = 2.0 * fs * (pi * F2 / fs).tan();
        let wp3 = 2.0 * fs * (pi * F3 / fs).tan();

        let sec1 = Self::analog_pair_to_biquad(1.0, 0.0, 0.0, 1.0, 2.0 * wp1, wp1 * wp1, fs);
        let sec2 = Self::analog_pair_to_biquad(1.0, 0.0, 0.0, 1.0, wp2 + wp3, wp2 * wp3, fs);

        // Polo duplo de f4 com zero de compensação próximo a Nyquist para precisão IEC 61672 Classe 1
        let w4 = 2.0 * pi * F4;
        let r4 = (-w4 / fs).exp();
        let wm = 2.0 * pi * (0.25 * fs);
        let t_ratio = (w4 * w4 / (w4 * w4 + wm * wm)).powi(2) * (1.0 + r4 * r4).powi(2)
            / (1.0 - r4).powi(4).max(1e-18);
        let b_nyq = if t_ratio > 0.5 && t_ratio < 0.999 {
            ((t_ratio - (2.0 * t_ratio - 1.0).max(0.0).sqrt()) / (1.0 - t_ratio)).max(0.0)
        } else {
            0.0
        };
        let sec3 = BiquadSec {
            b0: 1.0,
            b1: b_nyq,
            b2: 0.0,
            a1: -2.0 * r4,
            a2: r4 * r4,
            z1: 0.0,
            z2: 0.0,
        };

        let w_1k = 2.0 * pi * 1000.0 / fs;
        let mag_1k = sec1.mag_at(w_1k) * sec2.mag_at(w_1k) * sec3.mag_at(w_1k);
        self.sections = [sec1, sec2, sec3];
        self.gain_1khz = 1.0 / mag_1k.max(1e-12);
        self.configured_sr = sr;
        self.initialized = false;
    }

    /// Filtra o bloco na curva dB(A) (IEC 61672) e retorna `(rms, pico, dbfs)`.
    fn process(&mut self, s: &[i16], sample_rate: u32) -> (f64, i16, f64) {
        if s.is_empty() {
            return (0.0, 0, -90.0);
        }
        self.configure(sample_rate);
        if !self.initialized {
            let x0 = s[0] as f64;
            // Estado estacionário exato de DC nulo na seção 1 (b0 + b1 + b2 == 0)
            self.sections[0].z1 = -self.sections[0].b0 * x0;
            self.sections[0].z2 = -(self.sections[0].b0 + self.sections[0].b1) * x0;
            self.sections[1].reset();
            self.sections[2].reset();
            self.initialized = true;
        }
        let mut sq = 0.0_f64;
        let mut pk = 0.0_f64;
        for &v in s {
            let y1 = self.sections[0].process(v as f64);
            let y2 = self.sections[1].process(y1);
            let y = self.sections[2].process(y2) * self.gain_1khz;
            sq += y * y;
            let av = y.abs();
            if av > pk {
                pk = av;
            }
        }
        let rms = (sq / (s.len() as f64)).sqrt();
        let dbfs = (20.0 * (rms / 32768.0).max(3.16227766e-5).log10()).clamp(-90.0, 0.0);
        (rms, pk.round().clamp(0.0, 32767.0) as i16, dbfs)
    }
}

#[derive(Debug, Clone)]
struct LevelSmoother {
    avg_power_norm: f64,
    band_power_norm: [f64; 3],
    spl_peak_dbfs: f64,
    peak_hold_rem_s: f64,
    level_init: bool,
    band_init: bool,
    peak_init: bool,
}

impl Default for LevelSmoother {
    fn default() -> Self {
        Self {
            avg_power_norm: 1e-9,
            band_power_norm: [1e-9; 3],
            spl_peak_dbfs: -90.0,
            peak_hold_rem_s: 0.0,
            level_init: false,
            band_init: false,
            peak_init: false,
        }
    }
}

impl LevelSmoother {
    /// Atualiza RMS, dBFS e SPL em energia linear (tau = 300 ms) + Peak Hold de 1,5 s.
    /// Retorna `(rms, dbfs, spl_db, spl_peak_db, inst_spl, inst_pk_spl)`.
    fn update_level(
        &mut self,
        r: [f64; 3],
        pk_max: i16,
        spl_offset: f64,
        dt_s: f64,
    ) -> (f64, f64, f64, f64, f64, f64) {
        let dt = dt_s.max(1e-4);
        let inst_pwr = ((r[0] * r[0] + r[1] * r[1] + r[2] * r[2]) / 3.0) / (32768.0 * 32768.0);
        let inst_dbfs = (10.0 * inst_pwr.max(1e-9).log10()).clamp(-90.0, 0.0);
        let inst_spl = (inst_dbfs + spl_offset).clamp(25.0, 140.0);

        let a = 1.0 - (-dt / SPL_TIME_CONST_S).exp();
        if !self.level_init {
            self.avg_power_norm = inst_pwr;
            self.level_init = true;
        } else {
            self.avg_power_norm += a * (inst_pwr - self.avg_power_norm);
        }

        let dbfs = (10.0 * self.avg_power_norm.max(1e-9).log10()).clamp(-90.0, 0.0);
        let rms = self.avg_power_norm.max(0.0).sqrt() * 32768.0;
        let spl_db = (dbfs + spl_offset).clamp(25.0, 140.0);

        let inst_pk_dbfs =
            (20.0 * ((pk_max.abs().max(1) as f64) / 32768.0).log10()).clamp(-90.0, 0.0);
        let inst_pk_spl = (inst_pk_dbfs + spl_offset).clamp(25.0, 140.0);

        if !self.peak_init || inst_pk_dbfs >= self.spl_peak_dbfs {
            self.spl_peak_dbfs = inst_pk_dbfs;
            self.peak_hold_rem_s = PEAK_HOLD_SECS;
            self.peak_init = true;
        } else if self.peak_hold_rem_s > 0.0 {
            self.peak_hold_rem_s = (self.peak_hold_rem_s - dt).max(0.0);
        } else {
            let floor_dbfs = inst_pk_dbfs.max(dbfs);
            self.spl_peak_dbfs =
                (self.spl_peak_dbfs - PEAK_DECAY_DB_PER_SEC * dt).max(floor_dbfs);
        }
        let spl_peak_db = (self.spl_peak_dbfs + spl_offset).clamp(25.0, 140.0);

        (rms, dbfs, spl_db, spl_peak_db, inst_spl, inst_pk_spl)
    }

    fn update_bands(&mut self, bands_dbfs: [f64; 3], spl_offset: f64, dt_s: f64) -> [f64; 3] {
        let a = 1.0 - (-dt_s.max(1e-4) / BAND_TIME_CONST_S).exp();
        let mut out = [25.0; 3];
        for i in 0..3 {
            let pwr = 10.0_f64.powf(bands_dbfs[i].clamp(-90.0, 0.0) / 10.0);
            if !self.band_init {
                self.band_power_norm[i] = pwr;
            } else {
                self.band_power_norm[i] += a * (pwr - self.band_power_norm[i]);
            }
            let db = (10.0 * self.band_power_norm[i].max(1e-9).log10()).clamp(-90.0, 0.0);
            out[i] = (db + spl_offset).clamp(25.0, 140.0);
        }
        self.band_init = true;
        out
    }
}

struct NodeRuntime {
    tracker: SequenceTracker,
    peer_addr: Option<std::net::SocketAddr>,
    tdoa: TdoaEngine,
    mics_rings: [VecDeque<f32>; 3],
    plc_cooldown_samples: usize,
    mic_meters: [ChannelHpMeter; 3],
    level_smoother: LevelSmoother,
    last_packet_at: Instant,
    last_status_at: Option<Instant>,
    paused: bool,
    codec_adpcm: bool,
    gain_db: i8,
    rssi_dbm: i8,
    peers_count: u8,
    led_blinking: bool,
    sample_rate: u32,
    rms: f64,
    dbfs: f64,
    spl_db: f64,
    spl_peak_db: f64,
    dom_freq_hz: f64,
    band_db: [f64; 3],
    last_mics: [MicMetrics; 3],
    last_tdoa: TdoaEstimate,
    last_alert_at: Option<Instant>,
    last_alert_level: u8,
    agg_spl_samples: Vec<f64>,
    agg_peak_spl: f64,
    agg_events: i64,
}

impl NodeRuntime {
    fn new(sr: u32) -> Self {
        Self {
            tracker: SequenceTracker::new(),
            peer_addr: None,
            tdoa: TdoaEngine::new(sr),
            mics_rings: [
                VecDeque::with_capacity(2048),
                VecDeque::with_capacity(2048),
                VecDeque::with_capacity(2048),
            ],
            plc_cooldown_samples: 0,
            mic_meters: Default::default(),
            level_smoother: LevelSmoother::default(),
            last_packet_at: Instant::now() - Duration::from_secs(10),
            last_status_at: None,
            paused: false,
            codec_adpcm: true,
            gain_db: 9,
            rssi_dbm: 0,
            peers_count: 0,
            led_blinking: false,
            sample_rate: sr,
            rms: 0.0,
            dbfs: -90.0,
            spl_db: 30.0,
            spl_peak_db: 30.0,
            dom_freq_hz: 0.0,
            band_db: [-90.0; 3],
            last_mics: Default::default(),
            last_tdoa: TdoaEstimate::default(),
            last_alert_at: None,
            last_alert_level: 0,
            agg_spl_samples: Vec::with_capacity(1200),
            agg_peak_spl: 0.0,
            agg_events: 0,
        }
    }
}

struct SelectedNodePipe {
    dsp_engine: AudioDspEngine,
    cur_sr: u32,
    disp_rings: [VecDeque<i16>; 4],
    spectrum: SpectrumAnalyzer,
    last_selected_seen: String,
    last_dsp_metrics: DspMetrics,
    pcm_bytes_buf: Vec<u8>,
    auto_evidence_node: Option<String>,
    last_auto_rec_at: Option<Instant>,
}

fn process_ordered_node_packet(
    state: &Arc<AppState>,
    rt: &mut NodeRuntime,
    nid: &str,
    p: AudioPacket,
    now: Instant,
    cur_selected: &str,
    dsp_cfg: &DspConfig,
    sel_pipe: &mut SelectedNodePipe,
) {
    let spl_offset = dsp_cfg.spl_offset_db;
    if p.sample_rate >= 8000 && p.sample_rate != rt.sample_rate {
        rt.sample_rate = p.sample_rate;
    }
    rt.last_packet_at = now;

    let (r1, pk1, db1) = rt.mic_meters[0].process(&p.m1, rt.sample_rate);
    let (r2, pk2, db2) = rt.mic_meters[1].process(&p.m2, rt.sample_rate);
    let (r3, pk3, db3) = rt.mic_meters[2].process(&p.m3, rt.sample_rate);
    rt.last_mics = [
        MicMetrics { rms: r1, peak: pk1, dbfs: db1, clipped: pk1.abs() >= 32700 },
        MicMetrics { rms: r2, peak: pk2, dbfs: db2, clipped: pk2.abs() >= 32700 },
        MicMetrics { rms: r3, peak: pk3, dbfs: db3, clipped: pk3.abs() >= 32700 },
    ];

    let dt_s = (p.m1.len() as f64) / (rt.sample_rate.max(8000) as f64);
    let pk_max = pk1.abs().max(pk2.abs()).max(pk3.abs());
    let (rms, dbfs, spl_db, spl_peak_db, inst_spl, inst_pk_spl) =
        rt.level_smoother
            .update_level([r1, r2, r3], pk_max, spl_offset, dt_s);
    rt.rms = rms;
    rt.dbfs = dbfs;
    rt.spl_db = spl_db;
    rt.spl_peak_db = spl_peak_db;

    rt.agg_spl_samples.push(inst_spl);
    if inst_pk_spl > rt.agg_peak_spl {
        rt.agg_peak_spl = inst_pk_spl;
    }

    // Alertas NR-15 com escalonamento imediato (Warning -> Critical) e cooldown de 60s
    let cur_alert_level = if rt.spl_db >= 85.0 {
        2
    } else if rt.spl_db >= 82.0 {
        1
    } else {
        0
    };
    if cur_alert_level == 0 {
        if rt.spl_db < 80.0 {
            rt.last_alert_level = 0;
        }
    } else {
        let cooldown_ok = rt
            .last_alert_at
            .map(|t| now.duration_since(t) >= Duration::from_secs(60))
            .unwrap_or(true);
        if cur_alert_level > rt.last_alert_level || cooldown_ok {
            rt.last_alert_at = Some(now);
            rt.last_alert_level = cur_alert_level;
            if cur_alert_level == 2 {
                let auto_ok = sel_pipe
                    .last_auto_rec_at
                    .map(|t| now.duration_since(t) >= Duration::from_secs(60))
                    .unwrap_or(true);
                let mut auto_note = "";
                if auto_ok {
                    let mut rec = state.recorder.lock().unwrap();
                    if !rec.status().active
                        && rec
                            .start_auto_evidence(rt.sample_rate.max(8000), 8.0, nid)
                            .is_ok()
                    {
                        sel_pipe.auto_evidence_node = Some(nid.to_string());
                        sel_pipe.last_auto_rec_at = Some(now);
                        auto_note = " Evidência WAV (8s) gravada.";
                    }
                }
                let msg = format!(
                    "ALERTA NR-15: Limite de tolerância excedido ({:.1} dB(A) - ISO 45001)!{} Intervenção Imediata.",
                    rt.spl_db, auto_note
                );
                state.db.save_alert(nid, "CRITICAL", rt.spl_db, &msg);
                let alert_json = serde_json::json!({
                    "node_id": nid,
                    "level": "CRITICAL",
                    "spl_db": rt.spl_db,
                    "message": msg,
                });
                state.mqtt.publish_server(
                    "backsense/nr15/alerts",
                    alert_json.to_string().into_bytes(),
                    false,
                );
            } else {
                let msg = format!(
                    "ATENÇÃO NR-15: Nível de Ação Atingido ({:.1} dB). Monitore a exposição.",
                    rt.spl_db
                );
                state.db.save_alert(nid, "WARNING", rt.spl_db, &msg);
                let alert_json = serde_json::json!({
                    "node_id": nid,
                    "level": "WARNING",
                    "spl_db": rt.spl_db,
                    "message": msg,
                });
                state.mqtt.publish_server(
                    "backsense/nr15/alerts",
                    alert_json.to_string().into_bytes(),
                    false,
                );
            }
        }
    }

    let m1_f: Vec<f32> = p.m1.iter().map(|&v| v as f32).collect();
    let m2_f: Vec<f32> = p.m2.iter().map(|&v| v as f32).collect();
    let m3_f: Vec<f32> = p.m3.iter().map(|&v| v as f32).collect();

    push_ring_slice(&mut rt.mics_rings[0], &m1_f, 1024);
    push_ring_slice(&mut rt.mics_rings[1], &m2_f, 1024);
    push_ring_slice(&mut rt.mics_rings[2], &m3_f, 1024);

    // Blindagem TDOA: pacotes PLC sintéticos não devem gerar ângulos falsos na triangulação
    if p.is_plc {
        rt.plc_cooldown_samples = 240;
    } else if rt.plc_cooldown_samples > 0 {
        rt.plc_cooldown_samples = rt.plc_cooldown_samples.saturating_sub(p.m1.len());
    }

    let (node_mount, node_is_180) = state
        .room_config
        .read()
        .unwrap()
        .nodes
        .get(nid)
        .map(|p| (p.mount, p.mode == "180"))
        .unwrap_or((ArrayMount::Horizontal, false));
    rt.tdoa.set_mount(node_mount);
    rt.tdoa.set_sector_180(node_is_180);

    // Usa o perfil de ruído capturado apenas no nó selecionado para não aplicar espectro de outro ambiente/ganho aos demais
    let noise_bins = if nid == cur_selected {
        sel_pipe.dsp_engine.normalized_noise_bins()
    } else {
        None
    };
    if rt.mics_rings[0].len() >= 1024 && !p.is_plc && rt.plc_cooldown_samples == 0 {
        let v1: Vec<f32> = rt.mics_rings[0].iter().copied().collect();
        let v2: Vec<f32> = rt.mics_rings[1].iter().copied().collect();
        let v3: Vec<f32> = rt.mics_rings[2].iter().copied().collect();
        let prev_active = rt.last_tdoa.active;
        rt.last_tdoa = rt.tdoa.process_with_options(
            &v1,
            &v2,
            &v3,
            rt.sample_rate,
            22.0,
            dsp_cfg.doa_algorithm,
            noise_bins.as_ref(),
        );
        if !prev_active && rt.last_tdoa.active {
            rt.agg_events += 1;
        }
        let (dom_hz, bands) = analyze_node_spectrum(&v1, rt.sample_rate);
        rt.dom_freq_hz = dom_hz;
        rt.band_db = rt.level_smoother.update_bands(bands, spl_offset, dt_s);
    }

    // Se este pacote pertence ao nó selecionado na interface, roda DSP completo + áudio + WAV
    if nid == cur_selected {
        if p.sample_rate >= 8000 {
            sel_pipe.cur_sr = p.sample_rate;
        }
        sel_pipe.dsp_engine.update_config(dsp_cfg.clone(), sel_pipe.cur_sr);
        let processed = sel_pipe.dsp_engine.process_block(
            &p.m1,
            &p.m2,
            &p.m3,
            sel_pipe.cur_sr,
            rt.last_tdoa.angle_deg,
            rt.last_tdoa.confidence,
        );
        sel_pipe.last_dsp_metrics = processed.metrics;

        push_ring_i16(&mut sel_pipe.disp_rings[0], &p.m1, 512);
        push_ring_i16(&mut sel_pipe.disp_rings[1], &p.m2, 512);
        push_ring_i16(&mut sel_pipe.disp_rings[2], &p.m3, 512);
        push_ring_i16(&mut sel_pipe.disp_rings[3], &processed.mono, 512);

        sel_pipe.spectrum.push_samples(&processed.mono);

        let ch_flag: u8 = if processed.stereo.is_some() { 2 } else { 1 };
        let pcm_out: &[i16] = processed.stereo.as_deref().unwrap_or(&processed.mono);

        state.aplay.push_pcm(sel_pipe.cur_sr, ch_flag as u16, pcm_out);

        {
            let mut rec = state.recorder.lock().unwrap();
            let st = rec.status();
            let allow_selected = !st.auto_triggered
                || sel_pipe.auto_evidence_node.as_deref() == Some(nid)
                || sel_pipe.auto_evidence_node.is_none();
            if allow_selected {
                rec.push_block_with_seq(
                    sel_pipe.cur_sr,
                    nid,
                    Some(p.seq),
                    p.is_plc,
                    &p.m1,
                    &p.m2,
                    &p.m3,
                    &processed.mono,
                );
            }
            if !rec.status().active {
                sel_pipe.auto_evidence_node = None;
            }
        }

        if state.audio_tx.receiver_count() > 0 {
            sel_pipe.pcm_bytes_buf.clear();
            sel_pipe.pcm_bytes_buf.extend_from_slice(&sel_pipe.cur_sr.to_le_bytes());
            sel_pipe.pcm_bytes_buf.push(ch_flag);
            sel_pipe.pcm_bytes_buf.push(0);
            sel_pipe.pcm_bytes_buf.push(0);
            sel_pipe.pcm_bytes_buf.push(0);
            for &s in pcm_out {
                sel_pipe.pcm_bytes_buf.extend_from_slice(&s.to_le_bytes());
            }
            let _ = state.audio_tx.send(sel_pipe.pcm_bytes_buf.clone());
        }
    } else if sel_pipe.auto_evidence_node.as_deref() == Some(nid) {
        let mut rec = state.recorder.lock().unwrap();
        rec.push_block_with_seq(
            rt.sample_rate.max(8000),
            nid,
            Some(p.seq),
            p.is_plc,
            &p.m1,
            &p.m2,
            &p.m3,
            &p.m1,
        );
        if !rec.status().active {
            sel_pipe.auto_evidence_node = None;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_tracker_output(
    state: &Arc<AppState>,
    rt: &mut NodeRuntime,
    nid: &str,
    tr_out: TrackerOutput,
    now: Instant,
    cur_selected: &str,
    dsp_cfg: &DspConfig,
    sel_pipe: &mut SelectedNodePipe,
) {
    for p in tr_out.ordered {
        process_ordered_node_packet(state, rt, nid, p, now, cur_selected, dsp_cfg, sel_pipe);
    }
    if !tr_out.late_recovered.is_empty() {
        let mut rec = state.recorder.lock().unwrap();
        if rec.status().active {
            for lp in tr_out.late_recovered {
                let n = lp.m1.len().min(lp.m2.len()).min(lp.m3.len());
                let mut mono = Vec::with_capacity(n);
                for i in 0..n {
                    let avg = ((lp.m1[i] as i32) + (lp.m2[i] as i32) + (lp.m3[i] as i32)) / 3;
                    mono.push(avg as i16);
                }
                rec.patch_late_block(nid, lp.seq, &lp.m1, &lp.m2, &lp.m3, &mono);
            }
        }
    }
    if !tr_out.nack_requests.is_empty() {
        if let Some(peer) = rt.peer_addr {
            if let Some(ref ntx) = *state.nack_tx.lock().unwrap() {
                for (seq_start, bitmap) in tr_out.nack_requests {
                    let bytes = build_bsnk_bytes(nid, seq_start, bitmap).to_vec();
                    let _ = ntx.try_send((peer, bytes));
                }
            }
        }
    }
}

async fn run_audio_pipeline(state: Arc<AppState>, mut pkt_rx: mpsc::Receiver<InboundDatagram>) {
    let mut nodes_rt: BTreeMap<String, NodeRuntime> = BTreeMap::new();
    let mut sel_pipe = SelectedNodePipe {
        dsp_engine: AudioDspEngine::new(32000, DspConfig::default()),
        cur_sr: 32000_u32,
        disp_rings: [
            VecDeque::with_capacity(1024),
            VecDeque::with_capacity(1024),
            VecDeque::with_capacity(1024),
            VecDeque::with_capacity(1024),
        ],
        spectrum: SpectrumAnalyzer::new(),
        last_selected_seen: String::from("Nó A"),
        last_dsp_metrics: DspMetrics::default(),
        pcm_bytes_buf: Vec::<u8>::with_capacity(4096),
        auto_evidence_node: None,
        last_auto_rec_at: None,
    };

    let pipeline_start = Instant::now();
    let mut last_telemetry = pipeline_start;
    let mut last_mqtt_pub = pipeline_start;
    let mut last_aggregation = pipeline_start;
    let mut triangulator = TriangulationTracker::new();

    loop {
        let wait_res = tokio::time::timeout(Duration::from_millis(12), pkt_rx.recv()).await;
        let now = Instant::now();

        let dsp_cfg = state.dsp_config.read().unwrap().clone();

        // Comandos de captura espectral aplicados ao engine DSP do nó selecionado
        if let Some(dur) = state.capture_noise_req.lock().unwrap().take() {
            sel_pipe.dsp_engine.start_noise_capture(dur);
        }
        if state.clear_noise_req.swap(false, Ordering::AcqRel) {
            sel_pipe.dsp_engine.clear_noise_profile();
        }

        let cur_selected = {
            let sel = state.selected_node.read().unwrap();
            if *sel != sel_pipe.last_selected_seen {
                for r in &mut sel_pipe.disp_rings {
                    r.clear();
                }
                sel_pipe.spectrum = SpectrumAnalyzer::new();
                sel_pipe.last_selected_seen = sel.clone();
            }
            sel.clone()
        };

        if let Ok(Some(dgram)) = wait_res {
            let (nid, sr_hint) = match &dgram.frame {
                InboundFrame::Audio(p) | InboundFrame::Adpcm { pkt: p, .. } => {
                    (p.node_id.clone(), p.sample_rate)
                }
                InboundFrame::Fec(f) => (f.node_id.clone(), f.sample_rate),
                InboundFrame::Status(st) => (st.node_id.clone(), 32000),
            };

            // Se o nó ainda não estiver em room_config, adiciona automaticamente com posição padrão
            {
                let needs_insert = !state.room_config.read().unwrap().nodes.contains_key(&nid);
                if needs_insert {
                    let mut room_w = state.room_config.write().unwrap();
                    if !room_w.nodes.contains_key(&nid) {
                        let idx = room_w.nodes.len();
                        let rw = room_w.warehouse.width;
                        let rh = room_w.warehouse.height;
                        let px = (rw * 0.25 * ((idx % 3 + 1) as f64)).clamp(0.2, rw - 0.2);
                        let py = (rh * 0.35).clamp(0.2, rh - 0.2);
                        room_w.nodes.insert(
                            nid.clone(),
                            NodePlacement {
                                x: px,
                                y: py,
                                z: 1.4,
                                mount: ArrayMount::Horizontal,
                                mode: "360".to_string(),
                                direction: 0.0,
                            },
                        );
                        let _ = room_w.save(&state.room_path);
                    }
                }
            }

            let rt = nodes_rt
                .entry(nid.clone())
                .or_insert_with(|| NodeRuntime::new(sr_hint));
            if let Some(addr) = dgram.peer_addr {
                rt.peer_addr = Some(addr);
                state.node_peers.write().unwrap().insert(nid.clone(), addr);
            } else if matches!(
                dgram.frame,
                InboundFrame::Audio(_) | InboundFrame::Adpcm { .. } | InboundFrame::Status(_)
            ) {
                rt.peer_addr = None;
                state.node_peers.write().unwrap().remove(&nid);
            }
            rt.tracker.set_nack_enabled(rt.peer_addr.is_some());

            if let InboundFrame::Status(st) = dgram.frame {
                rt.paused = st.paused;
                rt.codec_adpcm = st.codec_adpcm;
                rt.gain_db = st.gain_db;
                rt.rssi_dbm = st.rssi_dbm;
                rt.peers_count = st.peers_count;
                rt.led_blinking = st.led_blinking;
                rt.last_status_at = Some(now);
            } else {
                let tr_out = rt.tracker.push_frame(dgram.frame, now);
                apply_tracker_output(
                    &state,
                    rt,
                    &nid,
                    tr_out,
                    now,
                    &cur_selected,
                    &dsp_cfg,
                    &mut sel_pipe,
                );
            }
        }

        // Drena quaisquer nós cujo Jitter Buffer atingiu o limite de espera
        for (nid, rt) in &mut nodes_rt {
            let expired = rt.tracker.flush_expired_full(now);
            if !expired.ordered.is_empty()
                || !expired.late_recovered.is_empty()
                || !expired.nack_requests.is_empty()
            {
                apply_tracker_output(
                    &state,
                    rt,
                    nid,
                    expired,
                    now,
                    &cur_selected,
                    &dsp_cfg,
                    &mut sel_pipe,
                );
            }
        }

        // Persistência periódica Leq no SQLite (a cada 60s ou por comando flush)
        let force_flush = state.flush_reports_req.swap(false, Ordering::AcqRel);
        if force_flush || now.duration_since(last_aggregation) >= Duration::from_secs(60) {
            last_aggregation = now;
            for (nid, rt) in &mut nodes_rt {
                if !rt.agg_spl_samples.is_empty() {
                    let leq = energy_leq_db(&rt.agg_spl_samples);
                    let pk = rt.agg_peak_spl.max(leq);
                    state.db.save_aggregation(nid, leq, pk, rt.agg_events);
                    rt.agg_spl_samples.clear();
                    rt.agg_peak_spl = 0.0;
                    rt.agg_events = 0;
                }
            }
        }

        // Emissão de telemetria a ~20 Hz (50 ms)
        if now.duration_since(last_telemetry) >= Duration::from_millis(50) {
            let tri_dt_s = now.duration_since(last_telemetry).as_secs_f64();
            let now_s = now.duration_since(pipeline_start).as_secs_f64();
            last_telemetry = now;

            let room = state.room_config.read().unwrap().clone();
            let src_cfg = state.source_config.read().unwrap().clone();
            let sel_node = state.selected_node.read().unwrap().clone();

            // Monta lista unificada de nós (configurados no galpão + ativos em memória)
            let mut all_ids: Vec<String> = room.nodes.keys().cloned().collect();
            for k in nodes_rt.keys() {
                if !all_ids.contains(k) {
                    all_ids.push(k.clone());
                }
            }

            let mut node_list = Vec::with_capacity(all_ids.len());
            let mut active_rays = Vec::new();
            let mut online_spls = Vec::new();
            let mqtt_online_map = state.mqtt_nodes_online.read().unwrap().clone();
            let mqtt_status_map = state.mqtt_nodes_status.read().unwrap().clone();

            for nid in all_ids {
                let placement = room.nodes.get(&nid).cloned().unwrap_or(NodePlacement {
                    x: room.warehouse.width * 0.5,
                    y: room.warehouse.height * 0.5,
                    z: 1.4,
                    mount: ArrayMount::Horizontal,
                    mode: "360".to_string(),
                    direction: 0.0,
                });

                let mqtt_connected = mqtt_online_map
                    .get(&nid)
                    .map(|t| now.duration_since(*t) < Duration::from_secs(12))
                    .unwrap_or(false);
                let mqtt_st = mqtt_status_map
                    .get(&nid)
                    .filter(|s| now.duration_since(s.updated_at) < Duration::from_secs(12));

                if let Some(rt) = nodes_rt.get(&nid) {
                    let stats = rt.tracker.stats(now);
                    let status_recent = rt
                        .last_status_at
                        .map(|t| now.duration_since(t) < Duration::from_secs(3))
                        .unwrap_or(false);
                    let use_mqtt_st = mqtt_st
                        .map(|ms| {
                            rt.last_status_at
                                .map(|ls| ms.updated_at > ls)
                                .unwrap_or(true)
                        })
                        .unwrap_or(false);
                    let eff_paused = if use_mqtt_st {
                        mqtt_st.and_then(|ms| ms.paused).unwrap_or(rt.paused)
                    } else {
                        rt.paused
                    };
                    let eff_gain = if use_mqtt_st {
                        mqtt_st.and_then(|ms| ms.gain_db).unwrap_or(rt.gain_db)
                    } else {
                        rt.gain_db
                    };
                    let eff_rssi = if use_mqtt_st {
                        mqtt_st.and_then(|ms| ms.rssi_dbm).unwrap_or(rt.rssi_dbm)
                    } else {
                        rt.rssi_dbm
                    };
                    let eff_peers = if use_mqtt_st {
                        mqtt_st.and_then(|ms| ms.peers_count).unwrap_or(rt.peers_count)
                    } else {
                        rt.peers_count
                    };
                    let eff_led = if use_mqtt_st {
                        mqtt_st.and_then(|ms| ms.led_blinking).unwrap_or(rt.led_blinking)
                    } else {
                        rt.led_blinking
                    };

                    let online = stats.connected || status_recent || mqtt_connected;
                    let codec_mode = if use_mqtt_st {
                        match mqtt_st.and_then(|ms| ms.codec_adpcm) {
                            Some(true) => "DET5".to_string(),
                            Some(false) => "DET4".to_string(),
                            None if status_recent => {
                                if rt.codec_adpcm { "DET5".to_string() } else { "DET4".to_string() }
                            }
                            None => stats.protocol.clone(),
                        }
                    } else if status_recent {
                        if rt.codec_adpcm { "DET5".to_string() } else { "DET4".to_string() }
                    } else {
                        stats.protocol.clone()
                    };
                    let local_deg = rt.last_tdoa.angle_deg;
                    let world_deg = wrap_deg_360(local_deg + placement.direction);
                    let in_fov = if placement.mode == "180" || placement.mount == ArrayMount::Vertical {
                        local_deg.abs() <= 95.0
                    } else {
                        true
                    };
                    let node_active = online && !eff_paused && rt.last_tdoa.active && in_fov;
                    if online {
                        if stats.connected && !eff_paused {
                            online_spls.push(rt.spl_db);
                            if node_active {
                                active_rays.push(ActiveNodeRay {
                                    node_id: nid.clone(),
                                    x: placement.x,
                                    y: placement.y,
                                    z: placement.z,
                                    mount: placement.mount,
                                    world_deg,
                                    local_deg,
                                    mode: placement.mode.clone(),
                                    confidence: rt.last_tdoa.confidence,
                                    spl_db: rt.spl_db,
                                    direction_deg: placement.direction,
                                    srp_polar: rt.last_tdoa.srp_polar.clone(),
                                });
                            }
                        }
                    }
                    node_list.push(NodeTelemetry {
                        node_id: nid,
                        online,
                        protocol: stats.protocol,
                        sample_rate: stats.sample_rate,
                        pps: stats.pps,
                        loss_pct: stats.loss_pct,
                        x: placement.x,
                        y: placement.y,
                        z: placement.z,
                        mount: placement.mount,
                        mode: placement.mode,
                        direction: placement.direction,
                        rms: rt.rms,
                        dbfs: rt.dbfs,
                        spl_db: rt.spl_db,
                        spl_peak_db: rt.spl_peak_db,
                        dom_freq_hz: rt.dom_freq_hz,
                        band_db: rt.band_db,
                        local_angle_deg: local_deg,
                        world_angle_deg: world_deg,
                        elevation_deg: rt.last_tdoa.elevation_deg,
                        confidence: rt.last_tdoa.confidence,
                        srp_contrast: rt.last_tdoa.srp_contrast,
                        active: node_active,
                        paused: eff_paused,
                        codec_mode,
                        gain_db: eff_gain,
                        rssi_dbm: eff_rssi,
                        peers_count: eff_peers,
                        led_blinking: eff_led,
                        mqtt_connected,
                        srp_energy_db: if online {
                            rt.last_tdoa.srp_energy_db.clone()
                        } else {
                            Vec::new()
                        },
                    });
                } else {
                    let codec_mode = match mqtt_st.and_then(|ms| ms.codec_adpcm) {
                        Some(true) => "DET5".to_string(),
                        Some(false) => "DET4".to_string(),
                        None => "—".to_string(),
                    };
                    node_list.push(NodeTelemetry {
                        node_id: nid,
                        online: mqtt_connected,
                        protocol: "—".to_string(),
                        sample_rate: 0,
                        pps: 0.0,
                        loss_pct: 0.0,
                        x: placement.x,
                        y: placement.y,
                        z: placement.z,
                        mount: placement.mount,
                        mode: placement.mode,
                        direction: placement.direction,
                        rms: 0.0,
                        dbfs: -90.0,
                        spl_db: 0.0,
                        spl_peak_db: 0.0,
                        dom_freq_hz: 0.0,
                        band_db: [-90.0; 3],
                        local_angle_deg: 0.0,
                        world_angle_deg: placement.direction,
                        elevation_deg: 0.0,
                        confidence: 0.0,
                        srp_contrast: 0.0,
                        active: false,
                        paused: mqtt_st.and_then(|ms| ms.paused).unwrap_or(false),
                        codec_mode,
                        gain_db: mqtt_st.and_then(|ms| ms.gain_db).unwrap_or(9),
                        rssi_dbm: mqtt_st.and_then(|ms| ms.rssi_dbm).unwrap_or(0),
                        peers_count: mqtt_st.and_then(|ms| ms.peers_count).unwrap_or(0),
                        led_blinking: mqtt_st.and_then(|ms| ms.led_blinking).unwrap_or(false),
                        mqtt_connected,
                        srp_energy_db: Vec::new(),
                    });
                }
            }

            let triangulated_sources =
                triangulator.update(&active_rays, &room.warehouse, now_s, tri_dt_s);
            let max_spl_db = online_spls.iter().copied().fold(0.0_f64, f64::max);
            let avg_spl_db = if online_spls.is_empty() {
                0.0
            } else {
                online_spls.iter().sum::<f64>() / (online_spls.len() as f64)
            };
            let nr15_level = if max_spl_db >= 85.0 {
                "CRITICAL"
            } else if max_spl_db >= 82.0 {
                "WARNING"
            } else {
                "NORMAL"
            };
            let dose_8h_pct = if online_spls.is_empty() {
                0.0
            } else {
                nr15_dose_8h_pct(max_spl_db)
            };
            let max_exposure_min = if online_spls.is_empty() {
                None
            } else {
                nr15_max_exposure_minutes(max_spl_db)
            };
            let nr15 = Nr15Summary {
                max_spl_db,
                avg_spl_db,
                dose_8h_pct,
                max_exposure_min,
                level: nr15_level,
                online_count: online_spls.len(),
                total_count: node_list.len(),
            };

            let (sel_stats, sel_mics, sel_tdoa, sel_sr) = if let Some(rt) = nodes_rt.get(&sel_node) {
                (
                    rt.tracker.stats(now),
                    rt.last_mics.clone(),
                    rt.last_tdoa.clone(),
                    rt.sample_rate.max(8000),
                )
            } else {
                (
                    NetworkStats::default(),
                    Default::default(),
                    TdoaEstimate::default(),
                    sel_pipe.cur_sr,
                )
            };

            let spectrum_db = sel_pipe.spectrum.compute_bins_db().to_vec();
            let rec_status = {
                let mut rec = state.recorder.lock().unwrap();
                rec.check_auto_timeout();
                let st = rec.status();
                if !st.active {
                    sel_pipe.auto_evidence_node = None;
                }
                st
            };

            let mqtt_snap = state.mqtt.snapshot();
            let snapshot = TelemetrySnapshot {
                selected_node: sel_node,
                nodes: node_list,
                triangulated_sources,
                nr15,
                network: sel_stats,
                mics: sel_mics,
                dsp_metrics: sel_pipe.last_dsp_metrics,
                tdoa: TdoaTelemetry {
                    algorithm: sel_tdoa.algorithm,
                    mount: sel_tdoa.mount,
                    sector_180: sel_tdoa.sector_180,
                    angle_deg: sel_tdoa.angle_deg,
                    raw_angle_deg: sel_tdoa.raw_angle_deg,
                    elevation_deg: sel_tdoa.elevation_deg,
                    t12_us: sel_tdoa.t12_us,
                    t13_us: sel_tdoa.t13_us,
                    t23_us: sel_tdoa.t23_us,
                    closure_err_us: sel_tdoa.closure_err_us,
                    confidence: sel_tdoa.confidence,
                    srp_contrast: sel_tdoa.srp_contrast,
                    srp_polar: sel_tdoa.srp_polar,
                    srp_energy_db: sel_tdoa.srp_energy_db,
                    adaptive_floor_rms: sel_tdoa.adaptive_floor_rms,
                    onset_detected: sel_tdoa.onset_detected,
                    noise_weighted: sel_tdoa.noise_weighted,
                    active: sel_tdoa.active,
                },
                waveform: WaveformPayload {
                    m1: decimate_ring(&sel_pipe.disp_rings[0], 256),
                    m2: decimate_ring(&sel_pipe.disp_rings[1], 256),
                    m3: decimate_ring(&sel_pipe.disp_rings[2], 256),
                    processed: decimate_ring(&sel_pipe.disp_rings[3], 256),
                },
                spectrum_db,
                noise_spectrum_db: sel_pipe.dsp_engine.noise_spectrum_db(),
                nyquist_hz: (sel_sr as f64) * 0.5,
                aplay_available: state.aplay.is_available(),
                aplay_enabled: state.aplay.is_enabled(),
                recording: rec_status,
                room_config: room,
                source_config: src_cfg,
                dsp_config: dsp_cfg,
                serial_ports: list_serial_ports(),
                mqtt: mqtt_snap,
            };

            *state.latest_snapshot.write().unwrap() = Some(snapshot.clone());

            if state.telemetry_tx.receiver_count() > 0 {
                if let Ok(json) = serde_json::to_string(&snapshot) {
                    let _ = state.telemetry_tx.send(json);
                }
            }

            if now.duration_since(last_mqtt_pub) >= Duration::from_millis(500) {
                last_mqtt_pub = now;
                let slim_nodes: Vec<serde_json::Value> = snapshot
                    .nodes
                    .iter()
                    .map(|n| {
                        serde_json::json!({
                            "node_id": n.node_id,
                            "online": n.online,
                            "protocol": n.protocol,
                            "sample_rate": n.sample_rate,
                            "pps": n.pps,
                            "loss_pct": n.loss_pct,
                            "spl_db": n.spl_db,
                            "spl_peak_db": n.spl_peak_db,
                            "world_angle_deg": n.world_angle_deg,
                            "confidence": n.confidence,
                            "active": n.active,
                            "paused": n.paused,
                            "codec_mode": n.codec_mode,
                            "gain_db": n.gain_db,
                            "rssi_dbm": n.rssi_dbm,
                            "peers_count": n.peers_count,
                            "led_blinking": n.led_blinking,
                            "mqtt_connected": n.mqtt_connected,
                        })
                    })
                    .collect();

                for n in &snapshot.nodes {
                    if n.online {
                        let key = node_mqtt_key(&n.node_id);
                        let node_json = serde_json::json!({
                            "node_id": n.node_id,
                            "online": n.online,
                            "paused": n.paused,
                            "spl_db": (n.spl_db * 10.0).round() / 10.0,
                            "spl_peak_db": (n.spl_peak_db * 10.0).round() / 10.0,
                            "world_angle_deg": (n.world_angle_deg * 10.0).round() / 10.0,
                            "confidence": n.confidence,
                            "codec_mode": n.codec_mode,
                            "gain_db": n.gain_db,
                            "rssi_dbm": n.rssi_dbm,
                            "peers_count": n.peers_count,
                            "mqtt_connected": n.mqtt_connected,
                        });
                        state.mqtt.publish_server(
                            &format!("backsense/nodes/{key}/telemetry"),
                            node_json.to_string().into_bytes(),
                            false,
                        );
                    }
                }

                let mqtt_summary = serde_json::json!({
                    "selected_node": snapshot.selected_node,
                    "nodes": slim_nodes,
                    "triangulated_sources": snapshot.triangulated_sources,
                    "nr15": snapshot.nr15,
                    "network": snapshot.network,
                    "mqtt": snapshot.mqtt,
                });
                state.mqtt.publish_server(
                    "backsense/telemetry",
                    mqtt_summary.to_string().into_bytes(),
                    false,
                );
            }
        }
    }
}

async fn index_handler() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn config_room_handler() -> Html<&'static str> {
    Html(CONFIG_ROOM_HTML)
}

async fn css_handler() -> Response {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLE_CSS).into_response()
}

async fn app_js_handler() -> Response {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        APP_JS,
    )
        .into_response()
}

async fn config_room_js_handler() -> Response {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        CONFIG_ROOM_JS,
    )
        .into_response()
}

#[derive(Serialize)]
struct InitialStateResponse {
    selected_node: String,
    room_config: RoomConfig,
    source_config: SourceConfig,
    dsp_config: DspConfig,
    serial_ports: Vec<String>,
    aplay_available: bool,
    aplay_enabled: bool,
    recording: RecordingStatus,
    recordings: Vec<RecordingFileInfo>,
    profiles: Vec<AudioProfileInfo>,
}

async fn api_state(State(state): State<Arc<AppState>>) -> Json<InitialStateResponse> {
    let (recording, recordings) = {
        let rec = state.recorder.lock().unwrap();
        (rec.status(), rec.list_files())
    };
    let profiles = state.profiles.lock().unwrap().list();
    Json(InitialStateResponse {
        selected_node: state.selected_node.read().unwrap().clone(),
        room_config: state.room_config.read().unwrap().clone(),
        source_config: state.source_config.read().unwrap().clone(),
        dsp_config: state.dsp_config.read().unwrap().clone(),
        serial_ports: list_serial_ports(),
        aplay_available: state.aplay.is_available(),
        aplay_enabled: state.aplay.is_enabled(),
        recording,
        recordings,
        profiles,
    })
}

async fn api_get_room(State(state): State<Arc<AppState>>) -> Json<RoomConfig> {
    Json(state.room_config.read().unwrap().clone())
}

async fn api_save_room(
    State(state): State<Arc<AppState>>,
    Json(cfg): Json<RoomConfig>,
) -> Json<RoomConfig> {
    state.update_room_config(cfg);
    Json(state.room_config.read().unwrap().clone())
}

#[derive(Deserialize)]
struct PeriodQuery {
    #[serde(default = "default_period")]
    period: String,
}

fn default_period() -> String {
    "daily".to_string()
}

async fn api_reports(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PeriodQuery>,
) -> Json<ReportsData> {
    Json(state.db.get_reports(&q.period))
}

async fn api_reports_csv(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PeriodQuery>,
) -> Response {
    let csv = state.db.export_csv(&q.period);
    let fname = format!("relatorio_backsense_{}.csv", q.period);
    attachment_response("text/csv; charset=utf-8", &fname, csv.into_bytes())
}

fn attachment_response(content_type: &'static str, filename: &str, bytes: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", filename),
            ),
        ],
        bytes,
    )
        .into_response()
}

async fn api_list_recordings(State(state): State<Arc<AppState>>) -> Json<Vec<RecordingFileInfo>> {
    let rec = state.recorder.lock().unwrap();
    Json(rec.list_files())
}

async fn api_download_recording(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !is_safe_wav_filename(&name) {
        return (StatusCode::BAD_REQUEST, "Nome de arquivo inválido").into_response();
    }
    let path = {
        let rec = state.recorder.lock().unwrap();
        rec.out_dir().join(&name)
    };
    match tokio::task::spawn_blocking(move || std::fs::read(&path)).await {
        Ok(Ok(bytes)) => attachment_response("audio/wav", &name, bytes),
        _ => (StatusCode::NOT_FOUND, "Arquivo não encontrado").into_response(),
    }
}

async fn api_delete_recording(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !is_safe_wav_filename(&name) {
        return (StatusCode::BAD_REQUEST, "Nome inválido").into_response();
    }
    let path = {
        let rec = state.recorder.lock().unwrap();
        rec.out_dir().join(&name)
    };
    match tokio::task::spawn_blocking(move || std::fs::remove_file(&path)).await {
        Ok(Ok(_)) => StatusCode::NO_CONTENT.into_response(),
        _ => (StatusCode::NOT_FOUND, "Arquivo não encontrado").into_response(),
    }
}

#[derive(Deserialize)]
struct SaveProfileRequest {
    name: String,
    dsp_config: Option<DspConfig>,
}

async fn api_list_profiles(State(state): State<Arc<AppState>>) -> Json<Vec<AudioProfileInfo>> {
    Json(state.profiles.lock().unwrap().list())
}

async fn api_save_profile(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SaveProfileRequest>,
) -> Response {
    let cfg = req
        .dsp_config
        .unwrap_or_else(|| state.dsp_config.read().unwrap().clone());
    let store = state.profiles.lock().unwrap();
    match store.save(&req.name, cfg) {
        Ok(info) => (StatusCode::CREATED, Json(info)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            format!("Falha ao salvar perfil: {}", e),
        )
            .into_response(),
    }
}

async fn api_download_profile(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !is_safe_profile_filename(&name) {
        return (StatusCode::BAD_REQUEST, "Nome de arquivo inválido").into_response();
    }
    match state.profiles.lock().unwrap().read_raw(&name) {
        Ok(bytes) => attachment_response("application/json", &name, bytes),
        Err(_) => (StatusCode::NOT_FOUND, "Perfil não encontrado").into_response(),
    }
}

async fn api_apply_profile(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !is_safe_profile_filename(&name) {
        return (StatusCode::BAD_REQUEST, "Nome de arquivo inválido").into_response();
    }
    let loaded: Result<AudioProfile, _> = state.profiles.lock().unwrap().load(&name);
    match loaded {
        Ok(profile) => {
            *state.dsp_config.write().unwrap() = profile.dsp_config.clone();
            (StatusCode::OK, Json(profile)).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "Perfil não encontrado ou inválido").into_response(),
    }
}

async fn api_delete_profile(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !is_safe_profile_filename(&name) {
        return (StatusCode::BAD_REQUEST, "Nome inválido").into_response();
    }
    match state.profiles.lock().unwrap().delete(&name) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Perfil não encontrado").into_response(),
    }
}

async fn ws_telemetry_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> Response {
    ws.on_upgrade(move |socket| handle_telemetry_socket(socket, state))
}

async fn handle_telemetry_socket(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.telemetry_tx.subscribe();

    let initial_json = {
        let snap_opt = state.latest_snapshot.read().unwrap().clone();
        snap_opt.and_then(|snap| serde_json::to_string(&snap).ok())
    };
    if let Some(json) = initial_json {
        if socket.send(Message::Text(json)).await.is_err() {
            return;
        }
    }

    loop {
        tokio::select! {
            recv = rx.recv() => {
                match recv {
                    Ok(msg) => {
                        if socket.send(Message::Text(msg)).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            inbound = socket.next() => {
                match inbound {
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(cmd) = serde_json::from_str::<ClientCommand>(&txt) {
                            apply_client_command(&state, cmd);
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Binary(_))) => {}
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                }
            }
        }
    }
}

fn apply_client_command(state: &Arc<AppState>, cmd: ClientCommand) {
    match cmd {
        ClientCommand::SetDsp { config } => {
            let mut san = config.sanitized();
            // Migra automaticamente abas antigas em cache que ainda enviavam o offset antigo de 120 dB
            if (san.spl_offset_db - 120.0).abs() < 0.01 {
                san.spl_offset_db = 88.0;
            }
            *state.dsp_config.write().unwrap() = san;
        }
        ClientCommand::SetSource { config } => {
            state.switch_source(config);
        }
        ClientCommand::SetSimParams {
            source_x,
            source_y,
            angle_deg,
            auto_orbit,
            signal,
            snr_db,
        } => {
            let room = state.room_config.read().unwrap().clone();
            let mut cfg = state.source_config.write().unwrap();
            if let (Some(sx), Some(sy)) = (source_x, source_y) {
                cfg.sim_source_x = sx.clamp(0.05, room.warehouse.width - 0.05);
                cfg.sim_source_y = sy.clamp(0.05, room.warehouse.height - 0.05);
            } else if let Some(ang) = angle_deg {
                // Posiciona fonte a 1,5 m do centro do galpão na direção solicitada
                let rad = ang.to_radians();
                cfg.sim_source_x = (room.warehouse.width * 0.5 + 1.1 * rad.sin())
                    .clamp(0.05, room.warehouse.width - 0.05);
                cfg.sim_source_y = (room.warehouse.height * 0.5 - 1.1 * rad.cos())
                    .clamp(0.05, room.warehouse.height - 0.05);
            }
            if let Some(orbit) = auto_orbit {
                cfg.sim_auto_orbit = orbit;
            }
            cfg.sim_signal = signal;
            cfg.sim_snr_db = snr_db.clamp(-5.0, 60.0);
        }
        ClientCommand::SelectNode { node_id } => {
            *state.selected_node.write().unwrap() = normalize_node_id(&node_id);
        }
        ClientCommand::SetAplay { enabled } => {
            state.aplay.set_enabled(enabled);
        }
        ClientCommand::CaptureNoiseProfile { duration_sec } => {
            let dur = duration_sec.unwrap_or(1.5).clamp(0.2, 5.0);
            *state.capture_noise_req.lock().unwrap() = Some(dur);
        }
        ClientCommand::ClearNoiseProfile => {
            state.clear_noise_req.store(true, Ordering::Release);
        }
        ClientCommand::StartRecording => {
            let sr = state
                .latest_snapshot
                .read()
                .unwrap()
                .as_ref()
                .map(|s| s.network.sample_rate)
                .filter(|&r| r >= 8000)
                .unwrap_or(32000);
            let mut rec = state.recorder.lock().unwrap();
            if let Err(e) = rec.start(sr) {
                eprintln!("[Gravador] Erro ao iniciar: {}", e);
            }
        }
        ClientCommand::StopRecording => {
            let mut rec = state.recorder.lock().unwrap();
            rec.stop();
        }
        ClientCommand::SaveRoomConfig { config } => {
            state.update_room_config(config);
        }
        ClientCommand::RemoteControl {
            target_node,
            action,
            value,
        } => {
            let _ = dispatch_remote_control(state, &target_node, &action, value);
        }
        ClientCommand::SetMqttExternal { addr } => {
            let clean = addr.trim().to_string();
            state
                .mqtt
                .set_external_broker(if clean.is_empty() { None } else { Some(clean) });
        }
        ClientCommand::FlushReports => {
            state.flush_reports_req.store(true, Ordering::Release);
        }
        ClientCommand::RefreshPorts => {}
    }
}

fn node_mqtt_key(node_id: &str) -> String {
    let trimmed = node_id.trim();
    if trimmed.is_empty()
        || trimmed == "*"
        || trimmed.eq_ignore_ascii_case("ALL")
        || trimmed.eq_ignore_ascii_case("GLOBAL")
    {
        return "all".to_string();
    }
    if let Some(ch) = trimmed.chars().rev().find(|c| c.is_ascii_alphanumeric()) {
        return ch.to_ascii_lowercase().to_string();
    }
    "a".to_string()
}

fn dispatch_remote_control(
    state: &Arc<AppState>,
    target_node: &str,
    action: &str,
    value: i32,
) -> usize {
    dispatch_remote_control_inner(state, target_node, action, value, None, true)
}

fn dispatch_remote_control_inner(
    state: &Arc<AppState>,
    target_node: &str,
    action: &str,
    value: i32,
    override_cmd_seq: Option<u32>,
    publish_mqtt: bool,
) -> usize {
    let act_norm = action.trim().to_ascii_lowercase();
    let (opcode, param, propagate_p2p) = match act_norm.as_str() {
        "pause" => (RemoteOpcode::Pause, 1, false),
        "resume" => (RemoteOpcode::Pause, 0, false),
        "blink" => (RemoteOpcode::BlinkLed, if value <= 0 { 40 } else { value.clamp(5, 120) as i8 }, false),
        "p2p_sync_blink" => (RemoteOpcode::BlinkLed, if value <= 0 { 40 } else { value.clamp(5, 120) as i8 }, true),
        "p2p_sync_pause" => (RemoteOpcode::Pause, if value != 0 { 1 } else { 0 }, true),
        "set_gain" => (RemoteOpcode::SetGainDb, value.clamp(-6, 18) as i8, false),
        "set_codec" => (RemoteOpcode::SetCodec, if value != 0 { 1 } else { 0 }, false),
        "reelect" => (RemoteOpcode::ReelectId, 0, false),
        "reboot" => (RemoteOpcode::Reboot, 0, false),
        _ => return 0,
    };

    // Preserva cmd_seq quando originado via MQTT para que o ESP32 deduplice sem executar duas vezes
    let cmd_seq = override_cmd_seq
        .filter(|&s| s > 0)
        .unwrap_or_else(|| state.remote_cmd_seq.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1));
    let from_mqtt_without_seq = !publish_mqtt && override_cmd_seq.is_none();
    let is_all = target_node.trim().is_empty()
        || target_node.trim() == "*"
        || target_node.eq_ignore_ascii_case("ALL")
        || target_node.eq_ignore_ascii_case("GLOBAL");
    let target_label = if propagate_p2p || is_all { "ALL" } else { target_node };

    let mut sent = 0usize;
    if let Some(ntx) = state.nack_tx.lock().unwrap().clone() {
        let peers_map = state.node_peers.read().unwrap().clone();
        let mqtt_online = if from_mqtt_without_seq {
            let now = Instant::now();
            state
                .mqtt_nodes_online
                .read()
                .unwrap()
                .iter()
                .filter(|(_, ts)| now.duration_since(**ts) < Duration::from_secs(12))
                .map(|(k, _)| k.clone())
                .collect::<std::collections::BTreeSet<String>>()
        } else {
            std::collections::BTreeSet::new()
        };
        let bytes = build_bscm_bytes(target_label, opcode, param, propagate_p2p, cmd_seq).to_vec();

        if from_mqtt_without_seq {
            // MQTT sem cmd_seq já foi entregue aos nós MQTT; envia UDP só para nós UDP sem MQTT ativo
            let non_mqtt_bytes = if propagate_p2p {
                build_bscm_bytes(target_label, opcode, param, false, cmd_seq).to_vec()
            } else {
                bytes
            };
            if is_all || propagate_p2p {
                for (nid, addr) in &peers_map {
                    if !mqtt_online.contains(nid) && ntx.try_send((*addr, non_mqtt_bytes.clone())).is_ok() {
                        sent += 1;
                    }
                }
            } else {
                let norm = normalize_node_id(target_node);
                if !mqtt_online.contains(&norm) {
                    if let Some(addr) = peers_map.get(&norm) {
                        if ntx.try_send((*addr, non_mqtt_bytes)).is_ok() {
                            sent = 1;
                        }
                    }
                }
            }
        } else if propagate_p2p {
            // Envia apenas para um nó inicial; o ESP32 propaga via P2P UDP :5008 aos outros ESPs
            if let Some((_, addr)) = peers_map.iter().next() {
                if ntx.try_send((*addr, bytes)).is_ok() {
                    sent = 1;
                }
            }
        } else if is_all {
            for addr in peers_map.values() {
                if ntx.try_send((*addr, bytes.clone())).is_ok() {
                    sent += 1;
                }
            }
        } else {
            let norm = normalize_node_id(target_node);
            if let Some(addr) = peers_map.get(&norm) {
                if ntx.try_send((*addr, bytes)).is_ok() {
                    sent = 1;
                }
            }
        }
    }

    if publish_mqtt {
        let topic = if propagate_p2p {
            "backsense/p2p/cmd".to_string()
        } else if is_all {
            "backsense/nodes/all/cmd".to_string()
        } else {
            format!("backsense/nodes/{}/cmd", node_mqtt_key(target_node))
        };
        let payload = serde_json::json!({
            "target": target_label,
            "action": act_norm,
            "value": value,
            "cmd_seq": cmd_seq,
        });
        state
            .mqtt
            .publish_server(&topic, payload.to_string().into_bytes(), false);
        let snap = state.mqtt.snapshot();
        if sent == 0 && (snap.clients_connected > 0 || snap.external_connected) {
            sent = 1;
        }
    }

    sent
}

#[derive(Deserialize)]
struct MqttConfigPayload {
    #[serde(default)]
    external_broker: String,
    #[serde(default)]
    publish_topic: Option<String>,
    #[serde(default)]
    publish_payload: Option<String>,
}

async fn api_mqtt(
    State(state): State<Arc<AppState>>,
    Json(req): Json<MqttConfigPayload>,
) -> Json<serde_json::Value> {
    if let (Some(topic), Some(payload)) = (req.publish_topic, req.publish_payload) {
        let t = topic.trim();
        if !t.is_empty() {
            state.mqtt.publish_server(t, payload.into_bytes(), false);
        }
    } else {
        let clean = req.external_broker.trim().to_string();
        state
            .mqtt
            .set_external_broker(if clean.is_empty() { None } else { Some(clean) });
    }
    Json(serde_json::json!({ "ok": true, "mqtt": state.mqtt.snapshot() }))
}

async fn run_mqtt_inbound_handler(
    state: Arc<AppState>,
    mut app_rx: mpsc::UnboundedReceiver<MqttAppEvent>,
) {
    while let Some(ev) = app_rx.recv().await {
        let topic = ev.topic.trim();
        if let Some(rest) = topic.strip_prefix("backsense/nodes/") {
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.len() == 2 {
                let key = parts[0];
                let kind = parts[1];
                if kind == "status" || kind == "lwt" {
                    let norm_id = normalize_node_id(key);
                    let parsed_st = parse_mqtt_node_status(&ev.payload);
                    let is_offline = parsed_st
                        .as_ref()
                        .map(|s| !s.online)
                        .unwrap_or_else(|| {
                            ev.payload.contains("\"online\":false")
                                || ev.payload.trim().eq_ignore_ascii_case("offline")
                        });
                    let now = Instant::now();
                    {
                        let mut online_map = state.mqtt_nodes_online.write().unwrap();
                        if is_offline {
                            online_map.remove(&norm_id);
                        } else {
                            online_map.insert(norm_id.clone(), now);
                        }
                    }
                    let mut st_map = state.mqtt_nodes_status.write().unwrap();
                    if is_offline {
                        st_map.remove(&norm_id);
                    } else if let Some(st) = parsed_st {
                        st_map.insert(norm_id, st);
                    }
                    continue;
                }
                if kind == "cmd" {
                    let target = if key.eq_ignore_ascii_case("all") {
                        "ALL".to_string()
                    } else {
                        normalize_node_id(key)
                    };
                    if let Some((action, value, cmd_seq_opt)) = parse_mqtt_cmd_payload(&ev.payload) {
                        let _ = dispatch_remote_control_inner(
                            &state,
                            &target,
                            &action,
                            value,
                            cmd_seq_opt,
                            false,
                        );
                    }
                    continue;
                }
            }
        } else if topic == "backsense/p2p/cmd" {
            if let Some((action, value, cmd_seq_opt)) = parse_mqtt_cmd_payload(&ev.payload) {
                let p2p_act = match action.as_str() {
                    "blink" => "p2p_sync_blink".to_string(),
                    "pause" => "p2p_sync_pause".to_string(),
                    "resume" => "p2p_sync_pause".to_string(),
                    _ => action.clone(),
                };
                let val = if action == "pause" {
                    1
                } else if action == "resume" {
                    0
                } else {
                    value
                };
                let _ = dispatch_remote_control_inner(
                    &state,
                    "ALL",
                    &p2p_act,
                    val,
                    cmd_seq_opt,
                    false,
                );
            }
        }
    }
}

fn parse_mqtt_node_status(raw: &str) -> Option<MqttNodeStatus> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("offline") {
        return Some(MqttNodeStatus {
            updated_at: Instant::now(),
            online: false,
            paused: None,
            codec_adpcm: None,
            gain_db: None,
            rssi_dbm: None,
            peers_count: None,
            led_blinking: None,
        });
    }
    let v: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let online = v.get("online").and_then(|x| x.as_bool()).unwrap_or(true);
    let paused = v.get("paused").and_then(|x| x.as_bool());
    let codec_adpcm = v.get("codec").and_then(|x| x.as_str()).and_then(|c| {
        if c.eq_ignore_ascii_case("DET5") {
            Some(true)
        } else if c.eq_ignore_ascii_case("DET4") {
            Some(false)
        } else {
            None
        }
    });
    let gain_db = v
        .get("gain_db")
        .and_then(|x| x.as_i64())
        .map(|g| g.clamp(-6, 18) as i8);
    let rssi_dbm = v
        .get("rssi")
        .and_then(|x| x.as_i64())
        .map(|r| r.clamp(-127, 0) as i8);
    let peers_count = v
        .get("peers")
        .and_then(|x| x.as_u64())
        .map(|p| p.min(255) as u8);
    let led_blinking = v.get("led").and_then(|x| x.as_bool());
    Some(MqttNodeStatus {
        updated_at: Instant::now(),
        online,
        paused,
        codec_adpcm,
        gain_db,
        rssi_dbm,
        peers_count,
        led_blinking,
    })
}

fn parse_mqtt_cmd_payload(raw: &str) -> Option<(String, i32, Option<u32>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let act = v.get("action")?.as_str()?.trim().to_string();
            let val = v.get("value").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
            let cmd_seq = v
                .get("cmd_seq")
                .and_then(|x| x.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n > 0);
            return Some((act, val, cmd_seq));
        }
        return None;
    }
    Some((trimmed.to_string(), 0, None))
}

#[derive(Deserialize)]
struct RemoteControlPayload {
    target_node: String,
    action: String,
    #[serde(default)]
    value: i32,
}

async fn api_remote_control(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RemoteControlPayload>,
) -> Json<serde_json::Value> {
    let sent = dispatch_remote_control(&state, &req.target_node, &req.action, req.value);
    Json(serde_json::json!({ "ok": sent > 0, "dispatched": sent }))
}

async fn ws_audio_handler(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> Response {
    ws.on_upgrade(move |socket| handle_audio_socket(socket, state))
}

async fn handle_audio_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.audio_tx.subscribe();

    let send_task = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(bin) => {
                    if sender.send(Message::Binary(bin)).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });

    while let Some(Ok(msg)) = receiver.next().await {
        if matches!(msg, Message::Close(_)) {
            break;
        }
    }
    send_task.abort();
}

struct CliArgs {
    web_port: u16,
    mqtt_port: u16,
    mqtt_external: Option<String>,
    source_cfg: SourceConfig,
    aplay: bool,
    data_dir: PathBuf,
}

fn default_base_dir() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("Cargo.toml").exists() {
        cwd
    } else if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            if p.ends_with("release") || p.ends_with("debug") {
                return p
                    .parent()
                    .and_then(|t| t.parent())
                    .unwrap_or(p)
                    .to_path_buf();
            }
        }
        cwd
    } else {
        cwd
    }
}

fn parse_cli_args() -> CliArgs {
    let mut web_port = 8080_u16;
    let mut mqtt_port = 1883_u16;
    let mut mqtt_external: Option<String> = None;
    let mut source_cfg = SourceConfig::default();
    let mut aplay = false;
    let mut data_dir = default_base_dir();

    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--web-port" | "--port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse() {
                    web_port = p;
                }
                i += 1;
            }
            "--mqtt-port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse() {
                    mqtt_port = p;
                }
                i += 1;
            }
            "--mqtt-external" if i + 1 < args.len() => {
                mqtt_external = Some(args[i + 1].clone());
                i += 1;
            }
            "--udp-port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse() {
                    source_cfg.kind = InputKind::Udp;
                    source_cfg.udp_port = p;
                }
                i += 1;
            }
            "--ptp-port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse() {
                    source_cfg.ptp_port = p;
                }
                i += 1;
            }
            "--node-id" if i + 1 < args.len() => {
                source_cfg.default_node_id = normalize_node_id(&args[i + 1]);
                i += 1;
            }
            "--serial" if i + 1 < args.len() => {
                source_cfg.kind = InputKind::Serial;
                source_cfg.serial_device = args[i + 1].clone();
                i += 1;
            }
            "--data-dir" if i + 1 < args.len() => {
                data_dir = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            "--sim" => {
                source_cfg.kind = InputKind::Simulator;
            }
            "--aplay" => {
                aplay = true;
            }
            "--help" | "-h" => {
                println!(
                    "BackSense v2.0 — Monitoramento Acústico Multi-Nó + Engenharia DSP\n\
                     Uso: backsense_server [OPÇÕES]\n\
                     --web-port <porta>      Porta da interface Web (padrão: 8080)\n\
                     --mqtt-port <porta>     Porta do Broker MQTT embutido (padrão: 1883)\n\
                     --mqtt-external <addr>  Bridge opcional p/ broker MQTT externo (host:port)\n\
                     --udp-port <porta>      Porta UDP Dual DET3 + Aura25B (padrão: 5005)\n\
                     --ptp-port <porta>   Porta PTP sync legado (padrão: 5007)\n\
                     --node-id <id>       Nó padrão para pacotes DET3/Serial (padrão: 'Nó A')\n\
                     --serial <dev>       Inicia via USB Serial (ex: /dev/ttyACM0)\n\
                     --data-dir <dir>     Pasta base para backsense.db, room_config.json, perfis e WAVs\n\
                     --sim                Inicia no Simulador Acústico Multi-Nó 2D\n\
                     --aplay              Liga saída local via aplay ao iniciar"
                );
                std::process::exit(0);
            }
            _ => {}
        }
        i += 1;
    }

    CliArgs {
        web_port,
        mqtt_port,
        mqtt_external,
        source_cfg,
        aplay,
        data_dir,
    }
}

#[tokio::main]
async fn main() {
    let cli = parse_cli_args();
    let base_dir = cli.data_dir;
    let room_path = base_dir.join("room_config.json");
    let db_path = base_dir.join("backsense.db");
    let recordings_dir = base_dir.join("gravacoes");
    let profiles_dir = base_dir.join("perfis");

    let room_cfg = RoomConfig::load_or_create(&room_path);
    let default_selected = room_cfg
        .nodes
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| "Nó A".to_string());
    let db = Arc::new(NoiseDatabase::open(&db_path).expect("Falha ao inicializar SQLite backsense.db"));

    let (pkt_tx, pkt_rx) = mpsc::channel::<InboundDatagram>(128);
    let (telemetry_tx, _) = broadcast::channel::<String>(32);
    let (audio_tx, _) = broadcast::channel::<Vec<u8>>(64);
    let (mqtt_state, mqtt_app_rx) = MqttBrokerState::new(cli.mqtt_port, cli.mqtt_external);
    spawn_mqtt_services(Arc::clone(&mqtt_state));

    let state = Arc::new(AppState {
        room_path: room_path.clone(),
        room_config: Arc::new(RwLock::new(room_cfg)),
        dsp_config: RwLock::new(DspConfig::default()),
        source_config: Arc::new(RwLock::new(cli.source_cfg.clone())),
        selected_node: RwLock::new(default_selected),
        db: Arc::clone(&db),
        recorder: Mutex::new(WavRecorder::new(recordings_dir.clone())),
        profiles: Mutex::new(ProfileStore::new(profiles_dir.clone())),
        aplay: LocalAplayOutput::new(cli.aplay),
        telemetry_tx,
        audio_tx,
        pkt_tx,
        nack_tx: Mutex::new(None),
        node_peers: RwLock::new(BTreeMap::new()),
        mqtt_nodes_online: RwLock::new(BTreeMap::new()),
        mqtt_nodes_status: RwLock::new(BTreeMap::new()),
        mqtt: Arc::clone(&mqtt_state),
        remote_cmd_seq: AtomicU32::new(0),
        active_source: Mutex::new(None),
        ptp_task: Mutex::new(None),
        latest_snapshot: RwLock::new(None),
        capture_noise_req: Mutex::new(None),
        clear_noise_req: AtomicBool::new(false),
        flush_reports_req: AtomicBool::new(false),
    });

    let beacon_udp_port = cli.source_cfg.udp_port;
    let beacon_mqtt_port = cli.mqtt_port;
    let beacon_web_port = cli.web_port;

    state.switch_source(cli.source_cfg);

    let beacon_stop = Arc::new(AtomicBool::new(false));
    let beacon_stop_bg = Arc::clone(&beacon_stop);
    tokio::spawn(async move {
        run_server_beacon(beacon_udp_port, beacon_mqtt_port, beacon_web_port, beacon_stop_bg).await;
    });

    let mqtt_in_state = Arc::clone(&state);
    tokio::spawn(async move {
        run_mqtt_inbound_handler(mqtt_in_state, mqtt_app_rx).await;
    });

    let pipeline_state = Arc::clone(&state);
    tokio::spawn(async move {
        run_audio_pipeline(pipeline_state, pkt_rx).await;
    });

    let app = Router::new()
        .route("/", get(index_handler))
        .route("/index.html", get(index_handler))
        .route("/config_room.html", get(config_room_handler))
        .route("/style.css", get(css_handler))
        .route("/app.js", get(app_js_handler))
        .route("/config_room.js", get(config_room_js_handler))
        .route("/api/state", get(api_state))
        .route("/api/room", get(api_get_room).post(api_save_room))
        .route("/api/reports", get(api_reports))
        .route("/api/reports/csv", get(api_reports_csv))
        .route("/api/recordings", get(api_list_recordings))
        .route("/api/recordings/:name", get(api_download_recording))
        .route("/api/recordings/:name", delete(api_delete_recording))
        .route("/api/profiles", get(api_list_profiles).post(api_save_profile))
        .route("/api/profiles/:name", get(api_download_profile).delete(api_delete_profile))
        .route("/api/profiles/:name/apply", post(api_apply_profile))
        .route("/api/remote", post(api_remote_control))
        .route("/api/mqtt", post(api_mqtt))
        .route("/ws/telemetry", get(ws_telemetry_handler))
        .route("/ws/audio", get(ws_audio_handler))
        .with_state(Arc::clone(&state));

    let bind_addr = format!("0.0.0.0:{}", cli.web_port);
    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .expect("Falha ao abrir porta HTTP do servidor Web");

    println!("====================================================================");
    println!("  BACKSENSE v2.0 — MONITORAMENTO MULTI-NÓ + DSP RUST");
    println!("  Interface Web:  http://localhost:{}", cli.web_port);
    if let Some(lan_ip) = detect_lan_ipv4() {
        println!("  Acesso na Rede: http://{}:{}", lan_ip, cli.web_port);
    }
    println!(
        "  Auto-IP ESP32:  UDP broadcast :{} (BSSR)",
        BSSR_DISCOVERY_PORT
    );
    println!("  Broker MQTT:    0.0.0.0:{}", cli.mqtt_port);
    println!("  Banco SQLite:   {}", db_path.display());
    println!("  Mapa Galpão:    {}", room_path.display());
    println!("  Gravações WAV:  {}", recordings_dir.display());
    println!("  Perfis Áudio:   {}", profiles_dir.display());
    println!("====================================================================");

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            println!("\nEncerrando BackSense v2.0...");
        })
        .await
        .unwrap();

    beacon_stop.store(true, Ordering::Relaxed);
    if let Some(mut task) = state.active_source.lock().unwrap().take() {
        task.stop();
    }
    if let Some(mut ptp) = state.ptp_task.lock().unwrap().take() {
        ptp.stop();
    }
    state.aplay.set_enabled(false);
    state.recorder.lock().unwrap().stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_channel_hp_meter_rejects_dc_across_blocks() {
        let mut meter = ChannelHpMeter::default();
        let dc_sig = vec![8000_i16; 240];
        let mut rms = 0.0;
        for _ in 0..20 {
            let (r, _, _) = meter.process(&dc_sig, 32000);
            rms = r;
        }
        assert!(rms < 1.0, "DC contínuo deveria zerar após acomodação, rms={rms}");

        let mut tone_rms = 0.0;
        for b in 0..10 {
            let mut blk = vec![0_i16; 240];
            for i in 0..240 {
                let n = (b * 240 + i) as f64;
                blk[i] = (4000.0 * (2.0 * std::f64::consts::PI * 1000.0 * n / 32000.0).sin())
                    .round() as i16;
            }
            let (r, _, _) = meter.process(&blk, 32000);
            tone_rms = r;
        }
        assert!(tone_rms > 2400.0, "Tom de 1 kHz deveria passar sem corte, rms={tone_rms}");
    }

    #[test]
    fn test_level_smoother_300ms_and_peak_hold() {
        let mut s = LevelSmoother::default();
        let dt = 240.0 / 32000.0; // 7.5 ms
        // Primeiro bloco inicia direto próximo ao nível real (não parte de 30 dB)
        let (_, _, spl0, pk0, _, _) = s.update_level([328.0; 3], 460, 88.0, dt);
        assert!(
            (spl0 - 48.0).abs() < 0.5,
            "Primeiro pacote deve inicializar no nível real (~48 dB), obtido={spl0}"
        );
        assert!(pk0 >= spl0);

        // Degrau de +20 dB (~328 -> ~3280 LSB = ~68 dB): em 300 ms (40 blocos) atinge ~63% da energia
        let mut cur_spl = spl0;
        for _ in 0..40 {
            let (_, _, spl, _, _, _) = s.update_level([3280.0; 3], 4640, 88.0, dt);
            cur_spl = spl;
        }
        assert!(
            cur_spl > 64.5 && cur_spl < 67.2,
            "Após 300 ms do degrau de +20 dB (68 dB), SPL esperado ~66 dB, obtido={cur_spl}"
        );

        // Injeta pico alto e volta para sinal baixo: deve manter peak hold por ~1,5 s e depois decair
        let (_, _, _, pk_spike, _, _) = s.update_level([328.0; 3], 16384, 88.0, dt);
        let mut pk_during_hold = pk_spike;
        for _ in 0..150 {
            // 150 * 7.5 ms = 1.125 s (< 1.5 s)
            let (_, _, _, pk, _, _) = s.update_level([328.0; 3], 460, 88.0, dt);
            pk_during_hold = pk;
        }
        assert!(
            (pk_during_hold - pk_spike).abs() < 0.01,
            "Durante 1,5 s de peak hold o pico não deve cair: {pk_spike} vs {pk_during_hold}"
        );

        for _ in 0..160 {
            // +1.2 s após o hold (~0.825 s de queda a 10 dB/s -> cai ~8 dB)
            let (_, _, _, pk, _, _) = s.update_level([328.0; 3], 460, 88.0, dt);
            pk_during_hold = pk;
        }
        assert!(
            pk_during_hold < pk_spike - 6.0 && pk_during_hold > 55.0,
            "Após peak hold deve decair suavemente (~10 dB/s): spike={pk_spike}, depois={pk_during_hold}"
        );
    }

    fn measure_a_weight_gain_db(freq_hz: f64, sr: u32) -> f64 {
        let mut meter = ChannelHpMeter::default();
        let amp = 12000.0_f64;
        let expected_rms = amp / 2.0_f64.sqrt();
        let blk_len = 240usize;
        let mut idx = 0usize;
        // Aquecimento para estabilizar polos graves (20,6 Hz -> 300 ms)
        for _ in 0..40 {
            let blk: Vec<i16> = (0..blk_len)
                .map(|_| {
                    let t = (idx as f64) / (sr as f64);
                    idx += 1;
                    (amp * (2.0 * std::f64::consts::PI * freq_hz * t).sin()).round() as i16
                })
                .collect();
            let _ = meter.process(&blk, sr);
        }
        let mut sum_sq = 0.0_f64;
        let meas_blocks = 16usize;
        for _ in 0..meas_blocks {
            let blk: Vec<i16> = (0..blk_len)
                .map(|_| {
                    let t = (idx as f64) / (sr as f64);
                    idx += 1;
                    (amp * (2.0 * std::f64::consts::PI * freq_hz * t).sin()).round() as i16
                })
                .collect();
            let (rms, _, _) = meter.process(&blk, sr);
            sum_sq += rms * rms;
        }
        let meas_rms = (sum_sq / (meas_blocks as f64)).sqrt();
        20.0 * (meas_rms / expected_rms).max(1e-9).log10()
    }

    #[test]
    fn test_etapa4_a_weighting_iec61672_curve_accuracy() {
        let cases = [
            (63.0_f64, -26.22_f64, 0.30_f64),
            (125.0, -16.19, 0.20),
            (250.0, -8.67, 0.20),
            (500.0, -3.25, 0.15),
            (1000.0, 0.00, 0.05),
            (2000.0, 1.20, 0.15),
            (4000.0, 0.96, 0.20),
            (8000.0, -1.15, 0.30),
        ];
        for &(freq, target_db, tol_db) in &cases {
            let got = measure_a_weight_gain_db(freq, 32000);
            assert!(
                (got - target_db).abs() <= tol_db,
                "IEC 61672 Curva A a {freq} Hz (32 kHz): esperado {target_db:+.2}±{tol_db:.2} dB, obteve {got:+.2} dB"
            );
        }
        // Valida estabilidade normativa também em 16 kHz e 48 kHz
        assert!((measure_a_weight_gain_db(1000.0, 16000)).abs() < 0.06);
        assert!((measure_a_weight_gain_db(125.0, 16000) - (-16.19)).abs() < 0.25);
        assert!((measure_a_weight_gain_db(1000.0, 48000)).abs() < 0.05);
        assert!((measure_a_weight_gain_db(4000.0, 48000) - 0.96).abs() < 0.20);
    }

    #[test]
    fn test_etapa4_nr15_projected_dose_q5() {
        assert!((nr15_dose_8h_pct(85.0) - 100.0).abs() < 1e-6);
        assert!((nr15_dose_8h_pct(90.0) - 200.0).abs() < 1e-6);
        assert!((nr15_dose_8h_pct(80.0) - 50.0).abs() < 1e-6);
        assert_eq!(nr15_dose_8h_pct(0.0), 0.0);

        // Sub-grave forte (63 Hz) que sem dB(A) bateria >90 dB(flat) não deve disparar 82/85 dB(A)
        let db_sub = measure_a_weight_gain_db(63.0, 32000);
        let db_1k = measure_a_weight_gain_db(1000.0, 32000);
        // Com amplitude 12000 (~ -11.7 dBFS) + spl_offset 100 dB -> 1 kHz = ~88.3 dB(A), 63 Hz = ~62.1 dB(A)
        let spl_sub = 88.3 + db_sub;
        let spl_1k = 88.3 + db_1k;
        assert!(spl_sub < 66.0 && spl_1k >= 88.0);
        assert!(nr15_dose_8h_pct(spl_sub) < 10.0);
        assert!(nr15_dose_8h_pct(spl_1k) > 150.0);
    }

    #[test]
    fn benchmark_etapa4_ima_adpcm_vs_pcm_tdoa_and_dba() {
        use crate::protocol::{ima_adpcm_decode_channel, ima_adpcm_encode_channel};
        use crate::tdoa::{arrival_times_for_angle, DoaAlgorithm};

        const SR: u32 = 32000;
        const BLK: usize = 240;
        let test_angles = [-120.0_f64, -45.0, 0.0, 35.0, 140.0];
        let snrs_db = [25.0_f64, 8.0_f64];
        let amps = [4500.0_f64, 350.0_f64];

        let mut max_doa_err_deg = 0.0_f64;
        let mut sum_doa_err_deg = 0.0_f64;
        let mut doa_cases = 0usize;
        let mut max_dba_diff = 0.0_f64;

        for &sig_amp in &amps {
            for &snr_db in &snrs_db {
                for &ang in &test_angles {
                    let delays = arrival_times_for_angle(ang);
                    let mut tdoa_pcm = TdoaEngine::new(SR);
                    let mut tdoa_adpcm = TdoaEngine::new(SR);
                    let mut meter_pcm = ChannelHpMeter::default();
                    let mut meter_adpcm = ChannelHpMeter::default();
                    let mut ring_pcm: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
                    let mut ring_adp: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
                    let mut state_pred = [0_i16; 3];
                    let mut state_idx = [0_u8; 3];
                    let mut rng_state = 0x1234_5678_9ABC_DEF0_u64;

                    let noise_std = sig_amp / 10.0_f64.powf(snr_db / 20.0);

                    // 16 blocos de 240 amostras = 3840 amostras (~120 ms de fala sintética)
                    for blk_idx in 0..16usize {
                        let mut ch_pcm = [vec![0_i16; BLK], vec![0_i16; BLK], vec![0_i16; BLK]];
                        for i in 0..BLK {
                            let t0 = ((blk_idx * BLK + i) as f64) / (SR as f64);
                            for c in 0..3 {
                                rng_state = rng_state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                                let u1 = (((rng_state >> 11) as f64) / ((1u64 << 53) as f64)).max(1e-9);
                                rng_state = rng_state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                                let u2 = ((rng_state >> 11) as f64) / ((1u64 << 53) as f64);
                                let g = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();

                                let t = t0 - delays[c];
                                let voice = (0.55 * (2.0 * std::f64::consts::PI * 280.0 * t).sin()
                                    + 0.40 * (2.0 * std::f64::consts::PI * 1150.0 * t).sin()
                                    + 0.25 * (2.0 * std::f64::consts::PI * 2650.0 * t).sin())
                                    * (0.4 + 0.6 * (2.0 * std::f64::consts::PI * 3.0 * t).sin().abs());
                                ch_pcm[c][i] = (sig_amp * voice + noise_std * g).round().clamp(-32768.0, 32767.0) as i16;
                            }
                        }

                        let mut ch_adp = [Vec::new(), Vec::new(), Vec::new()];
                        for c in 0..3 {
                            let init_p = state_pred[c];
                            let init_i = state_idx[c];
                            let (np, ni, packed) = ima_adpcm_encode_channel(&ch_pcm[c], init_p, init_i);
                            ch_adp[c] = ima_adpcm_decode_channel(init_p, init_i, &packed, BLK);
                            state_pred[c] = np;
                            state_idx[c] = ni;
                        }

                        let (r_pcm, _, _) = meter_pcm.process(&ch_pcm[0], SR);
                        let (r_adp, _, _) = meter_adpcm.process(&ch_adp[0], SR);
                        if blk_idx >= 10 {
                            let db_pcm = 20.0 * (r_pcm / 32768.0).max(1e-9).log10();
                            let db_adp = 20.0 * (r_adp / 32768.0).max(1e-9).log10();
                            max_dba_diff = max_dba_diff.max((db_pcm - db_adp).abs());
                        }

                        for c in 0..3 {
                            ring_pcm[c].extend(ch_pcm[c].iter().map(|&v| v as f32));
                            ring_adp[c].extend(ch_adp[c].iter().map(|&v| v as f32));
                            if ring_pcm[c].len() > 1024 {
                                let drop_n = ring_pcm[c].len() - 1024;
                                ring_pcm[c].drain(0..drop_n);
                                ring_adp[c].drain(0..drop_n);
                            }
                        }

                        if ring_pcm[0].len() == 1024 {
                            let e_pcm = tdoa_pcm.process_with_options(
                                &ring_pcm[0], &ring_pcm[1], &ring_pcm[2], SR, 22.0, DoaAlgorithm::SrpPhat, None,
                            );
                            let e_adp = tdoa_adpcm.process_with_options(
                                &ring_adp[0], &ring_adp[1], &ring_adp[2], SR, 22.0, DoaAlgorithm::SrpPhat, None,
                            );
                            if blk_idx >= 8 && e_pcm.active && e_adp.active {
                                let mut d = (e_pcm.raw_angle_deg - e_adp.raw_angle_deg).abs();
                                if d > 180.0 {
                                    d = 360.0 - d;
                                }
                                max_doa_err_deg = max_doa_err_deg.max(d);
                                sum_doa_err_deg += d;
                                doa_cases += 1;
                            }
                        }
                    }
                }
            }
        }

        let mean_doa_err = if doa_cases > 0 { sum_doa_err_deg / (doa_cases as f64) } else { 999.0 };
        println!(
            "[BENCHMARK ETAPA 4 - IMA-ADPCM vs PCM] casos={} | erro DOA medio={:.3} deg (max={:.3} deg) | desvio max dB(A)={:.3} dB",
            doa_cases, mean_doa_err, max_doa_err_deg, max_dba_diff
        );
        assert!(doa_cases >= 10, "Deveria avaliar casos validos");
        assert!(mean_doa_err <= 1.0, "Gate DOA falhou: {:.3} deg > 1.0 deg", mean_doa_err);
        assert!(max_dba_diff <= 0.3, "Gate dB(A) falhou: {:.3} dB > 0.3 dB", max_dba_diff);
    }
}
