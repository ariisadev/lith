//! Opt-in local Steam game identification. Steam library discovery uses standard install roots;
//! Proton matching is a working-directory heuristic for recognizable Wine processes.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio::time::Instant;

const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_VDF_TOKENS: usize = 20_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Game {
    pub app_id: String,
    pub name: String,
    pub install_dir: PathBuf,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Categories {
    device: u64,
    file: u64,
    size: u64,
    modified_ns: u128,
    manual: Option<String>,
    automatic: Option<String>,
    steam_app_id: Option<String>,
    favorite: bool,
}

impl Categories {
    fn matches(&self, fingerprint: &Fingerprint) -> bool {
        self.device == fingerprint.device
            && self.file == fingerprint.file
            && self.size == fingerprint.size
            && self.modified_ns == fingerprint.modified_ns
    }
}

struct Fingerprint {
    device: u64,
    file: u64,
    size: u64,
    modified_ns: u128,
}

fn fingerprint(path: &Path) -> io::Result<Fingerprint> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let modified_ns = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
        .as_nanos();
    #[cfg(unix)]
    let (device, file) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(windows)]
    let (device, file) = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let opened = fs::File::open(path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(opened.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        (
            u64::from(info.dwVolumeSerialNumber),
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        )
    };
    Ok(Fingerprint {
        device,
        file,
        size: metadata.len(),
        modified_ns,
    })
}

fn category_path(path: &Path, fingerprint: &Fingerprint) -> io::Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "clip has no parent"))?;
    Ok(parent.join(".lith-categories").join(format!(
        "{:x}-{:x}-{:x}-{:x}.toml",
        fingerprint.device, fingerprint.file, fingerprint.size, fingerprint.modified_ns
    )))
}

fn read_categories(path: &Path, fingerprint: &Fingerprint) -> Option<Categories> {
    let data = fs::read_to_string(category_path(path, fingerprint).ok()?).ok()?;
    let categories: Categories = toml::from_str(&data).ok()?;
    categories.matches(fingerprint).then_some(categories)
}

/// Returns the effective category, with a manual assignment taking precedence, and whether the clip
/// is a favorite.
pub fn category(path: &Path) -> (Option<String>, bool) {
    fingerprint(path)
        .ok()
        .and_then(|fingerprint| read_categories(path, &fingerprint))
        .map_or((None, false), |categories| {
            (
                categories.manual.or(categories.automatic),
                categories.favorite,
            )
        })
}

/// Stores detection results without replacing a manual assignment.
pub fn store_auto_category(path: &Path, game: &Game) -> Result<(), String> {
    let fingerprint = fingerprint(path).map_err(|error| error.to_string())?;
    let mut categories = read_categories(path, &fingerprint).unwrap_or(Categories {
        device: fingerprint.device,
        file: fingerprint.file,
        size: fingerprint.size,
        modified_ns: fingerprint.modified_ns,
        ..Categories::default()
    });
    if categories.manual.is_some() {
        return Ok(());
    }
    categories.automatic = Some(game.name.clone());
    categories.steam_app_id = Some(game.app_id.clone());
    write_categories(path, &fingerprint, &categories).map_err(|error| error.to_string())
}

/// A `None` value clears a manual assignment; it never triggers detection.
pub fn set_manual_category(path: &Path, category: Option<&str>) -> Result<(), String> {
    if category.is_some_and(|value| {
        value.trim().is_empty() || value.len() > 64 || value.chars().any(char::is_control)
    }) {
        return Err("Category must contain 1–64 visible characters".into());
    }
    update_categories(path, |categories| {
        categories.manual = category.map(str::to_owned)
    })
}

pub fn set_favorite(path: &Path, favorite: bool) -> Result<(), String> {
    update_categories(path, |categories| categories.favorite = favorite)
}

/// Applies a user edit and removes the sidecar once it no longer holds anything.
fn update_categories(path: &Path, edit: impl FnOnce(&mut Categories)) -> Result<(), String> {
    let fingerprint = fingerprint(path).map_err(|error| error.to_string())?;
    let mut categories = read_categories(path, &fingerprint).unwrap_or(Categories {
        device: fingerprint.device,
        file: fingerprint.file,
        size: fingerprint.size,
        modified_ns: fingerprint.modified_ns,
        ..Categories::default()
    });
    edit(&mut categories);
    if categories.manual.is_none() && categories.automatic.is_none() && !categories.favorite {
        let metadata = category_path(path, &fingerprint).map_err(|error| error.to_string())?;
        match fs::remove_file(metadata) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        return Ok(());
    }
    write_categories(path, &fingerprint, &categories).map_err(|error| error.to_string())
}

fn write_categories(
    path: &Path,
    fingerprint: &Fingerprint,
    categories: &Categories,
) -> io::Result<()> {
    let destination = category_path(path, fingerprint)?;
    let directory = destination.parent().unwrap();
    fs::create_dir_all(directory)?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let temporary = directory.join(format!(".category-{}-{nonce}.tmp", std::process::id()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(
            toml::to_string(categories)
                .map_err(io::Error::other)?
                .as_bytes(),
        )?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, destination)
    })();
    let _ = fs::remove_file(temporary);
    result
}

/// Steam roots found in the standard local install locations and their libraryfolders.vdf files.
pub fn steam_library_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        roots.extend([
            home.join(".steam/steam"),
            home.join(".local/share/Steam"),
            home.join("snap/steam/common/.local/share/Steam"),
        ]);
    }
    #[cfg(windows)]
    {
        // Where this user's Steam really is; it need not be under Program Files.
        roots.extend(
            crate::desktop::registry_string(windows_sys::w!("Software\\Valve\\Steam"), "SteamPath")
                .map(PathBuf::from),
        );
        for variable in ["PROGRAMFILES(X86)", "PROGRAMFILES"] {
            if let Some(root) = std::env::var_os(variable) {
                roots.push(PathBuf::from(root).join("Steam"));
            }
        }
    }
    let mut index = 0;
    while index < roots.len() && roots.len() < 64 {
        let manifest = roots[index].join("steamapps/libraryfolders.vdf");
        if let Ok(metadata) = fs::metadata(&manifest)
            && metadata.len() <= MAX_MANIFEST_BYTES
            && let Ok(text) = fs::read_to_string(manifest)
            && let Some(tokens) = tokenize_vdf(&text)
        {
            for pair in tokens.windows(2) {
                if pair[0].eq_ignore_ascii_case("path")
                    && pair[1] != "{"
                    && pair[1] != "}"
                    && roots.len() < 64
                {
                    roots.push(PathBuf::from(&pair[1]));
                }
            }
        }
        index += 1;
    }
    roots.sort();
    roots.dedup();
    roots
}

#[derive(Clone, Debug)]
struct Manifest {
    app_id: String,
    name: String,
    install_dir: String,
}

fn installed_games(library_roots: &[PathBuf]) -> Vec<Game> {
    let mut games = Vec::new();
    for root in library_roots {
        let steamapps = root.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else {
            continue;
        };
        for entry in entries.flatten().take(4096) {
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else {
                continue;
            };
            let Some(id) = file_name
                .strip_prefix("appmanifest_")
                .and_then(|name| name.strip_suffix(".acf"))
            else {
                continue;
            };
            if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.len() > MAX_MANIFEST_BYTES || !metadata.is_file() {
                continue;
            }
            let Ok(file) = fs::File::open(entry.path()) else {
                continue;
            };
            let mut text = String::new();
            if file
                .take(MAX_MANIFEST_BYTES + 1)
                .read_to_string(&mut text)
                .is_err()
                || text.len() as u64 > MAX_MANIFEST_BYTES
            {
                continue;
            }
            let Some(manifest) = parse_manifest(&text, id) else {
                continue;
            };
            // Steam's compatibility tools run beside every Proton game and are not games.
            if ["Steam Linux Runtime", "Proton ", "Steamworks Common"]
                .iter()
                .any(|tool| manifest.name.starts_with(tool))
            {
                continue;
            }
            let install_dir = steamapps.join("common").join(&manifest.install_dir);
            // The kernel names a running program by its resolved path, without links.
            #[cfg(target_os = "linux")]
            let install_dir = fs::canonicalize(&install_dir).unwrap_or(install_dir);
            games.push(Game {
                app_id: manifest.app_id,
                name: manifest.name,
                install_dir,
            });
        }
    }
    games.sort_by(|a, b| a.app_id.cmp(&b.app_id));
    games
}

/// Identifies a game only when exactly one installed manifest contains the path.
fn detect_path(path: &Path, games: &[Game]) -> Option<Game> {
    let mut matches = games
        .iter()
        .filter(|game| path_is_within(path, &game.install_dir))
        .collect::<Vec<_>>();
    matches.dedup_by(|a, b| a.app_id == b.app_id);
    match matches[..] {
        [game] => Some(game.clone()),
        _ => None,
    }
}

#[cfg(windows)]
fn path_is_within(path: &Path, parent: &Path) -> bool {
    let path: Vec<_> = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    let parent: Vec<_> = parent
        .components()
        .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    path.len() >= parent.len() && path.iter().zip(&parent).all(|(a, b)| a == b)
}

#[cfg(not(windows))]
fn path_is_within(path: &Path, parent: &Path) -> bool {
    path.starts_with(parent)
}

fn parse_manifest(text: &str, filename_id: &str) -> Option<Manifest> {
    let tokens = tokenize_vdf(text)?;
    let mut app_id = None;
    let mut name = None;
    let mut install_dir = None;
    let mut index = 0;
    while index + 1 < tokens.len() {
        if tokens[index] == "{" || tokens[index] == "}" {
            index += 1;
            continue;
        }
        let (key, value) = (&tokens[index], &tokens[index + 1]);
        if value == "{" || value == "}" {
            index += 1;
            continue;
        }
        match key.to_ascii_lowercase().as_str() {
            "appid" if app_id.is_none() => app_id = Some(value.clone()),
            "name" if name.is_none() => name = Some(value.clone()),
            "installdir" if install_dir.is_none() => install_dir = Some(value.clone()),
            _ => {}
        }
        index += 2;
    }
    let app_id = app_id?;
    let name = name?;
    let install_dir = install_dir?;
    if app_id != filename_id
        || name.trim().is_empty()
        || install_dir.is_empty()
        || !Path::new(&install_dir)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        || Path::new(&install_dir).components().count() != 1
    {
        return None;
    }
    Some(Manifest {
        app_id,
        name,
        install_dir,
    })
}

fn tokenize_vdf(text: &str) -> Option<Vec<String>> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut depth = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b' ' | b'\t' | b'\r' | b'\n' => index += 1,
            b'{' | b'}' => {
                if bytes[index] == b'{' {
                    depth += 1;
                } else {
                    depth = depth.checked_sub(1)?;
                }
                tokens.push((bytes[index] as char).to_string());
                index += 1;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                index += 2;
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'"' => {
                index += 1;
                let mut value = String::new();
                let mut closed = false;
                while index < bytes.len() {
                    match bytes[index] {
                        b'\\' if index + 1 < bytes.len() => {
                            index += 1;
                            let character = text[index..].chars().next()?;
                            value.push(character);
                            index += character.len_utf8();
                        }
                        b'"' => {
                            index += 1;
                            closed = true;
                            break;
                        }
                        byte if byte.is_ascii() => {
                            value.push(byte as char);
                            index += 1;
                        }
                        _ => {
                            let character = text[index..].chars().next()?;
                            value.push(character);
                            index += character.len_utf8();
                        }
                    }
                }
                if !closed {
                    return None;
                }
                tokens.push(value);
            }
            _ => return None,
        }
        if tokens.len() > MAX_VDF_TOKENS {
            return None;
        }
    }
    (depth == 0).then_some(tokens)
}

/// The game that runs, if it is exactly one.
pub fn detect_current_user(library_roots: &[PathBuf]) -> Option<Game> {
    let mut running = running_games(&installed_games(library_roots));
    (running.len() == 1).then(|| running.remove(0))
}

#[cfg(target_os = "linux")]
fn running_games(games: &[Game]) -> Vec<Game> {
    use std::os::unix::fs::MetadataExt;
    let uid = unsafe { libc::geteuid() };
    let mut found = Vec::new();
    let Ok(processes) = fs::read_dir("/proc") else {
        return found;
    };
    for entry in processes.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
        {
            continue;
        }
        if fs::metadata(entry.path())
            .map(|metadata| metadata.uid())
            .ok()
            != Some(uid)
        {
            continue;
        }
        let executable = fs::read_link(entry.path().join("exe")).ok();
        let cwd = fs::read_link(entry.path().join("cwd")).ok();
        let is_wine = executable
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                matches!(
                    name,
                    "wine" | "wine64" | "wine-preloader" | "wine64-preloader" | "wineserver"
                )
            });
        let path = if is_wine { cwd } else { executable };
        if let Some(game) = path.as_deref().and_then(|path| detect_path(path, games)) {
            add(&mut found, game);
        }
    }
    found
}

#[cfg(windows)]
fn session(process: u32) -> Option<u32> {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut session = 0;
    (unsafe { ProcessIdToSessionId(process, &mut session) } != 0).then_some(session)
}

fn add(found: &mut Vec<Game>, game: Game) {
    if found.iter().all(|other| other.app_id != game.app_id) {
        found.push(game);
    }
}

#[cfg(windows)]
/// Windows processes without a queryable executable path are skipped.
fn running_games(games: &[Game]) -> Vec<Game> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    let mut found = Vec::new();
    let Some(own) = session(std::process::id()) else {
        return found;
    };
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return found;
    }
    let mut process = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    let mut ok = unsafe { Process32FirstW(snapshot, &mut process) } != 0;
    while ok {
        // Someone else who is signed in at the same time must not turn on this user's replay.
        let handle = if session(process.th32ProcessID) == Some(own) {
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process.th32ProcessID) }
        } else {
            std::ptr::null_mut()
        };
        if !handle.is_null() {
            let mut buffer = [0u16; 32768];
            let mut length = buffer.len() as u32;
            if unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length) }
                != 0
            {
                let path = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize]));
                if let Some(game) = detect_path(&path, games) {
                    add(&mut found, game);
                }
            }
            unsafe { CloseHandle(handle) };
        }
        ok = unsafe { Process32NextW(snapshot, &mut process) } != 0;
    }
    unsafe { CloseHandle(snapshot) };
    found
}

/// Every Steam game installed here, by name.
pub fn installed() -> Vec<Game> {
    let mut games = installed_games(&steam_library_roots());
    games.sort_by_cached_key(|game| game.name.to_lowercase());
    games.dedup_by(|a, b| a.app_id == b.app_id);
    games
}

/// How often running games are looked for.
const EVERY: Duration = Duration::from_secs(5);
/// Looks without a game until it counts as ended, so that a launcher handing over does not.
const GONE: u8 = 2;

/// What to do about instant replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Turn {
    On(Game),
    Off,
}

/// Decides when a game turns instant replay on and off. It acts once, when a game starts, and
/// never against what was turned off by hand.
#[derive(Default)]
pub struct Rule {
    running: BTreeMap<String, Seen>,
    /// Replay is on because of a game.
    ours: bool,
    /// Replay was turned off by hand since the last look.
    declined: bool,
}

struct Seen {
    missed: u8,
    /// Replay was turned off by hand while it ran.
    declined: bool,
}

impl Rule {
    pub fn turned_off_by_hand(&mut self) {
        self.declined = true;
        self.ours = false;
    }

    /// `on` is whether replay runs or is starting, and `stop` whether to turn it off at the end.
    pub fn look(&mut self, games: &[Game], never: &[String], on: bool, stop: bool) -> Option<Turn> {
        self.ours &= on;
        for seen in self.running.values_mut() {
            seen.missed += 1;
        }
        let mut started = None;
        for game in games {
            match self.running.get_mut(&game.app_id) {
                Some(seen) => seen.missed = 0,
                None => {
                    let seen = Seen {
                        missed: 0,
                        declined: false,
                    };
                    self.running.insert(game.app_id.clone(), seen);
                    if !never.contains(&game.app_id) {
                        started.get_or_insert(game);
                    }
                }
            }
        }
        self.running.retain(|_, seen| seen.missed < GONE);
        if std::mem::take(&mut self.declined) {
            self.running
                .values_mut()
                .for_each(|seen| seen.declined = true);
        }
        if let Some(game) = started
            && !on
            && self.running.values().all(|seen| !seen.declined)
        {
            self.ours = true;
            return Some(Turn::On(game.clone()));
        }
        if self.ours && self.running.keys().all(|id| never.contains(id)) {
            self.ours = false;
            return stop.then_some(Turn::Off);
        }
        None
    }
}

/// The rule together with the looking, which costs nothing while nobody asks for it.
#[derive(Default)]
pub struct Watch {
    pub rule: Rule,
    next: Option<Instant>,
    looking: Option<JoinHandle<Vec<Game>>>,
}

impl Watch {
    /// The games that run, a few seconds after the last answer. It can be dropped and asked again.
    pub async fn running(&mut self) -> Vec<Game> {
        if self.looking.is_none() {
            if let Some(next) = self.next {
                tokio::time::sleep_until(next).await;
            }
            self.next = Some(Instant::now() + EVERY);
            self.looking = Some(tokio::task::spawn_blocking(|| {
                running_games(&installed_games(&steam_library_roots()))
            }));
        }
        let games = match &mut self.looking {
            Some(looking) => looking.await.unwrap_or_default(),
            None => Vec::new(),
        };
        self.looking = None;
        games
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture() -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "lith-game-detection-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let steamapps = root.join("steamapps");
        fs::create_dir_all(steamapps.join("common").join("Fixture Game")).unwrap();
        (root, steamapps)
    }

    fn write_manifest(steamapps: &Path, id: &str, contents: &str) {
        fs::write(steamapps.join(format!("appmanifest_{id}.acf")), contents).unwrap();
    }

    const MODERN: &str = r#""AppState" { "appid" "570" "name" "Dota 2" "StateFlags" "4" "installdir" "Fixture Game" "MountedConfig" { "x" "y" } }"#;

    #[test]
    fn matches_manifest_from_custom_library_root() {
        let (root, steamapps) = fixture();
        write_manifest(&steamapps, "570", MODERN);
        let exe = root.join("steamapps/common/Fixture Game/bin/game.exe");
        assert_eq!(
            detect_path(&exe, &installed_games(std::slice::from_ref(&root)))
                .unwrap()
                .app_id,
            "570"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn proton_working_directory_matches_and_ambiguous_or_malformed_do_not() {
        let (root, steamapps) = fixture();
        write_manifest(&steamapps, "570", MODERN);
        let cwd = root.join("steamapps/common/Fixture Game");
        assert!(detect_path(&cwd, &installed_games(std::slice::from_ref(&root))).is_some());
        let runtime = MODERN
            .replace("570", "1628350")
            .replace("Dota 2", "Steam Linux Runtime 3.0 (sniper)");
        write_manifest(&steamapps, "1628350", &runtime);
        assert_eq!(installed_games(std::slice::from_ref(&root)).len(), 1);
        write_manifest(&steamapps, "730", &MODERN.replace("570", "730"));
        assert!(detect_path(&cwd, &installed_games(std::slice::from_ref(&root))).is_none());
        write_manifest(&steamapps, "999", "not vdf");
        assert!(
            parse_manifest(
                "\"appid\" \"999\" \"name\" \"bad\" \"installdir\" \"../escape\"",
                "999"
            )
            .is_none()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn games_behind_links_match_the_path_the_kernel_reports() {
        use std::os::unix::fs::symlink;
        let (root, steamapps) = fixture();
        write_manifest(&steamapps, "570", MODERN);
        let real = fs::canonicalize(steamapps.join("common/Fixture Game")).unwrap();
        let link = root.with_extension("link");
        symlink(&root, &link).unwrap();
        let games = installed_games(std::slice::from_ref(&link));
        assert!(
            detect_path(&real.join("game"), &games).is_some(),
            "linked library"
        );

        // One game's folder moved to another drive and linked back.
        let moved = root.join("elsewhere");
        fs::rename(&real, &moved).unwrap();
        symlink(&moved, &real).unwrap();
        let games = installed_games(std::slice::from_ref(&root));
        let running = fs::canonicalize(&moved).unwrap().join("game");
        assert!(detect_path(&running, &games).is_some(), "linked game");
        fs::remove_file(link).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn vdf_tokenizer_rejects_unterminated_string_ending_in_escaped_quote() {
        assert_eq!(tokenize_vdf(r#""foo\\""#), Some(vec![r"foo\".into()]));
        assert_eq!(tokenize_vdf(r#""foo\""#), None);
        assert_eq!(tokenize_vdf(r#""foo\\\""#), None);
        assert!(
            parse_manifest(
                r#""appid" "999" "installdir" "Game" "name" "unterminated\""#,
                "999"
            )
            .is_none()
        );
    }

    fn game(id: &str) -> Game {
        Game {
            app_id: id.into(),
            name: id.into(),
            install_dir: PathBuf::new(),
        }
    }

    #[test]
    fn a_game_turns_replay_on_once_and_off_after_it_ends() {
        let mut rule = Rule::default();
        let games = [game("a")];
        assert_eq!(rule.look(&[], &[], false, true), None);
        assert_eq!(
            rule.look(&games, &[], false, true),
            Some(Turn::On(game("a")))
        );
        assert_eq!(rule.look(&games, &[], true, true), None);
        // One look without it is a launcher handing over, not the end.
        assert_eq!(rule.look(&[], &[], true, true), None);
        assert_eq!(rule.look(&games, &[], true, true), None);
        assert_eq!(rule.look(&[], &[], true, true), None);
        assert_eq!(rule.look(&[], &[], true, true), Some(Turn::Off));
        // A start that failed is not tried again while the game runs.
        assert!(rule.look(&games, &[], false, true).is_some());
        assert_eq!(rule.look(&games, &[], false, true), None);
    }

    #[test]
    fn what_was_done_by_hand_is_left_alone() {
        let mut rule = Rule::default();
        let games = [game("a")];
        let two = [game("a"), game("b")];
        assert!(rule.look(&games, &[], false, true).is_some());
        rule.turned_off_by_hand();
        assert_eq!(rule.look(&games, &[], false, true), None);
        // Not even for another game, until the first one has ended.
        assert_eq!(rule.look(&two, &[], false, true), None);
        for _ in 0..GONE {
            assert_eq!(rule.look(&[], &[], false, true), None);
        }
        assert!(rule.look(&games, &[], false, true).is_some());
        // Turned off and on again by hand: it stays on after the game.
        rule.turned_off_by_hand();
        for _ in 0..4 {
            assert_eq!(rule.look(&[], &[], true, true), None);
        }
        // Replay that was on before the game is not turned off after it.
        assert_eq!(rule.look(&games, &[], true, true), None);
        for _ in 0..4 {
            assert_eq!(rule.look(&[], &[], true, true), None);
        }
        // Turned off by hand just before a look first sees the game.
        rule.turned_off_by_hand();
        assert_eq!(rule.look(&games, &[], false, true), None);
    }

    #[test]
    fn excluded_games_and_keeping_replay_on() {
        let mut rule = Rule::default();
        let never = ["a".to_owned()];
        assert_eq!(rule.look(&[game("a")], &never, false, true), None);
        let both = [game("a"), game("b")];
        assert_eq!(
            rule.look(&both, &never, false, true),
            Some(Turn::On(game("b")))
        );
        // The excluded game does not keep replay on.
        assert_eq!(rule.look(&[game("a")], &never, true, true), None);
        assert_eq!(rule.look(&[game("a")], &never, true, true), Some(Turn::Off));
        let mut rule = Rule::default();
        assert!(rule.look(&[game("b")], &[], false, false).is_some());
        for _ in 0..4 {
            assert_eq!(rule.look(&[], &[], true, false), None);
        }
    }

    #[test]
    #[ignore]
    fn cost_of_looking() {
        let start = std::time::Instant::now();
        for _ in 0..20 {
            running_games(&installed_games(&steam_library_roots()));
        }
        println!(
            "{} installed, {:.2} ms a look",
            installed().len(),
            start.elapsed().as_secs_f64() * 50.0
        );
    }
}
