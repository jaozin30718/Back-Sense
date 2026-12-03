//! Persistência embutida em SQLite (`backsense.db`) para medições Leq/Pico,
//! alertas ocupacionais NR-15 / ISO 45001 e geração de relatórios (JSON + CSV).

use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize)]
pub struct MeasurementRow {
    pub time_label: String,
    pub node_id: String,
    pub leq: f64,
    pub peak: f64,
    pub events: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlertRow {
    pub time_label: String,
    pub node_id: String,
    #[serde(rename = "type")]
    pub alert_type: String,
    pub spl_value: f64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeSummaryRow {
    pub node_id: String,
    pub avg_leq: f64,
    pub max_peak: f64,
    pub total_events: i64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ReportsData {
    pub period: String,
    pub history: Vec<MeasurementRow>,
    pub alerts: Vec<AlertRow>,
    pub summary: Vec<NodeSummaryRow>,
}

/// Retorna `(ano, mes, dia, hora, min, seg)` locais em Unix (ou UTC em outros SOs sem `libc`).
pub fn local_ymdhms() -> (i32, u32, u32, u32, u32, u32) {
    #[cfg(unix)]
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        return (
            tm.tm_year + 1900,
            (tm.tm_mon + 1) as u32,
            tm.tm_mday as u32,
            tm.tm_hour as u32,
            tm.tm_min as u32,
            tm.tm_sec as u32,
        );
    }

    #[cfg(not(unix))]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400) as u32;
        let hour = rem / 3600;
        let min = (rem % 3600) / 60;
        let sec = rem % 60;

        // Algoritmo civil de Howard Hinnant a partir de dias desde 1970-01-01
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
        let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
        (year, m, d, hour, min, sec)
    }
}

pub fn now_local_datetime() -> String {
    let (y, m, d, hh, mm, ss) = local_ymdhms();
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", y, m, d, hh, mm, ss)
}

pub struct NoiseDatabase {
    conn: Mutex<Connection>,
}

impl NoiseDatabase {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let conn = Connection::open(path).map_err(|e| format!("SQLite open error: {}", e))?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn init_schema(conn: &Connection) -> Result<(), String> {
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS measurements (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp TEXT NOT NULL,
                node_id TEXT NOT NULL,
                leq REAL NOT NULL,
                peak REAL NOT NULL,
                events_count INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_meas_ts ON measurements(timestamp);
            CREATE INDEX IF NOT EXISTS idx_meas_node ON measurements(node_id);

            CREATE TABLE IF NOT EXISTS alerts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp TEXT NOT NULL,
                node_id TEXT NOT NULL,
                type TEXT NOT NULL,
                spl_value REAL NOT NULL,
                message TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_alerts_ts ON alerts(timestamp);
            CREATE INDEX IF NOT EXISTS idx_alerts_node ON alerts(node_id);
            "#,
        )
        .map_err(|e| format!("SQLite schema error: {}", e))
    }

    pub fn save_aggregation(&self, node_id: &str, leq: f64, peak: f64, events_count: i64) {
        let ts = now_local_datetime();
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO measurements (timestamp, node_id, leq, peak, events_count) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![ts, node_id, leq, peak, events_count],
        );
    }

    pub fn save_alert(&self, node_id: &str, alert_type: &str, spl_value: f64, message: &str) {
        let ts = now_local_datetime();
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO alerts (timestamp, node_id, type, spl_value, message) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![ts, node_id, alert_type, spl_value, message],
        );
    }

    pub fn get_reports(&self, period: &str) -> ReportsData {
        let (days_mod, time_fmt, clean_period) = match period {
            "weekly" => ("-7 days", "%Y-%m-%d", "weekly"),
            "monthly" => ("-30 days", "%Y-%m-%d", "monthly"),
            _ => ("-1 days", "%Y-%m-%d %H:%M:00", "daily"),
        };

        let Ok(conn) = self.conn.lock() else {
            return ReportsData {
                period: clean_period.to_string(),
                ..Default::default()
            };
        };

        let mut history_groups: BTreeMap<(String, String), (Vec<f64>, f64, i64)> = BTreeMap::new();
        let mut summary_groups: BTreeMap<String, (Vec<f64>, f64, i64)> = BTreeMap::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT strftime(?1, timestamp) AS time_label, node_id, leq, peak, events_count
             FROM measurements
             WHERE timestamp >= datetime('now', 'localtime', ?2)
             ORDER BY timestamp ASC, node_id ASC",
        ) {
            if let Ok(rows) = stmt.query_map(params![time_fmt, days_mod], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, f64>(2)?,
                    row.get::<_, f64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            }) {
                for (time_label, node_id, leq, peak, events) in rows.flatten() {
                    let h = history_groups
                        .entry((time_label, node_id.clone()))
                        .or_insert_with(|| (Vec::new(), 0.0, 0));
                    h.0.push(leq);
                    h.1 = h.1.max(peak);
                    h.2 += events;

                    let s = summary_groups
                        .entry(node_id)
                        .or_insert_with(|| (Vec::new(), 0.0, 0));
                    s.0.push(leq);
                    s.1 = s.1.max(peak);
                    s.2 += events;
                }
            }
        }

        let history: Vec<MeasurementRow> = history_groups
            .into_iter()
            .map(|((time_label, node_id), (leqs, peak, events))| MeasurementRow {
                time_label,
                node_id,
                leq: (energy_leq_db(&leqs) * 10.0).round() / 10.0,
                peak: (peak * 10.0).round() / 10.0,
                events,
            })
            .collect();

        let mut alerts = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT timestamp, node_id, type, ROUND(spl_value, 1), message
             FROM alerts
             WHERE timestamp >= datetime('now', 'localtime', ?1)
             ORDER BY timestamp DESC
             LIMIT 200",
        ) {
            if let Ok(rows) = stmt.query_map(params![days_mod], |row| {
                Ok(AlertRow {
                    time_label: row.get::<_, String>(0)?,
                    node_id: row.get::<_, String>(1)?,
                    alert_type: row.get::<_, String>(2)?,
                    spl_value: row.get::<_, f64>(3)?,
                    message: row.get::<_, String>(4)?,
                })
            }) {
                for r in rows.flatten() {
                    alerts.push(r);
                }
            }
        }

        let summary: Vec<NodeSummaryRow> = summary_groups
            .into_iter()
            .map(|(node_id, (leqs, peak, total_events))| NodeSummaryRow {
                node_id,
                avg_leq: (energy_leq_db(&leqs) * 10.0).round() / 10.0,
                max_peak: (peak * 10.0).round() / 10.0,
                total_events,
            })
            .collect();

        ReportsData {
            period: clean_period.to_string(),
            history,
            alerts,
            summary,
        }
    }

    pub fn export_csv(&self, period: &str) -> String {
        let rep = self.get_reports(period);
        let mut csv = String::from("secao,data_hora,no,leq_ou_spl_db,pico_db,eventos,gravidade_ou_nr15,detalhes\n");
        for h in &rep.history {
            let nr15 = if h.leq >= 85.0 {
                "EXCEDIDO (>85 dB(A))"
            } else if h.leq >= 82.0 {
                "ACAO REQUERIDA (>=82 dB(A))"
            } else {
                "CONFORME"
            };
            let dose_pct = nr15_dose_8h_pct(h.leq);
            let exp_txt = nr15_max_exposure_minutes(h.leq)
                .map(format_exposure_duration)
                .unwrap_or_else(|| "> 8h".to_string());
            csv.push_str(&format!(
                "MEDICAO,{},{},{:.1},{:.1},{},{},\"Dose 8h (q=5dB): {:.1}% | Limite: {}\"\n",
                h.time_label, h.node_id, h.leq, h.peak, h.events, nr15, dose_pct, exp_txt
            ));
        }
        for a in &rep.alerts {
            let msg_clean = a.message.replace('"', "'");
            csv.push_str(&format!(
                "ALERTA,{},{},{:.1},0,0,{},\"{}\"\n",
                a.time_label, a.node_id, a.spl_value, a.alert_type, msg_clean
            ));
        }
        csv
    }
}

/// Calcula a dose sonora projetada para jornada de 8h segundo Anexo 1 da NR-15 (q = 5 dB, Lref = 85 dB(A)).
pub fn nr15_dose_8h_pct(leq_dba: f64) -> f64 {
    if !leq_dba.is_finite() || leq_dba <= 1.0 {
        return 0.0;
    }
    (100.0 * 2.0_f64.powf((leq_dba - 85.0) / 5.0)).clamp(0.0, 99999.0)
}

/// Tempo máximo permitido de exposição em minutos segundo Anexo 1 da NR-15 (q = 5 dB, 480 min @ 85 dB(A)).
/// Retorna `None` abaixo de 80 dB(A) (abaixo do nível de ação NHO-01; jornada de 8h livre).
pub fn nr15_max_exposure_minutes(spl_dba: f64) -> Option<f64> {
    if !spl_dba.is_finite() || spl_dba < 80.0 {
        return None;
    }
    Some((480.0 * 2.0_f64.powf((85.0 - spl_dba) / 5.0)).clamp(0.1, 1440.0))
}

pub fn format_exposure_duration(minutes: f64) -> String {
    let total_sec = (minutes.max(0.0) * 60.0).round() as u64;
    let h = total_sec / 3600;
    let m = (total_sec % 3600) / 60;
    let s = total_sec % 60;
    if h > 0 {
        format!("{}h {:02}m", h, m)
    } else if m > 0 {
        format!("{}m {:02}s", m, s)
    } else {
        format!("{}s", s)
    }
}

/// Calcula o nível equivalente energético (`Leq`) em dB a partir de amostras em dB.
pub fn energy_leq_db(samples_db: &[f64]) -> f64 {
    if samples_db.is_empty() {
        return 0.0;
    }
    let mean_pow: f64 = samples_db
        .iter()
        .map(|&d| 10.0_f64.powf(d.clamp(0.0, 140.0) / 10.0))
        .sum::<f64>()
        / (samples_db.len() as f64);
    10.0 * mean_pow.max(1e-12).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sqlite_save_aggregation_alerts_and_reports() {
        let db = NoiseDatabase::open_in_memory().expect("open_in_memory");
        db.save_aggregation("Nó A", 78.4, 83.2, 4);
        db.save_aggregation("Nó B", 86.1, 91.5, 9);
        db.save_alert(
            "Nó B",
            "CRITICAL",
            86.1,
            "ALERTA NR-15: Limite de tolerancia excedido (86.1 dB)",
        );

        let rep = db.get_reports("daily");
        assert_eq!(rep.history.len(), 2);
        assert_eq!(rep.alerts.len(), 1);
        assert_eq!(rep.summary.len(), 2);
        assert_eq!(rep.alerts[0].alert_type, "CRITICAL");

        let csv = db.export_csv("daily");
        assert!(csv.contains("MEDICAO"));
        assert!(csv.contains("ALERTA"));
        assert!(csv.contains("Nó B"));
    }

    #[test]
    fn test_energy_leq_computation() {
        let leq = energy_leq_db(&[80.0, 80.0]);
        assert!((leq - 80.0).abs() < 1e-6);
        let leq_mixed = energy_leq_db(&[70.0, 90.0]);
        // Média energética de 70 dB e 90 dB fica ~87.0 dB (muito maior que média aritmética 80)
        assert!(leq_mixed > 86.5 && leq_mixed < 87.5);

        assert!(nr15_max_exposure_minutes(78.0).is_none());
        assert!((nr15_max_exposure_minutes(85.0).unwrap() - 480.0).abs() < 1e-6);
        assert!((nr15_max_exposure_minutes(90.0).unwrap() - 240.0).abs() < 1e-6);
        assert!((nr15_max_exposure_minutes(95.0).unwrap() - 120.0).abs() < 1e-6);
        assert_eq!(format_exposure_duration(480.0), "8h 00m");
        assert_eq!(format_exposure_duration(240.0), "4h 00m");
        assert_eq!(format_exposure_duration(7.5), "7m 30s");
    }

    #[test]
    fn test_reports_use_logarithmic_energy_leq() {
        let db = NoiseDatabase::open_in_memory().expect("open_in_memory");
        db.save_aggregation("Nó A", 70.0, 75.0, 1);
        db.save_aggregation("Nó A", 90.0, 95.0, 2);

        let rep = db.get_reports("daily");
        assert_eq!(rep.summary.len(), 1);
        // Média energética de 70 dB e 90 dB é ~87.0 dB (aritmética seria 80.0)
        assert!(
            (rep.summary[0].avg_leq - 87.0).abs() <= 0.2,
            "avg_leq deveria ser ~87.0 dB, obteve {}",
            rep.summary[0].avg_leq
        );
        assert_eq!(rep.summary[0].total_events, 3);
    }
}

