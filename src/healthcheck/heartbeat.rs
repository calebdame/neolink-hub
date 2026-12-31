//! Heartbeat files, one for each part of neolink that should keep answering
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime},
};

/// Whether this neolink serves. One that runs a single command, next to one
/// that serves, must not touch the heartbeats of the other.
static SERVING: AtomicBool = AtomicBool::new(cfg!(test));

/// How the id of a camera's heartbeat starts
pub(super) const CAMERA: &str = "camera-";

/// How the file name of a heartbeat ends. Only such files are read and removed,
/// so that the directory can hold others.
const EXTENSION: &str = "beat";

/// Where the heartbeats are: `NEOLINK_HEALTH_DIR`, or `neolink-health` in the
/// system's temporary directory
pub(super) fn dir() -> PathBuf {
    if cfg!(test) {
        // Away from those of a neolink that runs
        return std::env::temp_dir().join(format!("neolink-health-test-{}", std::process::id()));
    }
    std::env::var_os("NEOLINK_HEALTH_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("neolink-health"))
}

/// `id` as a file name: what one cannot hold, such as `/`, is escaped
fn file_name(id: &str) -> String {
    let mut name = String::new();
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' {
            name.push(byte as char);
        } else {
            name.push_str(&format!("%{byte:02X}"));
        }
    }
    name
}

/// The id of a camera's heartbeat, as `read` returns it
pub(crate) fn camera_id(camera: &str) -> String {
    file_name(&format!("{CAMERA}{camera}"))
}

fn is_heartbeat(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == EXTENSION)
}

/// Starts the heartbeats of a neolink that serves, and removes those an
/// earlier run left, which would look frozen
pub(crate) fn start() {
    clear(&dir());
    SERVING.store(true, Ordering::Relaxed);
}

fn clear(dir: &Path) {
    if let Ok(entries) = fs::read_dir(dir) {
        for path in entries.flatten().map(|entry| entry.path()) {
            if is_heartbeat(&path) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Every heartbeat in `dir`: its id, escaped as in its file name, what beats,
/// and how long ago it last did
pub(super) fn read(dir: &Path) -> Vec<(String, String, Duration)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return vec![];
    };
    let now = SystemTime::now();
    entries
        .flatten()
        .filter(|entry| is_heartbeat(&entry.path()))
        .filter_map(|entry| {
            // Gone meanwhile, as its part stopped
            let what = fs::read_to_string(entry.path()).ok()?;
            let beat = entry.metadata().ok()?.modified().ok()?;
            Some((
                entry.path().file_stem()?.to_string_lossy().into_owned(),
                what,
                now.duration_since(beat).unwrap_or_default(),
            ))
        })
        .collect()
}

/// The heartbeat file of a part of neolink, which `beat` refreshes. It is
/// removed with the part.
pub(crate) struct Heartbeat {
    path: PathBuf,
    what: String,
}

impl Heartbeat {
    /// The heartbeat of `what`, as the healthcheck names it, in the file
    /// named after `id`
    pub(crate) fn new(id: &str, what: &str) -> Self {
        Self::in_dir(&dir(), id, what)
    }

    fn in_dir(dir: &Path, id: &str, what: &str) -> Self {
        Self {
            path: dir.join(format!("{}.{EXTENSION}", file_name(id))),
            what: what.to_string(),
        }
    }

    /// Shows that the part is alive
    pub(crate) fn beat(&self) {
        if !SERVING.load(Ordering::Relaxed) {
            return;
        }
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Err(e) = fs::write(&self.path, &self.what) {
            log::debug!("Could not write the heartbeat {:?}: {e}", self.path);
        }
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        if SERVING.load(Ordering::Relaxed) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heartbeat_tells_how_long_ago_it_beat_until_its_part_is_gone() {
        let dir = dir().join("beats");
        let heartbeat = Heartbeat::in_dir(&dir, "neolink", "neolink");
        assert!(read(&dir).is_empty(), "before the first beat");

        heartbeat.beat();
        let beats = read(&dir);
        assert_eq!(beats.len(), 1);
        let (id, what, age) = &beats[0];
        assert_eq!((id.as_str(), what.as_str()), ("neolink", "neolink"));
        assert!(*age < Duration::from_secs(5), "{:?}", age);

        drop(heartbeat);
        assert!(read(&dir).is_empty(), "after its part is gone");
    }

    #[test]
    fn files_that_are_not_heartbeats_are_left_alone() {
        let dir = std::env::temp_dir().join(format!("neolink-health-other-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let other = dir.join("notes.txt");
        fs::write(&other, "not a heartbeat").unwrap();
        let old = Heartbeat::in_dir(&dir, "camera-old", "camera old");
        old.beat();
        assert_eq!(read(&dir).len(), 1);

        clear(&dir);
        assert!(read(&dir).is_empty(), "left by an earlier run");
        assert!(other.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn any_camera_name_makes_a_file_name() {
        assert_eq!(camera_id("front_door-2"), "camera-front_door-2");
        assert_eq!(camera_id("front door/2"), "camera-front%20door%2F2");
        assert_eq!(camera_id("..").len(), "camera-%2E%2E".len());
    }
}
