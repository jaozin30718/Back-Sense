//! Camada de ingestão Dual-Protocolo (`DET3` + `AuraSpartial/NoiseSense` 25 bytes),
//! servidor PTP (`:5007`), leitor USB Serial (`libc::termios` + `poll`) e
//! Simulador Acústico Multi-Nó 2D no Galpão.

use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::fs;
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use crate::room::{normalize_node_id, signed_angle_diff_deg, RoomConfig};
use crate::tdoa::arrival_times_for_angle;

pub const DET3_MAGIC: [u8; 4] = *b"DET3";
pub const DET3_HEADER_SIZE: usize = 14;
pub const DET4_MAGIC: [u8; 4] = *b"DET4";
pub const DET4_HEADER_SIZE: usize = 15;
/// Formato legado AuraSpartial `<BIQQHH`: node(1) + frame(4) + ts0(8) + ts1(8) + n(2) + sr(2) = 25 bytes
pub const LEGACY_HEADER_SIZE: usize = 25;

#[derive(Debug, Clone)]
pub struct AudioPacket {
    pub node_id: String,
    pub seq: u32,
    pub sample_rate: u32,
    pub m1: Vec<i16>,
    pub m2: Vec<i16>,
    pub m3: Vec<i16>,
    pub source: String,
    pub protocol: &'static str,
    pub is_plc: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    TooShort,
    UnknownProtocol,
    InvalidHeader,
    LengthMismatch,
}

fn unpack_interleaved_pcm(payload: &[u8], num_samples: usize) -> (Vec<i16>, Vec<i16>, Vec<i16>) {
    let mut m1 = Vec::with_capacity(num_samples);
    let mut m2 = Vec::with_capacity(num_samples);
    let mut m3 = Vec::with_capacity(num_samples);
    for frame in payload.chunks_exact(6) {
        m1.push(i16::from_le_bytes([frame[0], frame[1]]));
        m2.push(i16::from_le_bytes([frame[2], frame[3]]));
        m3.push(i16::from_le_bytes([frame[4], frame[5]]));
    }
    (m1, m2, m3)
}

fn parse_det_payload(
    buf: &[u8],
    header_size: usize,
    seq_offset: usize,
    source: &str,
    node_id: String,
    protocol: &'static str,
) -> Result<AudioPacket, ParseError> {
    let seq = u32::from_le_bytes([
        buf[seq_offset],
        buf[seq_offset + 1],
        buf[seq_offset + 2],
        buf[seq_offset + 3],
    ]);
    let sample_rate = u32::from_le_bytes([
        buf[seq_offset + 4],
        buf[seq_offset + 5],
        buf[seq_offset + 6],
        buf[seq_offset + 7],
    ]);
    let num_samples = u16::from_le_bytes([buf[seq_offset + 8], buf[seq_offset + 9]]) as usize;

    if num_samples == 0 || sample_rate < 8000 || sample_rate > 192_000 {
        return Err(ParseError::InvalidHeader);
    }
    let expected_len = header_size + num_samples * 6;
    if buf.len() != expected_len {
        return Err(ParseError::LengthMismatch);
    }

    let (m1, m2, m3) = unpack_interleaved_pcm(&buf[header_size..], num_samples);
    Ok(AudioPacket {
        node_id,
        seq,
        sample_rate,
        m1,
        m2,
        m3,
        source: source.to_string(),
        protocol,
        is_plc: false,
    })
}

/// Decodifica pacotes `DET3` (14 bytes + PCM intercalado).
pub fn parse_det3(buf: &[u8], source: &str, node_id: &str) -> Result<AudioPacket, ParseError> {
    if buf.len() < DET3_HEADER_SIZE {
        return Err(ParseError::TooShort);
    }
    if buf[0..4] != DET3_MAGIC {
        return Err(ParseError::UnknownProtocol);
    }
    parse_det_payload(
        buf,
        DET3_HEADER_SIZE,
        4,
        source,
        normalize_node_id(node_id),
        "DET3",
    )
}

/// Decodifica pacotes `DET4` (15 bytes com `node_id` ASCII `'A'..'Z'` + PCM intercalado).
pub fn parse_det4(
    buf: &[u8],
    source: &str,
    default_node_id: &str,
) -> Result<AudioPacket, ParseError> {
    if buf.len() < DET4_HEADER_SIZE {
        return Err(ParseError::TooShort);
    }
    if buf[0..4] != DET4_MAGIC {
        return Err(ParseError::UnknownProtocol);
    }
    let ch = buf[4] as char;
    let resolved_id = if ch.is_ascii_alphabetic() {
        normalize_node_id(&ch.to_ascii_uppercase().to_string())
    } else {
        normalize_node_id(default_node_id)
    };
    parse_det_payload(buf, DET4_HEADER_SIZE, 5, source, resolved_id, "DET4")
}

/// Decodifica pacotes legados do `AuraSpartial/NoiseSense` (`<BIQQHH`, 25 bytes, `node_id` A..D).
pub fn parse_legacy_noisesense(buf: &[u8], source: &str) -> Result<AudioPacket, ParseError> {
    if buf.len() < LEGACY_HEADER_SIZE {
        return Err(ParseError::TooShort);
    }
    let ch = buf[0] as char;
    if !matches!(ch, 'A'..='D' | 'a'..='d') {
        return Err(ParseError::UnknownProtocol);
    }
    let frame = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]);
    // bytes [5..21] são ts_us_i2s0 e ts_us_i2s1 (u64 LE)
    let n_samples = u16::from_le_bytes([buf[21], buf[22]]) as usize;
    let sr_rx = u16::from_le_bytes([buf[23], buf[24]]) as u32;

    if n_samples == 0 || n_samples > 2048 || sr_rx < 4000 || sr_rx > 96_000 {
        return Err(ParseError::InvalidHeader);
    }
    let expected_len = LEGACY_HEADER_SIZE + n_samples * 6;
    if buf.len() != expected_len {
        return Err(ParseError::LengthMismatch);
    }

    let (m1, m2, m3) = unpack_interleaved_pcm(&buf[LEGACY_HEADER_SIZE..], n_samples);
    let node_str = ch.to_ascii_uppercase().to_string();
    Ok(AudioPacket {
        node_id: normalize_node_id(&node_str),
        seq: frame,
        sample_rate: sr_rx,
        m1,
        m2,
        m3,
        source: source.to_string(),
        protocol: "Aura25B",
        is_plc: false,
    })
}

/// Detecção automática do protocolo por pacote (`DET4`, `DET3` ou legado `AuraSpartial` 25 bytes).
pub fn parse_udp_packet(
    buf: &[u8],
    source: &str,
    default_node_id: &str,
) -> Result<AudioPacket, ParseError> {
    if buf.len() >= 4 && buf[0..4] == DET4_MAGIC {
        parse_det4(buf, source, default_node_id)
    } else if buf.len() >= 4 && buf[0..4] == DET3_MAGIC {
        parse_det3(buf, source, default_node_id)
    } else {
        parse_legacy_noisesense(buf, source)
    }
}

/// Estatísticas de saúde da conexão de entrada por nó/agregada.
#[derive(Debug, Clone, Default, Serialize)]
pub struct NetworkStats {
    pub packets_rx: u64,
    pub packets_lost: u64,
    pub packets_ooo: u64,
    pub plc_generated: u64,
    pub loss_pct: f64,
    pub jitter_ms: f64,
    pub pps: f64,
    pub sample_rate: u32,
    pub source_ip: String,
    pub protocol: String,
    pub connected: bool,
}

/// Rastreador de sequência e gerador de PLC (Packet Loss Concealment).
pub struct SequenceTracker {
    last_seq: Option<u32>,
    last_arrival: Option<Instant>,
    avg_interval_ms: f64,
    jitter_ms: f64,
    packets_rx: u64,
    packets_lost: u64,
    packets_ooo: u64,
    plc_generated: u64,
    last_tail: [i16; 3],
    last_num_samples: usize,
    last_sample_rate: u32,
    last_source: String,
    last_protocol: String,
    pps_window_start: Instant,
    pps_count: u64,
    current_pps: f64,
}

impl SequenceTracker {
    pub fn new() -> Self {
        Self {
            last_seq: None,
            last_arrival: None,
            avg_interval_ms: 7.5,
            jitter_ms: 0.0,
            packets_rx: 0,
            packets_lost: 0,
            packets_ooo: 0,
            plc_generated: 0,
            last_tail: [0; 3],
            last_num_samples: 240,
            last_sample_rate: 32000,
            last_source: String::from("Aguardando"),
            last_protocol: String::from("—"),
            pps_window_start: Instant::now(),
            pps_count: 0,
            current_pps: 0.0,
        }
    }

    pub fn push(&mut self, pkt: AudioPacket, now: Instant) -> Vec<AudioPacket> {
        if let Some(prev_t) = self.last_arrival {
            let dt_ms = now.duration_since(prev_t).as_secs_f64() * 1000.0;
            let diff = (dt_ms - self.avg_interval_ms).abs();
            self.jitter_ms += (diff - self.jitter_ms) / 16.0;
            self.avg_interval_ms = 0.9 * self.avg_interval_ms + 0.1 * dt_ms.min(100.0);
        }
        self.last_arrival = Some(now);

        let mut out = Vec::with_capacity(5);

        if let Some(prev_seq) = self.last_seq {
            let source_changed =
                self.last_source != "Aguardando" && self.last_source != pkt.source;
            let delta = pkt.seq.wrapping_sub(prev_seq);
            if source_changed || delta > 500 {
                // Ressincroniza sequência ao trocar de fonte ou após reinício/salto longo de contador no ESP32
                self.last_seq = Some(pkt.seq);
            } else if delta == 0 || delta > 0x8000_0000 {
                if pkt.seq < 16 && prev_seq > 100 {
                    self.last_seq = Some(pkt.seq);
                } else {
                    self.packets_ooo += 1;
                    return out;
                }
            } else if delta > 1 {
                let missed = (delta - 1) as u64;
                self.packets_lost += missed;
                if missed <= 4 && self.last_num_samples > 0 {
                    for g in 0..missed {
                        let n = self.last_num_samples;
                        let mut m1 = Vec::with_capacity(n);
                        let mut m2 = Vec::with_capacity(n);
                        let mut m3 = Vec::with_capacity(n);
                        for i in 0..n {
                            let step = (g as usize) * n + i;
                            let decay = (-0.015 * (step as f64)).exp();
                            m1.push(((self.last_tail[0] as f64) * decay).round() as i16);
                            m2.push(((self.last_tail[1] as f64) * decay).round() as i16);
                            m3.push(((self.last_tail[2] as f64) * decay).round() as i16);
                        }
                        self.plc_generated += 1;
                        out.push(AudioPacket {
                            node_id: pkt.node_id.clone(),
                            seq: prev_seq.wrapping_add((g + 1) as u32),
                            sample_rate: self.last_sample_rate,
                            m1,
                            m2,
                            m3,
                            source: self.last_source.clone(),
                            protocol: pkt.protocol,
                            is_plc: true,
                        });
                    }
                }
                self.last_seq = Some(pkt.seq);
            } else {
                self.last_seq = Some(pkt.seq);
            }
        } else {
            self.last_seq = Some(pkt.seq);
        }

        if let (Some(&s1), Some(&s2), Some(&s3)) = (pkt.m1.last(), pkt.m2.last(), pkt.m3.last()) {
            self.last_tail = [s1, s2, s3];
        }
        self.last_num_samples = pkt.m1.len();
        self.last_sample_rate = pkt.sample_rate;
        self.last_source = pkt.source.clone();
        self.last_protocol = pkt.protocol.to_string();

        self.packets_rx += 1;
        self.pps_count += 1;
        let win_dt = now.duration_since(self.pps_window_start).as_secs_f64();
        if win_dt >= 0.5 {
            self.current_pps = (self.pps_count as f64) / win_dt;
            self.pps_count = 0;
            self.pps_window_start = now;
        }

        out.push(pkt);
        out
    }

    pub fn stats(&self, now: Instant) -> NetworkStats {
        let connected = self
            .last_arrival
            .map(|t| now.duration_since(t) < Duration::from_secs(2))
            .unwrap_or(false);
        let total = self.packets_rx + self.packets_lost;
        let loss_pct = if total > 0 {
            (self.packets_lost as f64) * 100.0 / (total as f64)
        } else {
            0.0
        };
        NetworkStats {
            packets_rx: self.packets_rx,
            packets_lost: self.packets_lost,
            packets_ooo: self.packets_ooo,
            plc_generated: self.plc_generated,
            loss_pct,
            jitter_ms: self.jitter_ms,
            pps: if connected { self.current_pps } else { 0.0 },
            sample_rate: self.last_sample_rate,
            source_ip: self.last_source.clone(),
            protocol: self.last_protocol.clone(),
            connected,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Stopped,
    Udp,
    Serial,
    Simulator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimSignalType {
    Voice,
    Pulse,
    Chirp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceConfig {
    pub kind: InputKind,
    pub udp_port: u16,
    pub ptp_port: u16,
    pub default_node_id: String,
    pub serial_device: String,
    pub serial_baud: u32,
    pub sim_source_x: f64,
    pub sim_source_y: f64,
    pub sim_auto_orbit: bool,
    pub sim_signal: SimSignalType,
    pub sim_snr_db: f64,
}

impl Default for SourceConfig {
    fn default() -> Self {
        Self {
            kind: InputKind::Udp,
            udp_port: 5005,
            ptp_port: 5007,
            default_node_id: "Nó A".to_string(),
            serial_device: list_serial_ports()
                .into_iter()
                .next()
                .unwrap_or_else(|| "/dev/ttyACM0".to_string()),
            serial_baud: 921600,
            sim_source_x: 2.0,
            sim_source_y: 2.1,
            sim_auto_orbit: false,
            sim_signal: SimSignalType::Voice,
            sim_snr_db: 28.0,
        }
    }
}

/// Lista portas seriais Linux `/dev/ttyACM*` e `/dev/ttyUSB*`.
pub fn list_serial_ports() -> Vec<String> {
    let mut ports = Vec::new();
    if let Ok(entries) = fs::read_dir("/dev") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if s.starts_with("ttyACM") || s.starts_with("ttyUSB") {
                ports.push(format!("/dev/{}", s));
            }
        }
    }
    ports.sort();
    ports
}

/// Servidor UDP Dual-Protocolo (`DET3` + `AuraSpartial 25B`).
pub async fn run_udp_source(
    port: u16,
    default_node_id: String,
    tx: mpsc::Sender<AudioPacket>,
    stop: Arc<AtomicBool>,
) {
    let addr = format!("0.0.0.0:{}", port);
    let socket = match UdpSocket::bind(&addr).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[UDP] Falha ao abrir {}: {}", addr, e);
            return;
        }
    };

    let fd = socket.as_raw_fd();
    let rcvbuf: libc::c_int = 1_048_576;
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            &rcvbuf as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }

    println!(
        "[UDP] Escutando DET3 + Aura25B (padrão '{}') em {}",
        default_node_id, addr
    );
    let mut buf = [0u8; 8192];
    while !stop.load(Ordering::Relaxed) {
        match tokio::time::timeout(Duration::from_millis(200), socket.recv_from(&mut buf)).await {
            Ok(Ok((len, peer))) => {
                if let Ok(pkt) = parse_udp_packet(&buf[..len], &peer.ip().to_string(), &default_node_id) {
                    let _ = tx.try_send(pkt);
                }
            }
            Ok(Err(e)) => {
                eprintln!("[UDP] Erro de leitura: {}", e);
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(_) => continue,
        }
    }
    println!("[UDP] Receptor encerrado.");
}

/// Servidor PTP leve para sincronização dos nós ESP32 legados (responde na porta 5006).
pub async fn run_ptp_server(port: u16, stop: Arc<AtomicBool>) {
    let addr = format!("0.0.0.0:{}", port);
    let socket = match UdpSocket::bind(&addr).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[PTP] Aviso: não foi possível abrir {}: {}", addr, e);
            return;
        }
    };
    println!("[PTP] Servidor escutando pings de sincronização em {}", addr);
    let mut buf = [0u8; 64];
    while !stop.load(Ordering::Relaxed) {
        match tokio::time::timeout(Duration::from_millis(300), socket.recv_from(&mut buf)).await {
            Ok(Ok((len, mut peer))) if len >= 9 => {
                let t1_us = i64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let t2_us = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_micros() as i64)
                    .unwrap_or(0);
                let offset = t2_us.saturating_sub(t1_us);
                peer.set_port(5006);
                let _ = socket.send_to(&offset.to_le_bytes(), peer).await;
            }
            _ => continue,
        }
    }
}

fn baud_to_speed(baud: u32) -> libc::speed_t {
    match baud {
        115200 => libc::B115200,
        230400 => libc::B230400,
        460800 => libc::B460800,
        _ => libc::B921600,
    }
}

struct SerialFd(libc::c_int);
impl Drop for SerialFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe {
                let cmd = b"T";
                libc::write(self.0, cmd.as_ptr() as *const libc::c_void, cmd.len());
                libc::close(self.0);
            }
        }
    }
}

fn read_exact_poll(fd: libc::c_int, out: &mut [u8], stop: &AtomicBool) -> bool {
    let mut read_total = 0usize;
    while read_total < out.len() {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 200) };
        if rc <= 0 {
            return false;
        }
        let n = unsafe {
            libc::read(
                fd,
                out[read_total..].as_mut_ptr() as *mut libc::c_void,
                out.len() - read_total,
            )
        };
        if n <= 0 {
            return false;
        }
        read_total += n as usize;
    }
    true
}

pub fn run_serial_source_blocking(
    device: String,
    baud: u32,
    node_id: String,
    tx: mpsc::Sender<AudioPacket>,
    stop: Arc<AtomicBool>,
) {
    let c_path = match std::ffi::CString::new(device.as_str()) {
        Ok(p) => p,
        Err(_) => return,
    };

    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        eprintln!("[Serial] Não foi possível abrir {}", device);
        return;
    }
    let guard = SerialFd(fd);

    unsafe {
        let mut attrs: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(guard.0, &mut attrs) != 0 {
            return;
        }
        libc::cfmakeraw(&mut attrs);
        let speed = baud_to_speed(baud);
        libc::cfsetispeed(&mut attrs, speed);
        libc::cfsetospeed(&mut attrs, speed);
        attrs.c_cflag |= libc::CLOCAL | libc::CREAD;
        attrs.c_cc[libc::VMIN] = 0;
        attrs.c_cc[libc::VTIME] = 0;
        if libc::tcsetattr(guard.0, libc::TCSANOW, &attrs) != 0 {
            return;
        }
    }

    std::thread::sleep(Duration::from_millis(300));
    unsafe {
        let cmd = b"B";
        libc::write(guard.0, cmd.as_ptr() as *const libc::c_void, cmd.len());
    }
    println!("[Serial] Conectado em {} ({} baud -> {})", device, baud, node_id);

    let mut ring = [0u8; 4];
    let mut pkt_buf = Vec::with_capacity(4096);
    let src_label = format!("USB ({})", device);

    while !stop.load(Ordering::Relaxed) {
        let mut byte = [0u8; 1];
        if !read_exact_poll(guard.0, &mut byte, &stop) {
            unsafe {
                let cmd = b"B";
                libc::write(guard.0, cmd.as_ptr() as *const libc::c_void, cmd.len());
            }
            continue;
        }
        ring.rotate_left(1);
        ring[3] = byte[0];
        let is_det4 = ring == DET4_MAGIC;
        if ring != DET3_MAGIC && !is_det4 {
            continue;
        }
        let hdr_size = if is_det4 { DET4_HEADER_SIZE } else { DET3_HEADER_SIZE };
        let magic = if is_det4 { DET4_MAGIC } else { DET3_MAGIC };

        let mut hdr_rest = [0u8; DET4_HEADER_SIZE - 4];
        if !read_exact_poll(guard.0, &mut hdr_rest[..hdr_size - 4], &stop) {
            continue;
        }
        let samp_off = if is_det4 { 9 } else { 8 };
        let n_samp = u16::from_le_bytes([hdr_rest[samp_off], hdr_rest[samp_off + 1]]) as usize;
        if n_samp == 0 || n_samp > 2048 {
            continue;
        }
        let pcm_len = n_samp * 6;
        pkt_buf.resize(hdr_size + pcm_len, 0);
        pkt_buf[0..4].copy_from_slice(&magic);
        pkt_buf[4..hdr_size].copy_from_slice(&hdr_rest[..hdr_size - 4]);
        if !read_exact_poll(guard.0, &mut pkt_buf[hdr_size..], &stop) {
            continue;
        }

        let parsed = if is_det4 {
            parse_det4(&pkt_buf, &src_label, &node_id)
        } else {
            parse_det3(&pkt_buf, &src_label, &node_id)
        };
        if let Ok(pkt) = parsed {
            let _ = tx.try_send(pkt);
        }
    }
    println!("[Serial] Leitor encerrado.");
}

struct FastRng(u64);
impl FastRng {
    fn next_uniform(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        ((x >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn next_gaussian(&mut self) -> f64 {
        let u1 = self.next_uniform().max(1e-9);
        let u2 = self.next_uniform();
        (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
    }
}

/// Simulador Acústico Multi-Nó 2D: posiciona uma fonte virtual `(x, y)` no galpão e gera
/// pacotes sincronizados para todos os nós configurados com atraso geométrico e atenuação `1/r`.
pub async fn run_simulator_source(
    cfg_state: Arc<RwLock<SourceConfig>>,
    room_state: Arc<RwLock<RoomConfig>>,
    tx: mpsc::Sender<AudioPacket>,
    stop: Arc<AtomicBool>,
) {
    const SR: u32 = 32000;
    const N: usize = 240;
    let mut seq: u32 = 0;
    let mut sample_cursor: u64 = 0;
    let mut orbit_phase = 0.0_f64;
    let mut rng = FastRng(0x9E37_79B9_7F4A_7C15);
    let mut ticker = tokio::time::interval(Duration::from_micros(7500));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    println!("[Simulador] Fonte acústica multi-nó 2D iniciada @ 32 kHz.");
    while !stop.load(Ordering::Relaxed) {
        ticker.tick().await;
        if stop.load(Ordering::Relaxed) {
            break;
        }

        let room = room_state.read().unwrap().clone();
        let (sx, sy, sig_type, snr_db) = {
            let mut guard = cfg_state.write().unwrap();
            if guard.sim_auto_orbit {
                orbit_phase += 0.008;
                let w = room.warehouse.width;
                let h = room.warehouse.height;
                guard.sim_source_x = w * (0.5 + 0.30 * orbit_phase.cos());
                guard.sim_source_y = h * (0.60 + 0.22 * (orbit_phase * 1.3).sin());
            } else {
                guard.sim_source_x = guard.sim_source_x.clamp(0.05, room.warehouse.width - 0.05);
                guard.sim_source_y = guard.sim_source_y.clamp(0.05, room.warehouse.height - 0.05);
            }
            (
                guard.sim_source_x,
                guard.sim_source_y,
                guard.sim_signal,
                guard.sim_snr_db,
            )
        };

        let base_amp = 9500.0_f64;
        let noise_std = base_amp / 10.0_f64.powf(snr_db.clamp(-5.0, 60.0) / 20.0);

        for (node_id, placement) in &room.nodes {
            let dx = sx - placement.x;
            let dy = sy - placement.y;
            let dist = dx.hypot(dy).max(0.25);
            let world_deg = dx.atan2(-dy).to_degrees();
            let local_deg = signed_angle_diff_deg(world_deg, placement.direction);
            let mic_delays = arrival_times_for_angle(local_deg);
            let prop_delay = dist / 343.0;
            let dist_gain = (1.0 / (0.6 + 0.45 * dist)).clamp(0.20, 1.0);
            let sig_amp = base_amp * dist_gain;

            let mut m1 = Vec::with_capacity(N);
            let mut m2 = Vec::with_capacity(N);
            let mut m3 = Vec::with_capacity(N);

            for i in 0..N {
                let t_base = ((sample_cursor + i as u64) as f64) / (SR as f64);
                let eval_ch = |dt_mic: f64, rng: &mut FastRng| -> i16 {
                    let t = t_base - prop_delay - dt_mic;
                    let s = match sig_type {
                        SimSignalType::Voice => {
                            let env = 0.35 + 0.65 * (0.5 + 0.5 * (2.0 * PI * 1.8 * t).sin()).powi(2);
                            // Fase integrada analiticamente de f0(t) = 185 + 25*sin(2*pi*0.7*t):
                            // evita que t * f0'(t) cresça com o tempo de execução e destrua a fase TDOA
                            let phi0 = 2.0 * PI * 185.0 * t - (25.0 / 0.7) * (2.0 * PI * 0.7 * t).cos();
                            let wave = 0.55 * phi0.sin()
                                + 0.45 * (2.8 * phi0).sin()
                                + 0.35 * (2.0 * PI * 1150.0 * t).sin()
                                + 0.25 * (2.0 * PI * 2450.0 * t).sin();
                            env * wave * 0.75
                        }
                        SimSignalType::Pulse => {
                            let local = t.rem_euclid(0.45);
                            let env = if local < 0.04 {
                                (-local / 0.008).exp()
                            } else {
                                0.0
                            };
                            let burst = (2.0 * PI * 720.0 * t).sin()
                                + 0.7 * (2.0 * PI * 1680.0 * t).cos()
                                + 0.5 * (2.0 * PI * 3100.0 * t).sin();
                            env * burst * 0.85
                        }
                        SimSignalType::Chirp => {
                            let cyc = t.rem_euclid(2.0);
                            let env = 0.55 + 0.45 * (2.0 * PI * 2.2 * t).sin();
                            let phase = 2.0 * PI * (250.0 * cyc + 0.5 * 1875.0 * cyc * cyc);
                            env * phase.sin() * 0.75
                        }
                    };
                    let hum = 260.0 * (2.0 * PI * 60.0 * t_base).sin();
                    let n = noise_std * 0.65 * rng.next_gaussian();
                    (sig_amp * s + hum + n).round().clamp(-32768.0, 32767.0) as i16
                };

                m1.push(eval_ch(mic_delays[0], &mut rng));
                m2.push(eval_ch(mic_delays[1], &mut rng));
                m3.push(eval_ch(mic_delays[2], &mut rng));
            }

            let pkt = AudioPacket {
                node_id: node_id.clone(),
                seq,
                sample_rate: SR,
                m1,
                m2,
                m3,
                source: format!("Sim2D ({:.2}m,{:.2}m -> {:+.0}°)", sx, sy, local_deg),
                protocol: "Sim2D",
                is_plc: false,
            };
            let _ = tx.try_send(pkt);
        }

        sample_cursor += N as u64;
        seq = seq.wrapping_add(1);
    }
    println!("[Simulador] Encerrado.");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_det3_bytes(seq: u32, sr: u32, frames: &[[i16; 3]]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(DET3_HEADER_SIZE + frames.len() * 6);
        buf.extend_from_slice(&DET3_MAGIC);
        buf.extend_from_slice(&seq.to_le_bytes());
        buf.extend_from_slice(&sr.to_le_bytes());
        buf.extend_from_slice(&(frames.len() as u16).to_le_bytes());
        for f in frames {
            buf.extend_from_slice(&f[0].to_le_bytes());
            buf.extend_from_slice(&f[1].to_le_bytes());
            buf.extend_from_slice(&f[2].to_le_bytes());
        }
        buf
    }

    fn build_legacy_bytes(node: u8, frame: u32, sr: u16, frames: &[[i16; 3]]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(LEGACY_HEADER_SIZE + frames.len() * 6);
        buf.push(node);
        buf.extend_from_slice(&frame.to_le_bytes());
        buf.extend_from_slice(&123456_u64.to_le_bytes());
        buf.extend_from_slice(&123500_u64.to_le_bytes());
        buf.extend_from_slice(&(frames.len() as u16).to_le_bytes());
        buf.extend_from_slice(&sr.to_le_bytes());
        for f in frames {
            buf.extend_from_slice(&f[0].to_le_bytes());
            buf.extend_from_slice(&f[1].to_le_bytes());
            buf.extend_from_slice(&f[2].to_le_bytes());
        }
        buf
    }

    #[test]
    fn test_dual_protocol_det3_and_legacy_noisesense() {
        let det3 = build_det3_bytes(42, 32000, &[[100, -200, 300], [400, 500, -600]]);
        let p1 = parse_udp_packet(&det3, "192.168.0.50", "Nó A").unwrap();
        assert_eq!(p1.node_id, "Nó A");
        assert_eq!(p1.protocol, "DET3");
        assert_eq!(p1.seq, 42);
        assert_eq!(p1.m1, vec![100, 400]);

        let legacy = build_legacy_bytes(b'B', 77, 44100, &[[11, 22, 33], [44, 55, 66]]);
        let p2 = parse_udp_packet(&legacy, "192.168.0.51", "Nó A").unwrap();
        assert_eq!(p2.node_id, "Nó B");
        assert_eq!(p2.protocol, "Aura25B");
        assert_eq!(p2.sample_rate, 44100);
        assert_eq!(p2.m3, vec![33, 66]);

        assert_eq!(parse_det3(&det3[..10], "x", "A").unwrap_err(), ParseError::TooShort);
    }

    #[test]
    fn test_sequence_tracker_plc_recovery() {
        let mut tracker = SequenceTracker::new();
        let t0 = Instant::now();
        let p0 = AudioPacket {
            node_id: "Nó A".into(),
            seq: 10,
            sample_rate: 32000,
            m1: vec![1000; 240],
            m2: vec![1000; 240],
            m3: vec![1000; 240],
            source: "udp".into(),
            protocol: "DET3",
            is_plc: false,
        };
        assert_eq!(tracker.push(p0, t0).len(), 1);

        let p3 = AudioPacket {
            node_id: "Nó A".into(),
            seq: 13,
            sample_rate: 32000,
            m1: vec![500; 240],
            m2: vec![500; 240],
            m3: vec![500; 240],
            source: "udp".into(),
            protocol: "DET3",
            is_plc: false,
        };
        let r3 = tracker.push(p3, t0 + Duration::from_millis(22));
        assert_eq!(r3.len(), 3);
        assert!(r3[0].is_plc);
        assert!(r3[1].is_plc);
        assert!(!r3[2].is_plc);
        assert_eq!(tracker.stats(t0 + Duration::from_millis(22)).packets_lost, 2);
    }

    #[test]
    fn test_det4_self_elected_node_id() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&DET4_MAGIC);
        buf.push(b'C');
        buf.extend_from_slice(&99_u32.to_le_bytes());
        buf.extend_from_slice(&32000_u32.to_le_bytes());
        buf.extend_from_slice(&2_u16.to_le_bytes());
        for f in [[10_i16, 20, 30], [-10, -20, -30]] {
            for s in f {
                buf.extend_from_slice(&s.to_le_bytes());
            }
        }
        let pkt = parse_udp_packet(&buf, "192.168.0.77", "Nó A").unwrap();
        assert_eq!(pkt.node_id, "Nó C");
        assert_eq!(pkt.protocol, "DET4");
        assert_eq!(pkt.seq, 99);
        assert_eq!(pkt.m1, vec![10, -10]);
        assert_eq!(pkt.m3, vec![30, -30]);
    }
}

