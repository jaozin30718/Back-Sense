(() => {
  "use strict";

  const $ = (id) => document.getElementById(id);

  // ==================== ESTADO GLOBAL ====================
  const HEAT_BINS = 72;
  const HEAT_MIN_DBFS = -80;
  const HEAT_MAX_DBFS = -5;
  const NODE_PALETTE = ["#00e5ff", "#00e676", "#ff9100", "#d580ff", "#ffeb3b", "#ff5252"];

  let wsTelem = null;
  let wsAudio = null;
  let latestTelemetry = null;
  let selectedNodeId = "Nó A";
  let activeTab = "floorplan";
  let mapFrozen = false;
  let currentReportPeriod = "daily";
  let currentReportData = null;

  let browserAudioEnabled = false;
  let audioCtx = null;
  let audioGain = null;
  let nextPlayTime = 0;

  let aplayEnabled = false;
  let isRecording = false;
  let prevRecording = false;
  let prevSimOrSourceSynced = false;

  let angleTrail = [];
  let accumEnergyDb = new Float32Array(HEAT_BINS).fill(-90);
  let radarHoverSector = null;
  let mapTransform = { ox: 32, oy: 32, scale: 60, w: 6, h: 4 };

  // ==================== UTILITÁRIOS ====================
  function dbToPercent(db, minDb = -90, maxDb = 0) {
    return Math.max(0, Math.min(100, ((db - minDb) / (maxDb - minDb)) * 100));
  }

  function escapeHtml(s) {
    return String(s || "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function nodeColorForIndex(idx, id) {
    if (id === "Nó A") return "#00e5ff";
    if (id === "Nó B") return "#00e676";
    if (id === "Nó C") return "#ff9100";
    if (id === "Nó D") return "#d580ff";
    return NODE_PALETTE[idx % NODE_PALETTE.length];
  }

  function nr15Class(spl) {
    if (spl >= 85) return "critical";
    if (spl >= 82) return "warning";
    return "normal";
  }

  function describeAngle(deg) {
    const a = Math.abs(deg);
    if (a < 20) return "Frente Direta (0°)";
    if (a < 65) return deg >= 0 ? "Frente-Direita" : "Frente-Esquerda";
    if (a < 115) return deg >= 0 ? "Lateral Direita (+90°)" : "Lateral Esquerda (-90°)";
    if (a < 155) return deg >= 0 ? "Traseira-Direita" : "Traseira-Esquerda";
    return "Traseira (180° M1)";
  }

  // Paleta térmica contínua (radar dB e IDW SPL)
  function thermalRgba(norm, alpha) {
    const t = Math.max(0, Math.min(1, norm));
    const stops = [
      [0.0, 8, 20, 48],
      [0.2, 0, 102, 255],
      [0.4, 0, 229, 255],
      [0.6, 0, 230, 118],
      [0.76, 255, 235, 59],
      [0.9, 255, 145, 0],
      [1.0, 255, 23, 68],
    ];
    for (let i = 0; i < stops.length - 1; i++) {
      const s0 = stops[i];
      const s1 = stops[i + 1];
      if (t <= s1[0]) {
        const f = (t - s0[0]) / Math.max(1e-6, s1[0] - s0[0]);
        const r = Math.round(s0[1] + f * (s1[1] - s0[1]));
        const g = Math.round(s0[2] + f * (s1[2] - s0[2]));
        const b = Math.round(s0[3] + f * (s1[3] - s0[3]));
        return `rgba(${r}, ${g}, ${b}, ${alpha})`;
      }
    }
    return `rgba(255, 23, 68, ${alpha})`;
  }

  function resizeCanvas(canvas) {
    const dpr = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    const w = Math.max(10, Math.round(rect.width * dpr));
    const h = Math.max(10, Math.round(rect.height * dpr));
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
    }
    return { ctx: canvas.getContext("2d"), w: rect.width, h: rect.height, dpr };
  }

  function sendCommand(payload) {
    if (wsTelem && wsTelem.readyState === WebSocket.OPEN) {
      wsTelem.send(JSON.stringify(payload));
    }
  }

  // ==================== RELÓGIO & ABAS ====================
  setInterval(() => {
    $("liveClock").textContent = new Date().toLocaleTimeString("pt-BR");
  }, 500);

  function switchTab(tab) {
    activeTab = tab;
    const isFloor = tab === "floorplan";
    $("btnTabFloorplan").classList.toggle("active", isFloor);
    $("btnTabEngineering").classList.toggle("active", !isFloor);
    $("viewFloorplan").classList.toggle("hidden", !isFloor);
    $("viewEngineering").classList.toggle("hidden", isFloor);
  }

  // ==================== WEBSOCKET TELEMETRIA ====================
  function connectTelemetryWs() {
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    wsTelem = new WebSocket(`${proto}//${location.host}/ws/telemetry`);

    wsTelem.onopen = () => {
      $("connBadge").className = "badge badge-ok";
      $("connBadge").textContent = "● ONLINE";
      loadInitialState();
    };

    wsTelem.onmessage = (ev) => {
      try {
        const data = JSON.parse(ev.data);
        latestTelemetry = data;
        heatTelemetryTick += 1;
        applyTelemetry(data);
      } catch (_) {}
    };

    wsTelem.onclose = () => {
      $("connBadge").className = "badge badge-err";
      $("connBadge").textContent = "● DESCONECTADO";
      setTimeout(connectTelemetryWs, 1500);
    };
  }

  // ==================== ÁUDIO NO NAVEGADOR (WEB AUDIO API) ====================
  function toggleBrowserAudio() {
    if (browserAudioEnabled) {
      stopBrowserAudio();
    } else {
      startBrowserAudio();
    }
  }

  function startBrowserAudio() {
    const Ctx = window.AudioContext || window.webkitAudioContext;
    if (!Ctx) {
      alert("Este navegador não suporta Web Audio API.");
      return;
    }
    if (!audioCtx) {
      audioCtx = new Ctx();
      audioGain = audioCtx.createGain();
      audioGain.connect(audioCtx.destination);
    }
    if (audioCtx.state === "suspended") {
      audioCtx.resume();
    }
    updateBrowserVolume();
    nextPlayTime = 0;

    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    wsAudio = new WebSocket(`${proto}//${location.host}/ws/audio`);
    wsAudio.binaryType = "arraybuffer";

    wsAudio.onmessage = (ev) => {
      if (!browserAudioEnabled || !audioCtx) return;
      const buf = ev.data;
      if (!(buf instanceof ArrayBuffer) || buf.byteLength < 10) return;
      const view = new DataView(buf);

      // Suporta cabeçalho 8B nativo (u32 sr LE + u8 ch + 3 pad) e cabeçalho "AUD0" (12B)
      let channels = 1;
      let sr = 32000;
      let headerBytes = 8;
      if (
        buf.byteLength >= 14 &&
        view.getUint8(0) === 65 &&
        view.getUint8(1) === 85 &&
        view.getUint8(2) === 68 &&
        view.getUint8(3) === 48
      ) {
        channels = Math.max(1, Math.min(2, view.getUint8(4)));
        sr = view.getUint32(8, true);
        headerBytes = 12;
      } else {
        sr = view.getUint32(0, true);
        channels = Math.max(1, Math.min(2, view.getUint8(4)));
        headerBytes = 8;
      }

      const totalSamples = (buf.byteLength - headerBytes) / 2;
      const frames = Math.floor(totalSamples / channels);
      if (frames <= 0 || sr < 8000) return;

      const audioBuf = audioCtx.createBuffer(channels, frames, sr);
      if (channels === 1) {
        const ch0 = audioBuf.getChannelData(0);
        for (let i = 0; i < frames; i++) {
          ch0[i] = view.getInt16(headerBytes + i * 2, true) / 32768.0;
        }
      } else {
        const ch0 = audioBuf.getChannelData(0);
        const ch1 = audioBuf.getChannelData(1);
        for (let i = 0; i < frames; i++) {
          ch0[i] = view.getInt16(headerBytes + (i * 2) * 2, true) / 32768.0;
          ch1[i] = view.getInt16(headerBytes + (i * 2 + 1) * 2, true) / 32768.0;
        }
      }

      const now = audioCtx.currentTime;
      if (nextPlayTime < now + 0.02 || nextPlayTime > now + 0.5) {
        nextPlayTime = now + 0.16;
      }

      const src = audioCtx.createBufferSource();
      src.buffer = audioBuf;
      src.connect(audioGain);
      src.start(nextPlayTime);
      nextPlayTime += audioBuf.duration;
    };

    wsAudio.onclose = () => {
      if (browserAudioEnabled) stopBrowserAudio();
    };

    browserAudioEnabled = true;
    const btn = $("btnBrowserAudio");
    btn.textContent = "🔊 Navegador: LIGADO";
    btn.classList.add("on");
  }

  function stopBrowserAudio() {
    browserAudioEnabled = false;
    if (wsAudio) {
      try { wsAudio.close(); } catch (_) {}
      wsAudio = null;
    }
    const btn = $("btnBrowserAudio");
    btn.textContent = "🔇 Navegador: DESLIGADO";
    btn.classList.remove("on");
  }

  function updateBrowserVolume() {
    if (!audioGain || !audioCtx) return;
    const vol = Number($("browserVol").value) / 100;
    audioGain.gain.setTargetAtTime(vol, audioCtx.currentTime, 0.02);
  }

  function formatExposureTime(minutes) {
    if (minutes === null || minutes === undefined || !isFinite(minutes)) return "> 8h";
    const totalSec = Math.max(0, Math.round(minutes * 60));
    const h = Math.floor(totalSec / 3600);
    const m = Math.floor((totalSec % 3600) / 60);
    const s = totalSec % 60;
    if (h > 0) return `${h}h ${String(m).padStart(2, "0")}m`;
    if (m > 0) return `${m}m ${String(s).padStart(2, "0")}s`;
    return `${s}s`;
  }

  // ==================== TELEMETRIA → UI ====================
  function applyTelemetry(d) {
    if (d.selected_node) {
      selectedNodeId = d.selected_node;
    }

    // Banner & KPIs NR-15
    const nr = d.nr15 || { max_spl_db: 0, avg_spl_db: 0, dose_8h_pct: 0, max_exposure_min: null, level: "NORMAL", online_count: 0, total_count: 0 };
    $("kpiOnline").textContent = `${nr.online_count}/${nr.total_count}`;
    $("kpiMaxSpl").textContent = nr.online_count > 0 ? `${nr.max_spl_db.toFixed(1)} dB(A)` : "— dB(A)";
    $("kpiAvgSpl").textContent = nr.online_count > 0 ? `${nr.avg_spl_db.toFixed(1)} dB(A)` : "— dB(A)";
    const dosePct = Number(nr.dose_8h_pct || 0);
    $("kpiDose8h").textContent = nr.online_count > 0 ? `${dosePct.toFixed(dosePct >= 10 ? 0 : 1)}%` : "—%";
    $("kpiDose8h").className = dosePct >= 100 ? "nr15-critical" : dosePct >= 50 ? "nr15-warning" : "nr15-normal";
    if (nr.online_count > 0) {
      $("kpiMaxExposure").textContent = formatExposureTime(nr.max_exposure_min);
      $("kpiMaxExposure").className = nr.level === "CRITICAL" ? "nr15-critical" : nr.level === "WARNING" ? "nr15-warning" : "nr15-normal";
    } else {
      $("kpiMaxExposure").textContent = "—";
      $("kpiMaxExposure").className = "";
    }
    $("kpiNr15").textContent = nr.level;
    $("kpiNr15").className = nr.level === "CRITICAL" ? "nr15-critical" : nr.level === "WARNING" ? "nr15-warning" : "nr15-normal";

    const triCount = (d.triangulated_sources || []).length;
    $("kpiTriCount").textContent = String(triCount);
    $("triangulationBadge").textContent = `${triCount} ${triCount === 1 ? "fonte" : "fontes"}`;

    const banner = $("alertBanner");
    if (nr.online_count > 0 && nr.level === "CRITICAL") {
      banner.classList.remove("hidden");
      banner.classList.add("critical");
      $("alertBannerText").textContent = `CRÍTICO NR-15: Pico de ${nr.max_spl_db.toFixed(1)} dB(A) (Dose 8h: ${dosePct.toFixed(0)}% >= 85 dB(A) — EPI obrigatório)!`;
    } else if (nr.online_count > 0 && nr.level === "WARNING") {
      banner.classList.remove("hidden", "critical");
      $("alertBannerText").textContent = `ATENÇÃO NR-15: Nível sonoro em ${nr.max_spl_db.toFixed(1)} dB(A) (Dose 8h: ${dosePct.toFixed(0)}% — zona de alerta).`;
    } else {
      banner.classList.add("hidden");
      banner.classList.remove("critical");
    }

    // Lista de nós (Sidebar esquerda + Dropdown Engenharia)
    renderNodesSidebar(d.nodes || []);
    syncEngNodeDropdown(d.nodes || []);

    // Detalhes do nó selecionado (Sidebar direita Aba 1)
    const selObj = (d.nodes || []).find((n) => n.node_id === selectedNodeId) || (d.nodes || [])[0];
    if (selObj) {
      updateSelectedNodeInspector(selObj);
    }

    // Status de origem/simulador na primeira carga (ou se usuário não está editando)
    if (d.source_config && !prevSimOrSourceSynced) {
      syncSourceControls(d.source_config, d.serial_ports || []);
      prevSimOrSourceSynced = true;
    } else if (d.source_config) {
      // Atualiza X/Y se estiver em órbita automática
      if (d.source_config.sim_auto_orbit && document.activeElement !== $("simSourceX") && document.activeElement !== $("simSourceY")) {
        $("simSourceX").value = Number(d.source_config.sim_source_x || 0).toFixed(2);
        $("simSourceY").value = Number(d.source_config.sim_source_y || 0).toFixed(2);
      }
      $("btnSimOrbit").classList.toggle("active", !!d.source_config.sim_auto_orbit);
      $("mapSimHint").classList.toggle("hidden", d.source_config.kind !== "simulator");
    }

    // Rede Aba 2 (Engenharia) & MQTT
    const net = d.network;
    if (d.mqtt) {
      const m = d.mqtt;
      const mb = $("mqttStatusBadge");
      mb.className = `badge ${m.broker_running ? "badge-ok" : "badge-err"}`;
      mb.textContent = `MQTT :${m.listen_port || 1883} • ${m.clients_connected || 0} cli${m.external_connected ? " + Ext" : ""}`;
      $("mqttLastEvent").textContent = m.last_topic
        ? `${m.last_topic} (${m.messages_relayed || 0} msgs)`
        : `Mensagens MQTT: ${m.messages_relayed || 0}`;
      const extInp = $("mqttExternalInput");
      if (extInp && m.external_broker && !extInp.dataset.touched && document.activeElement !== extInp && !extInp.value) {
        extInp.value = m.external_broker;
      }
    }
    if (net) {
      $("engProtoBadge").textContent = net.protocol || "—";
      $("engPps").textContent = `${(net.pps || 0).toFixed(1)} pkt/s`;
      const recFec = net.fec_recovered || 0;
      const recNack = net.nack_recovered || 0;
      const recExtra = (recFec + recNack) > 0 ? ` (FEC:${recFec} NACK:${recNack})` : "";
      $("engLoss").textContent = `Perda: ${(net.loss_pct || 0).toFixed(2)}%${recExtra}`;
      $("engJitter").textContent = `Jitter: ${(net.jitter_ms || 0).toFixed(2)} ms`;
      $("engSr").textContent = `${net.sample_rate || 32000} Hz`;
      $("engSrcIp").textContent = net.source_ip || "—";
    }

    // VU Mics + DSP
    if (d.mics && d.mics.length === 3) {
      const ids = ["M1", "M2", "M3"];
      d.mics.forEach((m, i) => {
        const tag = ids[i];
        $(`vu${tag}Text`).textContent = `${m.dbfs.toFixed(1)} dBFS`;
        $(`vu${tag}Fill`).style.width = `${dbToPercent(m.dbfs)}%`;
        $(`vu${tag}Sub`).textContent = `RMS: ${Math.round(m.rms)} | Pico: ${m.peak}${m.clipped ? " | CLIP!" : ""}`;
      });
    }

    if (d.dsp_metrics) {
      const dm = d.dsp_metrics;
      $("vuProcText").textContent = `${dm.dbfs.toFixed(1)} dBFS`;
      $("vuProcFill").style.width = `${dbToPercent(dm.dbfs)}%`;
      $("vuProcSub").textContent = `AGC: ${dm.agc_gain_db >= 0 ? "+" : ""}${dm.agc_gain_db.toFixed(1)} dB | Gate: ${dm.gate_open ? "ABERTO" : "FECHADO"}`;

      const badge = $("badgeNoiseProfile");
      if (dm.noise_capturing) {
        badge.className = "badge badge-warn";
        badge.textContent = `CAPTURANDO ${(dm.noise_capture_progress * 100).toFixed(0)}%`;
      } else if (dm.noise_profile_ready) {
        badge.className = "badge badge-ok";
        badge.textContent = "PERFIL ATIVO";
      } else {
        badge.className = "badge badge-warn";
        badge.textContent = "SEM PERFIL";
      }
    }

    // TDOA + Acumulador de Calor 360°
    if (d.tdoa) {
      const td = d.tdoa;
      if (Array.isArray(td.srp_energy_db) && td.srp_energy_db.length === HEAT_BINS) {
        for (let i = 0; i < HEAT_BINS; i++) {
          const val = td.srp_energy_db[i];
          if (val > accumEnergyDb[i]) {
            accumEnergyDb[i] = val;
          } else {
            accumEnergyDb[i] = Math.max(-90, accumEnergyDb[i] - 0.04);
          }
        }
      }
      updateHeatReadout();

      $("tdoaAngle").textContent = `${td.angle_deg >= 0 ? "+" : ""}${td.angle_deg.toFixed(1)}°`;
      const blockedRear = !td.active && td.sector_180 && td.mount !== "vertical" && Math.abs(td.raw_angle_deg || 0) > 90;
      $("tdoaDesc").textContent = td.active
        ? describeAngle(td.angle_deg)
        : blockedRear
          ? `Fora do setor 180° (traseira ${Math.round(td.raw_angle_deg)}°)`
          : "Silêncio / abaixo do piso adaptativo";
      $("tdoaConf").textContent = `${Math.round((td.confidence || 0) * 100)}%`;
      $("confFill").style.width = `${Math.round((td.confidence || 0) * 100)}%`;
      const mountDesc = td.mount === "vertical" && Number.isFinite(td.elevation_deg)
        ? ` | Elev: ${td.elevation_deg >= 0 ? "+" : ""}${td.elevation_deg.toFixed(0)}° (Vertical)`
        : "";
      $("tdoaMeta").textContent = `Δt12: ${Math.round(td.t12_us)} µs | Δt13: ${Math.round(td.t13_us)} µs | Δt23: ${Math.round(td.t23_us)} µs | Erro Δ: ${td.closure_err_us.toFixed(1)} µs | VAD: ${Math.round(td.adaptive_floor_rms)} RMS${mountDesc}`;

      if (td.active) {
        const nowMs = performance.now();
        angleTrail.push({ angle: td.angle_deg, t: nowMs });
        if (angleTrail.length > 36) angleTrail.shift();
      }
    }

    updateAplayButton(!!d.aplay_available, !!d.aplay_enabled);
    updateRecordingUi(d.recording);
  }

  function renderNodesSidebar(nodes) {
    const el = $("nodeList");
    if (!nodes.length) {
      el.innerHTML = `<div class="rec-empty">Nenhum nó configurado.</div>`;
      return;
    }
    el.innerHTML = "";
    nodes.forEach((n, idx) => {
      const color = nodeColorForIndex(idx, n.node_id);
      const cls = n.online ? nr15Class(n.spl_db) : "offline";
      const card = document.createElement("div");
      card.className = `node-card ${n.online ? "online " + cls : ""} ${n.node_id === selectedNodeId ? "selected" : ""}`;
      card.style.borderLeftColor = n.online ? undefined : "#475569";

      const splTxt = !n.online ? "OFFLINE" : n.paused ? "PAUSADO" : `${n.spl_db.toFixed(1)} dB`;
      const angleTxt = n.online ? `${n.world_angle_deg.toFixed(0)}° (L ${n.local_angle_deg.toFixed(0)}°)` : "—";
      const rssiTxt = n.rssi_dbm ? `${n.rssi_dbm} dBm` : "—";
      const p2pTxt = `P2P:${n.peers_count || 0}${n.mqtt_connected ? " • MQTT" : ""}`;
      const zTxt = Number(n.z ?? 1.4).toFixed(1);
      const mTxt = n.mount === "vertical" ? "Vert" : `${escapeHtml(n.mode)}°`;
      card.innerHTML = `
        <div class="nc-top">
          <span class="nc-title">
            <span class="status-dot ${n.online ? "on" : ""}" style="${n.online ? `background:${n.paused ? "#ffb300" : color};box-shadow:0 0 8px ${n.paused ? "#ffb300" : color}` : ""}"></span>
            ${escapeHtml(n.node_id)}
          </span>
          <span class="nc-spl">${splTxt}</span>
        </div>
        <div class="nc-meta">
          <span>(${n.x.toFixed(1)}, ${n.y.toFixed(1)}, ${zTxt}m) • ${mTxt}</span>
          <span>${escapeHtml(n.codec_mode || n.protocol)}</span>
        </div>
        <div class="nc-meta">
          <span>DoA: ${angleTxt} • ${p2pTxt}</span>
          <span>${n.pps.toFixed(0)} pps | ${rssiTxt}</span>
        </div>
      `;
      card.addEventListener("click", () => selectNode(n.node_id));
      el.appendChild(card);
    });
  }

  function syncEngNodeDropdown(nodes) {
    const sel = $("engNodeSelect");
    const ids = nodes.map((n) => n.node_id);
    const curOpts = Array.from(sel.options).map((o) => o.value);
    if (ids.length !== curOpts.length || ids.some((v, i) => v !== curOpts[i])) {
      sel.innerHTML = "";
      ids.forEach((id) => {
        const opt = document.createElement("option");
        opt.value = id;
        opt.textContent = id;
        sel.appendChild(opt);
      });
    }
    if (sel.value !== selectedNodeId && ids.includes(selectedNodeId)) {
      sel.value = selectedNodeId;
    }
  }

  function selectNode(nodeId) {
    selectedNodeId = nodeId;
    accumEnergyDb.fill(-90);
    angleTrail = [];
    sendCommand({ cmd: "select_node", node_id: nodeId });
  }

  function updateSelectedNodeInspector(n) {
    $("selNodeBadge").textContent = n.node_id;
    $("selSplVal").textContent = !n.online ? "OFFLINE" : n.paused ? "PAUSADO" : `${n.spl_db.toFixed(1)} dB`;
    $("selSplPeak").textContent = n.online ? `${n.spl_peak_db.toFixed(1)} dB` : "— dB";
    $("selDbfs").textContent = `${n.dbfs.toFixed(1)} dBFS`;

    const lv = !n.online ? "normal" : n.paused ? "warning" : nr15Class(n.spl_db);
    const chip = $("selNr15Tag");
    chip.className = `nr15-chip ${lv}`;
    chip.textContent = !n.online ? "OFFLINE" : n.paused ? "PAUSADO" : lv === "critical" ? "CRÍTICO" : lv === "warning" ? "ALERTA" : "NORMAL";

    $("selWorldAngle").textContent = n.online ? `${n.world_angle_deg.toFixed(1)}°` : "—°";
    $("selLocalAngle").textContent = n.online ? `${n.local_angle_deg >= 0 ? "+" : ""}${n.local_angle_deg.toFixed(1)}°` : "—°";
    $("selDomFreq").textContent = n.online ? `${Math.round(n.dom_freq_hz)} Hz` : "— Hz";
    $("selConf").textContent = `${Math.round((n.confidence || 0) * 100)}%`;

    const b = n.band_db || [-90, -90, -90];
    $("bandLowFill").style.width = `${dbToPercent(b[0])}%`;
    $("bandLowVal").textContent = `${b[0].toFixed(0)} dB`;
    $("bandMidFill").style.width = `${dbToPercent(b[1])}%`;
    $("bandMidVal").textContent = `${b[1].toFixed(0)} dB`;
    $("bandHighFill").style.width = `${dbToPercent(b[2])}%`;
    $("bandHighVal").textContent = `${b[2].toFixed(0)} dB`;

    $("selNetInfo").textContent = `Proto: ${n.protocol} | ${n.sample_rate || 0} Hz | ${n.pps.toFixed(0)} pkt/s | Perda: ${n.loss_pct.toFixed(2)}%`;

    // Painel de controle remoto ESP32 & P2P
    const peers = Number(n.peers_count || 0);
    const gainDb = Number(n.gain_db || 0);
    const codecMode = n.codec_mode || "DET5";
    const rssiTxt = n.rssi_dbm ? `${n.rssi_dbm} dBm` : "—";
    const statusTxt = !n.online ? "OFFLINE" : n.paused ? "PAUSADO" : "ATIVO";
    const ledTxt = n.led_blinking ? " • 💡 LED" : "";

    $("remP2pBadge").className = `badge ${peers > 0 ? "badge-ok" : ""}`;
    $("remP2pBadge").textContent = `P2P: ${peers} ${peers === 1 ? "par" : "pares"}`;
    $("remNodeStatus").textContent = `${n.node_id}: ${statusTxt} | ${codecMode} | Ganho ${gainDb >= 0 ? "+" : ""}${gainDb} dB | Wi-Fi ${rssiTxt}${ledTxt}`;

    const btnPause = $("btnRemPause");
    btnPause.classList.toggle("on", !!n.paused);
    btnPause.textContent = n.paused ? "▶ Retomar" : "⏸ Pausar";
    $("btnRemCodec").textContent = `🔀 Codec: ${codecMode}`;
    $("remGainVal").textContent = `${gainDb >= 0 ? "+" : ""}${gainDb} dB`;
  }

  // ==================== CONTROLES DE FONTE & SIMULADOR ====================
  function updateSourceSubboxes() {
    const kind = $("srcKind").value;
    $("boxUdp").classList.toggle("hidden", kind !== "udp");
    $("boxSerial").classList.toggle("hidden", kind !== "serial");
    $("boxSim").classList.toggle("hidden", kind !== "simulator");
    $("mapSimHint").classList.toggle("hidden", kind !== "simulator");
  }

  function populateSerialPorts(ports, selected) {
    const sel = $("serialDevice");
    sel.innerHTML = "";
    const list = ports && ports.length ? ports : ["/dev/ttyACM0", "/dev/ttyUSB0"];
    list.forEach((p) => {
      const opt = document.createElement("option");
      opt.value = p;
      opt.textContent = p;
      sel.appendChild(opt);
    });
    if (selected) {
      if (!list.includes(selected)) {
        const opt = document.createElement("option");
        opt.value = selected;
        opt.textContent = selected;
        sel.appendChild(opt);
      }
      sel.value = selected;
    }
  }

  function syncSourceControls(cfg, ports) {
    $("srcKind").value = cfg.kind || "udp";
    $("udpPort").value = cfg.udp_port || 5005;
    $("ptpPort").value = cfg.ptp_port || 5007;
    $("defaultNode").value = cfg.default_node_id || "Nó A";
    $("serialBaud").value = cfg.serial_baud || 921600;
    $("serialNode").value = cfg.default_node_id || "Nó A";
    populateSerialPorts(ports, cfg.serial_device);

    $("simSignal").value = cfg.sim_signal || "voice";
    $("simSourceX").value = Number(cfg.sim_source_x ?? 2.0).toFixed(2);
    $("simSourceY").value = Number(cfg.sim_source_y ?? 2.1).toFixed(2);
    $("simSnr").value = cfg.sim_snr_db ?? 28;
    $("simSnrLabel").textContent = `${Math.round($("simSnr").value)} dB`;
    $("simAutoOrbit").checked = !!cfg.sim_auto_orbit;
    $("btnSimOrbit").classList.toggle("active", !!cfg.sim_auto_orbit);

    updateSourceSubboxes();
  }

  function collectSourceConfig() {
    const kind = $("srcKind").value;
    const defaultNode = kind === "serial" ? ($("serialNode").value || "Nó A") : ($("defaultNode").value || "Nó A");
    return {
      kind,
      udp_port: Number($("udpPort").value) || 5005,
      ptp_port: Number($("ptpPort").value) || 5007,
      default_node_id: defaultNode,
      serial_device: $("serialDevice").value || "/dev/ttyACM0",
      serial_baud: Number($("serialBaud").value) || 921600,
      sim_source_x: Number($("simSourceX").value) || 2.0,
      sim_source_y: Number($("simSourceY").value) || 2.1,
      sim_auto_orbit: $("simAutoOrbit").checked,
      sim_signal: $("simSignal").value || "voice",
      sim_snr_db: Number($("simSnr").value) || 28,
    };
  }

  function sendSimParamsUpdate(override) {
    const cfg = collectSourceConfig();
    sendCommand({
      cmd: "set_sim_params",
      source_x: override && override.x !== undefined ? override.x : cfg.sim_source_x,
      source_y: override && override.y !== undefined ? override.y : cfg.sim_source_y,
      auto_orbit: override && override.auto_orbit !== undefined ? override.auto_orbit : cfg.sim_auto_orbit,
      signal: cfg.sim_signal,
      snr_db: cfg.sim_snr_db,
    });
  }

  // ==================== CONTROLES DSP ====================
  function syncDspControls(cfg) {
    if (!cfg) return;
    $("doaAlgo").value = cfg.doa_algorithm || "srp_phat";
    $("listenMode").value = cfg.listen_mode || "beamformer";
    $("bfAuto").checked = !!cfg.beamformer_auto;
    $("bfAngle").value = cfg.beamformer_angle_deg ?? 0;
    $("hpfEnabled").checked = !!cfg.hpf_enabled;
    $("hpfHz").value = cfg.hpf_hz ?? 120;
    $("lpfEnabled").checked = !!cfg.lpf_enabled;
    $("lpfHz").value = cfg.lpf_hz ?? 12000;
    $("notchEnabled").checked = !!cfg.notch_hum_enabled;
    $("gateEnabled").checked = !!cfg.noise_gate_enabled;
    $("gateThresh").value = cfg.noise_gate_threshold_db ?? -48;
    $("agcEnabled").checked = !!cfg.agc_enabled;
    $("agcTarget").value = cfg.agc_target_db ?? -16;
    $("agcMaxGain").value = cfg.agc_max_gain_db ?? 18;
    $("masterGain").value = cfg.master_gain_db ?? 0;
    $("limiterEnabled").checked = !!cfg.limiter_enabled;
    $("spectralEnabled").checked = !!cfg.spectral_enabled;
    $("spectralAdaptive").checked = !!cfg.spectral_adaptive;
    $("spectralStrength").value = cfg.spectral_strength_pct ?? 75;
    $("spectralFloor").value = cfg.spectral_floor_db ?? -22;
    $("dereverbEnabled").checked = !!cfg.dereverb_enabled;
    $("dereverbStrength").value = cfg.dereverb_strength_pct ?? 100;
    $("splOffsetDb").value = cfg.spl_offset_db ?? 88;
    refreshDspLabels();
  }

  function getSplOffsetDb() {
    const val = Number($("splOffsetDb").value);
    if (!Number.isFinite(val)) return 0;
    return Math.max(0, Math.min(130, val));
  }

  function refreshDspLabels() {
    const auto = $("bfAuto").checked;
    $("bfAngle").disabled = auto;
    const bfAng = Number($("bfAngle").value);
    $("bfAngleLabel").textContent = auto ? "AUTO" : `${bfAng >= 0 ? "+" : ""}${bfAng}°`;
    $("hpfLabel").textContent = `${$("hpfHz").value} Hz`;
    $("lpfLabel").textContent = `${$("lpfHz").value} Hz`;
    $("gateLabel").textContent = `${$("gateThresh").value} dBFS`;
    $("agcLabel").textContent = `Alvo ${$("agcTarget").value} dBFS (máx +${$("agcMaxGain").value} dB)`;
    const mg = Number($("masterGain").value);
    $("masterGainLabel").textContent = `${mg >= 0 ? "+" : ""}${mg.toFixed(1)} dB`;
    $("spectralStrengthLabel").textContent = `${$("spectralStrength").value}%`;
    $("spectralFloorLabel").textContent = `${$("spectralFloor").value} dB`;
    $("dereverbStrengthLabel").textContent = `${$("dereverbStrength").value}%`;
    updateHeatLegendLabels();
    updateHeatReadout();
  }

  function collectDspConfigFromUi() {
    return {
      doa_algorithm: $("doaAlgo").value,
      listen_mode: $("listenMode").value,
      beamformer_auto: $("bfAuto").checked,
      beamformer_angle_deg: Number($("bfAngle").value),
      hpf_enabled: $("hpfEnabled").checked,
      hpf_hz: Number($("hpfHz").value),
      lpf_enabled: $("lpfEnabled").checked,
      lpf_hz: Number($("lpfHz").value),
      notch_hum_enabled: $("notchEnabled").checked,
      noise_gate_enabled: $("gateEnabled").checked,
      noise_gate_threshold_db: Number($("gateThresh").value),
      agc_enabled: $("agcEnabled").checked,
      agc_target_db: Number($("agcTarget").value),
      agc_max_gain_db: Number($("agcMaxGain").value),
      master_gain_db: Number($("masterGain").value),
      limiter_enabled: $("limiterEnabled").checked,
      spectral_enabled: $("spectralEnabled").checked,
      spectral_adaptive: $("spectralAdaptive").checked,
      spectral_strength_pct: Number($("spectralStrength").value),
      spectral_floor_db: Number($("spectralFloor").value),
      dereverb_enabled: $("dereverbEnabled").checked,
      dereverb_strength_pct: Number($("dereverbStrength").value),
      spl_offset_db: getSplOffsetDb(),
    };
  }

  function onDspInput() {
    refreshDspLabels();
    sendCommand({ cmd: "set_dsp", config: collectDspConfigFromUi() });
  }

  // ==================== APLAY & GRAVAÇÃO WAV ====================
  function updateAplayButton(available, enabled) {
    aplayEnabled = enabled;
    const btn = $("btnAplay");
    if (!available) {
      btn.disabled = true;
      btn.textContent = "aplay: INDISPONÍVEL";
      btn.classList.remove("on");
      $("aplayHint").textContent = "'aplay' não encontrado no servidor Linux";
    } else {
      btn.disabled = false;
      btn.textContent = enabled ? "🔊 aplay Linux: LIGADO" : "🔈 aplay Linux: DESLIGADO";
      btn.classList.toggle("on", enabled);
      $("aplayHint").textContent = "Saída direta nas caixas do servidor";
    }
  }

  function updateRecordingUi(rec) {
    if (!rec) return;
    isRecording = !!rec.active;
    const btn = $("btnRecord");
    btn.classList.toggle("recording", isRecording);
    btn.textContent = isRecording ? "⏹ PARAR GRAVAÇÃO" : "⏺ GRAVAR 4 CANAIS (.WAV)";
    if (isRecording) {
      const s = Math.floor(rec.elapsed_sec || 0);
      const mm = String(Math.floor(s / 60)).padStart(2, "0");
      const ss = String(s % 60).padStart(2, "0");
      if (rec.auto_triggered && rec.remaining_sec !== null && rec.remaining_sec !== undefined) {
        const rem = Math.max(0, Math.ceil(rec.remaining_sec));
        $("recTimer").textContent = `Auto-NR15 (${rem}s rest.)`;
      } else {
        $("recTimer").textContent = `Gravando ${mm}:${ss}`;
      }
    } else {
      $("recTimer").textContent = "";
    }
    if (prevRecording && !isRecording) {
      refreshRecordings();
    }
    prevRecording = isRecording;
  }

  async function refreshRecordings() {
    try {
      const res = await fetch("/api/recordings");
      if (res.ok) renderRecordingsList(await res.json());
    } catch (_) {}
  }

  function renderRecordingsList(items) {
    const list = $("recList");
    if (!items || !items.length) {
      list.innerHTML = `<div class="rec-empty">Nenhuma gravação .WAV salva ainda.</div>`;
      return;
    }
    list.innerHTML = "";
    items.forEach((item) => {
      const kb = (item.size_bytes / 1024).toFixed(1);
      const row = document.createElement("div");
      row.className = "rec-item";
      row.innerHTML = `
        <span class="rec-item-name" title="${escapeHtml(item.name)}">${escapeHtml(item.name)} (${kb} KB)</span>
        <span class="rec-item-actions">
          <a class="rec-link" href="/api/recordings/${encodeURIComponent(item.name)}">Baixar</a>
          <button class="rec-del" data-del="${escapeHtml(item.name)}" title="Excluir">✕</button>
        </span>
      `;
      row.querySelector("[data-del]").addEventListener("click", async () => {
        await fetch(`/api/recordings/${encodeURIComponent(item.name)}`, { method: "DELETE" });
        refreshRecordings();
      });
      list.appendChild(row);
    });
  }

  // ==================== PERFIS DE ÁUDIO (JSON) ====================
  function setProfileStatus(msg) {
    const el = $("profileStatus");
    if (el) el.textContent = msg;
  }

  async function refreshProfiles() {
    try {
      const res = await fetch("/api/profiles");
      if (res.ok) renderProfilesList(await res.json());
    } catch (_) {}
  }

  async function saveCurrentProfile() {
    const input = $("profileNameInput");
    const rawName = (input.value || "").trim() || `Perfil ${new Date().toLocaleString("pt-BR")}`;
    try {
      const res = await fetch("/api/profiles", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ name: rawName, dsp_config: collectDspConfigFromUi() }),
      });
      if (!res.ok) {
        setProfileStatus("Erro ao salvar perfil.");
        return;
      }
      const saved = await res.json();
      input.value = "";
      setProfileStatus(`Salvo: ${saved.filename}`);
      await refreshProfiles();
    } catch (_) {
      setProfileStatus("Falha de rede ao salvar perfil.");
    }
  }

  function exportCurrentProfile() {
    const name = ($("profileNameInput").value || "").trim() || "Perfil BackSense";
    const payload = {
      version: 1,
      name,
      saved_at_unix: Math.floor(Date.now() / 1000),
      dsp_config: collectDspConfigFromUi(),
    };
    const slug = name.toLowerCase().replace(/[^a-z0-9_-]+/g, "_").replace(/^_+|_+$/g, "") || "perfil_audio";
    const blob = new Blob([JSON.stringify(payload, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${slug}.json`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
    setProfileStatus(`Exportado: ${slug}.json`);
  }

  async function importProfileFile(file) {
    try {
      const parsed = JSON.parse(await file.text());
      const cfg = parsed && typeof parsed === "object" && parsed.dsp_config ? parsed.dsp_config : parsed;
      if (!cfg || typeof cfg !== "object" || Array.isArray(cfg)) {
        setProfileStatus("JSON inválido para perfil de áudio.");
        return;
      }
      const profileName = (parsed.name && String(parsed.name).trim()) || file.name.replace(/\.json$/i, "") || "Perfil Importado";
      const res = await fetch("/api/profiles", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ name: profileName, dsp_config: cfg }),
      });
      if (res.ok) {
        const saved = await res.json();
        const applied = await fetch(`/api/profiles/${encodeURIComponent(saved.filename)}/apply`, { method: "POST" });
        if (applied.ok) {
          const full = await applied.json();
          syncDspControls(full.dsp_config);
        }
        setProfileStatus(`Importado e aplicado: ${profileName}`);
        await refreshProfiles();
      } else {
        setProfileStatus("Falha ao validar JSON importado.");
      }
    } catch (_) {
      setProfileStatus("Arquivo JSON inválido.");
    }
  }

  function renderProfilesList(items) {
    const list = $("profileList");
    if (!items || !items.length) {
      list.innerHTML = `<div class="rec-empty">Nenhum perfil de áudio salvo em perfis/.</div>`;
      return;
    }
    list.innerHTML = "";
    items.forEach((item) => {
      const row = document.createElement("div");
      row.className = "rec-item";

      const nameSpan = document.createElement("span");
      nameSpan.className = "rec-item-name";
      nameSpan.title = item.filename;
      const dt = item.saved_at_unix ? new Date(item.saved_at_unix * 1000).toLocaleString("pt-BR") : "";
      nameSpan.textContent = dt ? `${item.name} — ${dt}` : item.name;

      const actions = document.createElement("span");
      actions.className = "rec-item-actions";

      const btnApply = document.createElement("button");
      btnApply.className = "profile-btn-apply";
      btnApply.textContent = "Carregar";
      btnApply.addEventListener("click", async () => {
        const res = await fetch(`/api/profiles/${encodeURIComponent(item.filename)}/apply`, { method: "POST" });
        if (res.ok) {
          const full = await res.json();
          syncDspControls(full.dsp_config);
          setProfileStatus(`Perfil ativo: ${full.name}`);
        }
      });

      const linkDl = document.createElement("a");
      linkDl.className = "rec-link";
      linkDl.href = `/api/profiles/${encodeURIComponent(item.filename)}`;
      linkDl.textContent = "JSON";

      const btnDel = document.createElement("button");
      btnDel.className = "rec-del";
      btnDel.title = "Excluir perfil";
      btnDel.textContent = "✕";
      btnDel.addEventListener("click", async () => {
        await fetch(`/api/profiles/${encodeURIComponent(item.filename)}`, { method: "DELETE" });
        setProfileStatus(`Removido: ${item.filename}`);
        refreshProfiles();
      });

      actions.append(btnApply, linkDl, btnDel);
      row.append(nameSpan, actions);
      list.appendChild(row);
    });
  }

  // ==================== LEGENDA CALOR RADAR 360° ====================
  function getActiveEnergyDbArray() {
    if ($("heatMode").value === "accum") {
      return accumEnergyDb;
    }
    const raw = latestTelemetry && latestTelemetry.tdoa && latestTelemetry.tdoa.srp_energy_db;
    if (Array.isArray(raw) && raw.length === HEAT_BINS) return raw;
    return null;
  }

  function updateHeatLegendLabels() {
    const off = getSplOffsetDb();
    const unit = off > 0 ? "dB SPL" : "dBFS";
    const minVal = HEAT_MIN_DBFS + off;
    const maxVal = HEAT_MAX_DBFS + off;
    const midVal = (minVal + maxVal) / 2;
    $("heatScaleMin").textContent = `${minVal.toFixed(0)} ${unit}`;
    $("heatScaleMid").textContent = `${midVal.toFixed(1)} ${unit}`;
    $("heatScaleMax").textContent = `${maxVal.toFixed(0)} ${unit}`;
  }

  function updateHeatReadout() {
    const arr = getActiveEnergyDbArray();
    const off = getSplOffsetDb();
    const unit = off > 0 ? "dB SPL" : "dBFS";
    if (!arr) {
      $("heatReadout").textContent = `Pico: ${(-90 + off).toFixed(1)} ${unit} | Aguardando dados...`;
      return;
    }
    let maxDb = -90;
    let maxIdx = 0;
    for (let i = 0; i < arr.length; i++) {
      if (arr[i] > maxDb) {
        maxDb = arr[i];
        maxIdx = i;
      }
    }
    const peakAng = -180 + maxIdx * 5 + 2.5;
    const peakStr = `Pico: ${(maxDb + off).toFixed(1)} ${unit} (${peakAng >= 0 ? "+" : ""}${peakAng.toFixed(0)}°)`;
    if (radarHoverSector && radarHoverSector.idx < arr.length) {
      const hDb = arr[radarHoverSector.idx] + off;
      const hAng = radarHoverSector.deg;
      $("heatReadout").textContent = `${peakStr} | Cursor (${hAng >= 0 ? "+" : ""}${hAng.toFixed(0)}°): ${hDb.toFixed(1)} ${unit}`;
    } else {
      $("heatReadout").textContent = `${peakStr} | Passe o cursor no radar`;
    }
  }

  // ==================== MOTOR DO MAPA DE CALOR ACÚSTICO GAUSSIANO ====================
  const HEAT_AMBIENT_FLOOR_DB = 28.0;
  const HEAT_BASE_POWER = Math.pow(10, HEAT_AMBIENT_FLOOR_DB * 0.1);
  let heatTelemetryTick = 0;
  let heatLastTick = -1;
  let heatCachedRw = 0;
  let heatCachedRh = 0;
  let heatCachedGw = 0;
  let heatCachedGh = 0;
  let heatOffscreenCanvas = null;
  let heatOffscreenCtx = null;
  let heatImageData = null;
  let heatSplGrid = null;
  let heatSplTmp = null;
  let heatPaletteLut = null;
  const smoothTriMap = new Map();

  function getThermalLut() {
    if (heatPaletteLut) return heatPaletteLut;
    const lut = new Uint8ClampedArray(256 * 3);
    for (let i = 0; i < 256; i++) {
      const css = thermalRgba(i / 255, 1);
      const m = /rgba?\(\s*([0-9.]+)\s*,\s*([0-9.]+)\s*,\s*([0-9.]+)/.exec(css);
      const base = i * 3;
      if (m) {
        lut[base] = Math.round(Number(m[1]));
        lut[base + 1] = Math.round(Number(m[2]));
        lut[base + 2] = Math.round(Number(m[3]));
      }
    }
    heatPaletteLut = lut;
    return lut;
  }

  function wrapSignedDeg(deg) {
    return (((deg + 180) % 360) + 360) % 360 - 180;
  }

  function smoothstep(edge0, edge1, x) {
    const t = Math.max(0, Math.min(1, (x - edge0) / (edge1 - edge0)));
    return t * t * (3 - 2 * t);
  }

  function sampleSrpDropDb(energyBins, maxBinDb, localDeg) {
    // Interpolação circular linear nos 72 setores de 5° (-180°..+175°, centros em -177.5 + b*5)
    const f = ((((localDeg + 180 - 2.5) / 5) % HEAT_BINS) + HEAT_BINS) % HEAT_BINS;
    const i0 = Math.floor(f);
    const i1 = (i0 + 1) % HEAT_BINS;
    const frac = f - i0;
    const db = energyBins[i0] * (1 - frac) + energyBins[i1] * frac;
    return Math.max(0, maxBinDb - db);
  }

  function computeOcclusionDb(ax, ay, bx, by, rayLen, walls, obstacles) {
    if (rayLen < 0.025) return 0;
    const rx = bx - ax;
    const ry = by - ay;
    const minT = Math.min(0.49, 0.025 / rayLen);
    let attenDb = 0;

    for (let i = 0; i < walls.length; i++) {
      const w = walls[i];
      const cx = w[0];
      const cy = w[1];
      const sx = w[2] - cx;
      const sy = w[3] - cy;
      const denom = rx * sy - ry * sx;
      if (Math.abs(denom) < 1e-8) continue;
      const qpx = cx - ax;
      const qpy = cy - ay;
      const t = (qpx * sy - qpy * sx) / denom;
      if (t <= minT || t >= 0.998) continue;
      const u = (qpx * ry - qpy * rx) / denom;
      if (u >= -0.002 && u <= 1.002) {
        attenDb += 14.0;
        if (attenDb >= 28.0) return 28.0;
      }
    }

    for (let i = 0; i < obstacles.length; i++) {
      const obs = obstacles[i];
      let t0 = 0;
      let t1 = 1;
      let hit = true;
      for (let axis = 0; axis < 2; axis++) {
        const orig = axis === 0 ? ax : ay;
        const delta = axis === 0 ? rx : ry;
        const bMin = axis === 0 ? obs.x : obs.y;
        const bMax = bMin + (axis === 0 ? obs.w : obs.h);
        if (Math.abs(delta) < 1e-9) {
          if (orig < bMin || orig > bMax) {
            hit = false;
            break;
          }
        } else {
          let a = (bMin - orig) / delta;
          let b = (bMax - orig) / delta;
          if (a > b) {
            const tmp = a;
            a = b;
            b = tmp;
          }
          t0 = Math.max(t0, a);
          t1 = Math.min(t1, b);
          if (t0 >= t1) {
            hit = false;
            break;
          }
        }
      }
      if (hit && t1 > minT && t0 < 0.998) {
        if (t0 <= 0 && t1 >= 1) {
          attenDb += 18.0;
        } else {
          const crossM = (Math.min(t1, 1) - Math.max(t0, 0)) * rayLen;
          attenDb += Math.min(14.0, 5.5 + 8.0 * crossM);
        }
        if (attenDb >= 28.0) return 28.0;
      }
    }

    return Math.min(28.0, attenDb);
  }

  function nodeEffectiveHeatSpl(nd) {
    const off = getSplOffsetDb();
    if (off <= 0) {
      // Em modo dBFS (offset 0), projeta dBFS (-90..0) para a escala térmica do mapa
      return Math.max(HEAT_AMBIENT_FLOOR_DB, Number(nd.dbfs ?? -90) + 100.0);
    }
    return nd.spl_db || HEAT_AMBIENT_FLOOR_DB;
  }

  function buildPreparedNodes(onlineNodes, sourceZ) {
    const out = [];
    for (let i = 0; i < onlineNodes.length; i++) {
      const nd = onlineNodes[i];
      const excessDb = Math.max(0, nodeEffectiveHeatSpl(nd) - HEAT_AMBIENT_FLOOR_DB);
      if (excessDb <= 0.1) continue;
      let bins = null;
      let maxBinDb = -90;
      if (Array.isArray(nd.srp_energy_db) && nd.srp_energy_db.length === HEAT_BINS) {
        bins = nd.srp_energy_db;
        for (let b = 0; b < HEAT_BINS; b++) {
          if (bins[b] > maxBinDb) maxBinDb = bins[b];
        }
      }
      const dirScale = nd.active ? 1.0 : Math.max(0.25, Math.min(1.0, (nd.srp_contrast || 0) * 1.8));
      out.push({
        x: nd.x,
        y: nd.y,
        dz: (nd.z ?? 1.4) - sourceZ,
        direction: nd.direction || 0,
        is180: nd.mode === "180" || nd.mount === "vertical",
        excessDb,
        bins,
        maxBinDb,
        dirScale,
      });
    }
    return out;
  }

  function updateTriHotspots(triSources, onlineNodes, sigmaNode, rw, rh, sourceZ) {
    const nodeById = new Map();
    for (let i = 0; i < onlineNodes.length; i++) {
      nodeById.set(onlineNodes[i].node_id, onlineNodes[i]);
    }
    const seen = new Set();
    for (let i = 0; i < triSources.length; i++) {
      const src = triSources[i];
      const na = nodeById.get(src.node_a);
      const nb = nodeById.get(src.node_b);
      if (!na || !nb) continue;
      const dA = Math.hypot(src.x - na.x, src.y - na.y, (na.z ?? 1.4) - sourceZ);
      const dB = Math.hypot(src.x - nb.x, src.y - nb.y, (nb.z ?? 1.4) - sourceZ);
      const minD = Math.min(dA, dB);
      const splA = nodeEffectiveHeatSpl(na);
      const splB = nodeEffectiveHeatSpl(nb);
      const closerSpl = dA <= dB ? splA : splB;
      const farSpl = dA <= dB ? splB : splA;
      const spreadBoost = Math.max(0, Math.min(7.5, 6.0 * Math.log10(Math.max(1.0, 0.6 + 0.45 * minD))));
      const targetExcess = Math.max(0, 0.72 * closerSpl + 0.28 * farSpl + spreadBoost - HEAT_AMBIENT_FLOOR_DB);
      const confW = Math.max(0, Math.min(1, ((src.confidence || 0) - 0.2) / 0.6));
      if (confW <= 0.02 || targetExcess <= 0.2) continue;

      const key = `${src.node_a}|${src.node_b}`;
      seen.add(key);
      const sx = Math.max(0, Math.min(rw, src.x));
      const sy = Math.max(0, Math.min(rh, src.y));
      const prev = smoothTriMap.get(key);
      if (prev) {
        prev.x += 0.38 * (sx - prev.x);
        prev.y += 0.38 * (sy - prev.y);
        prev.excessDb += 0.38 * (targetExcess - prev.excessDb);
        prev.weight += 0.45 * (confW - prev.weight);
      } else {
        smoothTriMap.set(key, { x: sx, y: sy, excessDb: targetExcess, weight: confW });
      }
    }

    const rawList = [];
    for (const [key, sm] of smoothTriMap.entries()) {
      if (!seen.has(key)) {
        sm.weight *= 0.72;
        if (sm.weight < 0.02) {
          smoothTriMap.delete(key);
          continue;
        }
      }
      sm.x = Math.max(0, Math.min(rw, sm.x));
      sm.y = Math.max(0, Math.min(rh, sm.y));
      rawList.push(sm);
    }

    // Mescla interseções redundantes do mesmo emissor (< 0.45 * sigmaNode) para não somar +dB falsos com 3+ nós
    const mergeDistSq = Math.pow(sigmaNode * 0.45, 2);
    const merged = [];
    const used = new Uint8Array(rawList.length);
    for (let i = 0; i < rawList.length; i++) {
      if (used[i]) continue;
      used[i] = 1;
      const base = rawList[i];
      let wSum = base.weight;
      let wx = base.x * base.weight;
      let wy = base.y * base.weight;
      let maxEx = base.excessDb;
      let maxW = base.weight;
      for (let j = i + 1; j < rawList.length; j++) {
        if (used[j]) continue;
        const cand = rawList[j];
        const dSq = (cand.x - base.x) ** 2 + (cand.y - base.y) ** 2;
        if (dSq <= mergeDistSq) {
          used[j] = 1;
          wSum += cand.weight;
          wx += cand.x * cand.weight;
          wy += cand.y * cand.weight;
          if (cand.excessDb > maxEx) maxEx = cand.excessDb;
          if (cand.weight > maxW) maxW = cand.weight;
        }
      }
      const sigmaSrc = Math.max(0.32, sigmaNode * (0.56 + 0.18 * (1 - maxW)));
      merged.push({
        x: wx / wSum,
        y: wy / wSum,
        excessDb: maxEx,
        weight: maxW,
        inv2SigmaSq: 1 / (2 * sigmaSrc * sigmaSrc),
      });
    }
    return merged;
  }

  function applyDiffractionBlur(grid, tmp, gw, gh) {
    // Suavização separável 3-tap [0.25, 0.5, 0.25] nas bordas de sombra acústica de paredes/máquinas
    for (let y = 0; y < gh; y++) {
      const row = y * gw;
      for (let x = 0; x < gw; x++) {
        const xm = x > 0 ? x - 1 : 0;
        const xp = x + 1 < gw ? x + 1 : gw - 1;
        tmp[row + x] = 0.25 * grid[row + xm] + 0.5 * grid[row + x] + 0.25 * grid[row + xp];
      }
    }
    for (let y = 0; y < gh; y++) {
      const ym = (y > 0 ? y - 1 : 0) * gw;
      const y0 = y * gw;
      const yp = (y + 1 < gh ? y + 1 : gh - 1) * gw;
      for (let x = 0; x < gw; x++) {
        grid[y0 + x] = 0.25 * tmp[ym + x] + 0.5 * tmp[y0 + x] + 0.25 * tmp[yp + x];
      }
    }
  }

  function accumulateAttenuatedPower(powerSum, excessDb, gauss) {
    const effSpl = HEAT_AMBIENT_FLOOR_DB + excessDb * gauss;
    if (effSpl <= HEAT_AMBIENT_FLOOR_DB + 0.1) return powerSum;
    return powerSum + Math.pow(10, effSpl * 0.1) - HEAT_BASE_POWER;
  }

  function evalAcousticFieldSpl(xm, ym, prepNodes, prepTri, sigmaNode, walls, obstacles, hasGeometry) {
    let powerSum = HEAT_BASE_POWER;

    for (let i = 0; i < prepNodes.length; i++) {
      const pn = prepNodes[i];
      const dx = xm - pn.x;
      const dy = ym - pn.y;
      const dSqXY = dx * dx + dy * dy;
      const dSq = dSqXY + pn.dz * pn.dz;
      const dXY = Math.sqrt(dSqXY);
      const d = Math.sqrt(dSq);

      let dirDropDb = 0;
      let backAttenDb = 0;
      if (dXY > 1e-4 && (pn.bins || pn.is180)) {
        const worldDeg = (Math.atan2(dx, -dy) * 180) / Math.PI;
        const localDeg = wrapSignedDeg(worldDeg - pn.direction);
        if (pn.bins) {
          dirDropDb = sampleSrpDropDb(pn.bins, pn.maxBinDb, localDeg) * pn.dirScale;
        }
        if (pn.is180) {
          const coreBlend = smoothstep(0.04, 0.22 * sigmaNode, dXY);
          backAttenDb = 18.0 * smoothstep(82, 130, Math.abs(localDeg)) * coreBlend;
        }
      }

      const dirNorm = Math.max(0, 1 - dirDropDb / 18.0);
      const sigmaEff = sigmaNode * (0.78 + 0.34 * dirNorm);
      const gauss = Math.exp(-dSq / (2 * sigmaEff * sigmaEff));
      if (gauss < 0.008) continue;

      const occDb = hasGeometry ? computeOcclusionDb(pn.x, pn.y, xm, ym, dXY, walls, obstacles) : 0;
      const dirRamp = Math.min(1, dXY / (0.65 * sigmaNode));
      const localExcessDb = Math.max(0, pn.excessDb - dirDropDb * 0.65 * dirRamp - backAttenDb - occDb);
      powerSum = accumulateAttenuatedPower(powerSum, localExcessDb, gauss);
    }

    for (let k = 0; k < prepTri.length; k++) {
      const tr = prepTri[k];
      const dx = xm - tr.x;
      const dy = ym - tr.y;
      const dSq = dx * dx + dy * dy;
      const gauss = Math.exp(-dSq * tr.inv2SigmaSq) * tr.weight;
      if (gauss < 0.008) continue;

      const occDb = hasGeometry ? computeOcclusionDb(tr.x, tr.y, xm, ym, Math.sqrt(dSq), walls, obstacles) : 0;
      powerSum = accumulateAttenuatedPower(powerSum, Math.max(0, tr.excessDb - occDb), gauss);
    }

    return 10 * Math.log10(powerSum);
  }

  function updateAcousticHeatSurface(roomCfg, onlineNodes, triSources) {
    const wh = (roomCfg && roomCfg.warehouse) || {};
    const rw = Math.max(0.5, wh.width || mapTransform.w || 4.0);
    const rh = Math.max(0.5, wh.height || mapTransform.h || 3.0);
    const walls = wh.walls || [];
    const obstacles = wh.obstacles || [];
    const hasGeometry = walls.length > 0 || obstacles.length > 0;

    const aspect = rw / rh;
    const MAX_GRID = 112;
    const gw = aspect >= 1 ? MAX_GRID : Math.max(48, Math.round(MAX_GRID * aspect));
    const gh = aspect >= 1 ? Math.max(48, Math.round(MAX_GRID / aspect)) : MAX_GRID;

    const needUpdate =
      heatLastTick !== heatTelemetryTick ||
      heatCachedRw !== rw ||
      heatCachedRh !== rh ||
      heatCachedGw !== gw ||
      heatCachedGh !== gh ||
      !heatOffscreenCanvas;

    if (!needUpdate) return heatOffscreenCanvas;

    heatLastTick = heatTelemetryTick;
    heatCachedRw = rw;
    heatCachedRh = rh;
    heatCachedGw = gw;
    heatCachedGh = gh;

    const len = gw * gh;
    if (!heatSplGrid || heatSplGrid.length !== len) {
      heatSplGrid = new Float32Array(len);
      heatSplTmp = new Float32Array(len);
    }
    if (!heatOffscreenCanvas || heatOffscreenCanvas.width !== gw || heatOffscreenCanvas.height !== gh) {
      heatOffscreenCanvas = document.createElement("canvas");
      heatOffscreenCanvas.width = gw;
      heatOffscreenCanvas.height = gh;
      heatOffscreenCtx = heatOffscreenCanvas.getContext("2d");
      heatImageData = heatOffscreenCtx.createImageData(gw, gh);
    }

    // Sigma gaussiano automático proporcional ao alcance acústico do galpão (sqrt(W*H))
    const sigmaNode = Math.max(0.45, Math.min(18.0, Math.sqrt(rw * rh) * 0.36));
    const sourceZ = Number(wh.source_z ?? 1.4);
    const prepNodes = buildPreparedNodes(onlineNodes, sourceZ);
    const prepTri = updateTriHotspots(triSources, onlineNodes, sigmaNode, rw, rh, sourceZ);

    for (let gy = 0; gy < gh; gy++) {
      const ym = ((gy + 0.5) / gh) * rh;
      const rowOffset = gy * gw;
      for (let gx = 0; gx < gw; gx++) {
        const xm = ((gx + 0.5) / gw) * rw;
        heatSplGrid[rowOffset + gx] = evalAcousticFieldSpl(
          xm,
          ym,
          prepNodes,
          prepTri,
          sigmaNode,
          walls,
          obstacles,
          hasGeometry
        );
      }
    }

    if (hasGeometry) {
      applyDiffractionBlur(heatSplGrid, heatSplTmp, gw, gh);
    }

    const pxData = heatImageData.data;
    const lut = getThermalLut();
    for (let i = 0; i < len; i++) {
      const norm = Math.max(0, Math.min(1, (heatSplGrid[i] - 25) / 75));
      const lutIdx = Math.min(255, (norm * 255) | 0) * 3;
      const p = i * 4;
      pxData[p] = lut[lutIdx];
      pxData[p + 1] = lut[lutIdx + 1];
      pxData[p + 2] = lut[lutIdx + 2];
      pxData[p + 3] = Math.round((0.18 + 0.62 * Math.pow(norm, 0.85)) * 255);
    }
    heatOffscreenCtx.putImageData(heatImageData, 0, 0);
    return heatOffscreenCanvas;
  }

  // ==================== DESENHO: PLANTA 2D DO GALPÃO ====================
  function drawFloorplan() {
    if (activeTab !== "floorplan" || mapFrozen) return;
    const canvas = $("mapCanvas");
    if (!canvas) return;
    const { ctx, w, h, dpr } = resizeCanvas(canvas);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const room = (latestTelemetry && latestTelemetry.room_config) || {
      warehouse: { width: 6, height: 4, obstacles: [], walls: [] },
      nodes: {},
    };
    const wh = room.warehouse || { width: 6, height: 4, obstacles: [], walls: [] };
    const rw = Math.max(0.5, Number(wh.width) || 6);
    const rh = Math.max(0.5, Number(wh.height) || 4);

    const pad = 34;
    const scale = Math.max(8, Math.min((w - pad * 2) / rw, (h - pad * 2) / rh));
    const drawW = rw * scale;
    const drawH = rh * scale;
    const ox = (w - drawW) / 2;
    const oy = (h - drawH) / 2;
    mapTransform = { ox, oy, scale, w: rw, h: rh };

    const wx = (x) => ox + x * scale;
    const wy = (y) => oy + y * scale;

    // Piso do galpão
    ctx.fillStyle = "#0b111c";
    ctx.fillRect(ox, oy, drawW, drawH);

    // Heatmap Gaussiano de Energia Acústica (área ao redor do nó + direcional SRP + focos triangulados)
    const nodes = (latestTelemetry && latestTelemetry.nodes) || [];
    const onlineNodes = nodes.filter((n) => n.online);
    if ($("chkHeatmap").checked && onlineNodes.length > 0) {
      const heatCanvas = updateAcousticHeatSurface(
        (latestTelemetry && latestTelemetry.room_config) || null,
        onlineNodes,
        (latestTelemetry && latestTelemetry.triangulated_sources) || []
      );
      if (heatCanvas) {
        ctx.save();
        ctx.imageSmoothingEnabled = true;
        ctx.imageSmoothingQuality = "high";
        ctx.drawImage(heatCanvas, ox, oy, drawW, drawH);
        ctx.restore();
      }
    } else if (onlineNodes.length === 0 && smoothTriMap.size > 0) {
      smoothTriMap.clear();
    }

    // Grade métrica (1m)
    if ($("chkGrid").checked) {
      ctx.strokeStyle = "rgba(148, 163, 184, 0.14)";
      ctx.lineWidth = 1;
      ctx.font = "10px monospace";
      ctx.fillStyle = "#64748b";
      for (let m = 0; m <= Math.floor(rw + 1e-6); m++) {
        const x = wx(m);
        ctx.beginPath();
        ctx.moveTo(x, oy);
        ctx.lineTo(x, oy + drawH);
        ctx.stroke();
        ctx.fillText(`${m}m`, x + 2, oy + 11);
      }
      for (let m = 0; m <= Math.floor(rh + 1e-6); m++) {
        const y = wy(m);
        ctx.beginPath();
        ctx.moveTo(ox, y);
        ctx.lineTo(ox + drawW, y);
        ctx.stroke();
        if (m > 0) ctx.fillText(`${m}m`, ox + 3, y - 3);
      }
    }

    // Obstáculos (máquinas/pilares)
    (wh.obstacles || []).forEach((obs) => {
      const rx = wx(obs.x);
      const ry = wy(obs.y);
      const rW = obs.w * scale;
      const rH = obs.h * scale;
      ctx.fillStyle = "rgba(30, 41, 59, 0.85)";
      ctx.fillRect(rx, ry, rW, rH);
      ctx.strokeStyle = "#64748b";
      ctx.lineWidth = 1.5;
      ctx.strokeRect(rx, ry, rW, rH);
      if (obs.name && rW > 26 && rH > 14) {
        ctx.fillStyle = "#cbd5e1";
        ctx.font = "bold 11px sans-serif";
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(obs.name, rx + rW / 2, ry + rH / 2);
      }
    });

    // Paredes internas
    ctx.strokeStyle = "#cbd5e1";
    ctx.lineWidth = 4;
    ctx.lineCap = "round";
    (wh.walls || []).forEach((wall) => {
      if (!Array.isArray(wall) || wall.length < 4) return;
      ctx.beginPath();
      ctx.moveTo(wx(wall[0]), wy(wall[1]));
      ctx.lineTo(wx(wall[2]), wy(wall[3]));
      ctx.stroke();
    });

    // Borda externa do galpão
    ctx.strokeStyle = "#334155";
    ctx.lineWidth = 2;
    ctx.strokeRect(ox, oy, drawW, drawH);

    // Feixes DoA de cada nó online
    const showRays = $("chkRays").checked;
    const rayLen = Math.hypot(rw, rh);
    nodes.forEach((n, idx) => {
      const color = nodeColorForIndex(idx, n.node_id);
      const nx = wx(n.x);
      const ny = wy(n.y);

      // Campo de visão / orientação do nó
      const dirRad = ((n.direction - 90) * Math.PI) / 180;
      const isFrontOnly = n.mode === "180" || n.mount === "vertical";
      ctx.save();
      ctx.beginPath();
      if (isFrontOnly) {
        ctx.moveTo(nx, ny);
        ctx.arc(nx, ny, 24, dirRad - Math.PI / 2, dirRad + Math.PI / 2);
        ctx.closePath();
      } else {
        ctx.arc(nx, ny, 22, 0, Math.PI * 2);
      }
      ctx.fillStyle = n.online ? "rgba(0, 229, 255, 0.08)" : "rgba(71, 85, 105, 0.08)";
      ctx.fill();
      ctx.strokeStyle = n.online ? color : "#475569";
      ctx.lineWidth = 1.2;
      ctx.stroke();

      // Barra indicando PCB montada em pé (Vertical)
      if (n.mount === "vertical") {
        const pxVec = -Math.sin(dirRad);
        const pyVec = Math.cos(dirRad);
        ctx.beginPath();
        ctx.moveTo(nx - 11 * pxVec, ny - 11 * pyVec);
        ctx.lineTo(nx + 11 * pxVec, ny + 11 * pyVec);
        ctx.strokeStyle = n.online ? "#f8fafc" : "#64748b";
        ctx.lineWidth = 2.6;
        ctx.stroke();
      }
      ctx.restore();

      // Raio DoA Mundo (0° = cima / -Y, +90° = direita / +X); bloqueia raios traseiros em modo 180°/Vertical
      if (showRays && n.online && n.active && (!isFrontOnly || Math.abs(n.local_angle_deg || 0) <= 95)) {
        const wRad = ((n.world_angle_deg - 90) * Math.PI) / 180;
        const ex = wx(n.x + rayLen * Math.cos(wRad));
        const ey = wy(n.y + rayLen * Math.sin(wRad));
        ctx.save();
        ctx.beginPath();
        ctx.rect(ox, oy, drawW, drawH);
        ctx.clip();
        ctx.strokeStyle = color;
        ctx.lineWidth = 2.2;
        ctx.setLineDash([7, 4]);
        ctx.beginPath();
        ctx.moveTo(nx, ny);
        ctx.lineTo(ex, ey);
        ctx.stroke();
        ctx.restore();
      }

      // Marcador físico do nó
      ctx.beginPath();
      ctx.arc(nx, ny, n.node_id === selectedNodeId ? 9 : 7, 0, Math.PI * 2);
      ctx.fillStyle = n.online ? color : "#475569";
      ctx.fill();
      ctx.strokeStyle = n.node_id === selectedNodeId ? "#ffffff" : "#0b111c";
      ctx.lineWidth = 2;
      ctx.stroke();

      // Etiqueta do nó
      ctx.font = "bold 11px sans-serif";
      ctx.textAlign = "center";
      ctx.textBaseline = "bottom";
      ctx.fillStyle = "#f8fafc";
      const lbl = n.online ? `${n.node_id} (${n.spl_db.toFixed(1)} dB)` : `${n.node_id} (OFF)`;
      ctx.fillText(lbl, nx, ny - 12);
    });

    // Fonte Virtual do Simulador 2D (se ativo)
    const srcCfg = latestTelemetry && latestTelemetry.source_config;
    if (srcCfg && srcCfg.kind === "simulator") {
      const sx = wx(srcCfg.sim_source_x);
      const sy = wy(srcCfg.sim_source_y);
      ctx.save();
      ctx.strokeStyle = "#d580ff";
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.arc(sx, sy, 9, 0, Math.PI * 2);
      ctx.moveTo(sx - 14, sy);
      ctx.lineTo(sx + 14, sy);
      ctx.moveTo(sx, sy - 14);
      ctx.lineTo(sx, sy + 14);
      ctx.stroke();
      ctx.font = "bold 10px monospace";
      ctx.fillStyle = "#e8b4ff";
      ctx.textAlign = "left";
      ctx.textBaseline = "top";
      ctx.fillText(`Alvo Sim (${srcCfg.sim_source_x.toFixed(2)}m, ${srcCfg.sim_source_y.toFixed(2)}m)`, sx + 10, sy + 8);
      ctx.restore();
    }

    // Fontes Trianguladas Multi-Nó
    const tri = (latestTelemetry && latestTelemetry.triangulated_sources) || [];
    if ($("chkTriangulation").checked) {
      const pulse = 10 + 4 * Math.sin(performance.now() * 0.006);
      tri.forEach((src) => {
        const tx = wx(src.x);
        const ty = wy(src.y);
        ctx.save();
        ctx.beginPath();
        ctx.arc(tx, ty, pulse, 0, Math.PI * 2);
        ctx.strokeStyle = "rgba(255, 59, 92, 0.85)";
        ctx.lineWidth = 2;
        ctx.stroke();

        ctx.beginPath();
        ctx.arc(tx, ty, 5.5, 0, Math.PI * 2);
        ctx.fillStyle = "#ff3b5c";
        ctx.fill();
        ctx.strokeStyle = "#ffffff";
        ctx.lineWidth = 1.5;
        ctx.stroke();

        ctx.font = "bold 11px monospace";
        ctx.fillStyle = "#fff";
        ctx.textAlign = "left";
        ctx.textBaseline = "bottom";
        ctx.fillText(`📍 ${src.label} (${src.x.toFixed(2)}m, ${src.y.toFixed(2)}m)`, tx + 10, ty - 6);
        ctx.restore();
      });
    }
  }

  // ==================== DESENHO: RADAR POLAR SRP-PHAT + CALOR ====================
  function drawRadar() {
    if (activeTab !== "engineering") return;
    const { ctx, w, h, dpr } = resizeCanvas($("radarCanvas"));
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const cx = w / 2;
    const cy = h / 2;
    const radius = Math.max(20, Math.min(cx, cy) - 26);

    if ($("visHeatmap").checked) {
      const energyArr = getActiveEnergyDbArray();
      if (energyArr && energyArr.length === HEAT_BINS) {
        const stepDeg = 360 / HEAT_BINS;
        const innerR = radius * 0.14;
        const outerR = radius * 0.96;
        const spanDb = HEAT_MAX_DBFS - HEAT_MIN_DBFS;
        ctx.save();
        for (let i = 0; i < HEAT_BINS; i++) {
          const db = energyArr[i];
          const norm = Math.max(0, Math.min(1, (db - HEAT_MIN_DBFS) / spanDb));
          const rad0 = ((-180 + i * stepDeg - 90) * Math.PI) / 180;
          const rad1 = ((-180 + (i + 1) * stepDeg - 90) * Math.PI) / 180 + 0.004;
          const alpha = 0.2 + 0.58 * Math.pow(norm, 0.85);
          ctx.beginPath();
          ctx.arc(cx, cy, outerR, rad0, rad1);
          ctx.arc(cx, cy, innerR, rad1, rad0, true);
          ctx.closePath();
          ctx.fillStyle = thermalRgba(norm, alpha);
          ctx.fill();
          if (radarHoverSector && radarHoverSector.idx === i) {
            ctx.strokeStyle = "rgba(255,255,255,0.75)";
            ctx.lineWidth = 1.4;
            ctx.stroke();
          }
        }
        ctx.restore();
      }
    }

    ctx.strokeStyle = "#1c2536";
    ctx.lineWidth = 1;
    [0.25, 0.5, 0.75, 1.0].forEach((f) => {
      ctx.beginPath();
      ctx.arc(cx, cy, radius * f, 0, Math.PI * 2);
      ctx.stroke();
    });

    ctx.beginPath();
    ctx.moveTo(cx - radius, cy);
    ctx.lineTo(cx + radius, cy);
    ctx.moveTo(cx, cy - radius);
    ctx.lineTo(cx, cy + radius);
    ctx.stroke();

    // Sombreia metade traseira do radar quando o nó selecionado opera em 180° ou montagem Vertical
    const selTd = latestTelemetry && latestTelemetry.tdoa;
    if (selTd && (selTd.sector_180 || selTd.mount === "vertical")) {
      ctx.save();
      ctx.beginPath();
      ctx.moveTo(cx, cy);
      ctx.arc(cx, cy, radius, 0, Math.PI, false);
      ctx.closePath();
      ctx.fillStyle = "rgba(8, 12, 20, 0.55)";
      ctx.fill();
      ctx.font = "10px monospace";
      ctx.fillStyle = "rgba(148, 163, 184, 0.7)";
      ctx.textAlign = "center";
      ctx.fillText("Zona ignorada (180° frontal)", cx, cy + radius * 0.62);
      ctx.restore();
    }

    ctx.font = "bold 11px sans-serif";
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillStyle = "#00e5ff";
    ctx.fillText("Frente (0°)", cx, cy - radius - 12);
    ctx.fillStyle = "#8b96a8";
    ctx.fillText("+90°", cx + radius + 16, cy);
    ctx.fillText("180°", cx, cy + radius + 12);
    ctx.fillText("-90°", cx - radius - 16, cy);

    if (
      $("visSrpMap").checked &&
      latestTelemetry &&
      latestTelemetry.tdoa &&
      Array.isArray(latestTelemetry.tdoa.srp_polar) &&
      latestTelemetry.tdoa.srp_polar.length > 4
    ) {
      const polar = latestTelemetry.tdoa.srp_polar;
      const n = polar.length;
      const stepDeg = 360 / n;
      ctx.save();
      ctx.beginPath();
      for (let i = 0; i < n; i++) {
        const deg = -180 + i * stepDeg + stepDeg * 0.5;
        const rad = ((deg - 90) * Math.PI) / 180;
        const val = Math.max(0, Math.min(1, polar[i] || 0));
        const r = radius * (0.06 + 0.9 * val);
        const x = cx + r * Math.cos(rad);
        const y = cy + r * Math.sin(rad);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.closePath();
      ctx.fillStyle = latestTelemetry.tdoa.active ? "rgba(0, 230, 118, 0.17)" : "rgba(0, 229, 255, 0.06)";
      ctx.fill();
      ctx.strokeStyle = latestTelemetry.tdoa.active ? "#00e676" : "#28485c";
      ctx.lineWidth = 1.5;
      ctx.stroke();
      ctx.restore();
    }

    const rPcb = radius * 0.52;
    // PCB rotacionada em 180°: M1 na base (180°), M2 no topo-esquerda (-60°), M3 no topo-direita (+60°)
    const pts = [
      { x: cx, y: cy + rPcb, c: "#00e5ff" },
      { x: cx + rPcb * Math.cos(((-60 - 90) * Math.PI) / 180), y: cy + rPcb * Math.sin(((-60 - 90) * Math.PI) / 180), c: "#ff9100" },
      { x: cx + rPcb * Math.cos(((60 - 90) * Math.PI) / 180), y: cy + rPcb * Math.sin(((60 - 90) * Math.PI) / 180), c: "#00e676" },
    ];
    ctx.beginPath();
    ctx.moveTo(pts[0].x, pts[0].y);
    ctx.lineTo(pts[1].x, pts[1].y);
    ctx.lineTo(pts[2].x, pts[2].y);
    ctx.closePath();
    ctx.fillStyle = "rgba(25, 34, 52, 0.55)";
    ctx.fill();
    ctx.strokeStyle = "#2e3c57";
    ctx.stroke();

    pts.forEach((p) => {
      ctx.beginPath();
      ctx.arc(p.x, p.y, 5, 0, Math.PI * 2);
      ctx.fillStyle = p.c;
      ctx.fill();
      ctx.strokeStyle = "#fff";
      ctx.lineWidth = 1.2;
      ctx.stroke();
    });

    const nowMs = performance.now();
    for (let i = 0; i < angleTrail.length; i++) {
      const item = angleTrail[i];
      const age = (nowMs - item.t) / 2500;
      if (age > 1) continue;
      const rad = ((item.angle - 90) * Math.PI) / 180;
      ctx.beginPath();
      ctx.arc(cx + radius * 0.94 * Math.cos(rad), cy + radius * 0.94 * Math.sin(rad), 3.5, 0, Math.PI * 2);
      ctx.fillStyle = `rgba(0, 229, 255, ${(1 - age) * 0.5})`;
      ctx.fill();
    }

    if (!latestTelemetry) return;

    if (latestTelemetry.dsp_metrics) {
      const bfAng = latestTelemetry.dsp_metrics.active_beam_angle_deg || 0;
      const bfRad = ((bfAng - 90) * Math.PI) / 180;
      ctx.save();
      ctx.setLineDash([5, 4]);
      ctx.strokeStyle = "#d580ff";
      ctx.lineWidth = 1.8;
      ctx.beginPath();
      ctx.moveTo(cx, cy);
      ctx.lineTo(cx + radius * Math.cos(bfRad), cy + radius * Math.sin(bfRad));
      ctx.stroke();
      ctx.restore();
    }

    const td = latestTelemetry.tdoa;
    if (td) {
      const rad = ((td.angle_deg - 90) * Math.PI) / 180;
      const px = cx + radius * Math.cos(rad);
      const py = cy + radius * Math.sin(rad);
      ctx.strokeStyle = td.active ? "#00e5ff" : "#303d54";
      ctx.lineWidth = td.active ? 3 : 1.5;
      ctx.beginPath();
      ctx.moveTo(cx, cy);
      ctx.lineTo(px, py);
      ctx.stroke();
      if (td.active) {
        ctx.beginPath();
        ctx.arc(px, py, 6.5, 0, Math.PI * 2);
        ctx.fillStyle = "#00e5ff";
        ctx.fill();
        ctx.strokeStyle = "#fff";
        ctx.lineWidth = 2;
        ctx.stroke();
      }
    }
  }

  // ==================== DESENHO: OSCILOSCÓPIO & FFT ====================
  function drawOscilloscope() {
    if (activeTab !== "engineering") return;
    const wrap = $("wrapOsc");
    if (wrap.classList.contains("hidden")) return;
    const { ctx, w, h, dpr } = resizeCanvas($("oscCanvas"));
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    ctx.strokeStyle = "#182030";
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, h / 2);
    ctx.lineTo(w, h / 2);
    ctx.stroke();

    if (!latestTelemetry || !latestTelemetry.waveform) return;
    const wf = latestTelemetry.waveform;
    const zoom = Number($("scopeGain").value) || 1.0;
    const scaleY = (h / 2) * (zoom / 32768.0);
    const cy = h / 2;

    const channels = [
      { on: $("visM1").checked, data: wf.m1, color: "#00e5ff" },
      { on: $("visM2").checked, data: wf.m2, color: "#ff9100" },
      { on: $("visM3").checked, data: wf.m3, color: "#00e676" },
      { on: $("visProc").checked, data: wf.processed, color: "#d580ff" },
    ];
    channels.forEach((ch) => {
      if (!ch.on || !ch.data || ch.data.length < 2) return;
      const stepX = w / (ch.data.length - 1);
      ctx.beginPath();
      ctx.strokeStyle = ch.color;
      ctx.lineWidth = 1.7;
      for (let i = 0; i < ch.data.length; i++) {
        const x = i * stepX;
        const y = Math.max(2, Math.min(h - 2, cy - ch.data[i] * scaleY));
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.stroke();
    });
  }

  function drawSpectrum() {
    if (activeTab !== "engineering") return;
    const wrap = $("wrapFft");
    if (wrap.classList.contains("hidden")) return;
    const { ctx, w, h, dpr } = resizeCanvas($("fftCanvas"));
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const nyq = (latestTelemetry && latestTelemetry.nyquist_hz) || 16000;
    const minDb = -90;
    const maxDb = 0;
    const dbToY = (db) => ((maxDb - Math.max(minDb, Math.min(maxDb, db))) / (maxDb - minDb)) * (h - 20) + 6;

    ctx.font = "10px monospace";
    ctx.fillStyle = "#667387";
    [-20, -40, -60, -80].forEach((db) => {
      const y = dbToY(db);
      ctx.strokeStyle = "#161d2b";
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(w, y);
      ctx.stroke();
      ctx.fillText(`${db} dB`, 6, y - 3);
    });

    [1000, 2000, 4000, 8000, 12000].forEach((f) => {
      if (f >= nyq) return;
      const x = (f / nyq) * w;
      ctx.strokeStyle = "#151c29";
      ctx.beginPath();
      ctx.moveTo(x, 0);
      ctx.lineTo(x, h - 16);
      ctx.stroke();
      ctx.fillText(`${f / 1000}k`, x + 3, h - 4);
    });

    const bins = latestTelemetry && latestTelemetry.spectrum_db;
    if (bins && bins.length > 1) {
      const stepX = w / (bins.length - 1);
      ctx.beginPath();
      ctx.moveTo(0, h - 14);
      for (let i = 0; i < bins.length; i++) {
        ctx.lineTo(i * stepX, dbToY(bins[i]));
      }
      ctx.lineTo(w, h - 14);
      ctx.closePath();
      ctx.fillStyle = "rgba(213, 128, 255, 0.16)";
      ctx.fill();

      ctx.beginPath();
      for (let i = 0; i < bins.length; i++) {
        const x = i * stepX;
        const y = dbToY(bins[i]);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.strokeStyle = "#d580ff";
      ctx.lineWidth = 1.8;
      ctx.stroke();
    }

    const noiseBins = latestTelemetry && latestTelemetry.noise_spectrum_db;
    const noiseReady = latestTelemetry && latestTelemetry.dsp_metrics && latestTelemetry.dsp_metrics.noise_profile_ready;
    if ($("visNoiseSpec").checked && noiseReady && noiseBins && noiseBins.length > 1) {
      const stepX = w / (noiseBins.length - 1);
      ctx.save();
      ctx.beginPath();
      for (let i = 0; i < noiseBins.length; i++) {
        const x = i * stepX;
        const y = dbToY(noiseBins[i]);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.setLineDash([4, 3]);
      ctx.strokeStyle = "#ff9100";
      ctx.lineWidth = 1.5;
      ctx.stroke();
      ctx.restore();
    }
  }

  function renderLoop() {
    drawFloorplan();
    drawRadar();
    drawOscilloscope();
    drawSpectrum();
    requestAnimationFrame(renderLoop);
  }

  // ==================== MODAL DE RELATÓRIOS NR-15 (CANVAS NATIVO OFFLINE) ====================
  function openReportsModal() {
    $("reportsModal").classList.remove("hidden");
    loadReports(currentReportPeriod);
  }

  function closeReportsModal() {
    $("reportsModal").classList.add("hidden");
  }

  async function loadReports(period) {
    currentReportPeriod = period;
    document.querySelectorAll(".rep-period-btn").forEach((b) => {
      b.classList.toggle("active", b.dataset.period === period);
    });
    try {
      const res = await fetch(`/api/reports?period=${encodeURIComponent(period)}`);
      if (!res.ok) return;
      currentReportData = await res.json();
      renderReportsModal(currentReportData);
    } catch (_) {}
  }

  function renderReportsModal(rep) {
    const summary = rep.summary || [];
    const alerts = rep.alerts || [];
    const history = rep.history || [];

    if (summary.length) {
      const avgPower = summary.reduce((a, s) => a + Math.pow(10, Math.max(0, s.avg_leq) / 10), 0) / summary.length;
      const avgLeq = 10 * Math.log10(Math.max(1e-12, avgPower));
      const maxNodeLeq = summary.reduce((a, s) => Math.max(a, s.avg_leq), 0);
      const maxPeak = summary.reduce((a, s) => Math.max(a, s.max_peak), 0);
      const dose8h = avgLeq > 1 ? 100 * Math.pow(2, (avgLeq - 85) / 5) : 0;
      const expMin = avgLeq >= 80 ? Math.min(1440, 480 * Math.pow(2, (85 - avgLeq) / 5)) : null;
      $("repAvgLeq").textContent = `${avgLeq.toFixed(1)} dB(A)`;
      $("repMaxPeak").textContent = `${maxPeak.toFixed(1)} dB(A)`;
      $("repDose8h").textContent = `${dose8h.toFixed(dose8h >= 10 ? 0 : 1)}%`;
      $("repDose8h").className = dose8h >= 100 ? "nr15-critical" : dose8h >= 50 ? "nr15-warning" : "nr15-normal";
      $("repMaxExposure").textContent = formatExposureTime(expMin);
      $("repMaxExposure").className = avgLeq >= 85 ? "nr15-critical" : avgLeq >= 82 ? "nr15-warning" : "nr15-normal";
      const exceeded = dose8h >= 100 || maxNodeLeq >= 85 || maxPeak >= 115;
      const warning = !exceeded && (maxNodeLeq >= 82 || dose8h >= 50);
      $("repCompliance").textContent = exceeded ? "ACIMA NR-15" : warning ? "NÍVEL DE AÇÃO" : "CONFORME";
      $("repCompliance").className = exceeded ? "nr15-critical" : warning ? "nr15-warning" : "nr15-normal";
    } else {
      $("repAvgLeq").textContent = "— dB(A)";
      $("repMaxPeak").textContent = "— dB(A)";
      $("repDose8h").textContent = "—%";
      $("repDose8h").className = "";
      $("repMaxExposure").textContent = "—";
      $("repMaxExposure").className = "";
      $("repCompliance").textContent = "Sem registros";
      $("repCompliance").className = "";
    }
    $("repAlertCount").textContent = String(alerts.length);

    const aBody = $("repAlertsBody");
    aBody.innerHTML = alerts.length
      ? alerts.slice(0, 40).map((a) => `
          <tr>
            <td>${escapeHtml(a.time_label)}</td>
            <td>${escapeHtml(a.node_id)}</td>
            <td class="${a.type === "CRITICAL" ? "nr15-critical" : "nr15-warning"}">${escapeHtml(a.type)}</td>
            <td>${Number(a.spl_value).toFixed(1)} dB</td>
            <td>${escapeHtml(a.message)}</td>
          </tr>
        `).join("")
      : `<tr><td colspan="5" style="text-align:center;color:var(--muted);">Nenhum alerta NR-15 no período.</td></tr>`;

    const hBody = $("repHistoryBody");
    hBody.innerHTML = history.length
      ? history.slice(-50).reverse().map((h) => `
          <tr>
            <td>${escapeHtml(h.time_label)}</td>
            <td>${escapeHtml(h.node_id)}</td>
            <td>${Number(h.leq).toFixed(1)}</td>
            <td>${Number(h.peak).toFixed(1)}</td>
            <td>${h.events}</td>
          </tr>
        `).join("")
      : `<tr><td colspan="5" style="text-align:center;color:var(--muted);">Ainda sem agregações salvas (clique "Gravar Snapshot Agora" ou aguarde 60s).</td></tr>`;

    drawReportChart(history);
  }

  function drawReportChart(history) {
    const canvas = $("reportChart");
    if (!canvas) return;
    const { ctx, w, h, dpr } = resizeCanvas(canvas);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const padL = 44;
    const padR = 16;
    const padT = 18;
    const padB = 28;
    const pw = Math.max(20, w - padL - padR);
    const ph = Math.max(20, h - padT - padB);
    const minDb = 30;
    const maxDb = 120;
    const yOf = (db) => padT + ((maxDb - Math.max(minDb, Math.min(maxDb, db))) / (maxDb - minDb)) * ph;

    // Linhas de grade e referência NR-15
    ctx.font = "10px monospace";
    [40, 60, 82, 85, 100, 120].forEach((db) => {
      const y = yOf(db);
      ctx.save();
      ctx.strokeStyle = db === 85 ? "rgba(255,59,92,0.65)" : db === 82 ? "rgba(255,179,0,0.55)" : "#162032";
      if (db === 82 || db === 85) ctx.setLineDash([5, 4]);
      ctx.beginPath();
      ctx.moveTo(padL, y);
      ctx.lineTo(w - padR, y);
      ctx.stroke();
      ctx.restore();
      ctx.fillStyle = db === 85 ? "#ff6b81" : db === 82 ? "#ffb300" : "#64748b";
      ctx.fillText(`${db}`, 8, y + 3);
    });

    if (!history || !history.length) {
      ctx.fillStyle = "#8b9bb4";
      ctx.font = "13px sans-serif";
      ctx.textAlign = "center";
      ctx.fillText("Sem histórico gravado neste período.", w / 2, h / 2);
      return;
    }

    // Agrupa médias Leq e Pico máximo por rótulo temporal
    const map = new Map();
    history.forEach((r) => {
      const cur = map.get(r.time_label) || { leqs: [], peak: 0 };
      cur.leqs.push(Number(r.leq));
      cur.peak = Math.max(cur.peak, Number(r.peak));
      map.set(r.time_label, cur);
    });
    const pts = Array.from(map.entries()).map(([lbl, v]) => ({
      lbl,
      leq: v.leqs.reduce((a, b) => a + b, 0) / v.leqs.length,
      peak: v.peak,
    }));

    const stepX = pts.length > 1 ? pw / (pts.length - 1) : 0;

    // Linha Pico (laranja)
    ctx.beginPath();
    pts.forEach((p, i) => {
      const x = pts.length === 1 ? padL + pw / 2 : padL + i * stepX;
      const y = yOf(p.peak);
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    });
    ctx.strokeStyle = "#ff9100";
    ctx.lineWidth = 1.8;
    ctx.stroke();

    // Linha Leq Médio (ciano)
    ctx.beginPath();
    pts.forEach((p, i) => {
      const x = pts.length === 1 ? padL + pw / 2 : padL + i * stepX;
      const y = yOf(p.leq);
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    });
    ctx.strokeStyle = "#00e5ff";
    ctx.lineWidth = 2.4;
    ctx.stroke();

    // Pontos + Rótulos X espaçados
    const stride = Math.max(1, Math.ceil(pts.length / 7));
    ctx.fillStyle = "#8b9bb4";
    ctx.font = "10px monospace";
    ctx.textAlign = "center";
    pts.forEach((p, i) => {
      const x = pts.length === 1 ? padL + pw / 2 : padL + i * stepX;
      ctx.beginPath();
      ctx.arc(x, yOf(p.leq), 3, 0, Math.PI * 2);
      ctx.fillStyle = "#00e5ff";
      ctx.fill();
      if (i % stride === 0 || i === pts.length - 1) {
        ctx.fillStyle = "#8b9bb4";
        ctx.fillText(p.lbl, x, h - 10);
      }
    });
  }

  // ==================== INICIALIZAÇÃO & EVENTOS ====================
  async function loadInitialState() {
    try {
      const res = await fetch("/api/state");
      if (res.ok) {
        const st = await res.json();
        if (st.selected_node) selectedNodeId = st.selected_node;
        if (st.dsp_config) syncDspControls(st.dsp_config);
        if (st.source_config) syncSourceControls(st.source_config, st.serial_ports || []);
        updateAplayButton(!!st.aplay_available, !!st.aplay_enabled);
        updateRecordingUi(st.recording);
        renderRecordingsList(st.recordings || []);
        renderProfilesList(st.profiles || []);
      }
    } catch (_) {}
  }

  function bindEvents() {
    $("btnTabFloorplan").addEventListener("click", () => switchTab("floorplan"));
    $("btnTabEngineering").addEventListener("click", () => switchTab("engineering"));
    $("btnGoEngineering").addEventListener("click", () => switchTab("engineering"));

    $("engNodeSelect").addEventListener("change", (e) => selectNode(e.target.value));

    // Clique no mapa 2D posiciona fonte virtual se estiver no modo Simulador
    $("mapCanvas").addEventListener("click", (ev) => {
      const srcCfg = latestTelemetry && latestTelemetry.source_config;
      if (!srcCfg || srcCfg.kind !== "simulator") return;
      const rect = $("mapCanvas").getBoundingClientRect();
      const px = ev.clientX - rect.left;
      const py = ev.clientY - rect.top;
      const xm = (px - mapTransform.ox) / mapTransform.scale;
      const ym = (py - mapTransform.oy) / mapTransform.scale;
      if (xm < 0 || ym < 0 || xm > mapTransform.w || ym > mapTransform.h) return;
      $("simAutoOrbit").checked = false;
      $("simSourceX").value = xm.toFixed(2);
      $("simSourceY").value = ym.toFixed(2);
      sendSimParamsUpdate({ x: xm, y: ym, auto_orbit: false });
    });

    $("btnSimOrbit").addEventListener("click", () => {
      const next = !$("simAutoOrbit").checked;
      $("simAutoOrbit").checked = next;
      sendSimParamsUpdate({ auto_orbit: next });
    });

    $("btnSimFreeze").addEventListener("click", () => {
      mapFrozen = !mapFrozen;
      $("btnSimFreeze").textContent = mapFrozen ? "▶ Retomar Mapa" : "⏸ Pausar Mapa";
    });

    $("srcKind").addEventListener("change", updateSourceSubboxes);
    $("btnRefreshPorts").addEventListener("click", async () => {
      const res = await fetch("/api/state");
      if (res.ok) {
        const st = await res.json();
        populateSerialPorts(st.serial_ports || [], $("serialDevice").value);
      }
    });

    $("btnApplySource").addEventListener("click", () => {
      sendCommand({ cmd: "set_source", config: collectSourceConfig() });
    });

    $("simSnr").addEventListener("input", () => {
      $("simSnrLabel").textContent = `${Math.round(Number($("simSnr").value))} dB`;
      sendSimParamsUpdate();
    });
    ["simSignal", "simAutoOrbit", "simSourceX", "simSourceY"].forEach((id) => {
      $(id).addEventListener("change", () => sendSimParamsUpdate());
    });

    // Clique no radar trava beamformer
    $("radarCanvas").addEventListener("click", (ev) => {
      const rect = $("radarCanvas").getBoundingClientRect();
      const dx = ev.clientX - rect.left - rect.width / 2;
      const dy = ev.clientY - rect.top - rect.height / 2;
      let deg = (Math.atan2(dy, dx) * 180) / Math.PI + 90;
      if (deg > 180) deg -= 360;
      if (deg < -180) deg += 360;
      $("bfAuto").checked = false;
      $("bfAngle").value = Math.round(deg);
      onDspInput();
    });

    $("radarCanvas").addEventListener("mousemove", (ev) => {
      const rect = $("radarCanvas").getBoundingClientRect();
      const cx = rect.width / 2;
      const cy = rect.height / 2;
      const dx = ev.clientX - rect.left - cx;
      const dy = ev.clientY - rect.top - cy;
      const dist = Math.hypot(dx, dy);
      const radius = Math.max(20, Math.min(cx, cy) - 26);
      if (dist < radius * 0.14 || dist > radius) {
        radarHoverSector = null;
      } else {
        let deg = (Math.atan2(dy, dx) * 180) / Math.PI + 90;
        if (deg > 180) deg -= 360;
        if (deg < -180) deg += 360;
        const idx = Math.max(0, Math.min(HEAT_BINS - 1, Math.floor((deg + 180) / (360 / HEAT_BINS))));
        radarHoverSector = { idx, deg };
      }
      updateHeatReadout();
    });

    $("radarCanvas").addEventListener("mouseleave", () => {
      radarHoverSector = null;
      updateHeatReadout();
    });

    $("heatMode").addEventListener("change", updateHeatReadout);
    $("btnResetHeat").addEventListener("click", () => {
      accumEnergyDb.fill(-90);
      updateHeatReadout();
    });

    $("visOsc").addEventListener("change", () => $("wrapOsc").classList.toggle("hidden", !$("visOsc").checked));
    $("visFft").addEventListener("change", () => $("wrapFft").classList.toggle("hidden", !$("visFft").checked));

    // Controles DSP
    [
      "doaAlgo", "listenMode", "bfAuto", "bfAngle",
      "hpfEnabled", "hpfHz", "lpfEnabled", "lpfHz",
      "notchEnabled", "gateEnabled", "gateThresh",
      "agcEnabled", "agcTarget", "agcMaxGain",
      "masterGain", "limiterEnabled",
      "spectralEnabled", "spectralAdaptive", "spectralStrength", "spectralFloor",
      "dereverbEnabled", "dereverbStrength",
      "splOffsetDb",
    ].forEach((id) => {
      $(id).addEventListener("input", onDspInput);
      $(id).addEventListener("change", onDspInput);
    });

    $("btnResetDsp").addEventListener("click", () => {
      syncDspControls({
        doa_algorithm: "srp_phat",
        listen_mode: "beamformer",
        beamformer_auto: true,
        beamformer_angle_deg: 0,
        hpf_enabled: true,
        hpf_hz: 120,
        lpf_enabled: true,
        lpf_hz: 12000,
        notch_hum_enabled: true,
        spectral_enabled: false,
        spectral_adaptive: false,
        spectral_strength_pct: 75,
        spectral_floor_db: -22,
        dereverb_enabled: false,
        dereverb_strength_pct: 100,
        noise_gate_enabled: false,
        noise_gate_threshold_db: -48,
        agc_enabled: true,
        agc_target_db: -16,
        agc_max_gain_db: 18,
        master_gain_db: 0,
        limiter_enabled: true,
        spl_offset_db: 88,
      });
      onDspInput();
    });

    $("btnCaptureNoise").addEventListener("click", () => sendCommand({ cmd: "capture_noise_profile", duration_sec: 1.5 }));
    $("btnClearNoise").addEventListener("click", () => sendCommand({ cmd: "clear_noise_profile" }));

    $("btnBrowserAudio").addEventListener("click", toggleBrowserAudio);
    $("browserVol").addEventListener("input", updateBrowserVolume);
    $("btnAplay").addEventListener("click", () => sendCommand({ cmd: "set_aplay", enabled: !aplayEnabled }));
    $("btnRecord").addEventListener("click", () => sendCommand({ cmd: isRecording ? "stop_recording" : "start_recording" }));

    // Perfis JSON
    $("btnSaveProfile").addEventListener("click", saveCurrentProfile);
    $("btnExportProfile").addEventListener("click", exportCurrentProfile);
    $("btnImportProfile").addEventListener("click", () => $("profileImportFile").click());
    $("profileImportFile").addEventListener("change", async (ev) => {
      const f = ev.target.files && ev.target.files[0];
      if (f) await importProfileFile(f);
      ev.target.value = "";
    });

    // Modal Relatórios NR-15
    $("btnOpenReports").addEventListener("click", openReportsModal);
    $("btnBannerReports").addEventListener("click", openReportsModal);
    $("btnCloseReports").addEventListener("click", closeReportsModal);
    $("reportsModal").addEventListener("click", (e) => {
      if (e.target === $("reportsModal")) closeReportsModal();
    });
    document.querySelectorAll(".rep-period-btn").forEach((btn) => {
      btn.addEventListener("click", () => loadReports(btn.dataset.period));
    });
    $("btnFlushReportsNow").addEventListener("click", () => {
      sendCommand({ cmd: "flush_reports" });
      setTimeout(() => loadReports(currentReportPeriod), 300);
    });
    $("btnExportCsv").addEventListener("click", () => {
      window.location.href = `/api/reports/csv?period=${encodeURIComponent(currentReportPeriod)}`;
    });
    $("btnPrintReport").addEventListener("click", () => window.print());

    // Controle Remoto ESP32 & P2P
    const getSelectedNodeObj = () => {
      const nodes = (latestTelemetry && latestTelemetry.nodes) || [];
      return nodes.find((x) => x.node_id === selectedNodeId) || nodes[0] || null;
    };
    const sendRemoteControl = async (action, value = 0, forceTarget = null) => {
      const targetMode = $("remTarget") ? $("remTarget").value : "selected";
      const targetNode = forceTarget || (targetMode === "ALL" ? "ALL" : selectedNodeId);
      const payload = { cmd: "remote_control", target_node: targetNode, action, value };
      if (wsTelem && wsTelem.readyState === WebSocket.OPEN) {
        sendCommand(payload);
      } else {
        await fetch("/api/remote", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ target_node: targetNode, action, value }),
        });
      }
    };

    $("btnRemPause").addEventListener("click", () => {
      const cur = getSelectedNodeObj();
      const isPaused = !!(cur && cur.paused);
      const targetMode = $("remTarget").value;
      if (targetMode === "ALL") {
        sendRemoteControl("p2p_sync_pause", isPaused ? 0 : 1, "ALL");
      } else {
        sendRemoteControl(isPaused ? "resume" : "pause", 0);
      }
    });
    $("btnRemBlink").addEventListener("click", () => sendRemoteControl("blink", 30));
    $("btnRemP2pBlink").addEventListener("click", () => sendRemoteControl("p2p_sync_blink", 30, "ALL"));
    $("btnRemCodec").addEventListener("click", () => {
      const cur = getSelectedNodeObj();
      const nextUseAdpcm = cur && cur.codec_mode === "DET5" ? 0 : 1;
      sendRemoteControl("set_codec", nextUseAdpcm);
    });
    $("btnRemGainDown").addEventListener("click", () => {
      const cur = getSelectedNodeObj();
      const nextGain = Math.max(-6, Math.min(18, Number((cur && cur.gain_db) || 0) - 3));
      sendRemoteControl("set_gain", nextGain);
    });
    $("btnRemGainUp").addEventListener("click", () => {
      const cur = getSelectedNodeObj();
      const nextGain = Math.max(-6, Math.min(18, Number((cur && cur.gain_db) || 0) + 3));
      sendRemoteControl("set_gain", nextGain);
    });
    $("btnRemReelect").addEventListener("click", () => sendRemoteControl("reelect", 0));
    $("btnRemReboot").addEventListener("click", () => {
      const tgt = $("remTarget").value === "ALL" ? "TODOS os ESP32s" : selectedNodeId;
      if (window.confirm(`Reiniciar remotamente ${tgt}?`)) {
        sendRemoteControl("reboot", 0);
      }
    });
    $("mqttExternalInput").addEventListener("input", () => {
      $("mqttExternalInput").dataset.touched = "1";
    });
    $("btnMqttExternal").addEventListener("click", async () => {
      const addr = $("mqttExternalInput").value.trim();
      sendCommand({ cmd: "set_mqtt_external", addr });
    });
  }

  document.addEventListener("DOMContentLoaded", async () => {
    bindEvents();
    refreshDspLabels();
    await loadInitialState();
    connectTelemetryWs();
    requestAnimationFrame(renderLoop);
  });
})();

