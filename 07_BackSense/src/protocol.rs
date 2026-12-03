//! Camada de ingestão Dual-Protocolo (`DET3` + `AuraSpartial/NoiseSense` 25 bytes),
//! servidor PTP (`:5007`), leitor USB Serial (`libc::termios` + `poll`) e
//! Simulador Acústico Multi-Nó 2D no Galpão.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
#[cfg(unix)]
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use crate::room::{normalize_node_id, signed_angle_diff_deg, RoomConfig};
use crate::tdoa::{arrival_times_for_pcb_vec, ArrayMount};

pub const DET3_MAGIC: [u8; 4] = *b"DET3";
pub const DET3_HEADER_SIZE: usize = 14;
pub const DET4_MAGIC: [u8; 4] = *b"DET4";
pub const DET4_HEADER_SIZE: usize = 15;
pub const DET5_MAGIC: [u8; 4] = *b"DET5";
pub const DET5_HEADER_SIZE: usize = 15;
pub const FEC4_MAGIC: [u8; 4] = *b"FEC4";
pub const FEC4_HEADER_SIZE: usize = 17;
pub const BSST_MAGIC: [u8; 4] = *b"BSST";
pub const BSST_PACKET_SIZE: usize = 12;
pub const BSCM_MAGIC: [u8; 4] = *b"BSCM";
pub const BSCM_PACKET_SIZE: usize = 12;
pub const BSSR_MAGIC: [u8; 4] = *b"BSSR";
pub const BSSR_PACKET_SIZE: usize = 10;
pub const BSSR_DISCOVERY_PORT: u16 = 5008;
/// Formato legado AuraSpartial `<BIQQHH`: node(1) + frame(4) + ts0(8) + ts1(8) + n(2) + sr(2) = 25 bytes
pub const LEGACY_HEADER_SIZE: usize = 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RemoteOpcode {
    Pause = 1,
    BlinkLed = 2,
    SetGainDb = 3,
    SetCodec = 4,
    ReelectId = 5,
    Reboot = 6,
}

#[derive(Debug, Clone)]
pub struct NodeStatusPacket {
    pub node_id: String,
    pub paused: bool,
    pub codec_adpcm: bool,
    pub gain_db: i8,
    pub rssi_dbm: i8,
    pub peers_count: u8,
    pub led_blinking: bool,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct FecPacket {
    pub node_id: String,
    pub inner_proto: u8,
    pub group_len: u8,
    pub base_seq: u32,
    pub sample_rate: u32,
    pub num_samples: usize,
    pub xor_payload: Vec<u8>,
    pub source: String,
}

#[derive(Debug, Clone)]
pub enum InboundFrame {
    Audio(AudioPacket),
    Adpcm {
        pkt: AudioPacket,
        raw_payload: Vec<u8>,
    },
    Fec(FecPacket),
    Status(NodeStatusPacket),
}

#[derive(Debug, Clone)]
pub struct InboundDatagram {
    pub frame: InboundFrame,
    pub peer_addr: Option<SocketAddr>,
}

impl From<AudioPacket> for InboundDatagram {
    fn from(pkt: AudioPacket) -> Self {
        Self {
            frame: InboundFrame::Audio(pkt),
            peer_addr: None,
        }
    }
}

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

fn resolve_ascii_node(byte: u8, default_node_id: &str) -> String {
    let ch = byte as char;
    if ch.is_ascii_alphabetic() {
        normalize_node_id(&ch.to_ascii_uppercase().to_string())
    } else {
        normalize_node_id(default_node_id)
    }
}

/// Decodifica payload comprimido `DET5` (9 bytes de estados + 3 canais IMA-ADPCM empacotados).
pub fn decode_det5_payload(
    payload: &[u8],
    num_samples: usize,
) -> Result<(Vec<i16>, Vec<i16>, Vec<i16>), ParseError> {
    let ch_bytes = (num_samples + 1) / 2;
    let expected_len = 9 + ch_bytes * 3;
    if payload.len() != expected_len {
        return Err(ParseError::LengthMismatch);
    }
    let mut chans = [Vec::new(), Vec::new(), Vec::new()];
    let mut off = 9;
    for c in 0..3 {
        let init_pred = i16::from_le_bytes([payload[c * 3], payload[c * 3 + 1]]);
        let init_idx = payload[c * 3 + 2].min(88);
        chans[c] = ima_adpcm_decode_channel(
            init_pred,
            init_idx,
            &payload[off..off + ch_bytes],
            num_samples,
        );
        off += ch_bytes;
    }
    let [m1, m2, m3] = chans;
    Ok((m1, m2, m3))
}

/// Decodifica pacotes `DET5` (15 bytes com `node_id` ASCII `'A'..'Z'` + IMA-ADPCM 4:1)
/// e retorna `(AudioPacket, payload_comprimido_raw)` para compatibilidade exata com `FEC4`.
pub fn parse_det5_with_raw(
    buf: &[u8],
    source: &str,
    default_node_id: &str,
) -> Result<(AudioPacket, Vec<u8>), ParseError> {
    if buf.len() < DET5_HEADER_SIZE {
        return Err(ParseError::TooShort);
    }
    if buf[0..4] != DET5_MAGIC {
        return Err(ParseError::UnknownProtocol);
    }
    let resolved_id = resolve_ascii_node(buf[4], default_node_id);
    let seq = u32::from_le_bytes([buf[5], buf[6], buf[7], buf[8]]);
    let sample_rate = u32::from_le_bytes([buf[9], buf[10], buf[11], buf[12]]);
    let num_samples = u16::from_le_bytes([buf[13], buf[14]]) as usize;

    if num_samples == 0 || num_samples > 2048 || sample_rate < 8000 || sample_rate > 192_000 {
        return Err(ParseError::InvalidHeader);
    }

    let raw_payload = &buf[DET5_HEADER_SIZE..];
    let (m1, m2, m3) = decode_det5_payload(raw_payload, num_samples)?;
    Ok((
        AudioPacket {
            node_id: resolved_id,
            seq,
            sample_rate,
            m1,
            m2,
            m3,
            source: source.to_string(),
            protocol: "DET5",
            is_plc: false,
        },
        raw_payload.to_vec(),
    ))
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
    let resolved_id = resolve_ascii_node(buf[4], default_node_id);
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

/// Decodifica pacote de paridade `FEC4` (17 bytes + XOR dos payloads do grupo).
pub fn parse_fec4(
    buf: &[u8],
    source: &str,
    default_node_id: &str,
) -> Result<FecPacket, ParseError> {
    if buf.len() < FEC4_HEADER_SIZE {
        return Err(ParseError::TooShort);
    }
    if buf[0..4] != FEC4_MAGIC {
        return Err(ParseError::UnknownProtocol);
    }
    let ch = buf[4] as char;
    let node_id = if ch.is_ascii_alphabetic() {
        normalize_node_id(&ch.to_ascii_uppercase().to_string())
    } else {
        normalize_node_id(default_node_id)
    };
    let inner_proto = buf[5];
    let group_len = buf[6];
    let base_seq = u32::from_le_bytes([buf[7], buf[8], buf[9], buf[10]]);
    let sample_rate = u32::from_le_bytes([buf[11], buf[12], buf[13], buf[14]]);
    let num_samples = u16::from_le_bytes([buf[15], buf[16]]) as usize;

    if !(2..=8).contains(&group_len)
        || num_samples == 0
        || num_samples > 2048
        || sample_rate < 8000
        || sample_rate > 192_000
    {
        return Err(ParseError::InvalidHeader);
    }

    let xor_payload = &buf[FEC4_HEADER_SIZE..];
    if inner_proto == 0 {
        if xor_payload.len() != num_samples * 6 {
            return Err(ParseError::LengthMismatch);
        }
    } else if inner_proto == 1 {
        let ch_bytes = (num_samples + 1) / 2;
        if xor_payload.len() != 9 + ch_bytes * 3 {
            return Err(ParseError::LengthMismatch);
        }
    } else {
        return Err(ParseError::InvalidHeader);
    }

    Ok(FecPacket {
        node_id,
        inner_proto,
        group_len,
        base_seq,
        sample_rate,
        num_samples,
        xor_payload: xor_payload.to_vec(),
        source: source.to_string(),
    })
}

/// Decodifica datagrama de status/heartbeat `BSST` (12 bytes) enviado pelo ESP32-S3.
pub fn parse_bsst(
    buf: &[u8],
    source: &str,
    default_node_id: &str,
) -> Result<NodeStatusPacket, ParseError> {
    if buf.len() < BSST_PACKET_SIZE {
        return Err(ParseError::TooShort);
    }
    if buf[0..4] != BSST_MAGIC {
        return Err(ParseError::UnknownProtocol);
    }
    let node_id = resolve_ascii_node(buf[4], default_node_id);
    Ok(NodeStatusPacket {
        node_id,
        paused: buf[5] != 0,
        codec_adpcm: buf[6] != 0,
        gain_db: buf[7] as i8,
        rssi_dbm: buf[8] as i8,
        peers_count: buf[9],
        led_blinking: buf[10] != 0,
        source: source.to_string(),
    })
}

/// Serializa datagrama de comando remoto/P2P `BSCM` (12 bytes).
pub fn build_bscm_bytes(
    target_node: &str,
    opcode: RemoteOpcode,
    param: i8,
    propagate_p2p: bool,
    cmd_seq: u32,
) -> [u8; BSCM_PACKET_SIZE] {
    let target_byte = if target_node.trim().is_empty()
        || target_node.trim() == "*"
        || target_node.eq_ignore_ascii_case("ALL")
        || target_node.eq_ignore_ascii_case("GLOBAL")
    {
        b'*'
    } else {
        node_id_to_ascii_byte(target_node)
    };
    let mut out = [0u8; BSCM_PACKET_SIZE];
    out[0..4].copy_from_slice(&BSCM_MAGIC);
    out[4] = target_byte;
    out[5] = opcode as u8;
    out[6] = param as u8;
    out[7] = if propagate_p2p { 0x01 } else { 0x00 };
    out[8..12].copy_from_slice(&cmd_seq.to_le_bytes());
    out
}

/// Serializa beacon de descoberta automática do servidor `BSSR` (10 bytes):
/// `BSSR` + `udp_port` (u16 LE) + `mqtt_port` (u16 LE) + `web_port` (u16 LE).
pub fn build_bssr_bytes(udp_port: u16, mqtt_port: u16, web_port: u16) -> [u8; BSSR_PACKET_SIZE] {
    let mut out = [0u8; BSSR_PACKET_SIZE];
    out[0..4].copy_from_slice(&BSSR_MAGIC);
    out[4..6].copy_from_slice(&udp_port.to_le_bytes());
    out[6..8].copy_from_slice(&mqtt_port.to_le_bytes());
    out[8..10].copy_from_slice(&web_port.to_le_bytes());
    out
}

/// Detecta o endereço IPv4 local ativo da interface de rede padrão da máquina (sem abrir tráfego real).
pub fn detect_lan_ipv4() -> Option<Ipv4Addr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    for probe in ["1.1.1.1:80", "192.168.0.1:80", "10.0.0.1:80"] {
        if sock.connect(probe).is_ok() {
            if let Ok(local) = sock.local_addr() {
                if let IpAddr::V4(ip) = local.ip() {
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        return Some(ip);
                    }
                }
            }
        }
    }
    None
}

/// Anuncia periodicamente a presença e as portas do servidor BackSense em UDP broadcast `:5008`,
/// permitindo que os nós ESP32-S3 atualizem automaticamente o IP alvo em qualquer notebook/rede.
pub async fn run_server_beacon(
    udp_port: u16,
    mqtt_port: u16,
    web_port: u16,
    stop: Arc<AtomicBool>,
) {
    let socket = match UdpSocket::bind("0.0.0.0:0").await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[Beacon BSSR] Falha ao abrir socket UDP de descoberta: {}", e);
            return;
        }
    };
    let _ = socket.set_broadcast(true);
    let pkt = build_bssr_bytes(udp_port, mqtt_port, web_port);

    while !stop.load(Ordering::Relaxed) {
        let global_bcast = SocketAddr::from((Ipv4Addr::BROADCAST, BSSR_DISCOVERY_PORT));
        let _ = socket.send_to(&pkt, global_bcast).await;

        if let Some(ip) = detect_lan_ipv4() {
            let o = ip.octets();
            let sub_bcast = Ipv4Addr::new(o[0], o[1], o[2], 255);
            if sub_bcast != Ipv4Addr::BROADCAST {
                let target = SocketAddr::from((sub_bcast, BSSR_DISCOVERY_PORT));
                let _ = socket.send_to(&pkt, target).await;
            }
        }

        for _ in 0..10 {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// Detecção automática de datagrama UDP (`BSST`, `FEC4`, `DET5`, `DET4`, `DET3` ou legado `AuraSpartial`).
pub fn parse_udp_frame(
    buf: &[u8],
    source: &str,
    default_node_id: &str,
) -> Result<InboundFrame, ParseError> {
    if buf.len() >= 4 && buf[0..4] == BSST_MAGIC {
        Ok(InboundFrame::Status(parse_bsst(buf, source, default_node_id)?))
    } else if buf.len() >= 4 && buf[0..4] == FEC4_MAGIC {
        Ok(InboundFrame::Fec(parse_fec4(buf, source, default_node_id)?))
    } else if buf.len() >= 4 && buf[0..4] == DET5_MAGIC {
        let (pkt, raw_payload) = parse_det5_with_raw(buf, source, default_node_id)?;
        Ok(InboundFrame::Adpcm { pkt, raw_payload })
    } else {
        Ok(InboundFrame::Audio(parse_udp_packet(
            buf,
            source,
            default_node_id,
        )?))
    }
}

/// Detecção automática de pacote de áudio (`DET5`, `DET4`, `DET3` ou legado `AuraSpartial` 25 bytes).
pub fn parse_udp_packet(
    buf: &[u8],
    source: &str,
    default_node_id: &str,
) -> Result<AudioPacket, ParseError> {
    if buf.len() >= 4 && buf[0..4] == DET5_MAGIC {
        parse_det5_with_raw(buf, source, default_node_id).map(|(p, _)| p)
    } else if buf.len() >= 4 && buf[0..4] == DET4_MAGIC {
        parse_det4(buf, source, default_node_id)
    } else if buf.len() >= 4 && buf[0..4] == DET3_MAGIC {
        parse_det3(buf, source, default_node_id)
    } else {
        parse_legacy_noisesense(buf, source)
    }
}

pub const BSNK_MAGIC: [u8; 4] = *b"BSNK";
pub const BSNK_PACKET_SIZE: usize = 10;

pub fn node_id_to_ascii_byte(node_id: &str) -> u8 {
    node_id
        .chars()
        .rev()
        .find(|c| c.is_ascii_alphanumeric())
        .unwrap_or('A')
        .to_ascii_uppercase() as u8
}

/// Serializa datagrama de NACK seletivo `BSNK` (10 bytes: magic + node + seq_start + bitmap).
pub fn build_bsnk_bytes(node_id: &str, seq_start: u32, bitmap: u8) -> [u8; BSNK_PACKET_SIZE] {
    let mut out = [0u8; BSNK_PACKET_SIZE];
    out[0..4].copy_from_slice(&BSNK_MAGIC);
    out[4] = node_id_to_ascii_byte(node_id);
    out[5..9].copy_from_slice(&seq_start.to_le_bytes());
    out[9] = bitmap;
    out
}

/// Decodifica datagrama de NACK seletivo `BSNK` -> `(node_ascii, seq_start, bitmap)`.
#[cfg(test)]
pub fn parse_bsnk_bytes(buf: &[u8]) -> Option<(u8, u32, u8)> {
    if buf.len() < BSNK_PACKET_SIZE || buf[0..4] != BSNK_MAGIC {
        return None;
    }
    let node_ascii = buf[4];
    let seq_start = u32::from_le_bytes([buf[5], buf[6], buf[7], buf[8]]);
    let bitmap = buf[9];
    Some((node_ascii, seq_start, bitmap))
}

fn xor_interleaved_pcm(dst: &mut Vec<u8>, m1: &[i16], m2: &[i16], m3: &[i16]) {
    let n = m1.len().min(m2.len()).min(m3.len());
    let byte_len = n * 6;
    if dst.len() != byte_len {
        dst.resize(byte_len, 0);
    }
    for i in 0..n {
        let b1 = m1[i].to_le_bytes();
        let b2 = m2[i].to_le_bytes();
        let b3 = m3[i].to_le_bytes();
        let off = i * 6;
        dst[off] ^= b1[0];
        dst[off + 1] ^= b1[1];
        dst[off + 2] ^= b2[0];
        dst[off + 3] ^= b2[1];
        dst[off + 4] ^= b3[0];
        dst[off + 5] ^= b3[1];
    }
}

const IMA_INDEX_TABLE: [i8; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

#[inline]
fn ima_step_decode(nibble: u8, predictor: &mut i32, index: &mut i32) -> i16 {
    let step = IMA_STEP_TABLE[*index as usize];
    let mut diff = step >> 3;
    if (nibble & 4) != 0 {
        diff += step;
    }
    if (nibble & 2) != 0 {
        diff += step >> 1;
    }
    if (nibble & 1) != 0 {
        diff += step >> 2;
    }
    if (nibble & 8) != 0 {
        *predictor -= diff;
    } else {
        *predictor += diff;
    }
    *predictor = (*predictor).clamp(-32768, 32767);
    *index = (*index + IMA_INDEX_TABLE[(nibble & 0x0f) as usize] as i32).clamp(0, 88);
    *predictor as i16
}

/// Codifica um canal `i16` em IMA-ADPCM 4:1 com estado inicial `(predictor, step_index)` no bloco.
#[cfg(test)]
pub fn ima_adpcm_encode_channel(samples: &[i16], init_pred: i16, init_idx: u8) -> (i16, u8, Vec<u8>) {
    if samples.is_empty() {
        return (init_pred, init_idx.min(88), Vec::new());
    }
    let mut predictor = init_pred as i32;
    let mut index = (init_idx as i32).clamp(0, 88);
    let mut packed = Vec::with_capacity((samples.len() + 1) / 2);

    for pair in samples.chunks(2) {
        let mut byte = 0u8;
        for (pos, &s) in pair.iter().enumerate() {
            let step = IMA_STEP_TABLE[index as usize];
            let mut diff = (s as i32) - predictor;
            let mut nibble = 0u8;
            if diff < 0 {
                nibble |= 8;
                diff = -diff;
            }
            if diff >= step {
                nibble |= 4;
                diff -= step;
            }
            if diff >= (step >> 1) {
                nibble |= 2;
                diff -= step >> 1;
            }
            if diff >= (step >> 2) {
                nibble |= 1;
            }
            let _ = ima_step_decode(nibble, &mut predictor, &mut index);
            if pos == 0 {
                byte |= nibble & 0x0f;
            } else {
                byte |= (nibble & 0x0f) << 4;
            }
        }
        packed.push(byte);
    }
    (predictor as i16, index as u8, packed)
}

/// Decodifica um bloco IMA-ADPCM autocontido de volta para `num_samples` amostras `i16`.
pub fn ima_adpcm_decode_channel(
    init_pred: i16,
    init_idx: u8,
    packed: &[u8],
    num_samples: usize,
) -> Vec<i16> {
    let mut out = Vec::with_capacity(num_samples);
    let mut predictor = init_pred as i32;
    let mut index = (init_idx as i32).clamp(0, 88);
    for &byte in packed {
        if out.len() < num_samples {
            out.push(ima_step_decode(byte & 0x0f, &mut predictor, &mut index));
        }
        if out.len() < num_samples {
            out.push(ima_step_decode((byte >> 4) & 0x0f, &mut predictor, &mut index));
        }
    }
    out
}

/// Estatísticas de saúde da conexão de entrada por nó/agregada.
#[derive(Debug, Clone, Default, Serialize)]
pub struct NetworkStats {
    pub packets_rx: u64,
    pub packets_lost: u64,
    pub packets_ooo: u64,
    pub packets_reordered: u64,
    pub fec_recovered: u64,
    pub nack_sent: u64,
    pub nack_recovered: u64,
    pub plc_generated: u64,
    pub loss_pct: f64,
    pub jitter_ms: f64,
    pub pps: f64,
    pub sample_rate: u32,
    pub source_ip: String,
    pub protocol: String,
    pub connected: bool,
}

const DEFAULT_JITTER_HOLD_PACKETS: usize = 5;
const DEFAULT_JITTER_HOLD_TIMEOUT: Duration = Duration::from_millis(45);
const MAX_PLC_GAP_PACKETS: usize = 4;
const DEFAULT_FEC_GROUP_LEN: u8 = 4;
const LATE_RECOVERY_WINDOW_PACKETS: u64 = 24;
const NACK_RETRY_COOLDOWN: Duration = Duration::from_millis(40);
const NACK_MAX_ATTEMPTS: u8 = 2;

struct BufferedPacket {
    pkt: AudioPacket,
    arrived_at: Instant,
}

struct FecGroupSlot {
    group_len: u8,
    inner_proto: u8,
    sample_rate: u32,
    num_samples: usize,
    node_id: String,
    source: String,
    protocol: &'static str,
    audio_mask: u8,
    xor_audio: Vec<u8>,
    fec_payload: Option<Vec<u8>>,
    recovered: bool,
}

impl FecGroupSlot {
    fn new(node_id: String, source: String, sr: u32, n: usize, group_len: u8) -> Self {
        Self {
            group_len,
            inner_proto: 0,
            sample_rate: sr,
            num_samples: n,
            node_id,
            source,
            protocol: "DET4+FEC",
            audio_mask: 0,
            xor_audio: vec![0u8; n * 6],
            fec_payload: None,
            recovered: false,
        }
    }
}

struct NackEntry {
    attempts: u8,
    last_sent: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct TrackerOutput {
    pub ordered: Vec<AudioPacket>,
    pub late_recovered: Vec<AudioPacket>,
    pub nack_requests: Vec<(u32, u8)>,
}

/// Rastreador de sequência com Jitter Buffer, FEC XOR (`FEC4`), NACK Seletivo (`BSNK`) e PLC bidirecional.
pub struct SequenceTracker {
    next_expected: Option<u64>,
    reorder_buf: BTreeMap<u64, BufferedPacket>,
    fec_groups: BTreeMap<u64, FecGroupSlot>,
    recent_plc_seqs: BTreeMap<u64, Instant>,
    nack_pending: BTreeMap<u64, NackEntry>,
    nack_enabled: bool,
    jitter_hold_packets: usize,
    jitter_hold_timeout: Duration,
    last_arrival: Option<Instant>,
    avg_interval_ms: f64,
    jitter_ms: f64,
    packets_rx: u64,
    packets_lost: u64,
    packets_ooo: u64,
    packets_reordered: u64,
    fec_recovered: u64,
    nack_sent: u64,
    nack_recovered: u64,
    plc_generated: u64,
    last_tail: [i16; 3],
    last_block: [Vec<i16>; 3],
    last_node_id: String,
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
            next_expected: None,
            reorder_buf: BTreeMap::new(),
            fec_groups: BTreeMap::new(),
            recent_plc_seqs: BTreeMap::new(),
            nack_pending: BTreeMap::new(),
            nack_enabled: true,
            jitter_hold_packets: DEFAULT_JITTER_HOLD_PACKETS,
            jitter_hold_timeout: DEFAULT_JITTER_HOLD_TIMEOUT,
            last_arrival: None,
            avg_interval_ms: 7.5,
            jitter_ms: 0.0,
            packets_rx: 0,
            packets_lost: 0,
            packets_ooo: 0,
            packets_reordered: 0,
            fec_recovered: 0,
            nack_sent: 0,
            nack_recovered: 0,
            plc_generated: 0,
            last_tail: [0; 3],
            last_block: [Vec::new(), Vec::new(), Vec::new()],
            last_node_id: String::from("Nó A"),
            last_num_samples: 240,
            last_sample_rate: 32000,
            last_source: String::from("Aguardando"),
            last_protocol: String::from("—"),
            pps_window_start: Instant::now(),
            pps_count: 0,
            current_pps: 0.0,
        }
    }

    pub fn set_nack_enabled(&mut self, enabled: bool) {
        self.nack_enabled = enabled;
    }

    /// Atualiza o histórico de borda apenas quando um pacote real é entregue em ordem.
    fn record_emitted_real(&mut self, pkt: &AudioPacket) {
        if let (Some(&s1), Some(&s2), Some(&s3)) = (pkt.m1.last(), pkt.m2.last(), pkt.m3.last()) {
            self.last_tail = [s1, s2, s3];
        }
        self.last_block = [pkt.m1.clone(), pkt.m2.clone(), pkt.m3.clone()];
        self.last_node_id = pkt.node_id.clone();
        self.last_num_samples = pkt.m1.len();
        self.last_sample_rate = pkt.sample_rate;
        self.last_source = pkt.source.clone();
        self.last_protocol = pkt.protocol.to_string();
    }

    /// Sintetiza 1 bloco PLC usando crossfade espelhado bidirecional quando o bloco seguinte existe no buffer.
    fn synthesize_plc_packet(
        &self,
        seq_u32: u32,
        gap_index: usize,
        gap_total: usize,
        next_pkt: Option<&AudioPacket>,
    ) -> AudioPacket {
        let n = self.last_num_samples.max(1);
        let prev_vecs = [&self.last_block[0], &self.last_block[1], &self.last_block[2]];
        let next_vecs = next_pkt.map(|p| [&p.m1, &p.m2, &p.m3]);
        let total_samples = (gap_total.max(1) * n) as f64;

        let mut ch_out = [
            Vec::with_capacity(n),
            Vec::with_capacity(n),
            Vec::with_capacity(n),
        ];

        for c in 0..3 {
            let prev = prev_vecs[c];
            let prev_len = prev.len();
            for i in 0..n {
                let global_step = gap_index * n + i;
                let sample_prev = if prev_len > 0 {
                    let idx_rev = global_step % prev_len;
                    prev[prev_len - 1 - idx_rev] as f64
                } else {
                    self.last_tail[c] as f64
                };

                let val = if let Some(nv) = next_vecs {
                    let next = nv[c];
                    let next_len = next.len();
                    let rem_from_end = (gap_total * n).saturating_sub(1).saturating_sub(global_step);
                    let sample_next = if next_len > 0 {
                        next[rem_from_end % next_len] as f64
                    } else {
                        sample_prev
                    };
                    let u = ((global_step as f64) + 0.5) / total_samples;
                    let w_prev = 0.5 * (1.0 + (PI * u).cos());
                    let w_next = 1.0 - w_prev;
                    let center_atten = if gap_total >= 3 {
                        1.0 - 0.35 * (PI * u).sin()
                    } else {
                        1.0
                    };
                    (w_prev * sample_prev + w_next * sample_next) * center_atten
                } else {
                    sample_prev * (-0.012 * (global_step as f64)).exp()
                };

                ch_out[c].push(val.round().clamp(-32768.0, 32767.0) as i16);
            }
        }

        let [m1, m2, m3] = ch_out;
        let proto = next_pkt.map(|p| p.protocol).unwrap_or("DET4");
        AudioPacket {
            node_id: self.last_node_id.clone(),
            seq: seq_u32,
            sample_rate: self.last_sample_rate,
            m1,
            m2,
            m3,
            source: self.last_source.clone(),
            protocol: proto,
            is_plc: true,
        }
    }

    fn note_arrival_timing(&mut self, now: Instant) {
        if let Some(prev_t) = self.last_arrival {
            let dt_ms = now.duration_since(prev_t).as_secs_f64() * 1000.0;
            // Intervalos longos (> 200 ms) refletem pausa/retomada de stream, não jitter de rede
            if dt_ms <= 200.0 {
                let diff = (dt_ms - self.avg_interval_ms).abs();
                self.jitter_ms += (diff - self.jitter_ms) / 16.0;
                self.avg_interval_ms = 0.9 * self.avg_interval_ms + 0.1 * dt_ms;
            }
        }
        self.last_arrival = Some(now);
        self.packets_rx += 1;
        self.pps_count += 1;
        let win_dt = now.duration_since(self.pps_window_start).as_secs_f64();
        if win_dt >= 0.5 {
            self.current_pps = (self.pps_count as f64) / win_dt;
            self.pps_count = 0;
            self.pps_window_start = now;
        }
    }

    fn trim_fec_and_nack_history(&mut self, expected: u64) {
        let min_keep = expected.saturating_sub(LATE_RECOVERY_WINDOW_PACKETS);
        while let Some(&k) = self.fec_groups.keys().next() {
            if k + 8 < min_keep || self.fec_groups.len() > 8 {
                self.fec_groups.remove(&k);
            } else {
                break;
            }
        }
        while let Some(&k) = self.recent_plc_seqs.keys().next() {
            if k < min_keep {
                self.recent_plc_seqs.remove(&k);
            } else {
                break;
            }
        }
        while let Some(&k) = self.nack_pending.keys().next() {
            if k < min_keep {
                self.nack_pending.remove(&k);
            } else {
                break;
            }
        }
    }

    fn try_recover_fec_group(&mut self, base_seq64: u64) -> Option<(u64, AudioPacket)> {
        let slot = self.fec_groups.get_mut(&base_seq64)?;
        if slot.recovered || slot.fec_payload.is_none() || (slot.inner_proto > 1) {
            return None;
        }
        let full_mask = ((1u16 << slot.group_len) - 1) as u8;
        let missing_mask = full_mask & !slot.audio_mask;
        if missing_mask.count_ones() != 1 {
            return None;
        }
        let missing_idx = missing_mask.trailing_zeros() as u64;
        let fec_bytes = slot.fec_payload.as_ref()?;
        if fec_bytes.len() != slot.xor_audio.len() || slot.num_samples == 0 {
            return None;
        }

        let mut recovered_raw = vec![0u8; fec_bytes.len()];
        for i in 0..fec_bytes.len() {
            recovered_raw[i] = slot.xor_audio[i] ^ fec_bytes[i];
        }
        let (m1, m2, m3) = if slot.inner_proto == 1 {
            decode_det5_payload(&recovered_raw, slot.num_samples).ok()?
        } else {
            unpack_interleaved_pcm(&recovered_raw, slot.num_samples)
        };
        slot.recovered = true;
        slot.audio_mask |= missing_mask;

        let missing_seq64 = base_seq64 + missing_idx;
        let pkt = AudioPacket {
            node_id: slot.node_id.clone(),
            seq: missing_seq64 as u32,
            sample_rate: slot.sample_rate,
            m1,
            m2,
            m3,
            source: slot.source.clone(),
            protocol: slot.protocol,
            is_plc: false,
        };
        Some((missing_seq64, pkt))
    }

    fn register_audio_in_fec(
        &mut self,
        seq64: u64,
        pkt: &AudioPacket,
        raw_adpcm: Option<&[u8]>,
    ) -> Option<(u64, AudioPacket)> {
        if pkt.m1.is_empty() {
            return None;
        }
        let gl = self
            .fec_groups
            .iter()
            .find(|(&b, s)| seq64 >= b && seq64 < b + (s.group_len as u64))
            .map(|(&b, s)| (b, s.group_len))
            .unwrap_or((seq64 & !((DEFAULT_FEC_GROUP_LEN as u64) - 1), DEFAULT_FEC_GROUP_LEN));

        let base_seq64 = gl.0;
        let group_len = gl.1;
        let idx = (seq64 - base_seq64) as u8;
        if idx >= group_len {
            return None;
        }

        let slot = self.fec_groups.entry(base_seq64).or_insert_with(|| {
            FecGroupSlot::new(
                pkt.node_id.clone(),
                pkt.source.clone(),
                pkt.sample_rate,
                pkt.m1.len(),
                group_len,
            )
        });
        let bit = 1u8 << idx;
        if slot.num_samples == pkt.m1.len() {
            if let Some(raw) = raw_adpcm {
                if slot.inner_proto != 1 || slot.xor_audio.len() != raw.len() {
                    if slot.inner_proto != 1 && (slot.audio_mask != 0 || slot.fec_payload.is_some()) {
                        slot.audio_mask = 0;
                        slot.recovered = false;
                        slot.fec_payload = None;
                    }
                    slot.inner_proto = 1;
                    slot.xor_audio.clear();
                    slot.xor_audio.resize(raw.len(), 0);
                }
                if (slot.audio_mask & bit) == 0 && slot.xor_audio.len() == raw.len() {
                    for i in 0..raw.len() {
                        slot.xor_audio[i] ^= raw[i];
                    }
                    slot.audio_mask |= bit;
                    slot.sample_rate = pkt.sample_rate;
                    slot.protocol = pkt.protocol;
                    return self.try_recover_fec_group(base_seq64);
                }
            } else {
                let pcm_bytes = pkt.m1.len() * 6;
                if slot.inner_proto != 0 || slot.xor_audio.len() != pcm_bytes {
                    if slot.inner_proto != 0 && (slot.audio_mask != 0 || slot.fec_payload.is_some()) {
                        slot.audio_mask = 0;
                        slot.recovered = false;
                        slot.fec_payload = None;
                    }
                    slot.inner_proto = 0;
                    slot.xor_audio.clear();
                    slot.xor_audio.resize(pcm_bytes, 0);
                }
                if (slot.audio_mask & bit) == 0 {
                    xor_interleaved_pcm(&mut slot.xor_audio, &pkt.m1, &pkt.m2, &pkt.m3);
                    slot.audio_mask |= bit;
                    slot.sample_rate = pkt.sample_rate;
                    slot.protocol = pkt.protocol;
                    return self.try_recover_fec_group(base_seq64);
                }
            }
        }
        None
    }

    fn deliver_recovered_or_real(
        &mut self,
        seq64: u64,
        pkt: AudioPacket,
        now: Instant,
        from_fec: bool,
        out: &mut TrackerOutput,
    ) {
        let Some(expected) = self.next_expected else {
            return;
        };
        let was_nacked = self.nack_pending.remove(&seq64).is_some();
        if seq64 >= expected {
            if !self.reorder_buf.contains_key(&seq64) {
                if from_fec {
                    self.fec_recovered += 1;
                }
                if was_nacked {
                    self.nack_recovered += 1;
                }
                self.reorder_buf.insert(
                    seq64,
                    BufferedPacket {
                        pkt,
                        arrived_at: now,
                    },
                );
            }
        } else if self.recent_plc_seqs.remove(&seq64).is_some() || was_nacked {
            if from_fec {
                self.fec_recovered += 1;
            } else {
                self.nack_recovered += 1;
            }
            out.late_recovered.push(pkt);
        } else if !from_fec {
            self.packets_ooo += 1;
        }
    }

    fn drain_ready(&mut self, now: Instant, force_gap: bool, out: &mut TrackerOutput) {
        while let Some(expected) = self.next_expected {
            if let Some(entry) = self.reorder_buf.remove(&expected) {
                self.nack_pending.remove(&expected);
                self.record_emitted_real(&entry.pkt);
                out.ordered.push(entry.pkt);
                self.next_expected = Some(expected + 1);
                continue;
            }

            let Some((&first_key, first_entry)) = self.reorder_buf.iter().next() else {
                break;
            };
            let last_key = self
                .reorder_buf
                .keys()
                .next_back()
                .copied()
                .unwrap_or(first_key);
            let span = (last_key.saturating_sub(expected) + 1) as usize;
            let waited = now.saturating_duration_since(first_entry.arrived_at);

            if !force_gap && span <= self.jitter_hold_packets && waited < self.jitter_hold_timeout {
                break;
            }

            let gap = first_key.saturating_sub(expected) as usize;
            self.packets_lost += gap as u64;
            let next_ref = self.reorder_buf.get(&first_key).map(|e| &e.pkt);
            for g in 0..gap {
                let lost_seq64 = expected + (g as u64);
                self.recent_plc_seqs.insert(lost_seq64, now);
                if self.nack_enabled && gap <= 12 {
                    self.nack_pending.entry(lost_seq64).or_insert(NackEntry {
                        attempts: 0,
                        last_sent: None,
                    });
                }
                if gap <= MAX_PLC_GAP_PACKETS && self.last_num_samples > 0 {
                    let plc_pkt =
                        self.synthesize_plc_packet(lost_seq64 as u32, g, gap, next_ref);
                    self.plc_generated += 1;
                    out.ordered.push(plc_pkt);
                }
            }
            self.next_expected = Some(first_key);
        }

        if let Some(expected) = self.next_expected {
            self.collect_pending_nacks(now, out);
            self.trim_fec_and_nack_history(expected);
        }
    }

    fn collect_pending_nacks(&mut self, now: Instant, out: &mut TrackerOutput) {
        if !self.nack_enabled || self.nack_pending.is_empty() {
            return;
        }
        let mut to_request: Vec<u64> = Vec::new();
        for (&seq64, st) in &mut self.nack_pending {
            let due = match st.last_sent {
                None => true,
                Some(t) => st.attempts < NACK_MAX_ATTEMPTS && now.saturating_duration_since(t) >= NACK_RETRY_COOLDOWN,
            };
            if due {
                st.attempts += 1;
                st.last_sent = Some(now);
                to_request.push(seq64);
            }
        }
        let mut i = 0;
        while i < to_request.len() {
            let start = to_request[i];
            let mut bitmap = 0u8;
            while i < to_request.len() && to_request[i] < start + 8 {
                let bit = (to_request[i] - start) as u8;
                bitmap |= 1 << bit;
                i += 1;
            }
            if bitmap != 0 {
                self.nack_sent += 1;
                out.nack_requests.push((start as u32, bitmap));
            }
        }
    }

    /// Drena pacotes prontos em ordem ou cujo tempo/span de Jitter Buffer já expirou.
    pub fn flush_expired_full(&mut self, now: Instant) -> TrackerOutput {
        let mut out = TrackerOutput::default();
        self.drain_ready(now, false, &mut out);
        out
    }

    #[cfg(test)]
    pub fn flush_expired(&mut self, now: Instant) -> Vec<AudioPacket> {
        self.flush_expired_full(now).ordered
    }

    fn handle_inbound_audio(
        &mut self,
        pkt: AudioPacket,
        raw_adpcm: Option<Vec<u8>>,
        now: Instant,
        out: &mut TrackerOutput,
    ) {
        self.note_arrival_timing(now);

        let source_changed = self.last_source != "Aguardando" && self.last_source != pkt.source;

        if self.next_expected.is_none() || source_changed {
            self.reorder_buf.clear();
            self.fec_groups.clear();
            self.recent_plc_seqs.clear();
            self.nack_pending.clear();
            let seq64 = pkt.seq as u64;
            self.next_expected = Some(seq64 + 1);
            let _ = self.register_audio_in_fec(seq64, &pkt, raw_adpcm.as_deref());
            self.record_emitted_real(&pkt);
            out.ordered.push(pkt);
            return;
        }

        let expected = self.next_expected.unwrap();
        let diff = pkt.seq.wrapping_sub(expected as u32) as i32 as i64;

        if diff > 500 || (pkt.seq < 16 && (expected as u32) > 100 && diff.abs() > 500) {
            self.drain_ready(now, true, out);
            self.reorder_buf.clear();
            self.fec_groups.clear();
            self.recent_plc_seqs.clear();
            self.nack_pending.clear();
            let seq64 = pkt.seq as u64;
            self.next_expected = Some(seq64 + 1);
            let _ = self.register_audio_in_fec(seq64, &pkt, raw_adpcm.as_deref());
            self.record_emitted_real(&pkt);
            out.ordered.push(pkt);
            return;
        }

        let seq64_i = expected as i64 + diff;
        if seq64_i < 0 {
            self.packets_ooo += 1;
            return;
        }
        let seq64 = seq64_i as u64;

        if let Some((rec_seq64, rec_pkt)) =
            self.register_audio_in_fec(seq64, &pkt, raw_adpcm.as_deref())
        {
            self.deliver_recovered_or_real(rec_seq64, rec_pkt, now, true, out);
        }

        if diff == 0 && !self.reorder_buf.is_empty() {
            self.packets_reordered += 1;
        }
        self.deliver_recovered_or_real(seq64, pkt, now, false, out);
        self.drain_ready(now, false, out);
    }

    pub fn push_frame(&mut self, frame: InboundFrame, now: Instant) -> TrackerOutput {
        let mut out = TrackerOutput::default();
        match frame {
            InboundFrame::Audio(pkt) => {
                self.handle_inbound_audio(pkt, None, now, &mut out);
                out
            }
            InboundFrame::Adpcm { pkt, raw_payload } => {
                self.handle_inbound_audio(pkt, Some(raw_payload), now, &mut out);
                out
            }
            InboundFrame::Fec(fec) => {
                let Some(expected) = self.next_expected else {
                    return out;
                };
                if fec.inner_proto > 1 || fec.num_samples == 0 {
                    return out;
                }
                let diff = fec.base_seq.wrapping_sub(expected as u32) as i32 as i64;
                let base_i = expected as i64 + diff;
                if base_i < 0 || diff.abs() > 500 {
                    return out;
                }
                let base_seq64 = base_i as u64;
                let min_keep = expected.saturating_sub(LATE_RECOVERY_WINDOW_PACKETS);
                if base_seq64 + (fec.group_len as u64) <= min_keep {
                    return out;
                }

                let slot = self.fec_groups.entry(base_seq64).or_insert_with(|| {
                    FecGroupSlot::new(
                        fec.node_id.clone(),
                        fec.source.clone(),
                        fec.sample_rate,
                        fec.num_samples,
                        fec.group_len,
                    )
                });
                if (slot.audio_mask != 0 && slot.inner_proto != fec.inner_proto)
                    || slot.num_samples != fec.num_samples
                {
                    slot.audio_mask = 0;
                    slot.recovered = false;
                    slot.xor_audio.clear();
                    slot.xor_audio.resize(fec.xor_payload.len(), 0);
                } else if slot.audio_mask == 0 {
                    slot.xor_audio.clear();
                    slot.xor_audio.resize(fec.xor_payload.len(), 0);
                }
                slot.group_len = fec.group_len;
                slot.sample_rate = fec.sample_rate;
                slot.num_samples = fec.num_samples;
                slot.inner_proto = fec.inner_proto;
                slot.protocol = if fec.inner_proto == 1 { "DET5" } else { "DET4" };
                slot.fec_payload = Some(fec.xor_payload);

                if let Some((rec_seq64, rec_pkt)) = self.try_recover_fec_group(base_seq64) {
                    self.deliver_recovered_or_real(rec_seq64, rec_pkt, now, true, &mut out);
                    self.drain_ready(now, false, &mut out);
                }
                out
            }
            InboundFrame::Status(_) => out,
        }
    }

    #[cfg(test)]
    pub fn push(&mut self, pkt: AudioPacket, now: Instant) -> Vec<AudioPacket> {
        self.push_frame(InboundFrame::Audio(pkt), now).ordered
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
            packets_reordered: self.packets_reordered,
            fec_recovered: self.fec_recovered,
            nack_sent: self.nack_sent,
            nack_recovered: self.nack_recovered,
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
#[cfg(unix)]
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

#[cfg(not(unix))]
pub fn list_serial_ports() -> Vec<String> {
    Vec::new()
}

/// Servidor UDP Multi-Protocolo (`DET4` + `FEC4` + `DET3` + `AuraSpartial 25B`) com canal de NACK seletivo.
pub async fn run_udp_source(
    port: u16,
    default_node_id: String,
    tx: mpsc::Sender<InboundDatagram>,
    mut nack_rx: mpsc::Receiver<(SocketAddr, Vec<u8>)>,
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

    #[cfg(unix)]
    {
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
    }

    println!(
        "[UDP] Escutando DET4/FEC4 + DET3 + Aura25B (padrão '{}') em {}",
        default_node_id, addr
    );
    let mut buf = [0u8; 8192];
    while !stop.load(Ordering::Relaxed) {
        tokio::select! {
            recv_res = tokio::time::timeout(Duration::from_millis(120), socket.recv_from(&mut buf)) => {
                match recv_res {
                    Ok(Ok((len, peer))) => {
                        if let Ok(frame) = parse_udp_frame(&buf[..len], &peer.ip().to_string(), &default_node_id) {
                            let _ = tx.try_send(InboundDatagram {
                                frame,
                                peer_addr: Some(peer),
                            });
                        }
                    }
                    Ok(Err(e)) => {
                        eprintln!("[UDP] Erro de leitura: {}", e);
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    Err(_) => continue,
                }
            }
            maybe_nack = nack_rx.recv() => {
                if let Some((peer, payload)) = maybe_nack {
                    let _ = socket.send_to(&payload, peer).await;
                }
            }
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

#[cfg(unix)]
fn baud_to_speed(baud: u32) -> libc::speed_t {
    match baud {
        115200 => libc::B115200,
        230400 => libc::B230400,
        460800 => libc::B460800,
        _ => libc::B921600,
    }
}

#[cfg(unix)]
struct SerialFd(libc::c_int);
#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
pub fn run_serial_source_blocking(
    device: String,
    baud: u32,
    node_id: String,
    tx: mpsc::Sender<InboundDatagram>,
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
        let is_det5 = ring == DET5_MAGIC;
        if ring != DET3_MAGIC && !is_det4 && !is_det5 {
            continue;
        }
        let hdr_size = if is_det4 || is_det5 { DET4_HEADER_SIZE } else { DET3_HEADER_SIZE };
        let magic = ring;

        let mut hdr_rest = [0u8; DET4_HEADER_SIZE - 4];
        if !read_exact_poll(guard.0, &mut hdr_rest[..hdr_size - 4], &stop) {
            continue;
        }
        let samp_off = if is_det4 || is_det5 { 9 } else { 8 };
        let n_samp = u16::from_le_bytes([hdr_rest[samp_off], hdr_rest[samp_off + 1]]) as usize;
        if n_samp == 0 || n_samp > 2048 {
            continue;
        }
        let payload_len = if is_det5 {
            9 + ((n_samp + 1) / 2) * 3
        } else {
            n_samp * 6
        };
        pkt_buf.resize(hdr_size + payload_len, 0);
        pkt_buf[0..4].copy_from_slice(&magic);
        pkt_buf[4..hdr_size].copy_from_slice(&hdr_rest[..hdr_size - 4]);
        if !read_exact_poll(guard.0, &mut pkt_buf[hdr_size..], &stop) {
            continue;
        }

        let parsed = if is_det5 {
            parse_det5_with_raw(&pkt_buf, &src_label, &node_id).map(|(p, _)| p)
        } else if is_det4 {
            parse_det4(&pkt_buf, &src_label, &node_id)
        } else {
            parse_det3(&pkt_buf, &src_label, &node_id)
        };
        if let Ok(pkt) = parsed {
            let _ = tx.try_send(InboundDatagram::from(pkt));
        }
    }
    println!("[Serial] Leitor encerrado.");
}

#[cfg(not(unix))]
pub fn run_serial_source_blocking(
    _device: String,
    _baud: u32,
    _node_id: String,
    _tx: mpsc::Sender<InboundDatagram>,
    _stop: Arc<AtomicBool>,
) {
    eprintln!(
        "[Serial] Leitura USB Serial disponível apenas em Linux; utilize modo UDP/Wi-Fi ou Simulador."
    );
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
    tx: mpsc::Sender<InboundDatagram>,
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
            let dz = room.warehouse.source_z - placement.z;
            let dist_xy = dx.hypot(dy);
            let dist_3d = (dist_xy * dist_xy + dz * dz).sqrt().max(0.25);
            let world_deg = dx.atan2(-dy).to_degrees();
            let local_deg = signed_angle_diff_deg(world_deg, placement.direction);
            let horiz_cos = dist_xy / dist_3d;
            let lr = local_deg.to_radians();
            let s_right = horiz_cos * lr.sin();
            let s_fwd = horiz_cos * lr.cos();
            let s_up = dz / dist_3d;
            let mic_delays = match placement.mount {
                ArrayMount::Horizontal => arrival_times_for_pcb_vec(s_right, s_fwd),
                ArrayMount::Vertical => arrival_times_for_pcb_vec(s_right, s_up),
            };
            let prop_delay = dist_3d / 343.0;
            let dist_gain = (1.0 / (0.6 + 0.45 * dist_3d)).clamp(0.20, 1.0);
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
            let _ = tx.try_send(InboundDatagram::from(pkt));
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
        // Dentro da janela do Jitter Buffer (span=3 <= 4, waited < 45 ms), segura p3 aguardando 11 e 12
        assert_eq!(r3.len(), 0);

        // Após expirar o timeout do Jitter Buffer, drena 11 (PLC), 12 (PLC) e 13 (Real)
        let r_flush = tracker.flush_expired(t0 + Duration::from_millis(75));
        assert_eq!(r_flush.len(), 3);
        assert_eq!(r_flush[0].seq, 11);
        assert!(r_flush[0].is_plc);
        assert_eq!(r_flush[1].seq, 12);
        assert!(r_flush[1].is_plc);
        assert_eq!(r_flush[2].seq, 13);
        assert!(!r_flush[2].is_plc);
        assert_eq!(tracker.stats(t0 + Duration::from_millis(75)).packets_lost, 2);
    }

    #[test]
    fn test_jitter_buffer_reorders_out_of_order_without_loss() {
        let mut tracker = SequenceTracker::new();
        let t0 = Instant::now();
        let mk = |seq: u32, val: i16| AudioPacket {
            node_id: "Nó A".into(),
            seq,
            sample_rate: 32000,
            m1: vec![val; 240],
            m2: vec![val; 240],
            m3: vec![val; 240],
            source: "udp".into(),
            protocol: "DET4",
            is_plc: false,
        };

        assert_eq!(tracker.push(mk(10, 100), t0).len(), 1);
        // Chegam 12 e 13 antes de 11 (reordenamento Wi-Fi)
        assert_eq!(tracker.push(mk(12, 120), t0 + Duration::from_millis(8)).len(), 0);
        assert_eq!(tracker.push(mk(13, 130), t0 + Duration::from_millis(15)).len(), 0);

        // 11 chega atrasado dentro da janela (< 45 ms) e libera 11, 12, 13 em ordem estrita
        let out = tracker.push(mk(11, 110), t0 + Duration::from_millis(20));
        let seqs: Vec<u32> = out.iter().map(|p| p.seq).collect();
        assert_eq!(seqs, vec![11, 12, 13]);
        assert!(out.iter().all(|p| !p.is_plc));

        let st = tracker.stats(t0 + Duration::from_millis(20));
        assert_eq!(st.packets_lost, 0);
        assert_eq!(st.packets_reordered, 1);
        assert_eq!(st.plc_generated, 0);
    }

    #[test]
    fn test_bidirectional_plc_preserves_continuity_and_wraparound() {
        let mut tracker = SequenceTracker::new();
        let t0 = Instant::now();
        let mk_sine = |seq: u32| -> AudioPacket {
            let mut m = Vec::with_capacity(240);
            for i in 0..240 {
                let s = (12000.0 * (2.0 * PI * 400.0 * (i as f64) / 32000.0).sin()) as i16;
                m.push(s);
            }
            AudioPacket {
                node_id: "Nó A".into(),
                seq,
                sample_rate: 32000,
                m1: m.clone(),
                m2: m.clone(),
                m3: m,
                source: "udp".into(),
                protocol: "DET4",
                is_plc: false,
            }
        };

        // Testa também transição exata através do wrap-around de u32::MAX -> 0 -> 1 -> 2
        let s0 = u32::MAX - 1;
        let s1 = u32::MAX; // perdido
        let s2 = 0;
        let s3 = 1;

        assert_eq!(tracker.push(mk_sine(s0), t0).len(), 1);
        let _ = s1;
        assert_eq!(tracker.push(mk_sine(s2), t0 + Duration::from_millis(15)).len(), 0);
        assert_eq!(tracker.push(mk_sine(s3), t0 + Duration::from_millis(22)).len(), 0);

        let out = tracker.flush_expired(t0 + Duration::from_millis(70));
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].seq, u32::MAX);
        assert!(out[0].is_plc);
        assert_eq!(out[1].seq, 0);
        assert!(!out[1].is_plc);
        assert_eq!(out[2].seq, 1);
        assert!(!out[2].is_plc);

        // Verifica que o PLC bidirecional preservou energia RMS (não zerou no meio)
        let mid_rms = (out[0]
            .m1
            .iter()
            .map(|&v| (v as f64) * (v as f64))
            .sum::<f64>()
            / 240.0)
            .sqrt();
        assert!(mid_rms > 5000.0, "PLC bidirecional deveria preservar energia RMS (obtido {:.1})", mid_rms);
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

    fn build_fec4_for_packets(pkts: &[&AudioPacket], base_seq: u32) -> FecPacket {
        let n = pkts[0].m1.len();
        let mut xor_payload = vec![0u8; n * 6];
        for p in pkts {
            xor_interleaved_pcm(&mut xor_payload, &p.m1, &p.m2, &p.m3);
        }
        FecPacket {
            node_id: pkts[0].node_id.clone(),
            inner_proto: 0,
            group_len: pkts.len() as u8,
            base_seq,
            sample_rate: pkts[0].sample_rate,
            num_samples: n,
            xor_payload,
            source: pkts[0].source.clone(),
        }
    }

    fn serialize_fec4_bytes(fec: &FecPacket) -> Vec<u8> {
        let mut out = Vec::with_capacity(FEC4_HEADER_SIZE + fec.xor_payload.len());
        out.extend_from_slice(&FEC4_MAGIC);
        out.push(node_id_to_ascii_byte(&fec.node_id));
        out.push(fec.inner_proto);
        out.push(fec.group_len);
        out.extend_from_slice(&fec.base_seq.to_le_bytes());
        out.extend_from_slice(&fec.sample_rate.to_le_bytes());
        out.extend_from_slice(&(fec.num_samples as u16).to_le_bytes());
        out.extend_from_slice(&fec.xor_payload);
        out
    }

    #[test]
    fn test_fec4_recovers_any_single_lost_packet_bit_exact() {
        let mk_pkt = |seq: u32| -> AudioPacket {
            let mut m1 = Vec::with_capacity(240);
            let mut m2 = Vec::with_capacity(240);
            let mut m3 = Vec::with_capacity(240);
            for i in 0..240 {
                let s = ((seq as i32 * 313 + i as i32 * 97) % 15000) as i16;
                m1.push(s);
                m2.push(-s / 2);
                m3.push(s / 3);
            }
            AudioPacket {
                node_id: "Nó B".into(),
                seq,
                sample_rate: 32000,
                m1,
                m2,
                m3,
                source: "192.168.0.60".into(),
                protocol: "DET4",
                is_plc: false,
            }
        };

        // Testa perda em todas as 4 posições possíveis (0, 1, 2, 3) do grupo [12..15]
        for drop_idx in 0..4usize {
            let mut tracker = SequenceTracker::new();
            let t0 = Instant::now();
            // Ancoragem inicial no seq 11
            assert_eq!(tracker.push(mk_pkt(11), t0).len(), 1);

            let p12 = mk_pkt(12);
            let p13 = mk_pkt(13);
            let p14 = mk_pkt(14);
            let p15 = mk_pkt(15);
            let group = [&p12, &p13, &p14, &p15];

            let fec = build_fec4_for_packets(&group, 12);
            let fec_raw = serialize_fec4_bytes(&fec);
            let parsed_fec = match parse_udp_frame(&fec_raw, "192.168.0.60", "Nó A").unwrap() {
                InboundFrame::Fec(f) => f,
                _ => panic!("Esperava frame FEC4"),
            };

            let mut delivered: Vec<AudioPacket> = Vec::new();
            for (idx, p) in group.iter().enumerate() {
                if idx != drop_idx {
                    let res = tracker.push_frame(
                        InboundFrame::Audio((*p).clone()),
                        t0 + Duration::from_millis(8 * (idx as u64 + 1)),
                    );
                    delivered.extend(res.ordered);
                }
            }
            let res_fec = tracker.push_frame(
                InboundFrame::Fec(parsed_fec),
                t0 + Duration::from_millis(35),
            );
            delivered.extend(res_fec.ordered);

            assert_eq!(delivered.len(), 4, "Posição perdida {} deve recuperar grupo completo", drop_idx);
            for (idx, p) in delivered.iter().enumerate() {
                assert_eq!(p.seq, 12 + idx as u32);
                assert!(!p.is_plc);
                assert_eq!(p.m1, group[idx].m1, "Bit-exact M1 na posição {}", idx);
                assert_eq!(p.m2, group[idx].m2, "Bit-exact M2 na posição {}", idx);
                assert_eq!(p.m3, group[idx].m3, "Bit-exact M3 na posição {}", idx);
            }
            let st = tracker.stats(t0 + Duration::from_millis(35));
            assert_eq!(st.fec_recovered, 1);
            assert_eq!(st.packets_lost, 0);
        }
    }

    #[test]
    fn test_bsnk_nack_requests_and_late_recovery_for_burst_loss() {
        let mk_pkt = |seq: u32| -> AudioPacket {
            AudioPacket {
                node_id: "Nó A".into(),
                seq,
                sample_rate: 32000,
                m1: vec![(seq as i16) * 100; 240],
                m2: vec![(seq as i16) * 50; 240],
                m3: vec![-(seq as i16) * 25; 240],
                source: "192.168.0.50".into(),
                protocol: "DET4",
                is_plc: false,
            }
        };

        let mut tracker = SequenceTracker::new();
        let t0 = Instant::now();
        assert_eq!(tracker.push(mk_pkt(10), t0).len(), 1);

        // Rajada: perdem-se 11 e 12 simultaneamente; chegam 13 e FEC4 (FEC não consegue resolver 2 perdas)
        assert!(tracker
            .push_frame(InboundFrame::Audio(mk_pkt(13)), t0 + Duration::from_millis(22))
            .ordered
            .is_empty());

        // Expira após timeout de Jitter Buffer: emite PLC e gera pedido NACK BSNK cobrindo seq 11 e 12
        let exp = tracker.flush_expired_full(t0 + Duration::from_millis(75));
        assert_eq!(exp.ordered.len(), 3);
        assert!(exp.ordered[0].is_plc && exp.ordered[1].is_plc && !exp.ordered[2].is_plc);
        assert_eq!(exp.nack_requests, vec![(11, 0b0000_0011)]);

        let raw_bsnk = build_bsnk_bytes("Nó A", exp.nack_requests[0].0, exp.nack_requests[0].1);
        assert_eq!(parse_bsnk_bytes(&raw_bsnk), Some((b'A', 11, 0b0000_0011)));

        // Cooldown impede flood imediato em menos de 40 ms
        let again = tracker.flush_expired_full(t0 + Duration::from_millis(85));
        assert!(again.nack_requests.is_empty());

        // Retransmissão tardia de 11 e 12 chega aos 95 ms -> sai em `late_recovered` para consertar WAV!
        let r11 = tracker.push_frame(InboundFrame::Audio(mk_pkt(11)), t0 + Duration::from_millis(95));
        let r12 = tracker.push_frame(InboundFrame::Audio(mk_pkt(12)), t0 + Duration::from_millis(96));
        assert_eq!(r11.late_recovered.len(), 1);
        assert_eq!(r11.late_recovered[0].seq, 11);
        assert_eq!(r12.late_recovered.len(), 1);
        assert_eq!(r12.late_recovered[0].seq, 12);

        let st = tracker.stats(t0 + Duration::from_millis(96));
        assert_eq!(st.nack_sent, 1);
        assert_eq!(st.nack_recovered, 2);
    }

    #[test]
    fn test_det5_adpcm_with_fec4_and_bsnk() {
        let mut pred_st = [0_i16; 3];
        let mut idx_st = [0_u8; 3];
        let mut build_det5 = |seq: u32| -> Vec<u8> {
            let mut m = [Vec::with_capacity(240), Vec::with_capacity(240), Vec::with_capacity(240)];
            for i in 0..240 {
                let t = ((seq * 240 + i) as f64) / 32000.0;
                m[0].push((3000.0 * (2.0 * PI * 440.0 * t).sin()) as i16);
                m[1].push((3000.0 * (2.0 * PI * 660.0 * t).sin()) as i16);
                m[2].push((3000.0 * (2.0 * PI * 880.0 * t).sin()) as i16);
            }
            let mut buf = Vec::with_capacity(15 + 9 + 360);
            buf.extend_from_slice(&DET5_MAGIC);
            buf.push(b'A');
            buf.extend_from_slice(&seq.to_le_bytes());
            buf.extend_from_slice(&32000_u32.to_le_bytes());
            buf.extend_from_slice(&240_u16.to_le_bytes());
            let mut body = Vec::new();
            let mut chan_packed = Vec::new();
            for c in 0..3 {
                body.extend_from_slice(&pred_st[c].to_le_bytes());
                body.push(idx_st[c]);
                let (np, ni, packed) = ima_adpcm_encode_channel(&m[c], pred_st[c], idx_st[c]);
                pred_st[c] = np;
                idx_st[c] = ni;
                chan_packed.extend_from_slice(&packed);
            }
            buf.extend_from_slice(&body);
            buf.extend_from_slice(&chan_packed);
            buf
        };

        let p3 = build_det5(3);
        let p4 = build_det5(4);
        let p5 = build_det5(5);
        let p6 = build_det5(6);
        let p7 = build_det5(7);
        assert_eq!(p4.len(), 384);

        let mut xor_body = vec![0u8; 369];
        for pkt in [&p4, &p5, &p6, &p7] {
            for (i, &b) in pkt[15..].iter().enumerate() {
                xor_body[i] ^= b;
            }
        }
        let fec = FecPacket {
            node_id: "Nó A".into(),
            inner_proto: 1,
            group_len: 4,
            base_seq: 4,
            sample_rate: 32000,
            num_samples: 240,
            xor_payload: xor_body,
            source: "192.168.0.50".into(),
        };
        let fec_bytes = serialize_fec4_bytes(&fec);
        let parsed_fec = parse_udp_frame(&fec_bytes, "192.168.0.50", "Nó A").unwrap();

        let mut tracker = SequenceTracker::new();
        let t0 = Instant::now();
        assert_eq!(
            tracker
                .push_frame(parse_udp_frame(&p3, "192.168.0.50", "Nó A").unwrap(), t0)
                .ordered
                .len(),
            1
        );

        let f4 = parse_udp_frame(&p4, "192.168.0.50", "Nó A").unwrap();
        // Simula perda de seq 5
        let f6 = parse_udp_frame(&p6, "192.168.0.50", "Nó A").unwrap();
        let f7 = parse_udp_frame(&p7, "192.168.0.50", "Nó A").unwrap();

        let expected_p5 = parse_udp_packet(&p5, "192.168.0.50", "Nó A").unwrap();

        let mut out = Vec::new();
        out.extend(tracker.push_frame(f4, t0 + Duration::from_millis(8)).ordered);
        out.extend(tracker.push_frame(f6, t0 + Duration::from_millis(22)).ordered);
        out.extend(tracker.push_frame(f7, t0 + Duration::from_millis(30)).ordered);
        out.extend(tracker.push_frame(parsed_fec, t0 + Duration::from_millis(33)).ordered);

        assert_eq!(out.len(), 4);
        assert_eq!(out[1].seq, 5);
        assert_eq!(out[1].protocol, "DET5");
        assert_eq!(out[1].m1, expected_p5.m1);
        assert_eq!(out[1].m2, expected_p5.m2);
        assert_eq!(out[1].m3, expected_p5.m3);
        assert_eq!(tracker.stats(t0 + Duration::from_millis(33)).fec_recovered, 1);
    }

    #[test]
    fn test_bsst_and_bscm_remote_protocol_roundtrip() {
        let mut bsst_raw = [0u8; BSST_PACKET_SIZE];
        bsst_raw[0..4].copy_from_slice(&BSST_MAGIC);
        bsst_raw[4] = b'B';
        bsst_raw[5] = 1; // paused
        bsst_raw[6] = 1; // DET5 ADPCM
        bsst_raw[7] = (-3_i8) as u8;
        bsst_raw[8] = (-58_i8) as u8;
        bsst_raw[9] = 2; // 2 peers P2P
        bsst_raw[10] = 1; // led blinking

        match parse_udp_frame(&bsst_raw, "192.168.0.51", "Nó A").unwrap() {
            InboundFrame::Status(st) => {
                assert_eq!(st.node_id, "Nó B");
                assert!(st.paused);
                assert!(st.codec_adpcm);
                assert_eq!(st.gain_db, -3);
                assert_eq!(st.rssi_dbm, -58);
                assert_eq!(st.peers_count, 2);
                assert!(st.led_blinking);
            }
            _ => panic!("Esperava frame BSST"),
        }

        let bscm = build_bscm_bytes("ALL", RemoteOpcode::BlinkLed, 40, true, 99);
        assert_eq!(&bscm[0..4], &BSCM_MAGIC);
        assert_eq!(bscm[4], b'*');
        assert_eq!(bscm[5], RemoteOpcode::BlinkLed as u8);
        assert_eq!(bscm[6], 40);
        assert_eq!(bscm[7], 0x01);
        assert_eq!(u32::from_le_bytes([bscm[8], bscm[9], bscm[10], bscm[11]]), 99);

        let bscm_b = build_bscm_bytes("Nó C", RemoteOpcode::SetGainDb, 12, false, 7);
        assert_eq!(bscm_b[4], b'C');
        assert_eq!(bscm_b[5], RemoteOpcode::SetGainDb as u8);
        assert_eq!(bscm_b[6] as i8, 12);
        assert_eq!(bscm_b[7], 0x00);
    }

    #[test]
    fn test_pause_resume_does_not_spike_jitter_and_fec_codec_switch_safe() {
        let mk_pcm = |seq: u32| AudioPacket {
            node_id: "Nó A".into(),
            seq,
            sample_rate: 32000,
            m1: vec![100_i16; 240],
            m2: vec![200_i16; 240],
            m3: vec![300_i16; 240],
            source: "192.168.0.50".into(),
            protocol: "DET4",
            is_plc: false,
        };
        let mut tracker = SequenceTracker::new();
        let t0 = Instant::now();
        tracker.push(mk_pcm(1), t0);
        tracker.push(mk_pcm(2), t0 + Duration::from_millis(8));
        // Pausa de 10 segundos antes da retomada no pacote 3
        tracker.push(mk_pcm(3), t0 + Duration::from_secs(10));
        let st = tracker.stats(t0 + Duration::from_secs(10));
        assert!(
            st.jitter_ms < 5.0,
            "Retomada após pausa não deve causar pico de jitter, obteve {:.2} ms",
            st.jitter_ms
        );

        // Mistura DET5 + DET4 no mesmo grupo 4..7 após troca de codec: não deve tentar decodificar XOR corrompido
        let adp_raw = vec![0xAB_u8; 369];
        let _ = tracker.push_frame(
            InboundFrame::Adpcm {
                pkt: AudioPacket {
                    protocol: "DET5",
                    ..mk_pcm(4)
                },
                raw_payload: adp_raw,
            },
            t0 + Duration::from_secs(10) + Duration::from_millis(8),
        );
        // Troca abrupta para DET4 dentro do mesmo grupo
        let _ = tracker.push_frame(
            InboundFrame::Audio(mk_pcm(5)),
            t0 + Duration::from_secs(10) + Duration::from_millis(16),
        );
        let slot = tracker.fec_groups.get(&4).expect("slot do grupo 4");
        assert_eq!(slot.inner_proto, 0);
        assert_eq!(slot.xor_audio.len(), 240 * 6);
        assert_eq!(slot.audio_mask, 1 << 1);
    }

    #[test]
    fn test_bssr_server_beacon_encoding() {
        let pkt = build_bssr_bytes(5005, 1883, 8080);
        assert_eq!(pkt.len(), BSSR_PACKET_SIZE);
        assert_eq!(&pkt[0..4], b"BSSR");
        assert_eq!(u16::from_le_bytes([pkt[4], pkt[5]]), 5005);
        assert_eq!(u16::from_le_bytes([pkt[6], pkt[7]]), 1883);
        assert_eq!(u16::from_le_bytes([pkt[8], pkt[9]]), 8080);
    }
}

