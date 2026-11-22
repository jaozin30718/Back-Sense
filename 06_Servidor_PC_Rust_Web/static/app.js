(() => {
  "use strict";

  const $ = (id) => document.getElementById(id);

  // Estado local da UI
  let wsTelem = null;
  let wsAudio = null;
  let audioCtx = null;
  let audioGain = null;
  let browserAudioEnabled = false;
  let nextPlayTime = 0;

  let aplayEnabled = false;
  let aplayAvailable = true;
  let isRecording = false;
  let prevRecording = false;
  let frozen = false;
  let initialSynced = false;
  let latestTelemetry = null;
  const angleTrail = [];
  const HEAT_BINS = 72;
  const HEAT_MIN_DBFS = -80;
  const HEAT_MAX_DBFS = -5;
  let heatAccumDb = new Float32Array(HEAT_BINS).fill(-90);
  let radarHoverSector = null;

  // ==================== INICIALIZAÇÃO ====================
  async function init() {
    bindEvents();
    try {
      const res = await fetch("/api/state");
      if (res.ok) {
        const st = await res.json();
        syncSourceControls(st.source_config, st.serial_ports);
        syncDspControls(st.dsp_config);
        updateAplayButton(st.aplay_available, st.aplay_enabled);
        renderRecordingsList(st.recordings || []);
        renderProfilesList(st.profiles || []);
        initialSynced = true;
      }
    } catch (e) {
      console.warn("Falha ao buscar /api/state inicial:", e);
    }
    connectTelemetryWs();
    requestAnimationFrame(renderLoop);
  }

  // ==================== CONEXÃO WEBSOCKET TELEMETRIA ====================
  function connectTelemetryWs() {
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    wsTelem = new WebSocket(`${proto}//${location.host}/ws/telemetry`);

    wsTelem.onmessage = (ev) => {
      try {
        const data = JSON.parse(ev.data);
        if (!initialSynced) {
          syncSourceControls(data.source_config, data.serial_ports);
          syncDspControls(data.dsp_config);
          initialSynced = true;
        }
        updateSerialDatalist(data.serial_ports || []);
        updateAplayButton(data.aplay_available, data.aplay_enabled);
        updateRecordingUi(data.recording);

        if (!frozen) {
          latestTelemetry = data;
          if (
            data.tdoa &&
            Array.isArray(data.tdoa.srp_energy_db) &&
            data.tdoa.srp_energy_db.length === HEAT_BINS
          ) {
            const srcDb = data.tdoa.srp_energy_db;
            for (let i = 0; i < HEAT_BINS; i++) {
              const v = Number.isFinite(srcDb[i]) ? srcDb[i] : -90;
              // Retenção de pico com decaimento lento (~3 dB/s a 20 Hz)
              heatAccumDb[i] = Math.max(v, heatAccumDb[i] - 0.15);
            }
          }
          if (data.tdoa && data.tdoa.active) {
            angleTrail.push({
              angle: data.tdoa.angle_deg,
              conf: data.tdoa.confidence,
              t: performance.now(),
            });
            if (angleTrail.length > 28) angleTrail.shift();
          }
          updateTextTelemetry(data);
        }
      } catch (e) {
        console.error("Erro ao processar telemetria:", e);
      }
    };

    wsTelem.onclose = () => {
      $("connBadge").className = "badge badge-err";
      $("connBadge").textContent = "● DESCONECTADO";
      setTimeout(connectTelemetryWs, 1500);
    };
  }

  function sendCommand(payload) {
    if (wsTelem && wsTelem.readyState === WebSocket.OPEN) {
      wsTelem.send(JSON.stringify(payload));
    }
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
      if (!(buf instanceof ArrayBuffer) || buf.byteLength < 14) return;
      const view = new DataView(buf);
      // Magic "AUD0"
      if (
        view.getUint8(0) !== 65 ||
        view.getUint8(1) !== 85 ||
        view.getUint8(2) !== 68 ||
        view.getUint8(3) !== 48
      ) {
        return;
      }
      const channels = Math.max(1, Math.min(2, view.getUint8(4)));
      const sr = view.getUint32(8, true);
      const totalSamples = (buf.byteLength - 12) / 2;
      const frames = Math.floor(totalSamples / channels);
      if (frames <= 0 || sr < 8000) return;

      const audioBuf = audioCtx.createBuffer(channels, frames, sr);
      if (channels === 1) {
        const ch0 = audioBuf.getChannelData(0);
        for (let i = 0; i < frames; i++) {
          ch0[i] = view.getInt16(12 + i * 2, true) / 32768.0;
        }
      } else {
        const ch0 = audioBuf.getChannelData(0);
        const ch1 = audioBuf.getChannelData(1);
        for (let i = 0; i < frames; i++) {
          ch0[i] = view.getInt16(12 + (i * 2) * 2, true) / 32768.0;
          ch1[i] = view.getInt16(12 + (i * 2 + 1) * 2, true) / 32768.0;
        }
      }

      const now = audioCtx.currentTime;
      if (nextPlayTime < now + 0.02 || nextPlayTime > now + 0.50) {
        // Re-alinha jitter buffer para ~160 ms à frente do relógio de áudio
        nextPlayTime = now + 0.16;
      }

      const src = audioCtx.createBufferSource();
      src.buffer = audioBuf;
      src.connect(audioGain);
      src.start(nextPlayTime);
      nextPlayTime += audioBuf.duration;
    };

    wsAudio.onclose = () => {
      if (browserAudioEnabled) {
        stopBrowserAudio();
      }
    };

    browserAudioEnabled = true;
    const btn = $("btnBrowserAudio");
    btn.textContent = "LIGADO";
    btn.classList.add("on");
  }

  function stopBrowserAudio() {
    browserAudioEnabled = false;
    if (wsAudio) {
      try {
        wsAudio.close();
      } catch (_) {}
      wsAudio = null;
    }
    if (audioCtx && audioCtx.state === "running") {
      audioCtx.suspend().catch(() => {});
    }
    nextPlayTime = 0;
    const btn = $("btnBrowserAudio");
    btn.textContent = "DESLIGADO";
    btn.classList.remove("on");
  }

  function updateBrowserVolume() {
    const pct = Number($("browserVol").value);
    $("browserVolVal").textContent = `${pct}%`;
    if (audioGain && audioCtx) {
      audioGain.gain.setValueAtTime(pct / 100.0, audioCtx.currentTime);
    }
  }

  // ==================== CONTROLES E SINCRONIA ====================
  function bindEvents() {
    $("srcKind").addEventListener("change", updateSourceFieldVisibility);
    $("btnApplySource").addEventListener("click", applySourceConfig);

    // Simulador live
    ["simAngle", "simAutoRotate", "simSignal", "simSnr"].forEach((id) => {
      $(id).addEventListener("input", sendSimParams);
      $(id).addEventListener("change", sendSimParams);
    });

    // Áudio dual Liga/Desliga
    $("btnBrowserAudio").addEventListener("click", toggleBrowserAudio);
    $("browserVol").addEventListener("input", updateBrowserVolume);
    $("btnAplay").addEventListener("click", () => {
      sendCommand({ cmd: "set_aplay", enabled: !aplayEnabled });
    });

    // Gravação WAV
    $("btnRecord").addEventListener("click", () => {
      sendCommand({ cmd: isRecording ? "stop_recording" : "start_recording" });
    });

    // Controles DSP
    const dspIds = [
      "doaAlgo",
      "listenMode",
      "bfAuto",
      "bfAngle",
      "hpfEnabled",
      "hpfHz",
      "lpfEnabled",
      "lpfHz",
      "gateEnabled",
      "gateThresh",
      "agcEnabled",
      "agcTarget",
      "agcMaxGain",
      "masterGain",
      "notchEnabled",
      "limiterEnabled",
      "spectralEnabled",
      "spectralAdaptive",
      "spectralStrength",
      "spectralFloor",
      "splOffsetDb",
    ];
    dspIds.forEach((id) => {
      $(id).addEventListener("input", onDspInput);
      $(id).addEventListener("change", onDspInput);
    });

    $("heatMode").addEventListener("change", () => {
      const isAccum = $("heatMode").value === "accum";
      $("btnResetHeat").classList.toggle("hidden", !isAccum);
      updateHeatReadout();
    });

    $("btnResetHeat").addEventListener("click", () => {
      heatAccumDb.fill(-90);
      updateHeatReadout();
    });

    $("btnCaptureNoise").addEventListener("click", () => {
      sendCommand({ cmd: "capture_noise_profile", duration_sec: 1.5 });
    });

    $("btnClearNoise").addEventListener("click", () => {
      sendCommand({ cmd: "clear_noise_profile" });
    });

    $("btnResetDsp").addEventListener("click", () => {
      const defaults = {
        doa_algorithm: "srp_phat",
        listen_mode: "beamformer",
        beamformer_auto: true,
        beamformer_angle_deg: 0,
        hpf_enabled: true,
        hpf_hz: 120,
        lpf_enabled: true,
        lpf_hz: 12000,
        notch_hum_enabled: true,
        noise_gate_enabled: false,
        noise_gate_threshold_db: -48,
        agc_enabled: true,
        agc_target_db: -16,
        agc_max_gain_db: 18,
        master_gain_db: 0,
        limiter_enabled: true,
        spectral_enabled: false,
        spectral_adaptive: false,
        spectral_strength_pct: 75,
        spectral_floor_db: -22,
        spl_offset_db: 0,
      };
      syncDspControls(defaults);
      sendCommand({ cmd: "set_dsp", config: defaults });
    });

    // Perfis de áudio (Salvar / Exportar / Importar JSON)
    $("btnSaveProfile").addEventListener("click", saveCurrentProfile);
    $("profileNameInput").addEventListener("keydown", (ev) => {
      if (ev.key === "Enter") saveCurrentProfile();
    });
    $("btnExportProfile").addEventListener("click", exportCurrentProfile);
    $("btnImportProfile").addEventListener("click", () => $("profileImportFile").click());
    $("profileImportFile").addEventListener("change", (ev) => {
      const file = ev.target.files && ev.target.files[0];
      if (file) importProfileFile(file);
      ev.target.value = "";
    });

    // View mode (Osciloscópio / FFT / Ambos)
    document.querySelectorAll("#viewModeGroup .seg-btn").forEach((btn) => {
      btn.addEventListener("click", () => {
        document.querySelectorAll("#viewModeGroup .seg-btn").forEach((b) => b.classList.remove("active"));
        btn.classList.add("active");
        const mode = btn.dataset.view;
        $("wrapOsc").classList.toggle("hidden", mode === "fft");
        $("wrapFft").classList.toggle("hidden", mode === "osc");
      });
    });

    $("btnFreeze").addEventListener("click", () => {
      frozen = !frozen;
      $("btnFreeze").classList.toggle("active", frozen);
      $("btnFreeze").textContent = frozen ? "▶ Retomar" : "⏸ Pausar";
    });

    // Clique no Radar para travar direção manual do Beamformer
    $("radarCanvas").addEventListener("click", (ev) => {
      const rect = $("radarCanvas").getBoundingClientRect();
      const cx = rect.width / 2;
      const cy = rect.height / 2;
      const dx = ev.clientX - rect.left - cx;
      const dy = ev.clientY - rect.top - cy;
      let deg = (Math.atan2(dx, -dy) * 180) / Math.PI;
      deg = Math.round(deg);
      $("bfAuto").checked = false;
      $("bfAngle").value = deg;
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
      if (dist >= radius * 0.12 && dist <= radius) {
        const deg = (Math.atan2(dx, -dy) * 180) / Math.PI;
        const idx = Math.max(0, Math.min(HEAT_BINS - 1, Math.floor((deg + 180) / 5)));
        radarHoverSector = { idx, deg };
      } else {
        radarHoverSector = null;
      }
      updateHeatReadout();
    });

    $("radarCanvas").addEventListener("mouseleave", () => {
      radarHoverSector = null;
      updateHeatReadout();
    });
  }

  function updateSourceFieldVisibility() {
    const kind = $("srcKind").value;
    $("wrapUdpPort").classList.toggle("hidden", kind !== "udp");
    $("wrapSerialPort").classList.toggle("hidden", kind !== "serial");
    $("simBar").classList.toggle("hidden", kind !== "simulator");
  }

  function updateSerialDatalist(ports) {
    const dl = $("serialPortsList");
    const existing = Array.from(dl.options).map((o) => o.value);
    if (JSON.stringify(existing) === JSON.stringify(ports)) return;
    dl.innerHTML = "";
    ports.forEach((p) => {
      const opt = document.createElement("option");
      opt.value = p;
      dl.appendChild(opt);
    });
  }

  function syncSourceControls(cfg, ports) {
    if (!cfg) return;
    $("srcKind").value = cfg.kind || "udp";
    $("udpPort").value = cfg.udp_port || 5005;
    $("serialDevice").value = cfg.serial_device || "/dev/ttyACM0";
    $("simAngle").value = cfg.sim_angle_deg ?? 0;
    $("simAngleVal").textContent = `${Math.round(cfg.sim_angle_deg ?? 0)}°`;
    $("simAutoRotate").checked = !!cfg.sim_auto_rotate;
    $("simSignal").value = cfg.sim_signal || "voice";
    $("simSnr").value = cfg.sim_snr_db ?? 28;
    $("simSnrVal").textContent = `${Math.round(cfg.sim_snr_db ?? 28)} dB`;
    updateSerialDatalist(ports || []);
    updateSourceFieldVisibility();
  }

  function applySourceConfig() {
    const config = {
      kind: $("srcKind").value,
      udp_port: Number($("udpPort").value) || 5005,
      serial_device: $("serialDevice").value.trim() || "/dev/ttyACM0",
      serial_baud: 921600,
      sim_angle_deg: Number($("simAngle").value) || 0,
      sim_auto_rotate: $("simAutoRotate").checked,
      sim_signal: $("simSignal").value,
      sim_snr_db: Number($("simSnr").value) || 28,
    };
    sendCommand({ cmd: "set_source", config });
  }

  function sendSimParams() {
    const angle = Number($("simAngle").value);
    const snr = Number($("simSnr").value);
    $("simAngleVal").textContent = `${angle >= 0 ? "+" : ""}${angle}°`;
    $("simSnrVal").textContent = `${snr} dB`;
    sendCommand({
      cmd: "set_sim_params",
      angle_deg: angle,
      auto_rotate: $("simAutoRotate").checked,
      signal: $("simSignal").value,
      snr_db: snr,
    });
  }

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
    $("splOffsetDb").value = cfg.spl_offset_db ?? 0;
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
      spl_offset_db: getSplOffsetDb(),
    };
  }

  function onDspInput() {
    refreshDspLabels();
    sendCommand({ cmd: "set_dsp", config: collectDspConfigFromUi() });
  }

  function updateAplayButton(available, enabled) {
    aplayAvailable = available;
    aplayEnabled = enabled;
    const btn = $("btnAplay");
    if (!available) {
      btn.disabled = true;
      btn.textContent = "INDISPONÍVEL";
      btn.classList.remove("on");
      $("aplayHint").textContent = "'aplay' não encontrado no servidor Linux";
    } else {
      btn.disabled = false;
      btn.textContent = enabled ? "LIGADO" : "DESLIGADO";
      btn.classList.toggle("on", enabled);
      $("aplayHint").textContent = "Saída direta nas caixas de som do PC Linux";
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
      $("recTimer").textContent = `Gravando ${mm}:${ss}`;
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
      if (res.ok) {
        renderRecordingsList(await res.json());
      }
    } catch (_) {}
  }

  function renderRecordingsList(items) {
    const list = $("recList");
    if (!items || items.length === 0) {
      list.innerHTML = `<div class="rec-empty">Nenhuma gravação .WAV salva ainda.</div>`;
      return;
    }
    list.innerHTML = "";
    items.forEach((item) => {
      const kb = (item.size_bytes / 1024).toFixed(1);
      const row = document.createElement("div");
      row.className = "rec-item";
      row.innerHTML = `
        <span class="rec-item-name" title="${item.name}">${item.name} (${kb} KB)</span>
        <span class="rec-item-actions">
          <a class="rec-link" href="/api/recordings/${encodeURIComponent(item.name)}">Baixar</a>
          <button class="rec-del" data-del="${item.name}" title="Excluir">✕</button>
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
    const name = ($("profileNameInput").value || "").trim() || "Perfil Atual";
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
    if (!items || items.length === 0) {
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
        } else {
          setProfileStatus("Erro ao carregar perfil.");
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

  // ==================== ATUALIZAÇÃO DE TEXTOS E VU ====================
  function describeQuadrant(deg) {
    if (deg >= -22.5 && deg <= 22.5) return "Frente (0°)";
    if (deg > 22.5 && deg <= 67.5) return "Frente-Direita";
    if (deg > 67.5 && deg <= 112.5) return "Direita (+90°)";
    if (deg > 112.5 && deg <= 157.5) return "Trás-Direita";
    if (deg < -22.5 && deg >= -67.5) return "Frente-Esquerda";
    if (deg < -67.5 && deg >= -112.5) return "Esquerda (-90°)";
    if (deg < -112.5 && deg >= -157.5) return "Trás-Esquerda";
    return "Base / Atrás (180° M1)";
  }

  function updateTextTelemetry(data) {
    const net = data.network;
    const badge = $("connBadge");
    if (data.source_config && data.source_config.kind === "stopped") {
      badge.className = "badge badge-err";
      badge.textContent = "● PARADO";
    } else if (net.connected) {
      badge.className = "badge badge-ok";
      badge.textContent = "● CONECTADO";
    } else {
      badge.className = "badge badge-warn";
      badge.textContent = "● AGUARDANDO DADOS";
    }

    $("statPps").textContent = `${net.pps.toFixed(0)} pac/s`;
    $("statSr").textContent = `${net.sample_rate || 0} Hz`;
    $("statLoss").textContent = `${net.loss_pct.toFixed(2)}% (${net.packets_lost})`;
    $("statJitter").textContent = `${net.jitter_ms.toFixed(2)} ms`;
    $("statOrigin").textContent = net.source_ip || "—";

    // Se simulador estiver em auto-rotação, atualiza posição visual do slider
    if (
      data.source_config &&
      data.source_config.kind === "simulator" &&
      data.source_config.sim_auto_rotate
    ) {
      const sa = Math.round(data.source_config.sim_angle_deg);
      $("simAngle").value = sa;
      $("simAngleVal").textContent = `${sa >= 0 ? "+" : ""}${sa}°`;
    }

    // Mics
    const micKeys = ["M1", "M2", "M3"];
    data.mics.forEach((m, idx) => {
      const k = micKeys[idx];
      const frac = Math.min(100, Math.max(0, ((m.dbfs + 65) / 60) * 100));
      const pkFrac = Math.min(100, Math.max(0, (Math.abs(m.peak) / 32768) * 100));
      $(`vu${k}`).style.width = `${frac.toFixed(1)}%`;
      $(`pk${k}`).style.left = `${pkFrac.toFixed(1)}%`;
      $(`stats${k}`).textContent = `RMS: ${m.rms.toFixed(0)} | Pico: ${m.peak} | ${m.dbfs.toFixed(1)} dBFS`;
      const b = $(`badge${k}`);
      if (m.ok) {
        b.className = "badge badge-ok";
        b.textContent = "✓ OK CAPTANDO";
      } else {
        b.className = "badge badge-err";
        b.textContent = "⚠ MUDO";
      }
    });

    // Processado
    const dm = data.dsp_metrics;
    const pFrac = Math.min(100, Math.max(0, ((dm.dbfs + 65) / 60) * 100));
    const pPk = Math.min(100, Math.max(0, (Math.abs(dm.peak) / 32768) * 100));
    $("vuProc").style.width = `${pFrac.toFixed(1)}%`;
    $("pkProc").style.left = `${pPk.toFixed(1)}%`;
    $("statsProc").textContent = `RMS: ${dm.rms.toFixed(0)} | Pico: ${dm.peak} | ${dm.dbfs.toFixed(1)} dBFS`;
    $("procMeta").textContent = `Feixe: ${dm.active_beam_angle_deg >= 0 ? "+" : ""}${dm.active_beam_angle_deg.toFixed(1)}° | AGC: ${dm.agc_gain_db >= 0 ? "+" : ""}${dm.agc_gain_db.toFixed(1)} dB`;
    const gBadge = $("badgeGate");
    if (dm.gate_open) {
      gBadge.className = "badge badge-ok";
      gBadge.textContent = "GATE ABERTO";
    } else {
      gBadge.className = "badge badge-warn";
      gBadge.textContent = "GATE ATENUADO";
    }

    const nBadge = $("badgeNoiseProfile");
    const btnCap = $("btnCaptureNoise");
    if (dm.noise_capturing) {
      const pct = Math.round((dm.noise_capture_progress || 0) * 100);
      nBadge.className = "badge badge-warn";
      nBadge.textContent = `CAPTURANDO ${pct}%`;
      btnCap.disabled = true;
      btnCap.textContent = `Capturando (${pct}%)...`;
    } else {
      btnCap.disabled = false;
      btnCap.textContent = "Capturar Ruído (1.5s)";
      if (dm.noise_profile_ready) {
        const spOn = $("spectralEnabled").checked;
        const adOn = $("spectralAdaptive").checked;
        nBadge.className = spOn ? "badge badge-ok" : "badge badge-muted";
        nBadge.textContent = spOn
          ? (adOn ? "ATIVO (ADAPTATIVO)" : "ATIVO")
          : "PERFIL PRONTO";
      } else {
        nBadge.className = "badge badge-muted";
        nBadge.textContent = $("spectralAdaptive").checked ? "ADAPTANDO..." : "SEM PERFIL";
      }
    }

    // Radar texto
    const td = data.tdoa;
    const ang = td.angle_deg || 0;
    const confPct = Math.round((td.confidence || 0) * 100);
    $("radarAngle").textContent = `${ang >= 0 ? "+" : ""}${ang.toFixed(1)}°`;
    $("radarAngle").style.color = td.active ? "#00e5ff" : "#5c687a";
    $("radarDesc").textContent = td.active
      ? `Origem estimada: ${describeQuadrant(ang)}`
      : "Aguardando som acima do ruído de fundo...";
    $("confFill").style.width = `${confPct}%`;
    $("confText").textContent = `${confPct}%`;
    const srpContrastPct = Math.round((td.srp_contrast || 0) * 100);
    const floorRms = Math.round(td.adaptive_floor_rms || 0);
    const flags = [
      td.noise_weighted ? "SNR-SRP" : null,
      td.onset_detected ? "ONSET" : null,
    ].filter(Boolean).join(" • ");
    $("tdoaDeltas").textContent = `Δt12: ${td.t12_us.toFixed(0)} µs | Δt13: ${td.t13_us.toFixed(0)} µs | Δt23: ${td.t23_us.toFixed(0)} µs | Erro Δ: ${td.closure_err_us.toFixed(1)} µs | Contraste: ${srpContrastPct}% | VAD: ${floorRms} RMS${flags ? ` (${flags})` : ""}`;
    updateHeatReadout();
  }

  function getActiveEnergyDbArray() {
    if ($("heatMode").value === "accum") {
      return heatAccumDb;
    }
    if (
      latestTelemetry &&
      latestTelemetry.tdoa &&
      Array.isArray(latestTelemetry.tdoa.srp_energy_db) &&
      latestTelemetry.tdoa.srp_energy_db.length === HEAT_BINS
    ) {
      return latestTelemetry.tdoa.srp_energy_db;
    }
    return null;
  }

  function updateHeatLegendLabels() {
    const off = getSplOffsetDb();
    const unit = off > 0 ? "dB SPL" : "dBFS";
    const mid = (HEAT_MIN_DBFS + HEAT_MAX_DBFS) * 0.5;
    $("heatMinLabel").textContent = `${(HEAT_MIN_DBFS + off).toFixed(0)} ${unit}`;
    $("heatMidLabel").textContent = `${(mid + off).toFixed(1)} ${unit}`;
    $("heatMaxLabel").textContent = `${(HEAT_MAX_DBFS + off).toFixed(0)} ${unit}`;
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

  // Paleta térmica contínua compatível com a barra de legenda (.heat-gradient-track)
  function thermalRgba(norm, alpha) {
    const t = Math.max(0, Math.min(1, norm));
    const stops = [
      [0.00, 8, 20, 48],
      [0.20, 0, 102, 255],
      [0.40, 0, 229, 255],
      [0.60, 0, 230, 118],
      [0.76, 255, 235, 59],
      [0.90, 255, 145, 0],
      [1.00, 255, 23, 68],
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

  // ==================== RENDERIZAÇÃO CANVAS (60 FPS) ====================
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

  function renderLoop() {
    drawRadar();
    drawOscilloscope();
    drawSpectrum();
    requestAnimationFrame(renderLoop);
  }

  function drawRadar() {
    const { ctx, w, h, dpr } = resizeCanvas($("radarCanvas"));
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const cx = w / 2;
    const cy = h / 2;
    const radius = Math.max(20, Math.min(cx, cy) - 26);

    // Mapa de calor acústico 360° em dB (72 setores x 5°)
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
          const alpha = 0.20 + 0.58 * Math.pow(norm, 0.85);
          ctx.beginPath();
          ctx.arc(cx, cy, outerR, rad0, rad1);
          ctx.arc(cx, cy, innerR, rad1, rad0, true);
          ctx.closePath();
          ctx.fillStyle = thermalRgba(norm, alpha);
          ctx.fill();
          if (radarHoverSector && radarHoverSector.idx === i) {
            ctx.strokeStyle = "rgba(255, 255, 255, 0.72)";
            ctx.lineWidth = 1.4;
            ctx.stroke();
          }
        }
        ctx.restore();
      }
    }

    // Anéis e eixos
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

    // Rótulos cardeais
    ctx.font = "bold 11px sans-serif";
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillStyle = "#00e5ff";
    ctx.fillText("Frente (0°)", cx, cy - radius - 12);
    ctx.fillStyle = "#8b96a8";
    ctx.fillText("+90°", cx + radius + 16, cy);
    ctx.fillText("180°", cx, cy + radius + 12);
    ctx.fillText("-90°", cx - radius - 16, cy);

    // Mapa Polar de Energia SRP-PHAT (72 setores de 5°)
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
        const r = radius * (0.06 + 0.90 * val);
        const x = cx + r * Math.cos(rad);
        const y = cy + r * Math.sin(rad);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.closePath();
      ctx.fillStyle = latestTelemetry.tdoa.active
        ? "rgba(0, 230, 118, 0.17)"
        : "rgba(0, 229, 255, 0.06)";
      ctx.fill();
      ctx.strokeStyle = latestTelemetry.tdoa.active ? "#00e676" : "#28485c";
      ctx.lineWidth = 1.5;
      ctx.stroke();
      ctx.restore();
    }

    // Triângulo PCB M1, M2, M3 (rotacionado 180° para casar 0° = Frente real)
    const rPcb = radius * 0.52;
    const pts = [
      { x: cx, y: cy + rPcb, c: "#00e5ff", l: "M1" },
      {
        x: cx + rPcb * Math.cos(((-60 - 90) * Math.PI) / 180),
        y: cy + rPcb * Math.sin(((-60 - 90) * Math.PI) / 180),
        c: "#ff9100",
        l: "M2",
      },
      {
        x: cx + rPcb * Math.cos(((60 - 90) * Math.PI) / 180),
        y: cy + rPcb * Math.sin(((60 - 90) * Math.PI) / 180),
        c: "#00e676",
        l: "M3",
      },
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

    // Trilha de persistência das últimas detecções
    const nowMs = performance.now();
    for (let i = 0; i < angleTrail.length; i++) {
      const item = angleTrail[i];
      const age = (nowMs - item.t) / 2500;
      if (age > 1) continue;
      const rad = ((item.angle - 90) * Math.PI) / 180;
      const tx = cx + radius * 0.94 * Math.cos(rad);
      const ty = cy + radius * 0.94 * Math.sin(rad);
      ctx.beginPath();
      ctx.arc(tx, ty, 3.5, 0, Math.PI * 2);
      ctx.fillStyle = `rgba(0, 229, 255, ${(1 - age) * 0.5})`;
      ctx.fill();
    }

    if (!latestTelemetry) return;

    // Direção ativa do Beamformer (tracejado roxo)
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

    // Feixe TDOA estimado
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
        ctx.strokeStyle = "#ffffff";
        ctx.lineWidth = 2;
        ctx.stroke();
      }
    }
  }

  function drawOscilloscope() {
    const wrap = $("wrapOsc");
    if (wrap.classList.contains("hidden")) return;
    const { ctx, w, h, dpr } = resizeCanvas($("oscCanvas"));
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    // Grade horizontal
    ctx.strokeStyle = "#182030";
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, h / 2);
    ctx.lineTo(w, h / 2);
    ctx.stroke();

    ctx.setLineDash([3, 4]);
    ctx.strokeStyle = "#131926";
    ctx.beginPath();
    ctx.moveTo(0, h * 0.25);
    ctx.lineTo(w, h * 0.25);
    ctx.moveTo(0, h * 0.75);
    ctx.lineTo(w, h * 0.75);
    ctx.stroke();
    ctx.setLineDash([]);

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
      ctx.lineWidth = 1.8;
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
    const wrap = $("wrapFft");
    if (wrap.classList.contains("hidden")) return;
    const { ctx, w, h, dpr } = resizeCanvas($("fftCanvas"));
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const nyq = (latestTelemetry && latestTelemetry.nyquist_hz) || 16000;
    const minDb = -90;
    const maxDb = 0;
    const dbToY = (db) => ((maxDb - Math.max(minDb, Math.min(maxDb, db))) / (maxDb - minDb)) * (h - 20) + 6;

    // Linhas de grade dBFS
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

    // Marcadores de frequência
    const freqSteps = [1000, 2000, 4000, 8000, 12000];
    freqSteps.forEach((f) => {
      if (f >= nyq) return;
      const x = (f / nyq) * w;
      ctx.strokeStyle = "#151c29";
      ctx.beginPath();
      ctx.moveTo(x, 0);
      ctx.lineTo(x, h - 16);
      ctx.stroke();
      ctx.fillText(`${f / 1000}k`, x + 3, h - 4);
    });

    // Curva FFT
    const bins = latestTelemetry && latestTelemetry.spectrum_db;
    if (bins && bins.length > 1) {
      const stepX = w / (bins.length - 1);
      ctx.beginPath();
      ctx.moveTo(0, h - 14);
      for (let i = 0; i < bins.length; i++) {
        const x = i * stepX;
        const y = dbToY(bins[i]);
        ctx.lineTo(x, y);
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

    // Sobreposição do perfil espectral de ruído extraído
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
      ctx.setLineDash([5, 4]);
      ctx.strokeStyle = "#ffb300";
      ctx.lineWidth = 1.6;
      ctx.stroke();
      ctx.restore();
    }

    // Sobreposição visual dos cortes HPF e LPF ativos
    if ($("hpfEnabled").checked) {
      const xHpf = (Number($("hpfHz").value) / nyq) * w;
      ctx.save();
      ctx.setLineDash([4, 3]);
      ctx.strokeStyle = "#00e5ff";
      ctx.beginPath();
      ctx.moveTo(xHpf, 0);
      ctx.lineTo(xHpf, h);
      ctx.stroke();
      ctx.restore();
    }
    if ($("lpfEnabled").checked) {
      const xLpf = (Number($("lpfHz").value) / nyq) * w;
      ctx.save();
      ctx.setLineDash([4, 3]);
      ctx.strokeStyle = "#ff9100";
      ctx.beginPath();
      ctx.moveTo(xLpf, 0);
      ctx.lineTo(xLpf, h);
      ctx.stroke();
      ctx.restore();
    }
  }

  document.addEventListener("DOMContentLoaded", init);
})();

