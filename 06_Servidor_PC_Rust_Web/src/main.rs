mod dsp;
mod profiles;
mod protocol;
mod recorder;
mod spectral;
mod tdoa;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, State,
    },
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, RwLock,
};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

use crate::dsp::{AudioDspEngine, DspConfig, DspMetrics, ListenMode, SpectrumAnalyzer};
use crate::profiles::{is_safe_profile_filename, AudioProfile, AudioProfileInfo, ProfileStore};
use crate::protocol::{
    list_serial_ports, run_serial_source_blocking, run_simulator_source, run_udp_source,
    Det3Packet, InputKind, NetworkStats, SequenceTracker, SimSignalType, SourceConfig,
};
use crate::recorder::{
    is_safe_wav_filename, LocalAplayOutput, RecordingFileInfo, RecordingStatus, WavRecorder,
};
use crate::tdoa::{DoaAlgorithm, TdoaEngine};

const INDEX_HTML: &str = include_str!("../static/index.html");
const STYLE_CSS: &str = include_str!("../static/style.css");
const APP_JS: &str = include_str!("../static/app.js");

#[derive(Debug, Clone, Serialize)]
struct MicDiagnostic {
    rms: f64,
    peak: i16,
    dbfs: f64,
    ok: bool,
}

#[derive(Debug, Clone, Serialize)]
struct TelemetrySnapshot {
    network: NetworkStats,
    mics: [MicDiagnostic; 3],
    dsp_metrics: DspMetrics,
    tdoa: TdoaTelemetry,
    waveform: WaveformPayload,
    spectrum_db: Vec<f32>,
    noise_spectrum_db: Vec<f32>,
    nyquist_hz: f64,
    aplay_available: bool,
    aplay_enabled: bool,
    recording: RecordingStatus,
    source_config: SourceConfig,
    dsp_config: DspConfig,
    serial_ports: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct TdoaTelemetry {
    algorithm: DoaAlgorithm,
    angle_deg: f64,
    raw_angle_deg: f64,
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

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum ClientCommand {
    SetDsp {
        config: DspConfig,
    },
    SetSource {
        config: SourceConfig,
    },
    SetSimParams {
        angle_deg: f64,
        auto_rotate: bool,
        signal: SimSignalType,
        snr_db: f64,
    },
    SetAplay {
        enabled: bool,
    },
    CaptureNoiseProfile {
        duration_sec: Option<f64>,
    },
    ClearNoiseProfile,
    StartRecording,
    StopRecording,
    RefreshPorts,
}

struct ActiveSourceTask {
    stop_flag: Arc<AtomicBool>,
    join: Option<tokio::task::JoinHandle<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ActiveSourceTask {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            j.abort();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct AppState {
    dsp_config: RwLock<DspConfig>,
    source_config: Arc<RwLock<SourceConfig>>,
    recorder: Mutex<WavRecorder>,
    profiles: Mutex<ProfileStore>,
    aplay: LocalAplayOutput,
    telemetry_tx: broadcast::Sender<String>,
    audio_tx: broadcast::Sender<Vec<u8>>,
    pkt_tx: mpsc::Sender<Det3Packet>,
    active_source: Mutex<Option<ActiveSourceTask>>,
    latest_snapshot: RwLock<Option<TelemetrySnapshot>>,
    capture_noise_req: Mutex<Option<f64>>,
    clear_noise_req: AtomicBool,
}

impl AppState {
    fn switch_source(&self, new_cfg: SourceConfig) {
        let mut guard = self.active_source.lock().unwrap();
        if let Some(mut prev) = guard.take() {
            prev.stop();
        }

        {
            let mut cfg_w = self.source_config.write().unwrap();
            *cfg_w = new_cfg.clone();
        }

        let stop = Arc::new(AtomicBool::new(false));
        let tx = self.pkt_tx.clone();

        let task = match new_cfg.kind {
            InputKind::Stopped => None,
            InputKind::Udp => {
                let stop_c = Arc::clone(&stop);
                let port = new_cfg.udp_port;
                let j = tokio::spawn(async move {
                    run_udp_source(port, tx, stop_c).await;
                });
                Some(ActiveSourceTask {
                    stop_flag: stop,
                    join: Some(j),
                    thread: None,
                })
            }
            InputKind::Serial => {
                let stop_c = Arc::clone(&stop);
                let dev = new_cfg.serial_device.clone();
                let baud = new_cfg.serial_baud;
                let th = std::thread::spawn(move || {
                    run_serial_source_blocking(dev, baud, tx, stop_c);
                });
                Some(ActiveSourceTask {
                    stop_flag: stop,
                    join: None,
                    thread: Some(th),
                })
            }
            InputKind::Simulator => {
                let stop_c = Arc::clone(&stop);
                let src_arc = Arc::clone(&self.source_config);
                let j = tokio::spawn(async move {
                    run_simulator_source(src_arc, tx, stop_c).await;
                });
                Some(ActiveSourceTask {
                    stop_flag: stop,
                    join: Some(j),
                    thread: None,
                })
            }
        };

        *guard = task;
    }
}

fn resolve_data_dir(subdir: &str) -> PathBuf {
    if PathBuf::from("06_Servidor_PC_Rust_Web").is_dir() {
        return PathBuf::from("06_Servidor_PC_Rust_Web").join(subdir);
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            if anc.file_name().and_then(|s| s.to_str()) == Some("06_Servidor_PC_Rust_Web") {
                return anc.join(subdir);
            }
        }
    }
    PathBuf::from(subdir)
}

fn calc_mic_diag(samples: &[i16]) -> MicDiagnostic {
    if samples.is_empty() {
        return MicDiagnostic {
            rms: 0.0,
            peak: 0,
            dbfs: -90.0,
            ok: false,
        };
    }
    let n = samples.len() as f64;
    let mean: f64 = samples.iter().map(|&s| s as f64).sum::<f64>() / n;
    let alpha = 0.953_f64;
    let mut x1_prev = (samples[0] as f64) - mean;
    let mut y1_prev = 0.0_f64;
    let mut x2_prev = 0.0_f64;
    let mut y2_prev = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut peak = 0.0_f64;
    for &s in samples {
        let x = (s as f64) - mean;
        let y1 = alpha * (y1_prev + x - x1_prev);
        x1_prev = x;
        y1_prev = y1;
        let y2 = alpha * (y2_prev + y1 - x2_prev);
        x2_prev = y1;
        y2_prev = y2;
        sum_sq += y2 * y2;
        let ap = y2.abs();
        if ap > peak {
            peak = ap;
        }
    }
    let rms = (sum_sq / n).sqrt();
    let dbfs = (20.0 * (rms / 32768.0).max(3.16227766e-5).log10()).clamp(-90.0, 0.0);
    let pk_i16 = peak.round().clamp(0.0, 32767.0) as i16;
    MicDiagnostic {
        rms,
        peak: pk_i16,
        dbfs,
        ok: pk_i16 > 8,
    }
}

fn push_ring_i16(ring: &mut VecDeque<i16>, data: &[i16], max_len: usize) {
    for &s in data {
        if ring.len() >= max_len {
            ring.pop_front();
        }
        ring.push_back(s);
    }
}

fn push_ring_f32(ring: &mut VecDeque<f32>, data: &[i16], max_len: usize) {
    for &s in data {
        if ring.len() >= max_len {
            ring.pop_front();
        }
        ring.push_back(s as f32);
    }
}

fn decimate_ring(ring: &VecDeque<i16>, target_points: usize) -> Vec<i16> {
    if ring.is_empty() {
        return Vec::new();
    }
    let step = (ring.len() / target_points).max(1);
    ring.iter().step_by(step).copied().collect()
}

fn encode_audio_ws_frame(channels: u8, sample_rate: u32, samples: &[i16]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(12 + samples.len() * 2);
    buf.extend_from_slice(b"AUD0");
    buf.push(channels);
    buf.extend_from_slice(&[0u8; 3]);
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    for &s in samples {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    buf
}

async fn run_audio_pipeline(state: Arc<AppState>, mut pkt_rx: mpsc::Receiver<Det3Packet>) {
    let mut seq_tracker = SequenceTracker::new();
    let mut tdoa_engine = TdoaEngine::new(32000);
    let initial_dsp_cfg = state.dsp_config.read().unwrap().clone();
    let mut dsp_engine = AudioDspEngine::new(32000, initial_dsp_cfg);
    let mut spectrum = SpectrumAnalyzer::new();

    let mut cur_sr = 32000_u32;
    let mut tdoa_rings: [VecDeque<f32>; 3] = [
        VecDeque::with_capacity(1024),
        VecDeque::with_capacity(1024),
        VecDeque::with_capacity(1024),
    ];
    let mut disp_rings: [VecDeque<i16>; 4] = [
        VecDeque::with_capacity(1024),
        VecDeque::with_capacity(1024),
        VecDeque::with_capacity(1024),
        VecDeque::with_capacity(1024),
    ];

    let mut last_tdoa_calc = Instant::now() - Duration::from_secs(1);
    let mut last_tdoa = crate::tdoa::TdoaEstimate::default();
    let mut last_mics = [
        MicDiagnostic {
            rms: 0.0,
            peak: 0,
            dbfs: -90.0,
            ok: false,
        },
        MicDiagnostic {
            rms: 0.0,
            peak: 0,
            dbfs: -90.0,
            ok: false,
        },
        MicDiagnostic {
            rms: 0.0,
            peak: 0,
            dbfs: -90.0,
            ok: false,
        },
    ];
    let mut last_dsp_metrics = DspMetrics::default();

    let mut ui_ticker = tokio::time::interval(Duration::from_millis(33));
    ui_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            maybe_pkt = pkt_rx.recv() => {
                let raw_pkt = match maybe_pkt {
                    Some(p) => p,
                    None => break,
                };
                let now = Instant::now();
                let blocks = seq_tracker.push(raw_pkt, now);

                for blk in blocks {
                    if blk.sample_rate != cur_sr {
                        cur_sr = blk.sample_rate;
                        tdoa_engine.reconfigure(cur_sr);
                        for r in &mut tdoa_rings {
                            r.clear();
                        }
                        for r in &mut disp_rings {
                            r.clear();
                        }
                    }

                    let disp_max = ((cur_sr as f64) * 0.032).round().clamp(512.0, 2048.0) as usize;
                    let tdoa_max = tdoa_engine.window_len();

                    if !blk.is_plc {
                        last_mics = [
                            calc_mic_diag(&blk.m1),
                            calc_mic_diag(&blk.m2),
                            calc_mic_diag(&blk.m3),
                        ];
                    }

                    push_ring_f32(&mut tdoa_rings[0], &blk.m1, tdoa_max);
                    push_ring_f32(&mut tdoa_rings[1], &blk.m2, tdoa_max);
                    push_ring_f32(&mut tdoa_rings[2], &blk.m3, tdoa_max);

                    let cfg_now = state.dsp_config.read().unwrap().clone();
                    let doa_algo = cfg_now.doa_algorithm;
                    dsp_engine.update_config(cfg_now, cur_sr);

                    if state.clear_noise_req.swap(false, Ordering::AcqRel) {
                        dsp_engine.clear_noise_profile();
                    }
                    if let Some(dur) = state.capture_noise_req.lock().unwrap().take() {
                        dsp_engine.start_noise_capture(dur);
                    }

                    if tdoa_rings[0].len() >= tdoa_max.min(384)
                        && now.duration_since(last_tdoa_calc) >= Duration::from_millis(45)
                    {
                        last_tdoa_calc = now;
                        let v1: Vec<f32> = tdoa_rings[0].iter().copied().collect();
                        let v2: Vec<f32> = tdoa_rings[1].iter().copied().collect();
                        let v3: Vec<f32> = tdoa_rings[2].iter().copied().collect();
                        let noise_bins = dsp_engine.normalized_noise_bins();
                        last_tdoa = tdoa_engine.process_with_options(
                            &v1,
                            &v2,
                            &v3,
                            cur_sr,
                            22.0,
                            doa_algo,
                            noise_bins.as_ref(),
                        );
                    }

                    let processed = dsp_engine.process_block(
                        &blk.m1,
                        &blk.m2,
                        &blk.m3,
                        cur_sr,
                        last_tdoa.angle_deg,
                        last_tdoa.confidence,
                    );
                    last_dsp_metrics = processed.metrics;

                    push_ring_i16(&mut disp_rings[0], &blk.m1, disp_max);
                    push_ring_i16(&mut disp_rings[1], &blk.m2, disp_max);
                    push_ring_i16(&mut disp_rings[2], &blk.m3, disp_max);
                    push_ring_i16(&mut disp_rings[3], &processed.mono, disp_max);

                    spectrum.push_samples(&processed.mono);

                    {
                        let mut rec = state.recorder.lock().unwrap();
                        rec.push_block(cur_sr, &blk.m1, &blk.m2, &blk.m3, &processed.mono);
                    }

                    let is_stereo = dsp_engine.config().listen_mode == ListenMode::StereoM1M2;
                    let out_samples: &[i16] = if is_stereo {
                        processed.stereo.as_deref().unwrap_or(&processed.mono)
                    } else {
                        &processed.mono
                    };
                    let out_ch: u16 = if is_stereo { 2 } else { 1 };

                    if state.aplay.is_enabled() {
                        state.aplay.push_pcm(cur_sr, out_ch, out_samples);
                    }

                    if state.audio_tx.receiver_count() > 0 {
                        let frame = encode_audio_ws_frame(out_ch as u8, cur_sr, out_samples);
                        let _ = state.audio_tx.send(frame);
                    }
                }
            }
            _ = ui_ticker.tick() => {
                let now = Instant::now();
                let net_stats = seq_tracker.stats(now);
                let spectrum_db = spectrum.compute_bins_db().to_vec();
                let rec_status = state.recorder.lock().unwrap().status();
                let src_cfg = state.source_config.read().unwrap().clone();
                let dsp_cfg = state.dsp_config.read().unwrap().clone();

                let snapshot = TelemetrySnapshot {
                    network: net_stats,
                    mics: last_mics.clone(),
                    dsp_metrics: last_dsp_metrics,
                    tdoa: TdoaTelemetry {
                        algorithm: last_tdoa.algorithm,
                        angle_deg: last_tdoa.angle_deg,
                        raw_angle_deg: last_tdoa.raw_angle_deg,
                        t12_us: last_tdoa.t12_us,
                        t13_us: last_tdoa.t13_us,
                        t23_us: last_tdoa.t23_us,
                        closure_err_us: last_tdoa.closure_err_us,
                        confidence: last_tdoa.confidence,
                        srp_contrast: last_tdoa.srp_contrast,
                        srp_polar: last_tdoa.srp_polar.clone(),
                        srp_energy_db: last_tdoa.srp_energy_db.clone(),
                        adaptive_floor_rms: last_tdoa.adaptive_floor_rms,
                        onset_detected: last_tdoa.onset_detected,
                        noise_weighted: last_tdoa.noise_weighted,
                        active: last_tdoa.active,
                    },
                    waveform: WaveformPayload {
                        m1: decimate_ring(&disp_rings[0], 256),
                        m2: decimate_ring(&disp_rings[1], 256),
                        m3: decimate_ring(&disp_rings[2], 256),
                        processed: decimate_ring(&disp_rings[3], 256),
                    },
                    spectrum_db,
                    noise_spectrum_db: dsp_engine.noise_spectrum_db(),
                    nyquist_hz: (cur_sr as f64) * 0.5,
                    aplay_available: state.aplay.is_available(),
                    aplay_enabled: state.aplay.is_enabled(),
                    recording: rec_status,
                    source_config: src_cfg,
                    dsp_config: dsp_cfg,
                    serial_ports: list_serial_ports(),
                };

                {
                    let mut snap_w = state.latest_snapshot.write().unwrap();
                    *snap_w = Some(snapshot.clone());
                }

                if state.telemetry_tx.receiver_count() > 0 {
                    if let Ok(json) = serde_json::to_string(&snapshot) {
                        let _ = state.telemetry_tx.send(json);
                    }
                }
            }
        }
    }
}

async fn index_handler() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn css_handler() -> Response {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLE_CSS).into_response()
}

async fn js_handler() -> Response {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        APP_JS,
    )
        .into_response()
}

#[derive(Serialize)]
struct InitialStateResponse {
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
    let res = state.profiles.lock().unwrap().read_raw(&name);
    match res {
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

async fn handle_telemetry_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.telemetry_tx.subscribe();

    let initial_json = {
        let snap_opt = state.latest_snapshot.read().unwrap().clone();
        snap_opt.and_then(|snap| serde_json::to_string(&snap).ok())
    };
    if let Some(json) = initial_json {
        let _ = sender.send(Message::Text(json)).await;
    }

    let send_task = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(msg) => {
                    if sender.send(Message::Text(msg)).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });

    while let Some(Ok(msg)) = receiver.next().await {
        if let Message::Text(txt) = msg {
            if let Ok(cmd) = serde_json::from_str::<ClientCommand>(&txt) {
                apply_client_command(&state, cmd);
            }
        }
    }
    send_task.abort();
}

fn apply_client_command(state: &Arc<AppState>, cmd: ClientCommand) {
    match cmd {
        ClientCommand::SetDsp { config } => {
            *state.dsp_config.write().unwrap() = config.sanitized();
        }
        ClientCommand::SetSource { config } => {
            state.switch_source(config);
        }
        ClientCommand::SetSimParams {
            angle_deg,
            auto_rotate,
            signal,
            snr_db,
        } => {
            let mut cfg = state.source_config.write().unwrap();
            cfg.sim_angle_deg = angle_deg.clamp(-180.0, 180.0);
            cfg.sim_auto_rotate = auto_rotate;
            cfg.sim_signal = signal;
            cfg.sim_snr_db = snr_db.clamp(-5.0, 60.0);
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
        ClientCommand::RefreshPorts => {}
    }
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
    source_cfg: SourceConfig,
    aplay: bool,
}

fn parse_cli_args() -> CliArgs {
    let mut web_port = 8080_u16;
    let mut source_cfg = SourceConfig::default();
    let mut aplay = false;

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
            "--udp-port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse() {
                    source_cfg.kind = InputKind::Udp;
                    source_cfg.udp_port = p;
                }
                i += 1;
            }
            "--serial" if i + 1 < args.len() => {
                source_cfg.kind = InputKind::Serial;
                source_cfg.serial_device = args[i + 1].clone();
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
                    "Uso: detector_server_rust [OPÇÕES]\n\
                     --web-port <porta>   Porta da interface Web (padrão: 8080)\n\
                     --udp-port <porta>   Porta UDP DET3 (padrão: 5005)\n\
                     --serial <dispositivo> Inicia via USB Serial (ex: /dev/ttyACM0)\n\
                     --sim                Inicia no modo Simulador Acústico 360°\n\
                     --aplay              Liga reprodução local via aplay ao iniciar"
                );
                std::process::exit(0);
            }
            _ => {}
        }
        i += 1;
    }

    CliArgs {
        web_port,
        source_cfg,
        aplay,
    }
}

#[tokio::main]
async fn main() {
    let cli = parse_cli_args();
    let recordings_dir = resolve_data_dir("gravacoes");
    let profiles_dir = resolve_data_dir("perfis");
    let (pkt_tx, pkt_rx) = mpsc::channel::<Det3Packet>(64);
    let (telemetry_tx, _) = broadcast::channel::<String>(32);
    let (audio_tx, _) = broadcast::channel::<Vec<u8>>(64);

    let state = Arc::new(AppState {
        dsp_config: RwLock::new(DspConfig::default()),
        source_config: Arc::new(RwLock::new(cli.source_cfg.clone())),
        recorder: Mutex::new(WavRecorder::new(recordings_dir.clone())),
        profiles: Mutex::new(ProfileStore::new(profiles_dir.clone())),
        aplay: LocalAplayOutput::new(cli.aplay),
        telemetry_tx,
        audio_tx,
        pkt_tx,
        active_source: Mutex::new(None),
        latest_snapshot: RwLock::new(None),
        capture_noise_req: Mutex::new(None),
        clear_noise_req: AtomicBool::new(false),
    });

    state.switch_source(cli.source_cfg);

    let pipeline_state = Arc::clone(&state);
    tokio::spawn(async move {
        run_audio_pipeline(pipeline_state, pkt_rx).await;
    });

    let app = Router::new()
        .route("/", get(index_handler))
        .route("/style.css", get(css_handler))
        .route("/app.js", get(js_handler))
        .route("/api/state", get(api_state))
        .route("/api/recordings", get(api_list_recordings))
        .route("/api/recordings/:name", get(api_download_recording))
        .route("/api/recordings/:name", delete(api_delete_recording))
        .route("/api/profiles", get(api_list_profiles).post(api_save_profile))
        .route("/api/profiles/:name", get(api_download_profile).delete(api_delete_profile))
        .route("/api/profiles/:name/apply", post(api_apply_profile))
        .route("/ws/telemetry", get(ws_telemetry_handler))
        .route("/ws/audio", get(ws_audio_handler))
        .with_state(Arc::clone(&state));

    let bind_addr = format!("0.0.0.0:{}", cli.web_port);
    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .expect("Falha ao abrir porta HTTP do servidor Web");

    println!("====================================================================");
    println!("  DETECTOR ACÚSTICO 3x INMP441 — SERVIDOR RUST + INTERFACE WEB");
    println!("  Interface Web: http://localhost:{}", cli.web_port);
    println!("  Gravações WAV: {}", recordings_dir.display());
    println!("  Perfis Áudio:  {}", profiles_dir.display());
    println!("====================================================================");

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            println!("\nEncerrando servidor Rust...");
        })
        .await
        .unwrap();

    if let Some(mut task) = state.active_source.lock().unwrap().take() {
        task.stop();
    }
    state.aplay.set_enabled(false);
    state.recorder.lock().unwrap().stop();
}
