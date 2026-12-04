use crate::config::{AppConfig, ModManagerKind};
use crate::discovery::DiscoveredEnvironment;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataLayer {
    pub tag: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedModLayout {
    pub mod_manager: ModManagerKind,
    pub active_profile: Option<String>,
    /// Ordered lowest -> highest priority Data directories (Game Data, MO2 mods, Overwrite, My Games/Data).
    pub data_layers: Vec<DataLayer>,
    /// Effective Plugins.txt path (MO2 profile-local if present, otherwise standard AppData).
    pub plugins_txt: Option<PathBuf>,
    /// Effective StarfieldCustom.ini path.
    pub custom_ini: Option<PathBuf>,
    /// Effective StarfieldPrefs.ini path.
    pub prefs_ini: Option<PathBuf>,
    /// Extra directories to check for Papyrus/SFSE/crash logs (e.g., MO2 overwrite).
    pub extra_log_roots: Vec<PathBuf>,
    /// Enabled mod names (from MO2 modlist.txt or Vortex deployment manifest).
    pub managed_mod_names: Vec<String>,
}

fn strip_qt_byte_array(val: &str) -> String {
    let t = val.trim();
    if let Some(inner) = t.strip_prefix("@ByteArray(").and_then(|s| s.strip_suffix(')')) {
        return inner.to_string();
    }
    t.trim_matches('"').to_string()
}

fn parse_mo2_ini(ini_path: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(raw) = fs::read_to_string(ini_path) else {
        return map;
    };
    let mut section = String::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with(';') || t.starts_with('#') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            section = t[1..t.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        if let Some(eq) = t.find('=') {
            let k = t[..eq].trim().to_ascii_lowercase();
            let v = strip_qt_byte_array(&t[eq + 1..]);
            map.insert(format!("{}.{}", section, k), v);
        }
    }
    map
}

fn resolve_mo2_path(raw: Option<&String>, base_dir: &Path, default_sub: &str) -> PathBuf {
    match raw {
        Some(v) if !v.is_empty() => {
            let expanded = v.replace("%BASE_DIR%", &base_dir.to_string_lossy());
            let p = PathBuf::from(expanded);
            if p.is_absolute() {
                p
            } else {
                base_dir.join(p)
            }
        }
        _ => base_dir.join(default_sub),
    }
}

pub fn resolve_mod_layout(cfg: &AppConfig, env: &DiscoveredEnvironment) -> ResolvedModLayout {
    let mut data_layers = Vec::new();
    if let Some(ref gr) = env.game_root {
        let data = gr.join("Data");
        if data.exists() {
            data_layers.push(DataLayer {
                tag: "GameData".to_string(),
                path: data,
            });
        }
    }

    let mut plugins_txt = env.plugins_txt.clone();
    let mut custom_ini = env.docs_root.as_ref().map(|d| d.join("StarfieldCustom.ini"));
    let mut prefs_ini = env.docs_root.as_ref().map(|d| d.join("StarfieldPrefs.ini"));
    let mut extra_log_roots = Vec::new();
    let mut active_profile = None;
    let mut managed_mod_names = Vec::new();

    match env.detected_mod_manager {
        ModManagerKind::Mo2 => {
            if let Some(ref inst_dir) = env.mo2_instance_dir {
                let ini_map = parse_mo2_ini(&inst_dir.join("ModOrganizer.ini"));
                let base_dir = ini_map
                    .get("settings.base_directory")
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| inst_dir.clone());
                let mods_dir = resolve_mo2_path(ini_map.get("settings.mod_directory"), &base_dir, "mods");
                let overwrite_dir =
                    resolve_mo2_path(ini_map.get("settings.overwrite_directory"), &base_dir, "overwrite");
                let profiles_dir =
                    resolve_mo2_path(ini_map.get("settings.profiles_directory"), &base_dir, "profiles");

                let profile_name = cfg
                    .mod_manager
                    .mo2_profile
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| ini_map.get("general.selected_profile").cloned());

                if let Some(ref prof) = profile_name {
                    active_profile = Some(prof.clone());
                    let prof_dir = profiles_dir.join(prof);

                    // Profile-local plugins.txt & INIs override global ones when present
                    let prof_plugins = prof_dir.join("plugins.txt");
                    if prof_plugins.exists() {
                        plugins_txt = Some(prof_plugins);
                    }
                    let prof_custom = prof_dir.join("starfieldcustom.ini");
                    if prof_custom.exists() {
                        custom_ini = Some(prof_custom);
                    }
                    let prof_prefs = prof_dir.join("starfieldprefs.ini");
                    if prof_prefs.exists() {
                        prefs_ini = Some(prof_prefs);
                    }

                    // modlist.txt lists highest priority first; reverse to layer lowest -> highest
                    let modlist_path = prof_dir.join("modlist.txt");
                    if let Ok(raw_list) = fs::read_to_string(&modlist_path) {
                        let mut enabled: Vec<String> = raw_list
                            .lines()
                            .filter_map(|l| l.trim().strip_prefix('+').map(|s| s.to_string()))
                            .collect();
                        enabled.reverse();
                        for mod_name in &enabled {
                            let mod_path = mods_dir.join(mod_name);
                            if mod_path.exists() {
                                data_layers.push(DataLayer {
                                    tag: format!("MO2:{}", mod_name),
                                    path: mod_path,
                                });
                            }
                        }
                        managed_mod_names = enabled;
                    }
                }

                if overwrite_dir.exists() {
                    data_layers.push(DataLayer {
                        tag: "MO2:Overwrite".to_string(),
                        path: overwrite_dir.clone(),
                    });
                    extra_log_roots.push(overwrite_dir);
                }
            }
        }
        ModManagerKind::Vortex => {
            if let Some(ref dep_path) = env.vortex_deployment_json {
                if let Ok(raw) = fs::read_to_string(dep_path) {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                        if let Some(files) = val.get("files").and_then(|f| f.as_array()) {
                            let mut mods = std::collections::BTreeSet::new();
                            for f in files {
                                if let Some(src) = f.get("source").and_then(|s| s.as_str()) {
                                    mods.insert(src.to_string());
                                }
                            }
                            managed_mod_names = mods.into_iter().collect();
                        }
                    }
                }
            }
        }
        ModManagerKind::Direct | ModManagerKind::Auto => {}
    }

    if let Some(ref docs) = env.docs_root {
        let docs_data = docs.join("Data");
        if docs_data.exists() {
            data_layers.push(DataLayer {
                tag: "MyGamesData".to_string(),
                path: docs_data,
            });
        }
    }

    ResolvedModLayout {
        mod_manager: env.detected_mod_manager,
        active_profile,
        data_layers,
        plugins_txt,
        custom_ini,
        prefs_ini,
        extra_log_roots,
        managed_mod_names,
    }
}
