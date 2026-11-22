//! Camada de ingestão do protocolo binário `DET3`:
//! - Parser little-endian de 14 bytes + PCM intercalado (M1, M2, M3)
//! - Rastreador de sequência, medição de jitter e PLC (Packet Loss Concealment)
//! - Leitor UDP assíncrono (SO_RCVBUF 1 MB)
//! - Leitor USB Serial nativo em Linux (`libc::termios` + `poll`, sem `libudev`)
//! - Simulador acústico físico 360° para testes sem hardware conectado

use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::fs;
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use crate::tdoa::arrival_times_for_angle;

pub const MAGIC: [u8; 4] = *b"DET3";
pub const HEADER_SIZE: usize = 14;

/// Pacote de áudio decodificado com os 3 canais sincronizados.
#[derive(Debug, Clone)]
pub struct Det3Packet {
    pub seq: u32,
    pub sample_rate: u32,
    pub m1: Vec<i16>,
    pub m2: Vec<i16>,
    pub m3: Vec<i16>,
    pub source: String,
    pub is_plc: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    TooShort,
    BadMagic,
    InvalidHeader,
    LengthMismatch,
}

/// Decodifica um datagrama ou frame binário completo do protocolo `DET3`.
pub fn parse_det3(buf: &[u8], source: &str) -> Result<Det3Packet, ParseError> {
    if buf.len() < HEADER_SIZE {
        return Err(ParseError::TooShort);
    }
    if buf[0..4] != MAGIC {
        return Err(ParseError::BadMagic);
    }
    let seq = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let sample_rate = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let num_samples = u16::from_le_bytes([buf[12], buf[13]]) as usize;

    if num_samples == 0 || sample_rate < 8000 || sample_rate > 192_000 {
        return Err(ParseError::InvalidHeader);
    }
    let expected_len = HEADER_SIZE + num_samples * 6;
    if buf.len() != expected_len {
        return Err(ParseError::LengthMismatch);
    }

    let mut m1 = Vec::with_capacity(num_samples);
    let mut m2 = Vec::with_capacity(num_samples);
    let mut m3 = Vec::with_capacity(num_samples);
    let payload = &buf[HEADER_SIZE..];
    for frame in payload.chunks_exact(6) {
        m1.push(i16::from_le_bytes([frame[0], frame[1]]));
        m2.push(i16::from_le_bytes([frame[2], frame[3]]));
        m3.push(i16::from_le_bytes([frame[4], frame[5]]));
    }

    Ok(Det3Packet {
        seq,
        sample_rate,
        m1,
        m2,
        m3,
        source: source.to_string(),
        is_plc: false,
    })
}

/// Estatísticas de saúde da conexão de entrada.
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
            pps_window_start: Instant::now(),
            pps_count: 0,
            current_pps: 0.0,
        }
    }

    /// Processa pacote recebido e retorna `[plc_1, ..., real_pkt]` caso haja pequena perda.
    pub fn push(&mut self, pkt: Det3Packet, now: Instant) -> Vec<Det3Packet> {
        if let Some(prev_t) = self.last_arrival {
            let dt_ms = now.duration_since(prev_t).as_secs_f64() * 1000.0;
            let diff = (dt_ms - self.avg_interval_ms).abs();
            self.jitter_ms += (diff - self.jitter_ms) / 16.0;
            self.avg_interval_ms = 0.9 * self.avg_interval_ms + 0.1 * dt_ms.min(100.0);
        }
        self.last_arrival = Some(now);

        let mut out = Vec::with_capacity(5);

        if let Some(prev_seq) = self.last_seq {
            let delta = pkt.seq.wrapping_sub(prev_seq);
            if delta == 0 || delta > 0x8000_0000 {
                // Reinício do ESP32 detectado (seq voltou próximo de zero)
                if pkt.seq < 16 && prev_seq > 100 {
                    self.last_seq = Some(pkt.seq);
                } else {
                    self.packets_ooo += 1;
                    return out;
                }
            } else if delta > 1 {
                let missed = (delta - 1) as u64;
                self.packets_lost += missed;
                // Ocultação de perda (PLC) apenas para buracos curtos (até 4 pacotes = ~30 ms)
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
                        out.push(Det3Packet {
                            seq: prev_seq.wrapping_add((g + 1) as u32),
                            sample_rate: self.last_sample_rate,
                            m1,
                            m2,
                            m3,
                            source: self.last_source.clone(),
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
        let pps = if connected { self.current_pps } else { 0.0 };
        NetworkStats {
            packets_rx: self.packets_rx,
            packets_lost: self.packets_lost,
            packets_ooo: self.packets_ooo,
            plc_generated: self.plc_generated,
            loss_pct,
            jitter_ms: self.jitter_ms,
            pps,
            sample_rate: self.last_sample_rate,
            source_ip: self.last_source.clone(),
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
    pub serial_device: String,
    pub serial_baud: u32,
    pub sim_angle_deg: f64,
    pub sim_auto_rotate: bool,
    pub sim_signal: SimSignalType,
    pub sim_snr_db: f64,
}

impl Default for SourceConfig {
    fn default() -> Self {
        Self {
            kind: InputKind::Udp,
            udp_port: 5005,
            serial_device: list_serial_ports()
                .into_iter()
                .next()
                .unwrap_or_else(|| "/dev/ttyACM0".to_string()),
            serial_baud: 921600,
            sim_angle_deg: 0.0,
            sim_auto_rotate: false,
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

/// Loop assíncrono de recepção UDP com buffer de 1 MB.
pub async fn run_udp_source(
    port: u16,
    tx: mpsc::Sender<Det3Packet>,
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

    // Aumenta SO_RCVBUF para 1 MB para evitar descarte em rajadas Wi-Fi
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

    println!("[UDP] Escutando pacotes DET3 em {}", addr);
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        match tokio::time::timeout(Duration::from_millis(200), socket.recv_from(&mut buf)).await {
            Ok(Ok((len, peer))) => {
                if let Ok(pkt) = parse_det3(&buf[..len], &peer.ip().to_string()) {
                    if tx.try_send(pkt).is_err() {
                        // Canal cheio: descarta frame pontual sem travar recepção
                    }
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

/// Leitor serial em thread dedicada usando `libc::termios` (sem dependência `libudev-dev`).
pub fn run_serial_source_blocking(
    device: String,
    baud: u32,
    tx: mpsc::Sender<Det3Packet>,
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
            eprintln!("[Serial] tcgetattr falhou em {}", device);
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
            eprintln!("[Serial] tcsetattr falhou em {}", device);
            return;
        }
    }

    std::thread::sleep(Duration::from_millis(300));
    unsafe {
        let cmd = b"B";
        libc::write(guard.0, cmd.as_ptr() as *const libc::c_void, cmd.len());
    }
    println!("[Serial] Conectado em {} ({} baud)", device, baud);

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
        if ring != MAGIC {
            continue;
        }

        let mut hdr_rest = [0u8; HEADER_SIZE - 4];
        if !read_exact_poll(guard.0, &mut hdr_rest, &stop) {
            continue;
        }
        let n_samp = u16::from_le_bytes([hdr_rest[8], hdr_rest[9]]) as usize;
        if n_samp == 0 || n_samp > 2048 {
            continue;
        }
        let pcm_len = n_samp * 6;
        pkt_buf.resize(HEADER_SIZE + pcm_len, 0);
        pkt_buf[0..4].copy_from_slice(&MAGIC);
        pkt_buf[4..HEADER_SIZE].copy_from_slice(&hdr_rest);
        if !read_exact_poll(guard.0, &mut pkt_buf[HEADER_SIZE..], &stop) {
            continue;
        }

        if let Ok(pkt) = parse_det3(&pkt_buf, &src_label) {
            let _ = tx.try_send(pkt);
        }
    }
    println!("[Serial] Leitor encerrado.");
}

/// Gerador PRNG simples determinístico (Xorshift64) para ruído branco no simulador.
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

/// Simulador acústico físico em tempo real (`32 kHz`, `240` amostras = `7,5 ms/pacote`).
pub async fn run_simulator_source(
    cfg_state: Arc<RwLock<SourceConfig>>,
    tx: mpsc::Sender<Det3Packet>,
    stop: Arc<AtomicBool>,
) {
    const SR: u32 = 32000;
    const N: usize = 240;
    let mut seq: u32 = 0;
    let mut sample_cursor: u64 = 0;
    let mut rng = FastRng(0x9E37_79B9_7F4A_7C15);
    let mut ticker = tokio::time::interval(Duration::from_micros(7500));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    println!("[Simulador] Fonte acústica virtual 360° iniciada @ 32 kHz.");
    while !stop.load(Ordering::Relaxed) {
        ticker.tick().await;
        if stop.load(Ordering::Relaxed) {
            break;
        }

        let (angle_deg, sig_type, snr_db) = {
            let mut guard = cfg_state.write().unwrap();
            if guard.sim_auto_rotate {
                guard.sim_angle_deg += 0.25; // ~33°/s
                if guard.sim_angle_deg > 180.0 {
                    guard.sim_angle_deg -= 360.0;
                }
            }
            (guard.sim_angle_deg, guard.sim_signal, guard.sim_snr_db)
        };

        let delays = arrival_times_for_angle(angle_deg);
        let sig_amp = 9500.0_f64;
        let noise_std = sig_amp / 10.0_f64.powf(snr_db.clamp(-5.0, 60.0) / 20.0);

        let mut m1 = Vec::with_capacity(N);
        let mut m2 = Vec::with_capacity(N);
        let mut m3 = Vec::with_capacity(N);

        for i in 0..N {
            let t_base = ((sample_cursor + i as u64) as f64) / (SR as f64);
            let eval_ch = |dt: f64, rng: &mut FastRng| -> i16 {
                let t = t_base - dt;
                let s = match sig_type {
                    SimSignalType::Voice => {
                        // Síntese de pulso glotal + formantes modulados por envelope silábico (~2 Hz)
                        let env = 0.25 + 0.75 * (0.5 + 0.5 * (2.0 * PI * 1.8 * t).sin()).powi(2);
                        let f0 = 185.0 + 25.0 * (2.0 * PI * 0.7 * t).sin();
                        let wave = 0.55 * (2.0 * PI * f0 * t).sin()
                            + 0.45 * (2.0 * PI * (f0 * 2.8) * t).sin()
                            + 0.35 * (2.0 * PI * 1150.0 * t).sin()
                            + 0.25 * (2.0 * PI * 2450.0 * t).sin();
                        env * wave * 0.7
                    }
                    SimSignalType::Pulse => {
                        // Pulsos periódicos tipo palma a cada 0,45 s
                        let period = 0.45;
                        let local = t.rem_euclid(period);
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
                        // Varredura contínua 250 Hz -> 4000 Hz em ciclos de 2 s
                        let cyc = t.rem_euclid(2.0);
                        let f = 250.0 + 1875.0 * cyc;
                        (2.0 * PI * f * cyc * 0.5).sin() * 0.75
                    }
                };
                // Adiciona leve zumbido de 60 Hz para testar visualmente os filtros Notch/HPF
                let hum = 350.0 * (2.0 * PI * 60.0 * t_base).sin();
                let n = noise_std * rng.next_gaussian();
                (sig_amp * s + hum + n).round().clamp(-32768.0, 32767.0) as i16
            };

            m1.push(eval_ch(delays[0], &mut rng));
            m2.push(eval_ch(delays[1], &mut rng));
            m3.push(eval_ch(delays[2], &mut rng));
        }

        sample_cursor += N as u64;
        let pkt = Det3Packet {
            seq,
            sample_rate: SR,
            m1,
            m2,
            m3,
            source: format!("Simulador ({:+.0}°)", angle_deg),
            is_plc: false,
        };
        seq = seq.wrapping_add(1);
        let _ = tx.try_send(pkt);
    }
    println!("[Simulador] Encerrado.");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_det3_bytes(seq: u32, sr: u32, frames: &[[i16; 3]]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(HEADER_SIZE + frames.len() * 6);
        buf.extend_from_slice(&MAGIC);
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

    #[test]
    fn test_parse_det3_valid_and_invalid() {
        let raw = build_det3_bytes(42, 32000, &[[100, -200, 300], [400, 500, -600]]);
        let pkt = parse_det3(&raw, "192.168.0.50").unwrap();
        assert_eq!(pkt.seq, 42);
        assert_eq!(pkt.sample_rate, 32000);
        assert_eq!(pkt.m1, vec![100, 400]);
        assert_eq!(pkt.m2, vec![-200, 500]);
        assert_eq!(pkt.m3, vec![300, -600]);

        assert_eq!(parse_det3(&raw[..10], "x").unwrap_err(), ParseError::TooShort);
        let mut bad_magic = raw.clone();
        bad_magic[0] = b'X';
        assert_eq!(parse_det3(&bad_magic, "x").unwrap_err(), ParseError::BadMagic);
    }

    #[test]
    fn test_sequence_tracker_plc_recovery() {
        let mut tracker = SequenceTracker::new();
        let t0 = Instant::now();
        let p0 = Det3Packet {
            seq: 10,
            sample_rate: 32000,
            m1: vec![1000; 240],
            m2: vec![1000; 240],
            m3: vec![1000; 240],
            source: "udp".into(),
            is_plc: false,
        };
        let r0 = tracker.push(p0, t0);
        assert_eq!(r0.len(), 1);

        // Pula seq 11 e 12 (2 pacotes perdidos) -> deve gerar 2 blocos PLC + seq 13
        let p3 = Det3Packet {
            seq: 13,
            sample_rate: 32000,
            m1: vec![500; 240],
            m2: vec![500; 240],
            m3: vec![500; 240],
            source: "udp".into(),
            is_plc: false,
        };
        let r3 = tracker.push(p3, t0 + Duration::from_millis(22));
        assert_eq!(r3.len(), 3);
        assert!(r3[0].is_plc);
        assert!(r3[1].is_plc);
        assert!(!r3[2].is_plc);
        assert_eq!(tracker.stats(t0 + Duration::from_millis(22)).packets_lost, 2);
    }
}

