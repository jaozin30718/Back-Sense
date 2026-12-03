//! Broker MQTT 3.1.1 embutido (porta padrão 1883) + Cliente/Bridge externo opcional.
//! Implementação assíncrona em Rust puro sobre Tokio TCP (zero dependências externas).

use serde::Serialize;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Notify};

#[derive(Debug, Clone, Serialize)]
pub struct MqttTelemetrySnapshot {
    pub broker_running: bool,
    pub listen_port: u16,
    pub clients_connected: usize,
    pub messages_relayed: u64,
    pub external_broker: String,
    pub external_connected: bool,
    pub last_topic: String,
    pub last_payload: String,
}

#[derive(Debug, Clone)]
pub struct MqttAppEvent {
    pub topic: String,
    pub payload: String,
    pub from_external: bool,
}

#[derive(Debug, Clone)]
struct WillMessage {
    topic: String,
    payload: Vec<u8>,
    qos: u8,
    retain: bool,
}

#[derive(Debug, Clone)]
struct RetainedMessage {
    topic: String,
    payload: Vec<u8>,
    qos: u8,
}

#[derive(Debug, Clone)]
enum OutboundFrame {
    Publish {
        topic: String,
        payload: Vec<u8>,
        qos: u8,
        retain: bool,
    },
    Raw(Vec<u8>),
}

struct ConnectedClient {
    tx: mpsc::Sender<OutboundFrame>,
    subscriptions: Vec<(String, u8)>,
    will: Option<WillMessage>,
    next_packet_id: u16,
}

pub struct MqttBrokerState {
    listen_port: u16,
    running: AtomicBool,
    clients_count: AtomicUsize,
    messages_relayed: AtomicU64,
    clients: Mutex<HashMap<usize, ConnectedClient>>,
    retained: RwLock<BTreeMap<String, RetainedMessage>>,
    last_event: RwLock<(String, String)>,
    app_tx: mpsc::UnboundedSender<MqttAppEvent>,
    external_addr: RwLock<Option<String>>,
    external_connected: AtomicBool,
    external_tx: Mutex<Option<mpsc::Sender<(String, Vec<u8>, bool)>>>,
    external_notify: Notify,
    next_client_seq: AtomicUsize,
}

impl MqttBrokerState {
    pub fn new(
        listen_port: u16,
        external_addr: Option<String>,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<MqttAppEvent>) {
        let (app_tx, app_rx) = mpsc::unbounded_channel();
        let cleaned_ext = external_addr
            .map(|s| normalize_broker_addr(&s))
            .filter(|s| !s.is_empty());
        let st = Arc::new(Self {
            listen_port,
            running: AtomicBool::new(false),
            clients_count: AtomicUsize::new(0),
            messages_relayed: AtomicU64::new(0),
            clients: Mutex::new(HashMap::new()),
            retained: RwLock::new(BTreeMap::new()),
            last_event: RwLock::new((String::new(), String::new())),
            app_tx,
            external_addr: RwLock::new(cleaned_ext),
            external_connected: AtomicBool::new(false),
            external_tx: Mutex::new(None),
            external_notify: Notify::new(),
            next_client_seq: AtomicUsize::new(1),
        });
        (st, app_rx)
    }

    pub fn snapshot(&self) -> MqttTelemetrySnapshot {
        let (last_topic, last_payload) = self.last_event.read().unwrap().clone();
        let ext = self.external_addr.read().unwrap().clone().unwrap_or_default();
        MqttTelemetrySnapshot {
            broker_running: self.running.load(Ordering::Relaxed),
            listen_port: self.listen_port,
            clients_connected: self.clients_count.load(Ordering::Relaxed),
            messages_relayed: self.messages_relayed.load(Ordering::Relaxed),
            external_broker: ext,
            external_connected: self.external_connected.load(Ordering::Relaxed),
            last_topic,
            last_payload,
        }
    }

    pub fn set_external_broker(&self, addr: Option<String>) {
        let cleaned = addr
            .map(|s| normalize_broker_addr(&s))
            .filter(|s| !s.is_empty());
        *self.external_addr.write().unwrap() = cleaned;
        self.external_notify.notify_waiters();
    }

    pub fn publish_server(&self, topic: &str, payload: Vec<u8>, retain: bool) {
        self.route_publish(topic, payload, 0, retain, None, false);
    }

    fn route_publish(
        &self,
        topic: &str,
        payload: Vec<u8>,
        qos: u8,
        retain: bool,
        sender_id: Option<usize>,
        from_external: bool,
    ) {
        self.messages_relayed.fetch_add(1, Ordering::Relaxed);
        let payload_text = String::from_utf8_lossy(&payload).into_owned();
        if topic.starts_with("backsense/") {
            let preview: String = payload_text.chars().take(180).collect();
            *self.last_event.write().unwrap() = (topic.to_string(), preview);
        }

        if retain {
            let mut ret = self.retained.write().unwrap();
            if payload.is_empty() {
                ret.remove(topic);
            } else {
                ret.insert(
                    topic.to_string(),
                    RetainedMessage {
                        topic: topic.to_string(),
                        payload: payload.clone(),
                        qos,
                    },
                );
            }
        }

        let deliveries: Vec<(mpsc::Sender<OutboundFrame>, u8)> = {
            let clients = self.clients.lock().unwrap();
            let mut out = Vec::new();
            for (&cid, client) in clients.iter() {
                if sender_id == Some(cid) && topic == "backsense/p2p/cmd" {
                    continue;
                }
                if let Some((_, sub_qos)) = client
                    .subscriptions
                    .iter()
                    .find(|(filter, _)| topic_matches_filter(filter, topic))
                {
                    out.push((client.tx.clone(), qos.min(*sub_qos)));
                }
            }
            out
        };

        for (tx, eff_qos) in deliveries {
            let _ = tx.try_send(OutboundFrame::Publish {
                topic: topic.to_string(),
                payload: payload.clone(),
                qos: eff_qos,
                retain: false,
            });
        }

        if !from_external {
            if let Some(ext_tx) = self.external_tx.lock().unwrap().clone() {
                let _ = ext_tx.try_send((topic.to_string(), payload, retain));
            }
        }

        if sender_id.is_some() || from_external {
            let _ = self.app_tx.send(MqttAppEvent {
                topic: topic.to_string(),
                payload: payload_text,
                from_external,
            });
        }
    }
}

pub fn normalize_broker_addr(raw: &str) -> String {
    let s = raw
        .trim()
        .trim_start_matches("mqtt://")
        .trim_start_matches("tcp://")
        .trim_end_matches('/');
    if s.is_empty() {
        return String::new();
    }
    if s.contains(':') {
        s.to_string()
    } else {
        format!("{s}:1883")
    }
}

pub fn spawn_mqtt_services(state: Arc<MqttBrokerState>) {
    let broker_state = Arc::clone(&state);
    tokio::spawn(async move {
        let _ = run_mqtt_broker(broker_state).await;
    });

    let bridge_state = Arc::clone(&state);
    tokio::spawn(async move {
        run_external_bridge_loop(bridge_state).await;
    });
}

async fn run_mqtt_broker(state: Arc<MqttBrokerState>) -> std::io::Result<()> {
    let bind_addr = format!("0.0.0.0:{}", state.listen_port);
    let listener = match TcpListener::bind(&bind_addr).await {
        Ok(l) => {
            state.running.store(true, Ordering::Relaxed);
            println!("  Broker MQTT:    mqtt://0.0.0.0:{}", state.listen_port);
            l
        }
        Err(e) => {
            eprintln!("[MQTT] Falha ao abrir porta TCP {}: {}", state.listen_port, e);
            return Err(e);
        }
    };

    loop {
        match listener.accept().await {
            Ok((stream, _peer)) => {
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    let _ = stream.set_nodelay(true);
                    handle_mqtt_client(st, stream).await;
                });
            }
            Err(e) => {
                eprintln!("[MQTT] Erro accept: {}", e);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn handle_mqtt_client(state: Arc<MqttBrokerState>, stream: TcpStream) {
    let (mut reader, mut writer) = stream.into_split();

    let first = match tokio::time::timeout(Duration::from_secs(5), read_mqtt_packet(&mut reader)).await {
        Ok(Ok(pkt)) => pkt,
        _ => return,
    };

    let (keepalive_s, will) = match parse_connect_packet(&first) {
        Ok(info) => info,
        Err(_) => {
            let _ = writer.write_all(&[0x20, 0x02, 0x00, 0x01]).await;
            return;
        }
    };

    if writer.write_all(&[0x20, 0x02, 0x00, 0x00]).await.is_err() {
        return;
    }

    let client_id_num = state.next_client_seq.fetch_add(1, Ordering::Relaxed);
    let (out_tx, mut out_rx) = mpsc::channel::<OutboundFrame>(64);
    {
        let mut clients = state.clients.lock().unwrap();
        clients.insert(
            client_id_num,
            ConnectedClient {
                tx: out_tx.clone(),
                subscriptions: Vec::new(),
                will,
                next_packet_id: 1,
            },
        );
        state.clients_count.store(clients.len(), Ordering::Relaxed);
    }

    let writer_state = Arc::clone(&state);
    let write_task = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let raw = match frame {
                OutboundFrame::Publish {
                    topic,
                    payload,
                    qos,
                    retain,
                } => {
                    let pid = if qos > 0 {
                        let mut clients = writer_state.clients.lock().unwrap();
                        if let Some(c) = clients.get_mut(&client_id_num) {
                            let id = c.next_packet_id.max(1);
                            c.next_packet_id = id.wrapping_add(1).max(1);
                            Some(id)
                        } else {
                            Some(1)
                        }
                    } else {
                        None
                    };
                    encode_publish(&topic, &payload, qos, retain, pid)
                }
                OutboundFrame::Raw(bytes) => bytes,
            };
            if writer.write_all(&raw).await.is_err() {
                break;
            }
        }
    });

    let read_timeout = if keepalive_s == 0 {
        Duration::from_secs(180)
    } else {
        Duration::from_secs(((keepalive_s as u64) * 3 / 2).max(15))
    };

    let mut clean_disconnect = false;
    loop {
        let pkt = match tokio::time::timeout(read_timeout, read_mqtt_packet(&mut reader)).await {
            Ok(Ok(p)) => p,
            _ => break,
        };

        match pkt.packet_type {
            3 => {
                // PUBLISH
                if let Ok((topic, qos, retain, packet_id, payload)) = parse_publish_packet(&pkt) {
                    if qos == 1 {
                        if let Some(pid) = packet_id {
                            let _ = out_tx.try_send(OutboundFrame::Raw(encode_puback(pid)));
                        }
                    }
                    state.route_publish(&topic, payload, qos, retain, Some(client_id_num), false);
                }
            }
            8 => {
                // SUBSCRIBE
                if let Ok((pid, filters)) = parse_subscribe_packet(&pkt) {
                    let mut granted = Vec::with_capacity(filters.len());
                    {
                        let mut clients = state.clients.lock().unwrap();
                        if let Some(c) = clients.get_mut(&client_id_num) {
                            for (f, req_qos) in &filters {
                                let g = (*req_qos).min(1);
                                if let Some(existing) = c.subscriptions.iter_mut().find(|(ef, _)| ef == f) {
                                    existing.1 = g;
                                } else {
                                    c.subscriptions.push((f.clone(), g));
                                }
                                granted.push(g);
                            }
                        }
                    }
                    let _ = out_tx.try_send(OutboundFrame::Raw(encode_suback(pid, &granted)));

                    let ret_msgs: Vec<RetainedMessage> = {
                        let ret = state.retained.read().unwrap();
                        ret.values()
                            .filter(|rm| filters.iter().any(|(f, _)| topic_matches_filter(f, &rm.topic)))
                            .cloned()
                            .collect()
                    };
                    for rm in ret_msgs {
                        let max_qos = filters
                            .iter()
                            .filter(|(f, _)| topic_matches_filter(f, &rm.topic))
                            .map(|(_, q)| (*q).min(1))
                            .max()
                            .unwrap_or(0);
                        let _ = out_tx.try_send(OutboundFrame::Publish {
                            topic: rm.topic,
                            payload: rm.payload,
                            qos: rm.qos.min(max_qos),
                            retain: true,
                        });
                    }
                }
            }
            10 => {
                // UNSUBSCRIBE
                if let Ok((pid, filters)) = parse_unsubscribe_packet(&pkt) {
                    {
                        let mut clients = state.clients.lock().unwrap();
                        if let Some(c) = clients.get_mut(&client_id_num) {
                            c.subscriptions.retain(|(f, _)| !filters.contains(f));
                        }
                    }
                    let _ = out_tx.try_send(OutboundFrame::Raw(encode_unsuback(pid)));
                }
            }
            12 => {
                // PINGREQ
                let _ = out_tx.try_send(OutboundFrame::Raw(vec![0xD0, 0x00]));
            }
            14 => {
                // DISCONNECT
                clean_disconnect = true;
                break;
            }
            _ => {}
        }
    }

    let orphan_will = {
        let mut clients = state.clients.lock().unwrap();
        let removed = clients.remove(&client_id_num);
        state.clients_count.store(clients.len(), Ordering::Relaxed);
        if clean_disconnect {
            None
        } else {
            removed.and_then(|c| c.will)
        }
    };

    if let Some(w) = orphan_will {
        state.route_publish(&w.topic, w.payload, w.qos, w.retain, Some(client_id_num), false);
    }

    drop(out_tx);
    write_task.abort();
}

async fn run_external_bridge_loop(state: Arc<MqttBrokerState>) {
    loop {
        let addr_opt = state.external_addr.read().unwrap().clone();
        let Some(addr) = addr_opt else {
            state.external_connected.store(false, Ordering::Relaxed);
            *state.external_tx.lock().unwrap() = None;
            state.external_notify.notified().await;
            continue;
        };

        let notified = state.external_notify.notified();
        tokio::pin!(notified);

        match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr)).await {
            Ok(Ok(mut stream)) => {
                let _ = stream.set_nodelay(true);
                let conn_pkt = encode_connect("backsense-server-bridge", 20, None);
                if stream.write_all(&conn_pkt).await.is_err() {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                }
                let connack = match tokio::time::timeout(Duration::from_secs(5), read_mqtt_packet(&mut stream)).await {
                    Ok(Ok(p)) if p.packet_type == 2 && p.body.get(1) == Some(&0) => true,
                    _ => false,
                };
                if !connack {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                }

                let sub_pkt = encode_subscribe(1, &[("backsense/#", 1)]);
                if stream.write_all(&sub_pkt).await.is_err() {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                }

                let (ext_tx, mut ext_rx) = mpsc::channel::<(String, Vec<u8>, bool)>(64);
                *state.external_tx.lock().unwrap() = Some(ext_tx);
                state.external_connected.store(true, Ordering::Relaxed);
                println!("[MQTT Bridge] Conectado ao broker externo {}", addr);

                let (mut reader, mut writer) = stream.into_split();
                let mut ping_tick = tokio::time::interval(Duration::from_secs(15));
                ping_tick.tick().await;
                let mut sent_echo_guard: VecDeque<(String, Vec<u8>, Instant)> =
                    VecDeque::with_capacity(64);

                loop {
                    let cur_target = state.external_addr.read().unwrap().clone();
                    if cur_target.as_deref() != Some(addr.as_str()) {
                        let _ = writer.write_all(&[0xE0, 0x00]).await;
                        break;
                    }

                    tokio::select! {
                        _ = &mut notified => {
                            let _ = writer.write_all(&[0xE0, 0x00]).await;
                            break;
                        }
                        _ = ping_tick.tick() => {
                            if writer.write_all(&[0xC0, 0x00]).await.is_err() {
                                break;
                            }
                        }
                        maybe_pub = ext_rx.recv() => {
                            match maybe_pub {
                                Some((topic, payload, retain)) => {
                                    let raw = encode_publish(&topic, &payload, 0, retain, None);
                                    if writer.write_all(&raw).await.is_err() {
                                        break;
                                    }
                                    record_external_outbound(&mut sent_echo_guard, topic, payload, Instant::now());
                                }
                                None => break,
                            }
                        }
                        res = read_mqtt_packet(&mut reader) => {
                            match res {
                                Ok(pkt) if pkt.packet_type == 3 => {
                                    if let Ok((topic, qos, retain, pid, payload)) = parse_publish_packet(&pkt) {
                                        if qos == 1 {
                                            if let Some(id) = pid {
                                                let _ = writer.write_all(&encode_puback(id)).await;
                                            }
                                        }
                                        // Descarta telemetria/alertas unidirecionais e ecos das próprias mensagens do servidor
                                        if should_accept_external_publish(&mut sent_echo_guard, &topic, &payload, Instant::now()) {
                                            state.route_publish(&topic, payload, qos, retain, None, true);
                                        }
                                    }
                                }
                                Ok(_) => {}
                                Err(_) => break,
                            }
                        }
                    }
                }

                state.external_connected.store(false, Ordering::Relaxed);
                *state.external_tx.lock().unwrap() = None;
            }
            _ => {
                state.external_connected.store(false, Ordering::Relaxed);
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(4)) => {}
            _ = state.external_notify.notified() => {}
        }
    }
}

fn record_external_outbound(
    guard: &mut VecDeque<(String, Vec<u8>, Instant)>,
    topic: String,
    payload: Vec<u8>,
    now: Instant,
) {
    while let Some((_, _, ts)) = guard.front() {
        if now.duration_since(*ts) > Duration::from_secs(8) || guard.len() >= 64 {
            guard.pop_front();
        } else {
            break;
        }
    }
    guard.push_back((topic, payload, now));
}

fn should_accept_external_publish(
    guard: &mut VecDeque<(String, Vec<u8>, Instant)>,
    topic: &str,
    payload: &[u8],
    now: Instant,
) -> bool {
    if topic == "backsense/telemetry"
        || topic.ends_with("/telemetry")
        || topic == "backsense/nr15/alerts"
    {
        return false;
    }
    while let Some((_, _, ts)) = guard.front() {
        if now.duration_since(*ts) > Duration::from_secs(8) {
            guard.pop_front();
        } else {
            break;
        }
    }
    if let Some(pos) = guard
        .iter()
        .position(|(t, p, _)| t == topic && p.as_slice() == payload)
    {
        guard.remove(pos);
        return false;
    }
    true
}

struct RawMqttPacket {
    packet_type: u8,
    flags: u8,
    body: Vec<u8>,
}

async fn read_mqtt_packet<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<RawMqttPacket> {
    let mut header = [0u8; 1];
    reader.read_exact(&mut header).await?;
    let packet_type = header[0] >> 4;
    let flags = header[0] & 0x0F;

    let mut multiplier = 1usize;
    let mut rem_len = 0usize;
    let mut digits = 0u8;
    loop {
        let mut b = [0u8; 1];
        reader.read_exact(&mut b).await?;
        rem_len += ((b[0] & 0x7F) as usize) * multiplier;
        digits += 1;
        if (b[0] & 0x80) == 0 {
            break;
        }
        if digits >= 4 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Remaining length MQTT invalido",
            ));
        }
        multiplier *= 128;
    }

    if rem_len > 256 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Pacote MQTT excede 256 KB",
        ));
    }

    let mut body = vec![0u8; rem_len];
    if rem_len > 0 {
        reader.read_exact(&mut body).await?;
    }

    Ok(RawMqttPacket {
        packet_type,
        flags,
        body,
    })
}

fn read_u16_be(buf: &[u8], pos: &mut usize) -> Result<u16, ()> {
    if *pos + 2 > buf.len() {
        return Err(());
    }
    let val = u16::from_be_bytes([buf[*pos], buf[*pos + 1]]);
    *pos += 2;
    Ok(val)
}

fn read_mqtt_bytes<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a [u8], ()> {
    let len = read_u16_be(buf, pos)? as usize;
    if *pos + len > buf.len() {
        return Err(());
    }
    let slice = &buf[*pos..*pos + len];
    *pos += len;
    Ok(slice)
}

fn read_mqtt_string(buf: &[u8], pos: &mut usize) -> Result<String, ()> {
    let bytes = read_mqtt_bytes(buf, pos)?;
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

fn parse_connect_packet(pkt: &RawMqttPacket) -> Result<(u16, Option<WillMessage>), ()> {
    if pkt.packet_type != 1 {
        return Err(());
    }
    let mut pos = 0usize;
    let _proto_name = read_mqtt_string(&pkt.body, &mut pos)?;
    if pos + 4 > pkt.body.len() {
        return Err(());
    }
    let _level = pkt.body[pos];
    let connect_flags = pkt.body[pos + 1];
    let keepalive = u16::from_be_bytes([pkt.body[pos + 2], pkt.body[pos + 3]]);
    pos += 4;

    // Client ID
    let _client_id = read_mqtt_string(&pkt.body, &mut pos)?;

    let will_flag = (connect_flags & 0x04) != 0;
    let will_qos = (connect_flags >> 3) & 0x03;
    let will_retain = (connect_flags & 0x20) != 0;
    let will = if will_flag {
        let topic = read_mqtt_string(&pkt.body, &mut pos)?;
        let payload = read_mqtt_bytes(&pkt.body, &mut pos)?.to_vec();
        Some(WillMessage {
            topic,
            payload,
            qos: will_qos.min(1),
            retain: will_retain,
        })
    } else {
        None
    };

    Ok((keepalive, will))
}

fn parse_publish_packet(pkt: &RawMqttPacket) -> Result<(String, u8, bool, Option<u16>, Vec<u8>), ()> {
    if pkt.packet_type != 3 {
        return Err(());
    }
    let qos = (pkt.flags >> 1) & 0x03;
    let retain = (pkt.flags & 0x01) != 0;
    let mut pos = 0usize;
    let topic = read_mqtt_string(&pkt.body, &mut pos)?;
    let packet_id = if qos > 0 {
        Some(read_u16_be(&pkt.body, &mut pos)?)
    } else {
        None
    };
    let payload = pkt.body[pos..].to_vec();
    Ok((topic, qos, retain, packet_id, payload))
}

fn parse_subscribe_packet(pkt: &RawMqttPacket) -> Result<(u16, Vec<(String, u8)>), ()> {
    if pkt.packet_type != 8 {
        return Err(());
    }
    let mut pos = 0usize;
    let pid = read_u16_be(&pkt.body, &mut pos)?;
    let mut out = Vec::new();
    while pos < pkt.body.len() {
        let filter = read_mqtt_string(&pkt.body, &mut pos)?;
        if pos >= pkt.body.len() {
            return Err(());
        }
        let req_qos = pkt.body[pos] & 0x03;
        pos += 1;
        out.push((filter, req_qos));
    }
    Ok((pid, out))
}

fn parse_unsubscribe_packet(pkt: &RawMqttPacket) -> Result<(u16, Vec<String>), ()> {
    if pkt.packet_type != 10 {
        return Err(());
    }
    let mut pos = 0usize;
    let pid = read_u16_be(&pkt.body, &mut pos)?;
    let mut out = Vec::new();
    while pos < pkt.body.len() {
        out.push(read_mqtt_string(&pkt.body, &mut pos)?);
    }
    Ok((pid, out))
}

fn push_remaining_len(buf: &mut Vec<u8>, mut len: usize) {
    loop {
        let mut enc = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            enc |= 0x80;
        }
        buf.push(enc);
        if len == 0 {
            break;
        }
    }
}

fn push_mqtt_str(buf: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    buf.extend_from_slice(&(b.len() as u16).to_be_bytes());
    buf.extend_from_slice(b);
}

fn push_mqtt_bytes(buf: &mut Vec<u8>, b: &[u8]) {
    buf.extend_from_slice(&(b.len() as u16).to_be_bytes());
    buf.extend_from_slice(b);
}

pub fn encode_connect(client_id: &str, keepalive_s: u16, will: Option<(&str, &[u8], u8, bool)>) -> Vec<u8> {
    let mut body = Vec::new();
    push_mqtt_str(&mut body, "MQTT");
    body.push(0x04); // MQTT 3.1.1
    let mut flags = 0x02u8; // Clean Session
    if let Some((_, _, wqos, wret)) = will {
        flags |= 0x04 | ((wqos & 0x03) << 3) | if wret { 0x20 } else { 0 };
    }
    body.push(flags);
    body.extend_from_slice(&keepalive_s.to_be_bytes());
    push_mqtt_str(&mut body, client_id);
    if let Some((wtopic, wpayload, _, _)) = will {
        push_mqtt_str(&mut body, wtopic);
        push_mqtt_bytes(&mut body, wpayload);
    }

    let mut out = Vec::with_capacity(5 + body.len());
    out.push(0x10);
    push_remaining_len(&mut out, body.len());
    out.extend_from_slice(&body);
    out
}

pub fn encode_publish(
    topic: &str,
    payload: &[u8],
    qos: u8,
    retain: bool,
    packet_id: Option<u16>,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(2 + topic.len() + 2 + payload.len());
    push_mqtt_str(&mut body, topic);
    if qos > 0 {
        body.extend_from_slice(&packet_id.unwrap_or(1).to_be_bytes());
    }
    body.extend_from_slice(payload);

    let hdr = 0x30 | ((qos & 0x03) << 1) | if retain { 0x01 } else { 0 };
    let mut out = Vec::with_capacity(5 + body.len());
    out.push(hdr);
    push_remaining_len(&mut out, body.len());
    out.extend_from_slice(&body);
    out
}

pub fn encode_puback(packet_id: u16) -> Vec<u8> {
    let pid = packet_id.to_be_bytes();
    vec![0x40, 0x02, pid[0], pid[1]]
}

pub fn encode_subscribe(packet_id: u16, filters: &[(&str, u8)]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&packet_id.to_be_bytes());
    for &(filter, qos) in filters {
        push_mqtt_str(&mut body, filter);
        body.push(qos & 0x03);
    }
    let mut out = Vec::with_capacity(5 + body.len());
    out.push(0x82);
    push_remaining_len(&mut out, body.len());
    out.extend_from_slice(&body);
    out
}

pub fn encode_suback(packet_id: u16, granted: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + granted.len());
    out.push(0x90);
    push_remaining_len(&mut out, 2 + granted.len());
    out.extend_from_slice(&packet_id.to_be_bytes());
    out.extend_from_slice(granted);
    out
}

pub fn encode_unsuback(packet_id: u16) -> Vec<u8> {
    let pid = packet_id.to_be_bytes();
    vec![0xB0, 0x02, pid[0], pid[1]]
}

pub fn topic_matches_filter(filter: &str, topic: &str) -> bool {
    if filter == "#" {
        return true;
    }
    let f_parts: Vec<&str> = filter.split('/').collect();
    let t_parts: Vec<&str> = topic.split('/').collect();

    let mut i = 0usize;
    while i < f_parts.len() {
        match f_parts[i] {
            "#" => return i + 1 == f_parts.len(),
            "+" => {
                if i >= t_parts.len() {
                    return false;
                }
            }
            lit => {
                if i >= t_parts.len() || t_parts[i] != lit {
                    return false;
                }
            }
        }
        i += 1;
    }
    i == t_parts.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_topic_wildcards_plus_and_hash() {
        assert!(topic_matches_filter("backsense/#", "backsense/telemetry"));
        assert!(topic_matches_filter("backsense/#", "backsense/nodes/a/cmd"));
        assert!(topic_matches_filter("backsense/nodes/+/cmd", "backsense/nodes/a/cmd"));
        assert!(!topic_matches_filter("backsense/nodes/+/cmd", "backsense/nodes/a/status"));
        assert!(!topic_matches_filter("backsense/nodes/+/cmd", "backsense/nodes/a/b/cmd"));
        assert!(topic_matches_filter("#", "anything/here"));
    }

    #[tokio::test]
    async fn test_embedded_mqtt_broker_pubsub_retain_and_lwt() {
        let (state, mut app_rx) = MqttBrokerState::new(0, None);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let st_srv = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                if let Ok((stream, _)) = listener.accept().await {
                    let s = Arc::clone(&st_srv);
                    tokio::spawn(async move {
                        handle_mqtt_client(s, stream).await;
                    });
                }
            }
        });

        // Publica retained antes do subscriber conectar
        state.publish_server("backsense/nodes/a/status", b"{\"online\":true}".to_vec(), true);

        // Cliente 1: Subscriber
        let mut sub = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        sub.write_all(&encode_connect("test-sub", 30, None)).await.unwrap();
        let connack = read_mqtt_packet(&mut sub).await.unwrap();
        assert_eq!(connack.packet_type, 2);
        assert_eq!(connack.body[1], 0);

        sub.write_all(&encode_subscribe(10, &[("backsense/nodes/+/status", 1), ("backsense/p2p/#", 1)]))
            .await
            .unwrap();
        let suback = read_mqtt_packet(&mut sub).await.unwrap();
        assert_eq!(suback.packet_type, 9);

        // Deve receber imediatamente a mensagem retida de status do nó A
        let retained_pkt = tokio::time::timeout(Duration::from_secs(2), read_mqtt_packet(&mut sub))
            .await
            .unwrap()
            .unwrap();
        let (r_topic, _, _, _, r_payload) = parse_publish_packet(&retained_pkt).unwrap();
        assert_eq!(r_topic, "backsense/nodes/a/status");
        assert_eq!(r_payload, b"{\"online\":true}");

        // Cliente 2: Publisher com LWT que cai abruptamente sem DISCONNECT
        let mut esp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        esp.write_all(&encode_connect(
            "esp-b",
            30,
            Some(("backsense/nodes/b/status", b"{\"online\":false}", 0, true)),
        ))
        .await
        .unwrap();
        let _ = read_mqtt_packet(&mut esp).await.unwrap();

        esp.write_all(&encode_publish("backsense/p2p/cmd", b"{\"action\":\"blink\"}", 1, false, Some(7)))
            .await
            .unwrap();
        let puback = read_mqtt_packet(&mut esp).await.unwrap();
        assert_eq!(puback.packet_type, 4);

        let p2p_pkt = tokio::time::timeout(Duration::from_secs(2), read_mqtt_packet(&mut sub))
            .await
            .unwrap()
            .unwrap();
        let (p_topic, _, _, _, p_payload) = parse_publish_packet(&p2p_pkt).unwrap();
        assert_eq!(p_topic, "backsense/p2p/cmd");
        assert_eq!(p_payload, b"{\"action\":\"blink\"}");

        let app_ev = tokio::time::timeout(Duration::from_secs(2), app_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(app_ev.topic, "backsense/p2p/cmd");

        // Derruba conexão sem DISCONNECT -> deve disparar LWT no subscriber
        drop(esp);
        let lwt_pkt = tokio::time::timeout(Duration::from_secs(2), read_mqtt_packet(&mut sub))
            .await
            .unwrap()
            .unwrap();
        let (l_topic, _, _, _, l_payload) = parse_publish_packet(&lwt_pkt).unwrap();
        assert_eq!(l_topic, "backsense/nodes/b/status");
        assert_eq!(l_payload, b"{\"online\":false}");
    }

    #[test]
    fn test_external_bridge_echo_suppression() {
        let mut guard = VecDeque::new();
        let t0 = Instant::now();
        let payload = b"{\"action\":\"blink\",\"cmd_seq\":55}".to_vec();

        record_external_outbound(&mut guard, "backsense/p2p/cmd".to_string(), payload.clone(), t0);

        // Telemetria e alertas originados pelo servidor são sempre rejeitados no retorno
        assert!(!should_accept_external_publish(
            &mut guard,
            "backsense/telemetry",
            b"{}",
            t0
        ));
        assert!(!should_accept_external_publish(
            &mut guard,
            "backsense/nr15/alerts",
            b"{}",
            t0
        ));

        // O primeiro retorno idêntico é o eco da própria publicação -> deve ser bloqueado
        assert!(!should_accept_external_publish(
            &mut guard,
            "backsense/p2p/cmd",
            &payload,
            t0 + Duration::from_millis(50)
        ));

        // Uma publicação subsequente externa independente (mesmo payload após consumo do eco) é aceita
        assert!(should_accept_external_publish(
            &mut guard,
            "backsense/p2p/cmd",
            &payload,
            t0 + Duration::from_millis(100)
        ));
    }
}
