//! Persistência de perfis completos de configuração de áudio (`DspConfig`) em arquivos JSON na pasta `perfis/`.

use crate::dsp::DspConfig;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Perfil completo de áudio salvo em JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioProfile {
    #[serde(default = "default_profile_version")]
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub saved_at_unix: u64,
    pub dsp_config: DspConfig,
}

fn default_profile_version() -> u32 {
    1
}

/// Metadados resumidos de um perfil salvo para listagem na interface Web.
#[derive(Debug, Clone, Serialize)]
pub struct AudioProfileInfo {
    pub filename: String,
    pub name: String,
    pub saved_at_unix: u64,
    pub size_bytes: u64,
}

/// Gerenciador de leitura/escrita de perfis `.json` no servidor.
pub struct ProfileStore {
    dir: PathBuf,
}

impl ProfileStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Salva um perfil em `perfis/<slug>.json`, sobrescrecrevendo se o mesmo nome normalizado já existir.
    pub fn save(&self, name: &str, dsp_config: DspConfig) -> io::Result<AudioProfileInfo> {
        let trimmed = name.trim();
        let display_name = if trimmed.is_empty() {
            "Perfil de Áudio".to_string()
        } else {
            trimmed.chars().take(64).collect()
        };

        let slug = sanitize_profile_slug(&display_name);
        let filename = format!("{}.json", slug);
        if !is_safe_profile_filename(&filename) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Nome de perfil inválido",
            ));
        }

        fs::create_dir_all(&self.dir)?;
        let saved_at_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let profile = AudioProfile {
            version: 1,
            name: display_name,
            saved_at_unix,
            dsp_config: dsp_config.sanitized(),
        };

        let json = serde_json::to_vec_pretty(&profile)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let path = self.dir.join(&filename);
        fs::write(&path, &json)?;

        Ok(AudioProfileInfo {
            filename,
            name: profile.name,
            saved_at_unix: profile.saved_at_unix,
            size_bytes: json.len() as u64,
        })
    }

    /// Lista todos os perfis `.json` válidos presentes em `perfis/`.
    pub fn list(&self) -> Vec<AudioProfileInfo> {
        let mut items = Vec::new();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return items;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(filename) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !is_safe_profile_filename(filename) {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let Ok(parsed) = serde_json::from_slice::<AudioProfile>(&bytes) else {
                continue;
            };
            items.push(AudioProfileInfo {
                filename: filename.to_string(),
                name: parsed.name,
                saved_at_unix: parsed.saved_at_unix,
                size_bytes: bytes.len() as u64,
            });
        }

        items.sort_by(|a, b| {
            b.saved_at_unix
                .cmp(&a.saved_at_unix)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        items
    }

    /// Carrega e valida um perfil salvo pelo nome do arquivo `.json`.
    pub fn load(&self, filename: &str) -> io::Result<AudioProfile> {
        let bytes = self.read_raw(filename)?;
        let mut parsed: AudioProfile = serde_json::from_slice(&bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        parsed.dsp_config = parsed.dsp_config.sanitized();
        Ok(parsed)
    }

    /// Lê os bytes brutos de um arquivo `.json` de perfil validado.
    pub fn read_raw(&self, filename: &str) -> io::Result<Vec<u8>> {
        if !is_safe_profile_filename(filename) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Nome de arquivo inválido",
            ));
        }
        fs::read(self.dir.join(filename))
    }

    /// Remove um arquivo `.json` de perfil salvo.
    pub fn delete(&self, filename: &str) -> io::Result<()> {
        if !is_safe_profile_filename(filename) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Nome de arquivo inválido",
            ));
        }
        fs::remove_file(self.dir.join(filename))
    }
}

fn fold_pt_char(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' | 'Á' | 'À' | 'Â' | 'Ã' | 'Ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
        'ç' | 'Ç' => 'c',
        _ => c,
    }
}

/// Converte um nome legível de perfil em um slug seguro para arquivo no disco.
pub fn sanitize_profile_slug(name: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for raw in name.chars() {
        let ch = fold_pt_char(raw).to_ascii_lowercase();
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_sep = false;
        } else if (ch.is_whitespace() || ch == '-' || ch == '_' || ch == '.')
            && !out.is_empty()
            && !prev_sep
        {
            out.push('_');
            prev_sep = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        "perfil_audio".to_string()
    } else {
        out
    }
}

/// Valida nome de arquivo `.json` impedindo travessia de diretórios.
pub fn is_safe_profile_filename(name: &str) -> bool {
    !name.is_empty()
        && name.ends_with(".json")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::ListenMode;

    #[test]
    fn test_save_list_load_delete_profile_roundtrip() {
        let tmp = std::env::temp_dir().join(format!(
            "detector_profiles_test_{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = ProfileStore::new(tmp.clone());

        let mut cfg = DspConfig::default();
        cfg.listen_mode = ListenMode::StereoM1M2;
        cfg.beamformer_auto = false;
        cfg.beamformer_angle_deg = -45.0;
        cfg.hpf_hz = 220.0;
        cfg.spectral_enabled = true;
        cfg.spectral_strength_pct = 90.0;
        cfg.spectral_floor_db = -28.0;
        cfg.master_gain_db = 6.5;

        let saved = store.save("Sala Silenciosa (Padrão)", cfg).unwrap();
        assert_eq!(saved.filename, "sala_silenciosa_padrao.json");
        assert!(tmp.join(&saved.filename).exists());

        let listed = store.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Sala Silenciosa (Padrão)");

        let loaded = store.load(&saved.filename).unwrap();
        assert_eq!(loaded.version, 1);
        assert_eq!(loaded.dsp_config.listen_mode, ListenMode::StereoM1M2);
        assert!(!loaded.dsp_config.beamformer_auto);
        assert!((loaded.dsp_config.beamformer_angle_deg - (-45.0)).abs() < 1e-6);
        assert!(loaded.dsp_config.spectral_enabled);
        assert!((loaded.dsp_config.spectral_strength_pct - 90.0).abs() < 1e-6);

        store.delete(&saved.filename).unwrap();
        assert!(store.list().is_empty());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_profile_filename_sanitization_and_traversal_guard() {
        assert_eq!(sanitize_profile_slug("Laboratório #1 - Ventoinha"), "laboratorio_1_ventoinha");
        assert_eq!(sanitize_profile_slug("...///"), "perfil_audio");
        assert!(is_safe_profile_filename("sala_1.json"));
        assert!(!is_safe_profile_filename("../secret.json"));
        assert!(!is_safe_profile_filename("sub/file.json"));
        assert!(!is_safe_profile_filename("file.txt"));
        assert!(!is_safe_profile_filename(""));
    }
}

