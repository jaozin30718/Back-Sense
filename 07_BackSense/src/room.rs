//! Geometria do galpão 2D (`room_config.json`), posicionamento de nós e triangulação acústica cruzada.

use crate::tdoa::ArrayMount;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Obstacle {
    #[serde(default)]
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ObstacleRepr {
    Obj(Obstacle),
    Arr([f64; 4]),
}

fn deserialize_obstacles<'de, D>(deserializer: D) -> Result<Vec<Obstacle>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Vec::<ObstacleRepr>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .enumerate()
        .map(|(i, item)| match item {
            ObstacleRepr::Obj(mut o) => {
                if o.name.trim().is_empty() {
                    o.name = format!("Máq {}", i + 1);
                }
                o
            }
            ObstacleRepr::Arr([x, y, w, h]) => Obstacle {
                name: format!("Máq {}", i + 1),
                x,
                y,
                w,
                h,
            },
        })
        .collect())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WarehouseConfig {
    #[serde(default = "default_width")]
    pub width: f64,
    #[serde(default = "default_height")]
    pub height: f64,
    #[serde(default = "default_source_z")]
    pub source_z: f64,
    #[serde(default, deserialize_with = "deserialize_obstacles")]
    pub obstacles: Vec<Obstacle>,
    #[serde(default)]
    pub walls: Vec<[f64; 4]>,
}

fn default_width() -> f64 {
    4.0
}

fn default_height() -> f64 {
    3.0
}

fn default_source_z() -> f64 {
    1.4
}

impl Default for WarehouseConfig {
    fn default() -> Self {
        Self {
            width: 4.0,
            height: 3.0,
            source_z: default_source_z(),
            obstacles: Vec::new(),
            walls: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodePlacement {
    pub x: f64,
    pub y: f64,
    #[serde(default = "default_node_z")]
    pub z: f64,
    #[serde(default)]
    pub mount: ArrayMount,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub direction: f64,
}

fn default_node_z() -> f64 {
    1.4
}

fn default_mode() -> String {
    "360".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomConfig {
    #[serde(default)]
    pub warehouse: WarehouseConfig,
    #[serde(default)]
    pub nodes: BTreeMap<String, NodePlacement>,
}

impl Default for RoomConfig {
    fn default() -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            "Nó A".to_string(),
            NodePlacement {
                x: 3.2,
                y: 0.45,
                z: default_node_z(),
                mount: ArrayMount::Horizontal,
                mode: "180".to_string(),
                direction: 180.0,
            },
        );
        nodes.insert(
            "Nó B".to_string(),
            NodePlacement {
                x: 0.8,
                y: 0.45,
                z: default_node_z(),
                mount: ArrayMount::Horizontal,
                mode: "180".to_string(),
                direction: 180.0,
            },
        );
        Self {
            warehouse: WarehouseConfig::default(),
            nodes,
        }
    }
}

/// Padroniza identificadores curtos (`"A"`, `"a"`, `"Nó A"`) em `"Nó A"`.
pub fn normalize_node_id(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return "Nó A".to_string();
    }
    if t.len() == 1 {
        return format!("Nó {}", t.to_ascii_uppercase());
    }
    if t.starts_with("Nó ") || t.starts_with("No ") {
        let suffix = t[3..].trim();
        if suffix.len() == 1 {
            return format!("Nó {}", suffix.to_ascii_uppercase());
        }
        return format!("Nó {}", suffix);
    }
    format!("Nó {}", t)
}

pub fn wrap_deg_360(deg: f64) -> f64 {
    deg.rem_euclid(360.0)
}

pub fn signed_angle_diff_deg(a: f64, b: f64) -> f64 {
    let mut d = (a - b) % 360.0;
    if d > 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    d
}

impl RoomConfig {
    pub fn sanitized(mut self) -> Self {
        let clamp_fin = |v: f64, fb: f64, lo: f64, hi: f64| -> f64 {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                fb
            }
        };
        self.warehouse.width = clamp_fin(self.warehouse.width, 4.0, 0.5, 200.0);
        self.warehouse.height = clamp_fin(self.warehouse.height, 3.0, 0.5, 200.0);
        self.warehouse.source_z = clamp_fin(self.warehouse.source_z, default_source_z(), 0.0, 50.0);
        let w = self.warehouse.width;
        let h = self.warehouse.height;

        self.warehouse.obstacles = self
            .warehouse
            .obstacles
            .into_iter()
            .filter(|o| {
                o.x.is_finite() && o.y.is_finite() && o.w.is_finite() && o.h.is_finite() && o.w > 0.01 && o.h > 0.01
            })
            .map(|mut o| {
                o.name = o.name.trim().chars().take(40).collect();
                if o.name.is_empty() {
                    o.name = "Máquina".to_string();
                }
                o.x = o.x.clamp(0.0, w);
                o.y = o.y.clamp(0.0, h);
                o.w = o.w.clamp(0.02, w);
                o.h = o.h.clamp(0.02, h);
                o
            })
            .collect();

        self.warehouse.walls = self
            .warehouse
            .walls
            .into_iter()
            .filter(|seg| seg.iter().all(|v| v.is_finite()))
            .map(|[x1, y1, x2, y2]| {
                [
                    x1.clamp(0.0, w),
                    y1.clamp(0.0, h),
                    x2.clamp(0.0, w),
                    y2.clamp(0.0, h),
                ]
            })
            .collect();

        let mut clean_nodes = BTreeMap::new();
        for (k, mut p) in self.nodes {
            let nk = normalize_node_id(&k);
            p.x = clamp_fin(p.x, w * 0.5, 0.0, w);
            p.y = clamp_fin(p.y, h * 0.5, 0.0, h);
            p.z = clamp_fin(p.z, default_node_z(), 0.0, 50.0);
            p.direction = clamp_fin(p.direction, 0.0, -360.0, 360.0).rem_euclid(360.0);
            p.mode = if p.mode == "180" {
                "180".to_string()
            } else {
                "360".to_string()
            };
            clean_nodes.insert(nk, p);
        }
        self.nodes = clean_nodes;
        self
    }

    pub fn load_or_create(path: &Path) -> Self {
        if let Ok(bytes) = fs::read(path) {
            if let Ok(parsed) = serde_json::from_slice::<RoomConfig>(&bytes) {
                return parsed.sanitized();
            }
        }
        let def = Self::default();
        let _ = def.save(path);
        def
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(path, json)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TriangulatedSource {
    pub x: f64,
    pub y: f64,
    pub label: String,
    pub node_a: String,
    pub node_b: String,
    pub confidence: f64,
}

#[derive(Debug, Clone)]
pub struct ActiveNodeRay {
    pub node_id: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub mount: ArrayMount,
    pub world_deg: f64,
    pub local_deg: f64,
    pub mode: String,
    pub confidence: f64,
    pub spl_db: f64,
    pub direction_deg: f64,
    pub srp_polar: Vec<f32>,
}

/// Fator de qualidade geométrica baseado no seno do ângulo de cruzamento (penaliza GDOP alto).
#[inline]
fn crossing_geom_quality(deg1: f64, deg2: f64) -> (f64, f64) {
    let sin_cross = (deg1 - deg2).to_radians().sin().abs().clamp(0.0, 1.0);
    let geom_q = ((sin_cross - 0.12) / 0.58).clamp(0.18, 1.0).sqrt();
    (sin_cross, geom_q)
}

/// Verifica se o segmento aberto `(ax, ay)-(bx, by)` intercepta estritamente a barreira `(cx, cy)-(dx, dy)`.
#[inline]
fn segments_intersect(
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    cx: f64,
    cy: f64,
    dx: f64,
    dy: f64,
) -> bool {
    let rdx = bx - ax;
    let rdy = by - ay;
    let sdx = dx - cx;
    let sdy = dy - cy;
    let denom = rdx * sdy - rdy * sdx;
    if denom.abs() < 1e-9 {
        return false;
    }
    let qpx = cx - ax;
    let qpy = cy - ay;
    let t = (qpx * sdy - qpy * sdx) / denom;
    let u = (qpx * rdy - qpy * rdx) / denom;
    // Margem de 2% nas extremidades evita falso bloqueio quando o nó está encostado na parede
    t > 0.02 && t < 0.98 && u >= 0.0 && u <= 1.0
}

/// Conta quantas paredes internas ou obstáculos fechados bloqueiam a linha de visada entre o nó e `(px, py)`.
fn count_los_occlusions(nx: f64, ny: f64, px: f64, py: f64, wh: &WarehouseConfig) -> usize {
    let mut count = 0usize;
    for w in &wh.walls {
        if segments_intersect(nx, ny, px, py, w[0], w[1], w[2], w[3]) {
            count += 1;
        }
    }
    for obs in &wh.obstacles {
        let x0 = obs.x;
        let y0 = obs.y;
        let x1 = obs.x + obs.w;
        let y1 = obs.y + obs.h;
        let blocked = segments_intersect(nx, ny, px, py, x0, y0, x1, y0)
            || segments_intersect(nx, ny, px, py, x1, y0, x1, y1)
            || segments_intersect(nx, ny, px, py, x1, y1, x0, y1)
            || segments_intersect(nx, ny, px, py, x0, y1, x0, y0);
        if blocked {
            count += 1;
        }
    }
    count
}

/// Estima posição entre dois nós com raios quase colineares opostos usando diferença de nível `dB(A)` (`1/r`).
fn triangulate_collinear_with_ild(
    a: &ActiveNodeRay,
    b: &ActiveNodeRay,
    wh: &WarehouseConfig,
) -> Option<(f64, f64, f64)> {
    if a.spl_db <= 1.0 || b.spl_db <= 1.0 {
        return None;
    }
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let dab = abx.hypot(aby);
    if dab < 0.35 {
        return None;
    }
    let ux = abx / dab;
    let uy = aby / dab;
    let da = (a.world_deg.to_radians().sin(), -a.world_deg.to_radians().cos());
    let db = (b.world_deg.to_radians().sin(), -b.world_deg.to_radians().cos());
    let align_a = da.0 * ux + da.1 * uy;
    let align_b = -(db.0 * ux + db.1 * uy);
    if align_a < 0.72 || align_b < 0.72 {
        return None;
    }

    // L_A - L_B = 20*log10(d_B_3D / d_A_3D) considerando diferenças de altura entre os nós e a fonte
    let target_ild = (a.spl_db - b.spl_db).clamp(-16.0, 16.0);
    let dz_a = a.z - wh.source_z;
    let dz_b = b.z - wh.source_z;
    let mut best_t = 0.5_f64;
    let mut best_err = f64::INFINITY;
    const STEPS: usize = 120;
    for step in 0..=STEPS {
        let cand_t = 0.05 + (step as f64) * (0.90 / (STEPS as f64));
        let da_3d = (cand_t * dab).hypot(dz_a).max(0.15);
        let db_3d = ((1.0 - cand_t) * dab).hypot(dz_b).max(0.15);
        let pred_ild = 20.0 * (db_3d / da_3d).log10();
        let err = (pred_ild - target_ild).abs();
        if err < best_err {
            best_err = err;
            best_t = cand_t;
        }
    }
    let t = best_t;

    // Projeção transversal média para preservar leve deslocamento lateral se raios inclinados
    let nx = -uy;
    let ny = ux;
    let lat_a = da.0 * nx + da.1 * ny;
    let lat_b = db.0 * nx + db.1 * ny;
    let d_a = t * dab;
    let d_b = (1.0 - t) * dab;
    let lat_shift = (0.5 * (d_a * lat_a + d_b * lat_b)).clamp(-0.35 * dab, 0.35 * dab);

    let px = (a.x + t * abx + lat_shift * nx).clamp(0.0, wh.width);
    let py = (a.y + t * aby + lat_shift * ny).clamp(0.0, wh.height);
    let qual = (0.56 * align_a.min(align_b)).clamp(0.25, 0.60);
    Some((px, py, qual))
}

/// Refina cruzamentos em ângulo raso (`0,14 <= |sin| < 0,50`) ao longo da bissetriz usando `ILD` (`1/r_3D`).
fn refine_shallow_with_ild(
    a: &ActiveNodeRay,
    b: &ActiveNodeRay,
    x0: f64,
    y0: f64,
    sin_cross: f64,
    wh: &WarehouseConfig,
) -> (f64, f64) {
    if sin_cross >= 0.50 || a.spl_db <= 1.0 || b.spl_db <= 1.0 || (a.spl_db - b.spl_db).abs() < 0.6 {
        return (x0, y0);
    }
    let ra = a.world_deg.to_radians();
    let rb = b.world_deg.to_radians();
    let bx = ra.sin() + rb.sin();
    let by = -ra.cos() - rb.cos();
    let bnorm = bx.hypot(by);
    if bnorm < 1e-6 {
        return (x0, y0);
    }
    let ux = bx / bnorm;
    let uy = by / bnorm;
    let target_ild = (a.spl_db - b.spl_db).clamp(-16.0, 16.0);
    let ild_weight = ((0.50 - sin_cross) / 0.36).clamp(0.0, 1.0).powi(2);
    let dz_a = a.z - wh.source_z;
    let dz_b = b.z - wh.source_z;

    let mut best_x = x0;
    let mut best_y = y0;
    let mut best_cost = f64::INFINITY;
    for step in -16..=16 {
        let s = (step as f64) * 0.09; // ±1,44 m ao longo do corredor da bissetriz
        let cx = (x0 + s * ux).clamp(0.0, wh.width);
        let cy = (y0 + s * uy).clamp(0.0, wh.height);
        let da_2d = (cx - a.x).hypot(cy - a.y);
        let db_2d = (cx - b.x).hypot(cy - b.y);
        if da_2d < 0.15 || db_2d < 0.15 {
            continue;
        }
        let az_a = (cx - a.x).atan2(-(cy - a.y)).to_degrees();
        let az_b = (cx - b.x).atan2(-(cy - b.y)).to_degrees();
        let ea = signed_angle_diff_deg(az_a, a.world_deg);
        let eb = signed_angle_diff_deg(az_b, b.world_deg);
        if ea > 10.0 || eb > 10.0 {
            continue;
        }
        let da_3d = da_2d.hypot(dz_a).max(0.15);
        let db_3d = db_2d.hypot(dz_b).max(0.15);
        let pred_ild = 20.0 * (db_3d / da_3d).log10();
        let ild_err = (pred_ild - target_ild).abs();
        let ang_cost = (ea * ea + eb * eb) / 24.5;
        let cost = ang_cost + ild_weight * (ild_err * ild_err) / 2.0;
        if cost < best_cost {
            best_cost = cost;
            best_x = cx;
            best_y = cy;
        }
    }
    (best_x, best_y)
}

/// Avalia a verossimilhança angular normalizada `[0.04..1.0]` de um candidato `(x, y)` no lóbulo SRP do nó.
fn ray_polar_likelihood(ray: &ActiveNodeRay, x: f64, y: f64) -> f64 {
    let dx = x - ray.x;
    let dy = y - ray.y;
    if dx.abs() < 1e-4 && dy.abs() < 1e-4 {
        return 0.05;
    }
    let world_az = dx.atan2(-dy).to_degrees();
    let local_az = signed_angle_diff_deg(world_az, ray.direction_deg);
    let fov_w = if (ray.mode == "180" || ray.mount == ArrayMount::Vertical) && local_az.abs() > 95.0 {
        0.15
    } else {
        1.0
    };

    let base = if ray.srp_polar.len() >= 8 {
        let n = ray.srp_polar.len();
        let bin_w = 360.0 / (n as f64);
        let max_v = ray
            .srp_polar
            .iter()
            .copied()
            .fold(0.0_f32, f32::max) as f64;
        if max_v <= 1e-5 {
            1.0
        } else {
            let f = ((local_az + 180.0 - 0.5 * bin_w) / bin_w).rem_euclid(n as f64);
            let i0 = (f.floor() as usize) % n;
            let i1 = (i0 + 1) % n;
            let frac = f - f.floor();
            let v = (ray.srp_polar[i0] as f64) * (1.0 - frac) + (ray.srp_polar[i1] as f64) * frac;
            (v / max_v).clamp(0.04, 1.0)
        }
    } else {
        let d_ang = signed_angle_diff_deg(world_az, ray.world_deg);
        (-0.5 * (d_ang / 9.0).powi(2)).exp().clamp(0.04, 1.0)
    };

    (base * fov_w).clamp(0.04, 1.0)
}

/// Refina a interseção geométrica `(base_x, base_y)` quando há 3+ nós ativos, maximizando
/// o consenso dos lóbulos `srp_polar` sem deslocar o cruzamento exato de 2 raios para bins grossos de 5°.
fn refine_intersection_with_srp(
    a: &ActiveNodeRay,
    b: &ActiveNodeRay,
    all_valid: &[&ActiveNodeRay],
    base_x: f64,
    base_y: f64,
    warehouse: &WarehouseConfig,
    sin_cross: f64,
) -> (f64, f64) {
    let clear_others: Vec<&ActiveNodeRay> = all_valid
        .iter()
        .copied()
        .filter(|other| {
            other.node_id != a.node_id
                && other.node_id != b.node_id
                && count_los_occlusions(other.x, other.y, base_x, base_y, warehouse) == 0
        })
        .collect();
    if clear_others.is_empty() {
        return (base_x, base_y);
    }

    let sigma_prior = (0.18 + 0.14 / sin_cross.max(0.25)).min(0.65);
    let inv_two_sig2 = 0.5 / (sigma_prior * sigma_prior);

    let eval_cand = |cx: f64, cy: f64| -> f64 {
        let la = ray_polar_likelihood(a, cx, cy);
        let lb = ray_polar_likelihood(b, cx, cy);
        let d2 = (cx - base_x).powi(2) + (cy - base_y).powi(2);
        let mut log_score = (la * lb).ln() - d2 * inv_two_sig2;
        for other in &clear_others {
            let lo = ray_polar_likelihood(other, cx, cy);
            log_score += 0.65 * other.confidence.clamp(0.25, 1.0) * lo.ln();
        }
        log_score
    };

    let mut best_x = base_x;
    let mut best_y = base_y;
    let mut best_score = eval_cand(base_x, base_y);

    // Busca grossa 7x7 (±0,24 m) + ajuste fino 5x5 (±0,04 m)
    for ix in -3..=3 {
        let cx = (base_x + (ix as f64) * 0.08).clamp(0.0, warehouse.width);
        for iy in -3..=3 {
            let cy = (base_y + (iy as f64) * 0.08).clamp(0.0, warehouse.height);
            let s = eval_cand(cx, cy);
            if s > best_score {
                best_score = s;
                best_x = cx;
                best_y = cy;
            }
        }
    }
    let fine_cx0 = best_x;
    let fine_cy0 = best_y;
    for ix in -2..=2 {
        let cx = (fine_cx0 + (ix as f64) * 0.02).clamp(0.0, warehouse.width);
        for iy in -2..=2 {
            let cy = (fine_cy0 + (iy as f64) * 0.02).clamp(0.0, warehouse.height);
            let s = eval_cand(cx, cy);
            if s > best_score {
                best_score = s;
                best_x = cx;
                best_y = cy;
            }
        }
    }

    (best_x, best_y)
}

/// Interseção linear de dois raios 2D (`0° = Topo -Y`, `+90° = Direita +X`).
pub fn triangulate_rays(
    x1: f64,
    y1: f64,
    deg1: f64,
    x2: f64,
    y2: f64,
    deg2: f64,
    width: f64,
    height: f64,
) -> Option<(f64, f64)> {
    let r1 = deg1.to_radians();
    let r2 = deg2.to_radians();
    let dx1 = r1.sin();
    let dy1 = -r1.cos();
    let dx2 = r2.sin();
    let dy2 = -r2.cos();

    let det = dx2 * dy1 - dx1 * dy2;
    if det.abs() < 0.14 {
        // Raios quase paralelos (< ~8.0° entre eixos) geram erro geométrico (GDOP) excessivo
        return None;
    }

    let dx = x2 - x1;
    let dy = y2 - y1;
    let t1 = (dx2 * dy - dy2 * dx) / det;
    let t2 = (dx1 * dy - dy1 * dx) / det;

    if t1 <= 0.04 || t2 <= 0.04 {
        return None;
    }

    let px = x1 + t1 * dx1;
    let py = y1 + t1 * dy1;
    let margin = 0.05;
    if px >= -margin && px <= width + margin && py >= -margin && py <= height + margin {
        Some((px.clamp(0.0, width), py.clamp(0.0, height)))
    } else {
        None
    }
}

/// Raio de aceitação (m) de cruzamentos par-a-par em torno do máximo global de consenso SRP.
const CONSENSUS_GATE_M: f64 = 0.60;
/// Verossimilhança angular mínima normalizada para um nó "apoiar" o candidato.
const CONSENSUS_MIN_LIKELIHOOD: f64 = 0.35;
/// Verossimilhança neutra atribuída a nós sem visada direta (nem premia nem veta o candidato).
const CONSENSUS_OCCLUDED_L: f64 = 0.25;

struct ConsensusPoint {
    x: f64,
    y: f64,
    conf: f64,
    node_a: String,
    node_b: String,
}

/// Busca global 2D nos lóbulos `srp_polar` de todos os nós ativos (3+ nós) para identificar
/// o consenso espacial da fonte verdadeira e rejeitar interseções "fantasma" causadas por
/// um nó travado em reflexão especular de parede ou obstáculo.
fn global_srp_consensus(valid: &[&ActiveNodeRay], wh: &WarehouseConfig) -> Option<ConsensusPoint> {
    if valid.len() < 3 {
        return None;
    }

    let score = |cx: f64, cy: f64| -> Option<(f64, usize)> {
        let mut s = 0.0_f64;
        let mut w_sum = 0.0_f64;
        let mut clear = 0usize;
        let mut strong = 0usize;

        for &r in valid {
            if (cx - r.x).hypot(cy - r.y) < 0.20 {
                return None;
            }
            let w = r.confidence.clamp(0.25, 1.0);
            w_sum += w;
            if count_los_occlusions(r.x, r.y, cx, cy, wh) > 0 {
                s += w * CONSENSUS_OCCLUDED_L.ln();
            } else {
                let l = ray_polar_likelihood(r, cx, cy);
                s += w * l.ln();
                clear += 1;
                if l >= CONSENSUS_MIN_LIKELIHOOD {
                    strong += 1;
                }
            }
        }

        if clear < 2 || w_sum <= 0.0 {
            None
        } else {
            Some((s / w_sum, strong))
        }
    };

    let step = (wh.width.max(wh.height) / 60.0).max(0.15);
    let nx = (wh.width / step).ceil() as usize;
    let ny = (wh.height / step).ceil() as usize;

    let mut best_pos: Option<(f64, f64)> = None;
    let mut best_score = f64::NEG_INFINITY;

    for ix in 0..=nx {
        let cx = ((ix as f64) * step).min(wh.width);
        for iy in 0..=ny {
            let cy = ((iy as f64) * step).min(wh.height);
            if let Some((sc, strong)) = score(cx, cy) {
                if strong >= 2 && sc > best_score {
                    best_score = sc;
                    best_pos = Some((cx, cy));
                }
            }
        }
    }

    let (bx, by) = best_pos?;
    let fine_step = 0.03;
    let n = (step / fine_step).ceil() as i32;
    let mut fx = bx;
    let mut fy = by;

    for i in -n..=n {
        let cx = (bx + (i as f64) * fine_step).clamp(0.0, wh.width);
        for j in -n..=n {
            let cy = (by + (j as f64) * fine_step).clamp(0.0, wh.height);
            if let Some((sc, strong)) = score(cx, cy) {
                if strong >= 2 && sc > best_score {
                    best_score = sc;
                    fx = cx;
                    fy = cy;
                }
            }
        }
    }

    let mut strong_nodes: Vec<(&str, f64, f64)> = Vec::new();
    for &r in valid {
        if count_los_occlusions(r.x, r.y, fx, fy, wh) == 0 {
            let l = ray_polar_likelihood(r, fx, fy);
            if l >= CONSENSUS_MIN_LIKELIHOOD {
                strong_nodes.push((r.node_id.as_str(), l * r.confidence, r.confidence));
            }
        }
    }
    if strong_nodes.len() < 2 {
        return None;
    }

    strong_nodes.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mean_conf = strong_nodes.iter().map(|t| t.2).sum::<f64>() / (strong_nodes.len() as f64);
    let geo = best_score.exp();
    let conf = (mean_conf * geo.sqrt()).clamp(0.0, 1.0);

    Some(ConsensusPoint {
        x: fx,
        y: fy,
        conf,
        node_a: strong_nodes[0].0.to_string(),
        node_b: strong_nodes[1].0.to_string(),
    })
}

/// Calcula interseções válidas entre todos os pares de nós ativos dentro do galpão,
/// fundindo ângulos + diferença de nível (`ILD`), refinamento SRP (3+ nós) e visada direta contra paredes.
pub fn triangulate_active_nodes(
    rays: &[ActiveNodeRay],
    warehouse: &WarehouseConfig,
) -> Vec<TriangulatedSource> {
    let mut candidates: Vec<(TriangulatedSource, usize)> = Vec::new();
    let valid: Vec<&ActiveNodeRay> = rays
        .iter()
        .filter(|r| {
            if r.confidence < 0.25 {
                return false;
            }
            if (r.mode == "180" || r.mount == ArrayMount::Vertical) && r.local_deg.abs() > 95.0 {
                return false;
            }
            true
        })
        .collect();

    for i in 0..valid.len() {
        for j in (i + 1)..valid.len() {
            let a = valid[i];
            let b = valid[j];
            let res = if let Some((x0, y0)) = triangulate_rays(
                a.x,
                a.y,
                a.world_deg,
                b.x,
                b.y,
                b.world_deg,
                warehouse.width,
                warehouse.height,
            ) {
                let (sin_cross, geom_q) = crossing_geom_quality(a.world_deg, b.world_deg);
                let (xi, yi) = refine_shallow_with_ild(a, b, x0, y0, sin_cross, warehouse);
                let (rx, ry) =
                    refine_intersection_with_srp(a, b, &valid, xi, yi, warehouse, sin_cross);
                Some((rx, ry, geom_q))
            } else {
                triangulate_collinear_with_ild(a, b, warehouse)
            };

            if let Some((rx, ry, geom_q)) = res {
                let total_occ = count_los_occlusions(a.x, a.y, rx, ry, warehouse)
                    + count_los_occlusions(b.x, b.y, rx, ry, warehouse);
                let los_w = if total_occ == 0 {
                    1.0
                } else {
                    0.38_f64.powi(total_occ as i32).max(0.08)
                };
                let conf = ((a.confidence * b.confidence).sqrt() * geom_q * los_w).clamp(0.0, 1.0);
                candidates.push((
                    TriangulatedSource {
                        x: rx,
                        y: ry,
                        label: "TRIANGULADO".to_string(),
                        node_a: a.node_id.clone(),
                        node_b: b.node_id.clone(),
                        confidence: conf,
                    },
                    total_occ,
                ));
            }
        }
    }

    // Consenso global SRP (3+ nós): descarta cruzamentos "fantasma" de nós travados em reflexões especulares
    if let Some(cp) = global_srp_consensus(&valid, warehouse) {
        let gated: Vec<(TriangulatedSource, usize)> = candidates
            .iter()
            .filter(|(s, _)| (s.x - cp.x).hypot(s.y - cp.y) <= CONSENSUS_GATE_M)
            .cloned()
            .collect();
        candidates = if gated.is_empty() {
            vec![(
                TriangulatedSource {
                    x: cp.x,
                    y: cp.y,
                    label: "TRIANGULADO".to_string(),
                    node_a: cp.node_a,
                    node_b: cp.node_b,
                    confidence: cp.conf,
                },
                0,
            )]
        } else {
            gated
        };
    }

    let has_clear_los = candidates.iter().any(|(_, occ)| *occ == 0);
    candidates
        .into_iter()
        .filter(|(src, occ)| {
            if has_clear_los {
                *occ == 0
            } else {
                src.confidence >= 0.16
            }
        })
        .map(|(src, _)| src)
        .collect()
}

#[derive(Debug, Clone)]
struct Track2dState {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    last_seen_s: f64,
    last_conf: f64,
    node_a: String,
    node_b: String,
}

/// Rastreador temporal α-β 2D por par de nós com atenuação de saltos agudos
/// e retenção curta (~350 ms) entre sílabas para evitar piscar na planta 2D.
pub struct TriangulationTracker {
    tracks: BTreeMap<(String, String), Track2dState>,
    hold_secs: f64,
}

impl Default for TriangulationTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl TriangulationTracker {
    pub fn new() -> Self {
        Self {
            tracks: BTreeMap::new(),
            hold_secs: 0.35,
        }
    }

    fn canonical_pair(a: &str, b: &str) -> (String, String) {
        if a <= b {
            (a.to_string(), b.to_string())
        } else {
            (b.to_string(), a.to_string())
        }
    }

    pub fn update(
        &mut self,
        rays: &[ActiveNodeRay],
        warehouse: &WarehouseConfig,
        now_s: f64,
        dt_s: f64,
    ) -> Vec<TriangulatedSource> {
        let dt = dt_s.clamp(0.005, 0.25);
        let raw_sources = triangulate_active_nodes(rays, warehouse);

        let mut seen_keys = Vec::with_capacity(raw_sources.len());
        let mut out = Vec::with_capacity(raw_sources.len() + self.tracks.len());

        for meas in raw_sources {
            let key = Self::canonical_pair(&meas.node_a, &meas.node_b);
            seen_keys.push(key.clone());

            let (fx, fy, fconf) = if let Some(tr) = self.tracks.get_mut(&key) {
                let x_pred = (tr.x + tr.vx * dt).clamp(0.0, warehouse.width);
                let y_pred = (tr.y + tr.vy * dt).clamp(0.0, warehouse.height);
                let rx = meas.x - x_pred;
                let ry = meas.y - y_pred;
                let err = rx.hypot(ry);

                let q = meas.confidence.clamp(0.15, 1.0);
                let low_conf_scale = if q < 0.45 {
                    ((q - 0.15) / 0.30).clamp(0.35, 1.0)
                } else {
                    1.0
                };
                let since_last = (now_s - tr.last_seen_s).max(0.0);
                // Filtro adaptativo criticamente amortecido:
                // - Baixa confiança ruidosa: passo reduzido sem alimentar velocidade;
                // - Micro-jitter (< 22 cm): ganho baixo para manter fonte imóvel;
                // - Salto abrupto (> 50 cm em quadro contínuo): porta Huber contra reflexões espúrias.
                let (eff_alpha, beta, vel_decay) = if since_last <= 0.15 && err > 0.50 {
                    let h = (0.36 / err).clamp(0.16, 0.75);
                    ((0.18 + 0.24 * q) * low_conf_scale * h, 0.0, 0.50)
                } else if err < 0.22 {
                    let soft = (0.45 + 0.55 * (err / 0.22)).clamp(0.45, 1.0);
                    ((0.12 + 0.16 * q) * low_conf_scale * soft, 0.0, 0.55)
                } else {
                    (
                        (0.18 + 0.26 * q) * low_conf_scale,
                        if q < 0.45 { 0.0 } else { 0.022 * q },
                        0.74,
                    )
                };

                tr.x = (x_pred + eff_alpha * rx).clamp(0.0, warehouse.width);
                tr.y = (y_pred + eff_alpha * ry).clamp(0.0, warehouse.height);
                tr.vx = (vel_decay * tr.vx + (beta / dt) * rx).clamp(-2.5, 2.5);
                tr.vy = (vel_decay * tr.vy + (beta / dt) * ry).clamp(-2.5, 2.5);
                tr.last_seen_s = now_s;
                tr.last_conf = (0.75 * tr.last_conf + 0.25 * meas.confidence).clamp(0.0, 1.0);
                tr.node_a = meas.node_a.clone();
                tr.node_b = meas.node_b.clone();
                (tr.x, tr.y, tr.last_conf)
            } else {
                self.tracks.insert(
                    key.clone(),
                    Track2dState {
                        x: meas.x,
                        y: meas.y,
                        vx: 0.0,
                        vy: 0.0,
                        last_seen_s: now_s,
                        last_conf: meas.confidence,
                        node_a: meas.node_a.clone(),
                        node_b: meas.node_b.clone(),
                    },
                );
                (meas.x, meas.y, meas.confidence)
            };

            out.push(TriangulatedSource {
                x: (fx * 1000.0).round() / 1000.0,
                y: (fy * 1000.0).round() / 1000.0,
                label: meas.label,
                node_a: meas.node_a,
                node_b: meas.node_b,
                confidence: fconf,
            });
        }

        // Retenção curta (~350 ms) entre sílabas e remoção de faixas expiradas
        let mut expired = Vec::new();
        for (key, tr) in &mut self.tracks {
            if seen_keys.contains(key) {
                continue;
            }
            let age = now_s - tr.last_seen_s;
            if age < 0.0 || age > self.hold_secs {
                expired.push(key.clone());
                continue;
            }
            tr.vx *= 0.78;
            tr.vy *= 0.78;
            tr.x = (tr.x + tr.vx * dt).clamp(0.0, warehouse.width);
            tr.y = (tr.y + tr.vy * dt).clamp(0.0, warehouse.height);
            let hold_conf = tr.last_conf * (1.0 - age / self.hold_secs) * 0.85;
            if hold_conf >= 0.10 {
                out.push(TriangulatedSource {
                    x: (tr.x * 1000.0).round() / 1000.0,
                    y: (tr.y * 1000.0).round() / 1000.0,
                    label: "TRIANGULADO".to_string(),
                    node_a: tr.node_a.clone(),
                    node_b: tr.node_b.clone(),
                    confidence: hold_conf,
                });
            }
        }
        for key in expired {
            self.tracks.remove(&key);
        }

        // Se 3+ nós gerarem interseções redundantes da mesma fonte (< 0,90 m), funde no centroide ponderado
        if out.len() <= 1 {
            return out;
        }
        let mut merged: Vec<TriangulatedSource> = Vec::with_capacity(out.len());
        let mut used = vec![false; out.len()];
        for i in 0..out.len() {
            if used[i] {
                continue;
            }
            used[i] = true;
            let mut w_sum = out[i].confidence.max(0.05);
            let mut wx = out[i].x * w_sum;
            let mut wy = out[i].y * w_sum;
            let mut best = out[i].clone();
            for j in (i + 1)..out.len() {
                if used[j] {
                    continue;
                }
                if (out[j].x - out[i].x).hypot(out[j].y - out[i].y) < 0.90 {
                    used[j] = true;
                    let w = out[j].confidence.max(0.05);
                    wx += out[j].x * w;
                    wy += out[j].y * w;
                    w_sum += w;
                    if out[j].confidence > best.confidence {
                        best = out[j].clone();
                    }
                }
            }
            best.x = ((wx / w_sum) * 1000.0).round() / 1000.0;
            best.y = ((wy / w_sum) * 1000.0).round() / 1000.0;
            merged.push(best);
        }

        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ray_triangulation_geometric_accuracy() {
        // Fonte em (2.0, 2.2) dentro de galpão 4x3m
        // Nó A em (3.2, 0.5, dir=180) e Nó B em (0.8, 0.5, dir=180)
        let sx = 2.0_f64;
        let sy = 2.2_f64;
        let deg_a = (sx - 3.2).atan2(-(sy - 0.5)).to_degrees();
        let deg_b = (sx - 0.8).atan2(-(sy - 0.5)).to_degrees();

        let pt = triangulate_rays(3.2, 0.5, deg_a, 0.8, 0.5, deg_b, 4.0, 3.0)
            .expect("Raios convergentes dentro do galpão devem cruzar");
        assert!((pt.0 - sx).abs() < 1e-6);
        assert!((pt.1 - sy).abs() < 1e-6);

        // Raios paralelos retornam None
        assert!(triangulate_rays(0.5, 0.5, 180.0, 2.5, 0.5, 180.0, 4.0, 3.0).is_none());
    }

    #[test]
    fn test_room_config_parses_both_obstacle_formats() {
        let raw = r#"{
          "warehouse": {
            "width": 5.0,
            "height": 4.0,
            "obstacles": [{"name":"Prensa","x":1.0,"y":1.0,"w":0.8,"h":0.6}, [2.5, 1.5, 0.5, 0.5]],
            "walls": [[0.0, 2.0, 3.0, 2.0]]
          },
          "nodes": {"A": {"x": 1.0, "y": 0.4, "mode": "180", "direction": 180}}
        }"#;
        let cfg: RoomConfig = serde_json::from_str(raw).unwrap();
        let cfg = cfg.sanitized();
        assert_eq!(cfg.warehouse.obstacles.len(), 2);
        assert_eq!(cfg.warehouse.obstacles[0].name, "Prensa");
        assert_eq!(cfg.warehouse.obstacles[1].name, "Máq 2");
        assert!(cfg.nodes.contains_key("Nó A"));
    }

    fn make_test_polar(peak_local_deg: f64) -> Vec<f32> {
        (0..72)
            .map(|b| {
                let center = -180.0 + (b as f64) * 5.0 + 2.5;
                let d = signed_angle_diff_deg(center, peak_local_deg);
                (-0.5 * (d / 12.0).powi(2)).exp() as f32
            })
            .collect()
    }

    fn make_ray(
        id: &str,
        x: f64,
        y: f64,
        direction_deg: f64,
        target_x: f64,
        target_y: f64,
        ray_err_deg: f64,
        polar_peak_err_deg: f64,
        conf: f64,
    ) -> ActiveNodeRay {
        let true_world = (target_x - x).atan2(-(target_y - y)).to_degrees();
        let world_deg = wrap_deg_360(true_world + ray_err_deg);
        let local_deg = signed_angle_diff_deg(world_deg, direction_deg);
        let true_local = signed_angle_diff_deg(true_world, direction_deg);
        ActiveNodeRay {
            node_id: id.to_string(),
            x,
            y,
            z: default_node_z(),
            mount: ArrayMount::Horizontal,
            world_deg,
            local_deg,
            mode: "360".to_string(),
            confidence: conf,
            spl_db: 0.0,
            direction_deg,
            srp_polar: make_test_polar(wrap_deg_360(true_local + polar_peak_err_deg)),
        }
    }

    #[test]
    fn test_etapa3_srp_lobe_fusion_and_gdop_confidence() {
        let wh = WarehouseConfig::default(); // 6x4m

        // Cruzamento agudo (~11.8°) vs cruzamento bem condicionado (~85°)
        let acute_a = make_ray("Nó A", 0.5, 0.5, 0.0, 4.0, 2.2, 0.0, 0.0, 0.9);
        let acute_b = make_ray("Nó B", 1.8, 0.5, 0.0, 4.0, 2.2, 0.0, 0.0, 0.9);
        let acute_res = triangulate_active_nodes(&[acute_a, acute_b], &wh);
        assert_eq!(acute_res.len(), 1);

        let orth_a = make_ray("Nó A", 0.6, 2.2, 0.0, 4.0, 2.2, 0.0, 0.0, 0.9);
        let orth_b = make_ray("Nó B", 4.0, 0.4, 0.0, 4.0, 2.2, 0.0, 0.0, 0.9);
        let orth_res = triangulate_active_nodes(&[orth_a, orth_b], &wh);
        assert_eq!(orth_res.len(), 1);
        assert!(
            acute_res[0].confidence < 0.70 * orth_res[0].confidence,
            "Cruzamento agudo (GDOP alto) deve reduzir confiança espacial (acute={:.3}, orth={:.3})",
            acute_res[0].confidence,
            orth_res[0].confidence
        );

        // Fusão por lóbulo SRP + 3º nó aproxima ponto de (2.4, 1.8) mesmo com desvio no raio
        let r_a = make_ray("Nó A", 0.6, 0.6, 180.0, 2.4, 1.8, 7.5, 0.0, 0.85);
        let r_b = make_ray("Nó B", 4.6, 0.6, 180.0, 2.4, 1.8, 0.0, 0.0, 0.90);
        let r_c = make_ray("Nó C", 2.4, 3.6, 0.0, 2.4, 1.8, 0.0, 0.0, 0.92);
        let raw_ab = triangulate_rays(r_a.x, r_a.y, r_a.world_deg, r_b.x, r_b.y, r_b.world_deg, wh.width, wh.height)
            .unwrap();
        let refined = triangulate_active_nodes(&[r_a, r_b, r_c], &wh);
        let ab = refined
            .iter()
            .find(|s| s.node_a == "Nó A" && s.node_b == "Nó B")
            .unwrap();
        let err_raw = (raw_ab.0 - 2.4).hypot(raw_ab.1 - 1.8);
        let err_ref = (ab.x - 2.4).hypot(ab.y - 1.8);
        assert!(
            err_ref + 0.05 < err_raw,
            "Refinamento por lóbulos SRP deve reduzir erro espacial (raw={:.3}m -> ref={:.3}m)",
            err_raw,
            err_ref
        );
    }

    #[test]
    fn test_etapa3_alpha_beta_tracker_smooths_jitter_and_rejects_spike() {
        let wh = WarehouseConfig::default();
        let mut tracker = TriangulationTracker::new();
        let (tx, ty) = (2.6, 2.2);

        let mut raw_errs = Vec::new();
        let mut trk_errs = Vec::new();

        for k in 0..14 {
            let jitter_a = if k % 2 == 0 { 6.0 } else { -6.0 };
            let jitter_b = if k % 2 == 0 { -5.0 } else { 5.0 };
            // No frame 11 injeta um salto espúrio severo mantendo cruzamento dentro do galpão
            let (err_a, err_b) = if k == 11 { (26.0, 22.0) } else { (jitter_a, jitter_b) };
            let r_a = make_ray("Nó A", 1.2, 0.5, 180.0, tx, ty, err_a, err_a, 0.78);
            let r_b = make_ray("Nó B", 3.6, 0.5, 180.0, tx, ty, err_b, err_b, 0.78);

            let raw = triangulate_active_nodes(&[r_a.clone(), r_b.clone()], &wh);
            let tracked = tracker.update(&[r_a, r_b], &wh, (k as f64) * 0.05, 0.05);
            assert_eq!(tracked.len(), 1);
            if k >= 3 {
                raw_errs.push((raw[0].x - tx).hypot(raw[0].y - ty));
                trk_errs.push((tracked[0].x - tx).hypot(tracked[0].y - ty));
            }
        }

        let mean_raw = raw_errs.iter().sum::<f64>() / (raw_errs.len() as f64);
        let mean_trk = trk_errs.iter().sum::<f64>() / (trk_errs.len() as f64);
        let spike_trk_err = trk_errs[11 - 3];
        let spike_raw_err = raw_errs[11 - 3];

        assert!(
            mean_trk < 0.65 * mean_raw,
            "Rastreador 2D deveria suavizar jitter angular (raw_médio={:.3}m, tracked_médio={:.3}m)",
            mean_raw,
            mean_trk
        );
        assert!(
            spike_trk_err < 0.50 * spike_raw_err,
            "Guarda de salto deveria amortecer glitch isolado (raw_spike={:.3}m, tracked_spike={:.3}m)",
            spike_raw_err,
            spike_trk_err
        );
    }

    #[test]
    fn test_etapa3_short_hold_bridges_syllable_gap_then_expires() {
        let wh = WarehouseConfig::default();
        let mut tracker = TriangulationTracker::new();
        let (tx, ty) = (3.0, 2.0);
        let r_a = make_ray("Nó A", 0.8, 0.6, 180.0, tx, ty, 0.0, 0.0, 0.90);
        let r_b = make_ray("Nó B", 4.8, 0.6, 180.0, tx, ty, 0.0, 0.0, 0.90);

        for k in 0..5 {
            let res = tracker.update(&[r_a.clone(), r_b.clone()], &wh, (k as f64) * 0.05, 0.05);
            assert_eq!(res.len(), 1);
        }

        // Pausa curta entre sílabas (até 300 ms <= 350 ms): deve manter marcação sem piscar
        let hold_150 = tracker.update(&[], &wh, 0.20 + 0.15, 0.05);
        assert_eq!(hold_150.len(), 1, "Deve segurar posição em pausa de 150 ms");
        assert!((hold_150[0].x - tx).hypot(hold_150[0].y - ty) < 0.10);

        let hold_300 = tracker.update(&[], &wh, 0.20 + 0.30, 0.05);
        assert_eq!(hold_300.len(), 1, "Deve segurar posição em pausa de 300 ms");

        // Silêncio prolongado (> 350 ms): deve expirar de forma limpa
        let expired = tracker.update(&[], &wh, 0.20 + 0.42, 0.05);
        assert!(expired.is_empty(), "Deve expirar após > 350 ms sem atividade");
    }

    #[test]
    fn test_ild_collinear_corridor_and_shallow_refinement() {
        let wh = WarehouseConfig::default(); // 4x3m

        // 1. Nó A (0.5, 1.5) e Nó B (3.5, 1.5) na mesma reta horizontal com fonte a 1,0 m de A e 2,0 m de B (tx=1.5)
        // Diferença teórica 1/r: 20*log10(2.0 / 1.0) = +6.02 dB mais alto em A
        let mut r_a = make_ray("Nó A", 0.5, 1.5, 0.0, 1.5, 1.5, 0.0, 0.0, 0.90);
        let mut r_b = make_ray("Nó B", 3.5, 1.5, 0.0, 1.5, 1.5, 0.0, 0.0, 0.90);
        r_a.spl_db = 82.02;
        r_b.spl_db = 76.00;
        let res = triangulate_active_nodes(&[r_a, r_b], &wh);
        assert_eq!(res.len(), 1, "Raios colineares opostos devem triangular via ILD");
        assert!(
            (res[0].x - 1.5).abs() < 0.08 && (res[0].y - 1.5).abs() < 0.08,
            "ILD deveria cravar fonte em x=1.5m (obteve x={:.3}m, y={:.3}m)",
            res[0].x,
            res[0].y
        );

        // 2. Cruzamento raso (~9.3°) com forte gradiente ILD (Nó B ~2x mais perto da fonte)
        let (tx, ty) = (1.9_f64, 2.2_f64);
        let mut s_a = make_ray("Nó A", 0.5, 0.4, 180.0, tx, ty, -2.0, -2.0, 0.85);
        let mut s_b = make_ray("Nó B", 1.3, 1.1, 180.0, tx, ty, 2.0, 2.0, 0.85);
        let da_true = (tx - 0.5).hypot(ty - 0.4);
        let db_true = (tx - 1.3).hypot(ty - 1.1);
        let true_ild = 20.0 * (db_true / da_true).log10();
        s_a.spl_db = 82.0 + true_ild;
        s_b.spl_db = 82.0;
        let mut no_ild_a = s_a.clone();
        let mut no_ild_b = s_b.clone();
        no_ild_a.spl_db = 0.0;
        no_ild_b.spl_db = 0.0;
        let raw = triangulate_active_nodes(&[no_ild_a, no_ild_b], &wh);
        let fused = triangulate_active_nodes(&[s_a, s_b], &wh);
        let err_raw = (raw[0].x - tx).hypot(raw[0].y - ty);
        let err_fused = (fused[0].x - tx).hypot(fused[0].y - ty);
        assert!(
            err_fused + 0.15 < err_raw,
            "Fusão DOA+ILD deveria reduzir erro longitudinal em ângulo raso (raw={:.3}m, fused={:.3}m)",
            err_raw,
            err_fused
        );
    }

    #[test]
    fn test_los_wall_occlusion_prefers_clear_path() {
        let mut wh = WarehouseConfig::default(); // 4x3m
        // Parede interna bloqueando a visada do Nó C até a fonte real em (2.0, 2.2)
        wh.walls.push([0.4, 2.6, 3.6, 2.6]);
        let (tx, ty) = (2.0, 2.2);

        let r_a = make_ray("Nó A", 0.8, 0.5, 180.0, tx, ty, 0.0, 0.0, 0.90);
        let r_b = make_ray("Nó B", 3.2, 0.5, 180.0, tx, ty, 0.0, 0.0, 0.90);
        // Nó C atrás da parede tentando cruzar com ângulo desviado por eco
        let r_c = make_ray("Nó C", 2.0, 2.9, 0.0, 1.3, 1.5, 0.0, 0.0, 0.85);

        let res = triangulate_active_nodes(&[r_a, r_b, r_c], &wh);
        assert_eq!(res.len(), 1, "Deve filtrar interseções bloqueadas pela parede interna");
        assert_eq!(res[0].node_a, "Nó A");
        assert_eq!(res[0].node_b, "Nó B");
        assert!((res[0].x - tx).hypot(res[0].y - ty) < 0.05);
    }

    #[test]
    fn test_ild_3d_accounts_for_different_node_heights() {
        let mut wh = WarehouseConfig::default(); // 4x3m
        wh.source_z = 1.2;

        // Nó A baixo (z=1.2m) e Nó B alto na parede (z=3.2m), mesma distância horizontal de 1,5m (tx=2.0)
        // Em 3D: dA = 1.5m, dB = hypot(1.5, 2.0) = 2.5m => B é ~4.44 dB mais baixo apesar de estar no centro XY
        let mut r_a = make_ray("Nó A", 0.5, 1.5, 90.0, 2.0, 1.5, 0.0, 0.0, 0.90);
        let mut r_b = make_ray("Nó B", 3.5, 1.5, -90.0, 2.0, 1.5, 0.0, 0.0, 0.90);
        r_a.z = 1.2;
        r_b.z = 3.2;
        r_a.mount = ArrayMount::Vertical;
        r_b.mount = ArrayMount::Vertical;
        let true_ild = 20.0 * (2.5_f64 / 1.5_f64).log10();
        r_a.spl_db = 78.0 + true_ild;
        r_b.spl_db = 78.0;

        let res = triangulate_active_nodes(&[r_a, r_b], &wh);
        assert_eq!(res.len(), 1);
        assert!(
            (res[0].x - 2.0).abs() < 0.08 && (res[0].y - 1.5).abs() < 0.08,
            "ILD 3D deveria manter fonte no centro (x=2.0m) compensando altura Z diferente (obteve x={:.3}m, y={:.3}m)",
            res[0].x,
            res[0].y
        );
    }

    #[test]
    fn test_global_consensus_rejects_specular_ghost_from_third_node() {
        let wh = WarehouseConfig::default(); // 4x3 m
        let (tx, ty) = (2.0_f64, 1.6_f64);
        let r_a = make_ray("Nó A", 0.5, 0.4, 180.0, tx, ty, 0.0, 0.0, 0.90);
        let r_b = make_ray("Nó B", 3.5, 0.4, 180.0, tx, ty, 0.0, 0.0, 0.90);
        // Nó C travado na reflexão de parede (aponta para 3.6, 2.0), com lóbulo direto residual de 0.45
        let mut r_c = make_ray("Nó C", 2.0, 2.8, 0.0, 3.6, 2.0, 0.0, 0.0, 0.85);
        let true_local_c = signed_angle_diff_deg((tx - 2.0).atan2(-(ty - 2.8)).to_degrees(), 0.0);
        let direct = make_test_polar(true_local_c);
        for (v, d) in r_c.srp_polar.iter_mut().zip(direct.iter()) {
            *v = v.max(0.45 * d);
        }
        // Documenta o cenário: o cruzamento A-C sem consenso cai longe da fonte (~(2.92, 2.34))
        let ghost = triangulate_rays(
            r_a.x,
            r_a.y,
            r_a.world_deg,
            r_c.x,
            r_c.y,
            r_c.world_deg,
            wh.width,
            wh.height,
        )
        .unwrap();
        assert!((ghost.0 - tx).hypot(ghost.1 - ty) > 1.0);
        let res = triangulate_active_nodes(&[r_a, r_b, r_c], &wh);
        assert!(!res.is_empty());
        for s in &res {
            assert!(
                (s.x - tx).hypot(s.y - ty) < 0.30,
                "fantasma não rejeitado: ({:.2},{:.2})",
                s.x,
                s.y
            );
        }
    }
}

