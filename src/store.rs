use std::collections::HashSet;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    cli::HarnessCommand,
    config::{self, Company},
    room::Room,
    settings::{Settings, Style},
};

static NEXT_TEMP_FILE: AtomicU64 = AtomicU64::new(0);

/// App data under `root`. Rooms belong to the folder the app runs in, like the CLIs' own
/// sessions: `root/projects/<folder key>/<room>/room.json`.
#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    rooms: PathBuf,
}

pub(crate) type SharedRoomFiles = Arc<Mutex<RoomFiles>>;

pub(crate) struct RoomFiles {
    draft_history: Option<Vec<String>>,
    staged_attachments: Option<PathBuf>,
    passthrough_attachments: HashSet<PathBuf>,
}

impl RoomFiles {
    pub(crate) fn shared(saved: bool) -> SharedRoomFiles {
        Arc::new(Mutex::new(Self {
            draft_history: (!saved).then(Vec::new),
            staged_attachments: None,
            passthrough_attachments: HashSet::new(),
        }))
    }

    pub(crate) fn saved(&self) -> bool {
        self.draft_history.is_none()
    }

    pub(crate) fn record_history(
        &mut self,
        store: &Store,
        name: &str,
        entries: &[String],
    ) -> Result<()> {
        if let Some(history) = &mut self.draft_history {
            history.clear();
            history.extend_from_slice(entries);
            Ok(())
        } else {
            store.save_history(name, entries)
        }
    }

    pub(crate) fn attachments_dir(&mut self, store: &Store, name: &str) -> Result<PathBuf> {
        if self.saved() {
            return Ok(store.room_dir(name)?.join("attachments"));
        }
        if let Some(directory) = &self.staged_attachments {
            return Ok(directory.clone());
        }
        loop {
            let id = NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed);
            let directory = std::path::absolute(env::temp_dir())?
                .join(format!("perch-attachments-{}-{id}", std::process::id()));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&directory) {
                Ok(()) => {
                    self.staged_attachments = Some(directory.clone());
                    return Ok(directory);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(crate) fn keep_passthrough_attachments(&mut self, paths: &[PathBuf]) {
        if let Some(staging) = &self.staged_attachments {
            self.passthrough_attachments.extend(
                paths
                    .iter()
                    .filter(|path| path.parent() == Some(staging.as_path()))
                    .cloned(),
            );
        }
    }

    pub(crate) fn resolve_attachments(&self, store: &Store, name: &str, paths: &mut [PathBuf]) {
        if self.staged_attachments.is_some()
            && !paths.is_empty()
            && let Ok(directory) = store
                .room_dir(name)
                .and_then(|path| Ok(std::path::absolute(path)?))
        {
            for path in paths {
                self.resolve_attachment(path, &directory);
            }
        }
    }

    fn resolve_attachment(&self, path: &mut PathBuf, directory: &Path) {
        if let Some(staging) = &self.staged_attachments
            && path.parent() == Some(staging.as_path())
            && let Some(filename) = path.file_name()
        {
            *path = directory.join("attachments").join(filename);
        }
    }
}

impl Drop for RoomFiles {
    fn drop(&mut self) {
        if let Some(directory) = &self.staged_attachments {
            let _ = fs::remove_dir_all(directory);
        }
    }
}

impl Store {
    pub fn new(root: PathBuf, folder: &Path) -> Self {
        let rooms = root.join("projects").join(folder_key(folder));
        Self { root, rooms }
    }

    pub fn from_env(folder: &Path) -> Result<Self> {
        let root = match env::var_os("PERCH_HOME") {
            Some(root) => PathBuf::from(root),
            None => PathBuf::from(env::var_os("HOME").context("HOME 환경 변수가 없습니다")?)
                .join(".perch"),
        };
        Ok(Self::new(root, folder))
    }

    pub fn list_rooms(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(&self.rooms) else {
            return Vec::new();
        };
        let mut rooms: Vec<_> = entries
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name().into_string().ok()?;
                let metadata = fs::metadata(self.room_dir(&name).ok()?.join("room.json")).ok()?;
                if !metadata.is_file() {
                    return None;
                }
                Some((name, metadata.modified().ok()?))
            })
            .collect();
        rooms.sort_unstable_by(|(left_name, left_time), (right_name, right_time)| {
            right_time
                .cmp(left_time)
                .then_with(|| left_name.cmp(right_name))
        });
        rooms.into_iter().map(|(name, _)| name).collect()
    }

    pub fn load(&self, name: &str) -> Result<Option<Room>> {
        read_json(&self.room_dir(name)?.join("room.json"))
    }

    pub fn save(&self, room: &Room) -> Result<()> {
        let directory = self.room_dir(&room.name)?;
        let path = directory.join("room.json");
        // Preserve the existing history if it cannot be decoded.
        read_json::<Room>(&path)?;
        write_json(&directory, "room.json", room)
    }

    pub(crate) fn save_new(&self, room: &mut Room, files: &mut RoomFiles) -> Result<()> {
        let history = files.draft_history.as_ref().context("이미 저장된 방")?;
        fs::create_dir_all(&self.rooms)?;
        let (name, directory) = loop {
            let name = self.new_room_name(&room.name);
            let directory = std::path::absolute(self.room_dir(&name)?)?;
            match fs::create_dir(&directory) {
                Ok(()) => break (name, directory),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        };
        let mut saved = room.clone();
        saved.name = name;
        let mut staged_paths = Vec::new();
        let result = (|| -> Result<()> {
            if let Some(staging) = &files.staged_attachments {
                let attachments = directory.join("attachments");
                fs::create_dir(&attachments)?;
                // Passthrough jobs already queued may still use the staging paths.
                for entry in fs::read_dir(staging)? {
                    let entry = entry?;
                    let path = entry.path();
                    fs::copy(&path, attachments.join(entry.file_name()))?;
                    staged_paths.push(path);
                }
                for path in saved
                    .messages
                    .iter_mut()
                    .flat_map(|message| &mut message.attachments)
                {
                    files.resolve_attachment(path, &directory);
                }
            }
            write_json(&directory, "history.json", history)?;
            write_json(&directory, "room.json", &saved)
        })();
        if result.is_ok() {
            *room = saved;
            files.draft_history = None;
            for path in staged_paths {
                if !files.passthrough_attachments.contains(&path) {
                    let _ = fs::remove_file(path);
                }
            }
        } else {
            let _ = fs::remove_dir_all(directory);
        }
        result
    }

    /// A free room name based on `base` (the launch folder's name): `base`, `base-2`, ….
    pub fn new_room_name(&self, base: &str) -> String {
        let base = base.replace(['\\', '/', '\0'], "-");
        let base = base.trim_start_matches('.');
        let base = if self.room_dir(base).is_ok() {
            base
        } else {
            "room"
        };
        (1..)
            .map(|n| {
                if n == 1 {
                    base.to_owned()
                } else {
                    format!("{base}-{n}")
                }
            })
            .find(|name| !self.rooms.join(name).exists() && !self.rooms.join(name).is_symlink())
            .expect("an unused room name")
    }

    /// Moves a saved room's folder. The new name must be valid and unused.
    pub fn rename(&self, old: &str, new: &str) -> Result<()> {
        let from = self.room_dir(old)?;
        let to = self.room_dir(new)?;
        ensure!(!to.exists(), "이미 있는 방 이름: {new}");
        fs::rename(&from, &to).with_context(|| format!("방 이름 변경 실패: {old} → {new}"))
    }

    pub(crate) fn load_history(&self, room: &str) -> Vec<String> {
        self.room_dir(room)
            .ok()
            .and_then(|dir| read_json(&dir.join("history.json")).ok().flatten())
            .unwrap_or_default()
    }

    pub(crate) fn save_history(&self, room: &str, entries: &[String]) -> Result<()> {
        write_json(&self.room_dir(room)?, "history.json", entries)
    }

    pub(crate) fn load_commands(
        &self,
        workdir: &Path,
        company: Company,
    ) -> Option<Vec<HarnessCommand>> {
        let dir = self.root.join("commands").join(folder_key(workdir));
        let file = format!("{}.json", config::cli_command(company));
        read_json(&dir.join(file)).ok().flatten()
    }

    pub(crate) fn save_commands(
        &self,
        workdir: &Path,
        company: Company,
        commands: &[HarnessCommand],
    ) -> Result<()> {
        let dir = self.root.join("commands").join(folder_key(workdir));
        let file = format!("{}.json", config::cli_command(company));
        write_json(&dir, &file, commands)
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.root.join("themes")
    }

    pub fn load_settings(&self) -> Settings {
        read_json(&self.root.join("settings.json"))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        write_json(&self.root, "settings.json", settings)
    }

    pub(crate) fn save_style(&self, settings: &Settings, style: Style) -> Result<Settings> {
        let settings = Settings {
            style,
            ..settings.clone()
        };
        self.save_settings(&settings)?;
        Ok(settings)
    }

    pub(crate) fn room_dir(&self, name: &str) -> Result<PathBuf> {
        ensure!(
            !name.is_empty()
                && !name.starts_with('.')
                && !name.contains(['/', '\\', '\0'])
                && matches!(
                    Path::new(name).components().next(),
                    Some(std::path::Component::Normal(_))
                ),
            "잘못된 방 이름: {name:?}"
        );
        Ok(self.rooms.join(name))
    }
}

/// A folder name for `folder`'s rooms: the path with non-alphanumerics as `-` (shortened),
/// then a hash of the whole path so different folders never share a key.
fn folder_key(folder: &Path) -> String {
    let path = folder.as_os_str().as_encoded_bytes();
    let readable: String = folder
        .to_string_lossy()
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { '-' })
        .take(80)
        .collect();
    // FNV-1a: fixed by definition, so keys stay the same across builds.
    let hash = path.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("{readable}-{hash:016x}")
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("읽기 실패: {}", path.display())),
    };
    let value = serde_json::from_slice(&bytes)
        .with_context(|| format!("JSON 읽기 실패: {}", path.display()))?;
    Ok(Some(value))
}

fn write_json(directory: &Path, filename: &str, value: &(impl Serialize + ?Sized)) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    let destination = directory.join(filename);
    write_atomic(directory, &destination, &bytes)
        .with_context(|| format!("저장 실패: {}", destination.display()))
}

fn write_atomic(directory: &Path, destination: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let (temporary, mut file) = loop {
        let id = NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(".tmp-{}-{id}", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => break (path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };

    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, destination));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::settings::Tools;
    use std::fs::{File, FileTimes};
    use std::process::Command;
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::{config::Company, room::Mode};

    pub(crate) struct TestStore(pub(crate) Store);

    impl TestStore {
        pub(crate) fn store(&self) -> Store {
            Store {
                root: self.0.root.clone(),
                rooms: self.0.rooms.clone(),
            }
        }

        pub(crate) fn new() -> Self {
            loop {
                let id = NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed);
                let root = env::temp_dir().join(format!("perch-test-{}-{id}", std::process::id()));
                match fs::create_dir(&root) {
                    Ok(()) => return Self(Store::new(root, Path::new("/work/project"))),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("{error}"),
                }
            }
        }
    }

    impl Drop for TestStore {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.root);
        }
    }

    #[test]
    fn store_uses_perch_home() {
        let test_name = "store::tests::store_uses_perch_home";
        let expected_root = "PERCH_TEST_EXPECTED_ROOT";
        let folder = Path::new("/work/project");
        if let Some(expected) = env::var_os(expected_root) {
            let store = Store::from_env(folder).unwrap();
            assert_eq!(store.root, PathBuf::from(expected));
            return;
        }

        // Use child processes to keep the environment of parallel tests unchanged.
        let home = Path::new("/home/test");
        let custom = Path::new("/custom/perch");
        for (override_root, expected) in
            [(Some(custom), custom.into()), (None, home.join(".perch"))]
        {
            let mut child = Command::new(env::current_exe().unwrap());
            child
                .args(["--exact", test_name])
                .env("HOME", home)
                .env(expected_root, expected)
                .env_remove("PERCH_HOME");
            if let Some(root) = override_root {
                child.env("PERCH_HOME", root);
            }
            let output = child.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}{stderr}"
            );
        }
    }

    #[test]
    fn saves_and_loads_room_history() {
        let test = TestStore::new();
        let store = &test.0;
        let mut room = Room::new("대화");
        assert_eq!(store.load(&room.name).unwrap(), None);

        let id = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        let participant = &mut room.participants[0];
        participant.session_id = Some("session-id".into());
        participant.context_now = Some(42);
        participant.context_max = Some(900);
        room.push_user("질문", vec![id], false);
        room.push_ai(id, "응답", vec![]);
        room.mode = Mode::Confirm;
        room.limit = None;
        store.save(&room).unwrap();
        assert_eq!(store.load(&room.name).unwrap().as_ref(), Some(&room));

        room.push_system("저장 확인");
        store.save(&room).unwrap();
        assert_eq!(store.load(&room.name).unwrap().as_ref(), Some(&room));
    }

    #[test]
    fn loads_room_history_without_tools() {
        let test = TestStore::new();
        let store = &test.0;
        let directory = store.room_dir("legacy").unwrap();
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("room.json");
        fs::write(
            &path,
            r#"{
                "name":"legacy","participants":[],"removed":[],
                "messages":[{"kind":{"Ai":{"no":1,"from":1,"model":"gpt-6","forward_to":[]}},"body":"답"}],
                "next_no":2,"next_id":2,"mode":"Auto","limit":null
            }"#,
        )
        .unwrap();

        let room = store.load("legacy").unwrap().unwrap();
        let message = room.message_by_no(crate::room::MessageRef::Ai(1)).unwrap();
        assert_eq!(message.body, "답");
        assert!(message.tools.is_empty());
        store.save(&room).unwrap();
        let json = fs::read_to_string(path).unwrap();
        assert!(!json.contains("\"tools\""));
    }

    #[test]
    fn new_room_names_follow_the_folder_and_skip_taken_ones() {
        let test = TestStore::new();
        let store = &test.0;
        assert_eq!(store.new_room_name("perch"), "perch");
        store.save(&Room::new("perch")).unwrap();
        assert_eq!(store.new_room_name("perch"), "perch-2");
        store.save(&Room::new("perch-2")).unwrap();
        assert_eq!(store.new_room_name("perch"), "perch-3");
        assert_eq!(store.new_room_name(".config"), "config");
        assert_eq!(store.new_room_name(""), "room");
        assert_eq!(store.new_room_name(".."), "room");
        assert_eq!(store.new_room_name("a\\b"), "a-b");
    }

    #[test]
    fn renames_a_room_folder_only_to_a_free_valid_name() {
        let test = TestStore::new();
        let store = &test.0;
        store.save(&Room::new("old")).unwrap();
        store.save(&Room::new("taken")).unwrap();
        assert!(store.rename("old", "taken").is_err());
        assert!(store.rename("old", ".hidden").is_err());
        store.rename("old", "new").unwrap();
        assert_eq!(store.load("old").unwrap(), None);
        assert!(store.load("new").unwrap().is_some());
    }

    #[test]
    fn lists_saved_rooms_by_room_file_modification_time() {
        let test = TestStore::new();
        let store = &test.0;
        assert!(store.list_rooms().is_empty());
        for (name, seconds) in [("a", 100), ("b", 200), ("c", 200)] {
            store.save(&Room::new(name)).unwrap();
            let path = store.room_dir(name).unwrap().join("room.json");
            File::open(path)
                .unwrap()
                .set_times(
                    FileTimes::new()
                        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
                )
                .unwrap();
        }
        assert_eq!(store.list_rooms(), ["b", "c", "a"]);
    }

    #[test]
    fn each_folder_keeps_its_own_rooms() {
        let test = TestStore::new();
        let here = &test.0;
        let there = Store::new(here.root.clone(), Path::new("/work/other"));
        here.save(&Room::new("회의")).unwrap();
        assert_eq!(here.list_rooms(), ["회의"]);
        assert!(there.list_rooms().is_empty());
        assert_eq!(there.load("회의").unwrap(), None);
        assert_eq!(there.new_room_name("회의"), "회의");

        // Folder keys are readable, stable and differ even when the readable part collides.
        let key = |folder: &str| Store::new(here.root.clone(), Path::new(folder)).rooms;
        assert_eq!(
            key("/work/project"),
            here.root.join("projects/-work-project-9f033b4e78300849")
        );
        assert_ne!(key("/work/a-b"), key("/work/a/b"));
    }

    #[test]
    fn rejects_invalid_room_names() {
        let test = TestStore::new();
        let store = &test.0;
        for name in ["", ".hidden", "..", "a/b", "a\\b", "a\0b"] {
            assert!(store.load(name).is_err());
            assert!(store.save(&Room::new(name)).is_err());
        }
        assert!(!store.rooms.exists());
    }

    #[test]
    fn preserves_corrupt_room_files() {
        let test = TestStore::new();
        let store = &test.0;
        let room = Room::new("broken");
        store.save(&room).unwrap();
        let path = store.room_dir(&room.name).unwrap().join("room.json");
        fs::write(&path, b"{").unwrap();

        assert!(store.load(&room.name).is_err());
        assert!(store.save(&room).is_err());
        assert_eq!(fs::read(path).unwrap(), b"{");
        assert_eq!(store.list_rooms(), ["broken"]);
    }

    #[test]
    fn style_reads_old_and_new_names() {
        let test = TestStore::new();
        let store = &test.0;
        assert_eq!(store.load_settings().style, Style::Plain);

        let path = store.root.join("settings.json");
        for invalid in ["{", r#"{"style":"unknown"}"#] {
            fs::write(&path, invalid).unwrap();
            assert_eq!(store.load_settings().style, Style::Plain);
        }

        for (name, style) in [
            ("a", Style::Box),
            ("b", Style::Plain),
            ("c", Style::Plain),
            ("box", Style::Box),
            ("plain", Style::Plain),
            ("unknown", Style::Plain),
        ] {
            fs::write(&path, format!(r#"{{"style":"{name}","tools":"off"}}"#)).unwrap();
            let settings = store.load_settings();
            assert_eq!(settings.style, style);
            assert_eq!(settings.tools, Tools::Off);
        }

        for (style, json) in [
            (Style::Box, r#"{"style":"box","tools":"on","theme":"auto"}"#),
            (
                Style::Plain,
                r#"{"style":"plain","tools":"on","theme":"auto"}"#,
            ),
        ] {
            let settings = Settings {
                style,
                tools: Tools::On,
                theme: "auto".into(),
            };
            store.save_settings(&settings).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), json);
            assert_eq!(store.load_settings(), settings);
        }
    }

    #[test]
    fn tools_setting_reads_old_bool() {
        let test = TestStore::new();
        let path = test.0.root.join("settings.json");
        for (value, level) in [("true", Tools::On), ("false", Tools::Off)] {
            fs::write(&path, format!(r#"{{"style":"b","tools":{value}}}"#)).unwrap();
            assert_eq!(test.0.load_settings().tools, level);
        }
    }

    #[test]
    fn enables_tools_for_missing_and_legacy_settings() {
        let test = TestStore::new();
        let store = &test.0;
        assert_eq!(
            store.load_settings(),
            Settings {
                style: Style::Plain,
                tools: Tools::On,
                theme: "auto".into(),
            }
        );

        fs::write(store.root.join("settings.json"), r#"{"style":"a"}"#).unwrap();
        assert_eq!(
            store.load_settings(),
            Settings {
                style: Style::Box,
                tools: Tools::On,
                theme: "auto".into(),
            }
        );
    }

    #[test]
    fn changing_style_preserves_tools_setting() {
        let test = TestStore::new();
        let store = &test.0;
        fs::write(
            store.root.join("settings.json"),
            r#"{"style":"a","tools":false}"#,
        )
        .unwrap();
        let settings = store
            .save_style(&store.load_settings(), Style::Plain)
            .unwrap();
        assert_eq!(
            settings,
            Settings {
                style: Style::Plain,
                tools: Tools::Off,
                theme: "auto".into(),
            }
        );
        assert_eq!(store.load_settings(), settings);
    }
}
