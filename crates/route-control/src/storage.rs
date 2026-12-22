use crate::{AppPreference, Machine, Profile, Route, Rules, Settings, State, Stats};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

#[cfg(windows)]
fn hidden_command(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut command = std::process::Command::new(program);
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    command
}

pub fn default_data_dir() -> Result<PathBuf, String> {
    #[cfg(target_os = "windows")]
    let root = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .ok_or("APPDATA is not set.")?;
    #[cfg(not(target_os = "windows"))]
    let root = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("HOME is not set.")?
        .join("Library/Application Support");
    Ok(root.join("any-app-any-speaker"))
}
pub fn random_hex() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| format!("Could not obtain a secure random token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
/// Restrict the containing directory before writing any secret.
pub fn secure_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    #[cfg(windows)]
    {
        let identity = hidden_command("whoami")
            .output()
            .map_err(|e| e.to_string())?;
        if !identity.status.success() {
            return Err("Could not identify the current user to protect daemon files.".into());
        }
        let user = String::from_utf8_lossy(&identity.stdout).trim().to_string();
        let result = hidden_command("icacls")
            .arg(dir)
            .args(["/inheritance:r", "/grant:r", &format!("{user}:(OI)(CI)F")])
            .output()
            .map_err(|e| e.to_string())?;
        if !result.status.success() {
            return Err("Could not restrict daemon files to the current user.".into());
        }
    }
    Ok(())
}
fn private_file(path: &Path) -> std::io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
pub fn token(dir: &Path) -> Result<String, String> {
    secure_dir(dir)?;
    let path = dir.join("api-token");
    match fs::read_to_string(&path) {
        Ok(value) => validate_token(value),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let value = random_hex()?;
            match private_file(&path) {
                Ok(mut file) => {
                    file.write_all(value.as_bytes())
                        .and_then(|_| file.sync_all())
                        .map_err(|e| e.to_string())?;
                    Ok(value)
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    validate_token(fs::read_to_string(path).map_err(|e| e.to_string())?)
                }
                Err(e) => Err(e.to_string()),
            }
        }
        Err(e) => Err(e.to_string()),
    }
}
/// Held open by the daemon. OS releases the lock even after an unclean exit.
pub fn lock(dir: &Path) -> Result<fs::File, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("daemon.lock"))
        .map_err(|e| e.to_string())?;
    file.try_lock().map_err(|_| "Another audio-routed instance is using this data directory. Choose a separate --data-dir for tests.".to_string())?;
    Ok(file)
}
fn validate_token(value: String) -> Result<String, String> {
    let value = value.trim().to_string();
    if value.len() < 32 || !value.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(
            "The API token file is invalid; restore it or remove it while the daemon is stopped."
                .into(),
        );
    }
    Ok(value)
}
/// The durable projection is deliberately independent of telemetry and peer claims.
pub fn durable(state: &State) -> Value {
    let mut prefs = state.app_preferences.clone();
    for app in state
        .apps
        .iter()
        .filter(|a| a.machine_id == state.this_machine_id && !a.id.starts_with("pid:"))
    {
        prefs.insert(app.id.clone(), AppPreference::from(app));
    }
    prefs.retain(|id, _| !id.starts_with("pid:") && id != "test:music" && !crate::is_input(id));
    let routes: Vec<_> = state.routes.iter().filter(|r| r.source_machine_id == state.this_machine_id && !r.app_id.starts_with("pid:") && r.app_id!="test:music" && !crate::is_input(&r.app_id))
        .map(|r| json!({"id":r.id,"source_machine_id":r.source_machine_id,"app_id":r.app_id,"destination_machine_id":r.destination_machine_id,"output_id":r.output_id,"profile":r.profile,"follow_default_output":r.follow_default_output,"home_output_id":r.home_output_id,"home_follows_default":r.home_follows_default})).collect();
    let macs: BTreeMap<_, _> = state
        .machines
        .iter()
        .filter_map(|m| {
            m.mac_address
                .as_ref()
                .map(|mac| (m.id.clone(), mac.clone()))
        })
        .collect();
    let confirmed: Vec<_> = state
        .locally_confirmed_apps
        .iter()
        .filter(|id| !id.starts_with("pid:") && id.as_str() != "test:music")
        .collect();
    let stable_app = |id: &&String| !id.starts_with("pid:") && id.as_str() != "test:music";
    let home_places: Vec<_> = state.home_places.iter().filter(stable_app).collect();
    let home_last: Vec<_> = state.home_last.iter().filter(stable_app).collect();
    let place_order: BTreeMap<_, _> = state
        .place_order
        .iter()
        .filter(|(id, _)| routes.iter().any(|r| r["id"].as_str() == Some(id.as_str())))
        .collect();
    json!({"version":2,"home_places":home_places,"home_last":home_last,"place_order":place_order,"place_clock":state.place_clock,"this_machine_id":state.this_machine_id,"app_preferences":prefs,"routes":routes,"rules":state.rules,"settings":state.settings,"macs":macs,"sharing_confirmation_required":state.sharing_confirmation_required,"locally_confirmed_apps":confirmed})
}
pub fn load(dir: &Path) -> Result<Option<State>, String> {
    let bytes = match fs::read(dir.join("state.json")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let saved: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Saved state could not be read: {e}"))?;
    let old = if saved["version"] == 1 {
        &saved["state"]
    } else {
        &saved
    };
    let id = old["this_machine_id"].as_str().unwrap_or("").to_string();
    let mut state = State::new(Machine {
        media_available: None,
        console_locked: false,
        network: None,
        id: id.clone(),
        name: "This computer".into(),
        platform: String::new(),
        address: String::new(),
        online: false,
        enabled: true,
        connected: false,
        is_self: true,
        user_id: String::new(),
        mac_address: None,
        link: String::new(),
        control_port: 47310,
        media_port: 47311,
    });
    state.home_places = serde_json::from_value(old["home_places"].clone()).unwrap_or_default();
    state.home_last = serde_json::from_value(old["home_last"].clone()).unwrap_or_default();
    state.place_order = serde_json::from_value(old["place_order"].clone()).unwrap_or_default();
    state.place_clock = old["place_clock"]
        .as_u64()
        .unwrap_or(0)
        .max(state.place_order.values().copied().max().unwrap_or(0));
    let clean = dir.join("saved").is_file();
    state.sharing_confirmation_required = !clean
        || saved["sharing_confirmation_required"]
            .as_bool()
            .unwrap_or(false);
    if clean {
        if let Some(ids) = saved["locally_confirmed_apps"].as_array() {
            state.locally_confirmed_apps = ids
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| s.len() <= crate::MAX_TEXT)
                .map(str::to_string)
                .collect();
        }
    }
    state.rules = serde_json::from_value::<Rules>(old["rules"].clone()).unwrap_or_default();
    state.settings =
        serde_json::from_value::<Settings>(old["settings"].clone()).unwrap_or_default();
    let preferences = saved["app_preferences"].as_object();
    if let Some(prefs) = preferences {
        for (key, p) in prefs {
            if key.starts_with("pid:")
                || crate::is_input(key)
                || key == "test:music"
                || key.len() > crate::MAX_TEXT
            {
                continue;
            }
            // A broken privacy field fails closed; telemetry can never poison load.
            state.app_preferences.insert(
                key.clone(),
                AppPreference {
                    private: p["private"].as_bool().unwrap_or(true),
                    muted: p["muted"].as_bool().unwrap_or(false),
                    volume: crate::peak(p["volume"].as_f64().unwrap_or(1.) as f32),
                    profile: serde_json::from_value(p["profile"].clone())
                        .unwrap_or(Profile::Listen),
                },
            );
        }
    }
    if let Some(routes) = old["routes"].as_array() {
        for r in routes.iter().take(crate::MAX_ITEMS) {
            let (Some(app), Some(dest), Some(route_id)) = (
                r["app_id"].as_str(),
                r["destination_machine_id"].as_str(),
                r["id"].as_str(),
            ) else {
                continue;
            };
            if app.starts_with("pid:")
                || crate::is_input(app)
                || app == "test:music"
                || r["source_machine_id"] != id
                || [app, dest, route_id]
                    .iter()
                    .any(|s| s.len() > crate::MAX_TEXT)
            {
                continue;
            }
            // A private saved app must never recover a remote route.
            if dest != id && state.app_preferences.get(app).is_none_or(|p| p.private) {
                continue;
            }
            state.routes.push(Route {
                id: route_id.into(),
                source_machine_id: id.clone(),
                app_id: app.into(),
                destination_machine_id: dest.into(),
                output_id: r["output_id"]
                    .as_str()
                    .filter(|s| s.len() <= crate::MAX_TEXT)
                    .unwrap_or("")
                    .into(),
                profile: serde_json::from_value(r["profile"].clone()).unwrap_or_default(),
                follow_default_output: r["follow_default_output"].as_bool().unwrap_or(false),
                home_output_id: r["home_output_id"]
                    .as_str()
                    .filter(|s| s.len() <= crate::MAX_TEXT)
                    .map(str::to_owned),
                home_follows_default: r["home_follows_default"].as_bool().unwrap_or(false),
                process_generation: None,
                state: "new".into(),
                retry_after_ms: None,
                effective_machine_id: id.clone(),
                effective_output_id: String::new(),
                stats: Stats::default(),
                problems: vec![],
            });
        }
    }
    if let Some(macs) = saved["macs"].as_object() {
        for (peer, mac) in macs.iter().take(crate::MAX_ITEMS) {
            if let Some(mac) = mac
                .as_str()
                .filter(|mac| crate::peer::parse_mac(mac).is_ok())
            {
                let mut machine = state.machines[0].clone();
                machine.id = peer.clone();
                machine.mac_address = Some(mac.into());
                machine.is_self = false;
                state.machines.push(machine);
            }
        }
    }
    Ok(Some(state))
}
pub fn save(dir: &Path, state: &State) -> Result<(), String> {
    begin_save(dir)?;
    atomic_json(dir, "state.json", &durable(state))?;
    atomic_json(dir, "saved", &json!({"saved":true}))
}
pub(crate) fn atomic_json(dir: &Path, name: &str, value: &Value) -> Result<(), String> {
    let path = dir.join(format!("state-{}.tmp", random_hex()?));
    let result = (|| {
        let mut file = private_file(&path).map_err(|e| e.to_string())?;
        serde_json::to_writer_pretty(&mut file, value).map_err(|e| e.to_string())?;
        file.write_all(b"\n")
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        fs::rename(&path, dir.join(name)).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            fs::File::open(dir)
                .and_then(|file| file.sync_all())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}
/// A daemon key is separate from the API token. It never travels over the link.
pub fn identity(dir: &Path) -> Result<ed25519_dalek::SigningKey, String> {
    let path = dir.join("daemon-identity");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
            let mut file = private_file(&path).map_err(|e| e.to_string())?;
            file.write_all(&bytes)
                .and_then(|_| file.sync_all())
                .map_err(|e| e.to_string())?;
            bytes.to_vec()
        }
        Err(e) => return Err(e.to_string()),
    };
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| "The daemon identity file is damaged. Restore it before connecting peers.")?;
    Ok(ed25519_dalek::SigningKey::from_bytes(&bytes))
}
/// Pin only after proof-of-possession. Refuse to connect if a pin cannot be saved.
pub fn pin(dir: &Path, id: &str, key: &[u8; 32]) -> Result<(), String> {
    let path = dir.join("peer-keys.json");
    let mut pins: BTreeMap<String, Vec<u8>> = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "The trusted daemon keys could not be read. Restore peer-keys.json.")?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e.to_string()),
    };
    if let Some(old) = pins.get(id) {
        if old.as_slice() != key {
            return Err("This computer's daemon identity changed. The connection was refused; check that computer before resetting its trusted key.".into());
        }
        return Ok(());
    }
    pins.insert(id.into(), key.to_vec());
    atomic_json(
        dir,
        "peer-keys.json",
        &serde_json::to_value(pins).map_err(|e| e.to_string())?,
    )
}

/// Startup does not invalidate a completed save. Crashing while idle is safe.
pub fn begin_session(dir: &Path) -> Result<(), String> {
    let _ = dir;
    Ok(())
}
/// Invalidate before a durable mutation, including the debounce interval, and
/// before every attempted save. Removing a marker needs no free disk space.
pub fn begin_save(dir: &Path) -> Result<(), String> {
    match fs::remove_file(dir.join("saved")) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "Could not protect recovery from stale settings: {e}"
        )),
    }
}
pub fn clean_shutdown(dir: &Path, state: &State) -> Result<(), String> {
    save(dir, state)
}

/// Explicit local repair; no remote command may replace a trusted daemon key.
pub fn forget_peer(dir: &Path, id: &str) -> Result<(), String> {
    let mut pins: BTreeMap<String, Vec<u8>> = match fs::read(dir.join("peer-keys.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "The trusted daemon keys could not be read. Restore peer-keys.json.")?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e.to_string()),
    };
    pins.remove(id);
    atomic_json(
        dir,
        "peer-keys.json",
        &serde_json::to_value(pins).map_err(|e| e.to_string())?,
    )
}
