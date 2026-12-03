(() => {
  "use strict";

  const $ = (id) => document.getElementById(id);
  const NODE_COLORS = ["#00e5ff", "#00e676", "#ff9100", "#d580ff", "#ffeb3b", "#ff5252"];

  let currentConfig = {
    warehouse: { width: 4.0, height: 3.0, source_z: 1.4, obstacles: [], walls: [] },
    nodes: {
      "Nó A": { x: 0.3, y: 0.3, z: 1.4, mount: "horizontal", mode: "360", direction: 0 },
      "Nó B": { x: 3.7, y: 2.7, z: 1.4, mount: "horizontal", mode: "360", direction: 0 },
    },
  };
  let undoStack = [];

  let activeTool = "select"; // "select" | "obstacle" | "wall"
  let scale = 100;
  let offsetX = 40;
  let offsetY = 40;

  let draggingNode = null;
  let isDrawing = false;
  let drawStart = null;
  let drawCurrent = null;

  function colorForNode(id, idx) {
    if (id === "Nó A") return "#00e5ff";
    if (id === "Nó B") return "#00e676";
    if (id === "Nó C") return "#ff9100";
    if (id === "Nó D") return "#d580ff";
    return NODE_COLORS[idx % NODE_COLORS.length];
  }

  function escapeHtml(s) {
    return String(s || "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function pushUndo() {
    undoStack.push(JSON.parse(JSON.stringify(currentConfig)));
    if (undoStack.length > 30) undoStack.shift();
  }

  function showNotification(text, isErr = false) {
    const el = $("notification");
    el.textContent = text;
    el.className = `toast-notif show${isErr ? " err" : ""}`;
    setTimeout(() => el.classList.remove("show"), 3200);
  }

  function snapVal(v) {
    if (!$("chk-snap").checked) return v;
    return Math.round(v * 10) / 10;
  }

  function worldToPx(x, y) {
    return { x: offsetX + x * scale, y: offsetY + y * scale };
  }

  function pxToWorld(px, py) {
    return { x: (px - offsetX) / scale, y: (py - offsetY) / scale };
  }

  function resizeCanvas() {
    const area = $("canvas-area");
    const canvas = $("roomCanvas");
    const wRoom = Math.max(1, Number(currentConfig.warehouse.width) || 4);
    const hRoom = Math.max(1, Number(currentConfig.warehouse.height) || 3);
    const maxW = Math.max(240, area.clientWidth - 70);
    const maxH = Math.max(200, area.clientHeight - 70);
    scale = Math.max(6, Math.min(maxW / wRoom, maxH / hRoom, 240));
    offsetX = 35;
    offsetY = 35;
    canvas.width = Math.round(wRoom * scale + offsetX * 2);
    canvas.height = Math.round(hRoom * scale + offsetY * 2);
  }

  function updateUI() {
    const wh = currentConfig.warehouse;
    if (wh.source_z === undefined) wh.source_z = 1.4;
    $("room-width").value = wh.width;
    $("room-height").value = wh.height;
    $("room-source-z").value = Number(wh.source_z).toFixed(2);

    const nodesBox = $("nodes-coords-list");
    nodesBox.innerHTML = "";
    const entries = Object.entries(currentConfig.nodes);
    entries.forEach(([nid, pos], idx) => {
      const col = colorForNode(nid, idx);
      if (!pos.mode) pos.mode = "360";
      if (!pos.mount) pos.mount = "horizontal";
      if (pos.z === undefined) pos.z = 1.4;
      if (pos.direction === undefined) pos.direction = 0;

      const card = document.createElement("div");
      card.className = "node-cfg-card";
      card.style.borderLeftColor = col;
      card.innerHTML = `
        <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:6px;">
          <strong style="color:${col};">${escapeHtml(nid)}</strong>
          ${entries.length > 1 ? `<button class="rec-del" data-rm="${escapeHtml(nid)}" title="Remover nó">✕</button>` : ""}
        </div>
        <div style="display:grid;grid-template-columns:repeat(3,1fr);gap:6px;margin-bottom:6px;">
          <div>
            <span class="hint-sm">X (m)</span>
            <input type="number" step="0.1" min="0" max="${wh.width}" value="${pos.x.toFixed(2)}" data-x="${escapeHtml(nid)}" class="input-ctrl" />
          </div>
          <div>
            <span class="hint-sm">Y (m)</span>
            <input type="number" step="0.1" min="0" max="${wh.height}" value="${pos.y.toFixed(2)}" data-y="${escapeHtml(nid)}" class="input-ctrl" />
          </div>
          <div>
            <span class="hint-sm">Altura Z (m)</span>
            <input type="number" step="0.1" min="0" max="50" value="${Number(pos.z).toFixed(2)}" data-z="${escapeHtml(nid)}" class="input-ctrl" />
          </div>
        </div>
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:5px;">
          <span>Montagem PCB:</span>
          <select data-mount="${escapeHtml(nid)}" class="input-ctrl compact-select" title="Em pé na vertical aponta o cone de frente para Orientação Frente e reconstrói altura 3D">
            <option value="horizontal" ${pos.mount === "horizontal" ? "selected" : ""}>Horizontal (Deitada)</option>
            <option value="vertical" ${pos.mount === "vertical" ? "selected" : ""}>Vertical (Em pé)</option>
          </select>
        </div>
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:5px;">
          <span>Modo Captação:</span>
          <select data-mode="${escapeHtml(nid)}" class="input-ctrl compact-select">
            <option value="360" ${pos.mode === "360" ? "selected" : ""}>360° (Todas as direções)</option>
            <option value="180" ${pos.mode === "180" ? "selected" : ""}>180° (Apenas Frente ±90°)</option>
          </select>
        </div>
        <div>
          <div style="display:flex;justify-content:space-between;">
            <span>Orientação Frente (0° = Norte):</span>
            <strong id="dir-lbl-${idx}" style="color:var(--cyan);">${Math.round(pos.direction)}°</strong>
          </div>
          <input type="range" min="0" max="359" value="${Math.round(pos.direction)}" data-dir="${escapeHtml(nid)}" data-idx="${idx}" />
        </div>
      `;

      const rmBtn = card.querySelector("[data-rm]");
      if (rmBtn) {
        rmBtn.addEventListener("click", () => {
          pushUndo();
          delete currentConfig.nodes[nid];
          updateUI();
          drawMap();
        });
      }

      card.querySelector("[data-x]").addEventListener("change", (e) => {
        pos.x = Math.max(0, Math.min(wh.width, Number(e.target.value) || 0));
        drawMap();
      });
      card.querySelector("[data-y]").addEventListener("change", (e) => {
        pos.y = Math.max(0, Math.min(wh.height, Number(e.target.value) || 0));
        drawMap();
      });
      card.querySelector("[data-z]").addEventListener("change", (e) => {
        pos.z = Math.max(0, Math.min(50, Number(e.target.value) || 0));
        drawMap();
      });
      card.querySelector("[data-mount]").addEventListener("change", (e) => {
        pos.mount = e.target.value === "vertical" ? "vertical" : "horizontal";
        drawMap();
      });
      card.querySelector("[data-mode]").addEventListener("change", (e) => {
        pos.mode = e.target.value;
        drawMap();
      });
      card.querySelector("[data-dir]").addEventListener("input", (e) => {
        pos.direction = Number(e.target.value) || 0;
        card.querySelector(`#dir-lbl-${idx}`).textContent = `${Math.round(pos.direction)}°`;
        drawMap();
      });

      nodesBox.appendChild(card);
    });

    const obsBox = $("obstacles-list");
    obsBox.innerHTML = "";
    if (!wh.obstacles.length) {
      obsBox.innerHTML = `<div class="rec-empty">Nenhum obstáculo cadastrado.</div>`;
    } else {
      wh.obstacles.forEach((obs, i) => {
        const row = document.createElement("div");
        row.className = "element-item";
        row.innerHTML = `
          <span><strong>${escapeHtml(obs.name || `Obs ${i + 1}`)}</strong> (${obs.w.toFixed(1)}×${obs.h.toFixed(1)}m)</span>
          <button class="rec-del" title="Remover obstáculo">✕</button>
        `;
        row.querySelector("button").addEventListener("click", () => {
          pushUndo();
          wh.obstacles.splice(i, 1);
          updateUI();
          drawMap();
        });
        obsBox.appendChild(row);
      });
    }

    const wallBox = $("walls-list");
    wallBox.innerHTML = "";
    if (!wh.walls.length) {
      wallBox.innerHTML = `<div class="rec-empty">Nenhuma parede interna desenhada.</div>`;
    } else {
      wh.walls.forEach((w, i) => {
        const len = Math.hypot(w[2] - w[0], w[3] - w[1]);
        const row = document.createElement("div");
        row.className = "element-item";
        row.innerHTML = `
          <span>Parede #${i + 1} — ${len.toFixed(2)} m</span>
          <button class="rec-del" title="Remover parede">✕</button>
        `;
        row.querySelector("button").addEventListener("click", () => {
          pushUndo();
          wh.walls.splice(i, 1);
          updateUI();
          drawMap();
        });
        wallBox.appendChild(row);
      });
    }
  }

  function drawMap() {
    const canvas = $("roomCanvas");
    const ctx = canvas.getContext("2d");
    const wh = currentConfig.warehouse;
    const rw = Math.max(1, Number(wh.width) || 4);
    const rh = Math.max(1, Number(wh.height) || 3);

    ctx.clearRect(0, 0, canvas.width, canvas.height);

    // Fundo da planta
    ctx.fillStyle = "#0b111c";
    ctx.fillRect(offsetX, offsetY, rw * scale, rh * scale);

    // Grade métrica 0.5m / 1.0m
    for (let x = 0; x <= rw + 1e-6; x += 0.5) {
      const px = offsetX + x * scale;
      const major = Math.abs(x - Math.round(x)) < 1e-4;
      ctx.strokeStyle = major ? "rgba(148,163,184,0.22)" : "rgba(148,163,184,0.08)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(px, offsetY);
      ctx.lineTo(px, offsetY + rh * scale);
      ctx.stroke();
      if (major) {
        ctx.fillStyle = "#64748b";
        ctx.font = "10px monospace";
        ctx.fillText(`${x.toFixed(0)}m`, px + 2, offsetY - 6);
      }
    }
    for (let y = 0; y <= rh + 1e-6; y += 0.5) {
      const py = offsetY + y * scale;
      const major = Math.abs(y - Math.round(y)) < 1e-4;
      ctx.strokeStyle = major ? "rgba(148,163,184,0.22)" : "rgba(148,163,184,0.08)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(offsetX, py);
      ctx.lineTo(offsetX + rw * scale, py);
      ctx.stroke();
      if (major) {
        ctx.fillStyle = "#64748b";
        ctx.font = "10px monospace";
        ctx.fillText(`${y.toFixed(0)}m`, 4, py + 3);
      }
    }

    // Obstáculos existentes
    wh.obstacles.forEach((obs, i) => {
      const p = worldToPx(obs.x, obs.y);
      ctx.fillStyle = "rgba(30, 41, 59, 0.9)";
      ctx.fillRect(p.x, p.y, obs.w * scale, obs.h * scale);
      ctx.strokeStyle = "#64748b";
      ctx.lineWidth = 1.5;
      ctx.strokeRect(p.x, p.y, obs.w * scale, obs.h * scale);
      ctx.fillStyle = "#cbd5e1";
      ctx.font = "bold 11px sans-serif";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(obs.name || `Obs ${i + 1}`, p.x + (obs.w * scale) / 2, p.y + (obs.h * scale) / 2);
    });

    // Paredes existentes
    ctx.strokeStyle = "#e2e8f0";
    ctx.lineWidth = 4;
    ctx.lineCap = "round";
    wh.walls.forEach((w) => {
      const a = worldToPx(w[0], w[1]);
      const b = worldToPx(w[2], w[3]);
      ctx.beginPath();
      ctx.moveTo(a.x, a.y);
      ctx.lineTo(b.x, b.y);
      ctx.stroke();
    });

    // Contorno do galpão
    ctx.strokeStyle = "#334155";
    ctx.lineWidth = 2;
    ctx.strokeRect(offsetX, offsetY, rw * scale, rh * scale);

    // Prévia de desenho ativo
    if (isDrawing && drawStart && drawCurrent) {
      const a = worldToPx(drawStart.x, drawStart.y);
      const b = worldToPx(drawCurrent.x, drawCurrent.y);
      ctx.save();
      ctx.setLineDash([5, 4]);
      if (activeTool === "obstacle") {
        ctx.strokeStyle = "#00e5ff";
        ctx.fillStyle = "rgba(0, 229, 255, 0.14)";
        const rx = Math.min(a.x, b.x);
        const ry = Math.min(a.y, b.y);
        const rW = Math.abs(a.x - b.x);
        const rH = Math.abs(a.y - b.y);
        ctx.fillRect(rx, ry, rW, rH);
        ctx.strokeRect(rx, ry, rW, rH);
      } else if (activeTool === "wall") {
        ctx.strokeStyle = "#ff9100";
        ctx.lineWidth = 4;
        ctx.beginPath();
        ctx.moveTo(a.x, a.y);
        ctx.lineTo(b.x, b.y);
        ctx.stroke();
      }
      ctx.restore();
    }

    // Nós acústicos + arco FOV + vetor M1
    Object.entries(currentConfig.nodes).forEach(([nid, pos], idx) => {
      const col = colorForNode(nid, idx);
      const p = worldToPx(pos.x, pos.y);
      const dirRad = (((pos.direction || 0) - 90) * Math.PI) / 180;

      ctx.save();
      ctx.beginPath();
      if (pos.mode === "180" || pos.mount === "vertical") {
        ctx.moveTo(p.x, p.y);
        ctx.arc(p.x, p.y, 34, dirRad - Math.PI / 2, dirRad + Math.PI / 2);
        ctx.closePath();
      } else {
        ctx.arc(p.x, p.y, 32, 0, Math.PI * 2);
      }
      ctx.fillStyle = "rgba(0, 229, 255, 0.12)";
      ctx.fill();
      ctx.strokeStyle = col;
      ctx.lineWidth = 1.3;
      ctx.stroke();

      // Barra perpendicular à frente quando a placa está em pé na vertical
      if (pos.mount === "vertical") {
        const pxVec = -Math.sin(dirRad);
        const pyVec = Math.cos(dirRad);
        ctx.beginPath();
        ctx.moveTo(p.x - 12 * pxVec, p.y - 12 * pyVec);
        ctx.lineTo(p.x + 12 * pxVec, p.y + 12 * pyVec);
        ctx.strokeStyle = "#f8fafc";
        ctx.lineWidth = 3;
        ctx.stroke();
      }

      // Seta indicando frente do nó (0° local)
      ctx.beginPath();
      ctx.moveTo(p.x, p.y);
      ctx.lineTo(p.x + 28 * Math.cos(dirRad), p.y + 28 * Math.sin(dirRad));
      ctx.strokeStyle = "#fff";
      ctx.lineWidth = 2;
      ctx.stroke();
      ctx.restore();

      ctx.beginPath();
      ctx.arc(p.x, p.y, 9, 0, Math.PI * 2);
      ctx.fillStyle = col;
      ctx.fill();
      ctx.strokeStyle = "#fff";
      ctx.lineWidth = 2;
      ctx.stroke();

      ctx.font = "bold 11px sans-serif";
      ctx.fillStyle = "#f8fafc";
      ctx.textAlign = "center";
      ctx.textBaseline = "bottom";
      const zTag = Number(pos.z ?? 1.4).toFixed(1);
      const mTag = pos.mount === "vertical" ? "V" : "H";
      ctx.fillText(`${nid} (${zTag}m ${mTag})`, p.x, p.y - 13);
    });
  }

  function setTool(tool) {
    activeTool = tool;
    $("tool-select").classList.toggle("active", tool === "select");
    $("tool-obstacle").classList.toggle("active", tool === "obstacle");
    $("tool-wall").classList.toggle("active", tool === "wall");
    $("roomCanvas").style.cursor = tool === "select" ? "default" : "crosshair";
    $("toolHint").textContent =
      tool === "select"
        ? "Arraste os nós diretamente na planta ou ajuste as coordenadas na lateral."
        : tool === "obstacle"
          ? "Clique e arraste na planta para criar um obstáculo/máquina."
          : "Clique e arraste na planta para traçar uma parede acústica.";
  }

  async function loadRoom() {
    try {
      const res = await fetch("/api/room");
      if (res.ok) {
        currentConfig = await res.json();
        if (!currentConfig.warehouse) currentConfig.warehouse = { width: 4, height: 3, source_z: 1.4, obstacles: [], walls: [] };
        if (currentConfig.warehouse.source_z === undefined) currentConfig.warehouse.source_z = 1.4;
        if (!currentConfig.warehouse.obstacles) currentConfig.warehouse.obstacles = [];
        if (!currentConfig.warehouse.walls) currentConfig.warehouse.walls = [];
        if (!currentConfig.nodes) currentConfig.nodes = {};
      }
    } catch (_) {}
    resizeCanvas();
    updateUI();
    drawMap();
  }

  async function saveRoom() {
    try {
      const res = await fetch("/api/room", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(currentConfig),
      });
      if (!res.ok) {
        showNotification("Erro ao salvar geometria no servidor.", true);
        return;
      }
      currentConfig = await res.json();
      updateUI();
      drawMap();
      showNotification("Planta salva em room_config.json!");
    } catch (_) {
      showNotification("Falha de rede ao salvar.", true);
    }
  }

  function bindEvents() {
    $("tool-select").addEventListener("click", () => setTool("select"));
    $("tool-obstacle").addEventListener("click", () => setTool("obstacle"));
    $("tool-wall").addEventListener("click", () => setTool("wall"));
    $("btn-save").addEventListener("click", saveRoom);
    $("btn-undo").addEventListener("click", () => {
      if (!undoStack.length) return;
      currentConfig = undoStack.pop();
      resizeCanvas();
      updateUI();
      drawMap();
    });

    const onDimChange = () => {
      currentConfig.warehouse.width = Math.max(1, Math.min(150, Number($("room-width").value) || 4));
      currentConfig.warehouse.height = Math.max(1, Math.min(150, Number($("room-height").value) || 3));
      const sz = Number($("room-source-z").value);
      currentConfig.warehouse.source_z = Number.isFinite(sz) ? Math.max(0, Math.min(50, sz)) : 1.4;
      resizeCanvas();
      updateUI();
      drawMap();
    };
    $("room-width").addEventListener("change", onDimChange);
    $("room-height").addEventListener("change", onDimChange);
    $("room-source-z").addEventListener("change", onDimChange);

    $("btn-add-node").addEventListener("click", () => {
      pushUndo();
      const letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
      let nextName = `Nó ${Object.keys(currentConfig.nodes).length + 1}`;
      for (const ch of letters) {
        const candidate = `Nó ${ch}`;
        if (!currentConfig.nodes[candidate]) {
          nextName = candidate;
          break;
        }
      }
      currentConfig.nodes[nextName] = {
        x: Number((currentConfig.warehouse.width * 0.5).toFixed(2)),
        y: Number((currentConfig.warehouse.height * 0.5).toFixed(2)),
        z: 1.4,
        mount: "horizontal",
        mode: "360",
        direction: 0,
      };
      updateUI();
      drawMap();
    });

    window.addEventListener("keydown", (e) => {
      if (e.target.tagName === "INPUT" || e.target.tagName === "SELECT") return;
      const k = e.key.toLowerCase();
      if (k === "v") setTool("select");
      if (k === "r") setTool("obstacle");
      if (k === "l") setTool("wall");
    });

    window.addEventListener("resize", () => {
      resizeCanvas();
      drawMap();
    });

    const canvas = $("roomCanvas");
    canvas.addEventListener("mousedown", (ev) => {
      const rect = canvas.getBoundingClientRect();
      const px = ev.clientX - rect.left;
      const py = ev.clientY - rect.top;
      const wPos = pxToWorld(px, py);

      if (activeTool === "select") {
        for (const [nid, pos] of Object.entries(currentConfig.nodes)) {
          const np = worldToPx(pos.x, pos.y);
          if (Math.hypot(px - np.x, py - np.y) <= 16) {
            pushUndo();
            draggingNode = nid;
            return;
          }
        }
      } else {
        const cx = snapVal(Math.max(0, Math.min(currentConfig.warehouse.width, wPos.x)));
        const cy = snapVal(Math.max(0, Math.min(currentConfig.warehouse.height, wPos.y)));
        isDrawing = true;
        drawStart = { x: cx, y: cy };
        drawCurrent = { x: cx, y: cy };
      }
    });

    window.addEventListener("mousemove", (ev) => {
      const rect = canvas.getBoundingClientRect();
      const px = ev.clientX - rect.left;
      const py = ev.clientY - rect.top;
      const wPos = pxToWorld(px, py);
      const limX = snapVal(Math.max(0, Math.min(currentConfig.warehouse.width, wPos.x)));
      const limY = snapVal(Math.max(0, Math.min(currentConfig.warehouse.height, wPos.y)));

      $("coordHud").textContent = `X: ${limX.toFixed(2)}m | Y: ${limY.toFixed(2)}m`;

      if (draggingNode && currentConfig.nodes[draggingNode]) {
        currentConfig.nodes[draggingNode].x = limX;
        currentConfig.nodes[draggingNode].y = limY;
        const ix = document.querySelector(`[data-x="${CSS.escape(draggingNode)}"]`);
        const iy = document.querySelector(`[data-y="${CSS.escape(draggingNode)}"]`);
        if (ix) ix.value = limX.toFixed(2);
        if (iy) iy.value = limY.toFixed(2);
        drawMap();
      } else if (isDrawing) {
        drawCurrent = { x: limX, y: limY };
        drawMap();
      }
    });

    window.addEventListener("mouseup", () => {
      if (draggingNode) {
        draggingNode = null;
        drawMap();
      } else if (isDrawing) {
        isDrawing = false;
        if (drawStart && drawCurrent) {
          if (activeTool === "obstacle") {
            const x = Math.min(drawStart.x, drawCurrent.x);
            const y = Math.min(drawStart.y, drawCurrent.y);
            const w = Math.abs(drawStart.x - drawCurrent.x);
            const h = Math.abs(drawStart.y - drawCurrent.y);
            if (w >= 0.1 && h >= 0.1) {
              pushUndo();
              const name = `Máq ${currentConfig.warehouse.obstacles.length + 1}`;
              currentConfig.warehouse.obstacles.push({ name, x, y, w, h });
              setTool("select");
            }
          } else if (activeTool === "wall") {
            const len = Math.hypot(drawStart.x - drawCurrent.x, drawStart.y - drawCurrent.y);
            if (len >= 0.1) {
              pushUndo();
              currentConfig.warehouse.walls.push([
                Number(drawStart.x.toFixed(2)),
                Number(drawStart.y.toFixed(2)),
                Number(drawCurrent.x.toFixed(2)),
                Number(drawCurrent.y.toFixed(2)),
              ]);
              setTool("select");
            }
          }
        }
        drawStart = null;
        drawCurrent = null;
        updateUI();
        drawMap();
      }
    });
  }

  document.addEventListener("DOMContentLoaded", async () => {
    bindEvents();
    await loadRoom();
  });
})();

