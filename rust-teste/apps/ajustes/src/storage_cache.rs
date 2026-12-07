use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::sistema::Disk;
use crate::storage_scan::Scan;

const VERSION: u32 = 1;
const TTL_SECONDS: u64 = 10 * 60;
const MAX_BYTES: u64 = 32 * 1024;
pub type Snapshots = BTreeMap<String, Snapshot>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    saved_at: u64,
    serial: Option<u32>,
    total: u64,
    pub apps_size: u64,
    pub documents: u64,
    pub temp_size: u64,
    pub recycle_bin: Option<u64>,
    pub windows: u64,
    pub pagefile: u64,
    pub hibernation: u64,
    pub partial: bool,
}

impl Snapshot {
    pub fn from_scan(disk: &Disk, scan: &Scan) -> Self {
        Self {
            saved_at: now(),
            serial: disk.serial,
            total: disk.total,
            apps_size: scan.apps_size,
            documents: scan.documents,
            temp_size: scan.temp_size(),
            recycle_bin: scan.recycle_bin(),
            windows: scan.windows,
            pagefile: scan.pagefile,
            hibernation: scan.hibernation,
            partial: scan.partial,
        }
    }

    pub fn matches(&self, disk: &Disk) -> bool {
        self.serial == disk.serial && self.total == disk.total
    }

    pub fn fresh(&self) -> bool {
        self.fresh_at(now())
    }

    fn fresh_at(&self, stamp: u64) -> bool {
        stamp
            .checked_sub(self.saved_at)
            .is_some_and(|age| age < TTL_SECONDS)
    }

    pub fn system_size(&self) -> u64 {
        self.windows
            .saturating_add(self.pagefile)
            .saturating_add(self.hibernation)
    }
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    drives: Snapshots,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("WacOS")
            .join("storage_cache.json"),
    )
}

pub fn load() -> Snapshots {
    path().map_or_else(Snapshots::new, |path| read(&path))
}

fn read(path: &Path) -> Snapshots {
    let mut bytes = Vec::new();
    let Ok(file) = File::open(path) else {
        return Snapshots::new();
    };
    if file.take(MAX_BYTES + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_BYTES {
        return Snapshots::new();
    }
    let Ok(mut cache) = serde_json::from_slice::<CacheFile>(&bytes) else {
        return Snapshots::new();
    };
    if cache.version != VERSION {
        return Snapshots::new();
    }
    cache
        .drives
        .retain(|_, snapshot| snapshot.serial.is_some() && snapshot.fresh());
    cache.drives
}

fn write(path: &Path, mut drives: Snapshots) -> io::Result<()> {
    drives.retain(|_, snapshot| snapshot.serial.is_some() && snapshot.fresh());
    let bytes = serde_json::to_vec(&CacheFile {
        version: VERSION,
        drives,
    })?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

type Save = (Snapshots, mpsc::Sender<()>);

/// One writer keeps completion order even when multiple drives finish together.
pub fn publish(drives: Snapshots) -> mpsc::Receiver<()> {
    static WRITER: OnceLock<Option<mpsc::Sender<Save>>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let path = path()?;
        let (send, receive) = mpsc::channel::<Save>();
        std::thread::spawn(move || {
            for (drives, finished) in receive {
                let _ = write(&path, drives);
                let _ = finished.send(());
            }
        });
        Some(send)
    });
    let (finished, receipt) = mpsc::channel();
    if let Some(writer) = writer {
        let _ = writer.send((drives, finished));
    }
    receipt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_cache_expires_and_replaces_removed_drive() {
        let disk = Disk {
            root: String::from("C:\\"),
            label: String::new(),
            total: 100,
            free: 50,
            serial: Some(12),
        };
        let snapshot = Snapshot::from_scan(
            &disk,
            &Scan {
                apps_size: 30,
                ..Scan::default()
            },
        );
        assert!(snapshot.fresh_at(snapshot.saved_at + TTL_SECONDS - 1));
        assert!(!snapshot.fresh_at(snapshot.saved_at + TTL_SECONDS));
        let root = disk.root.clone();
        assert!(!snapshot.matches(&Disk {
            serial: Some(13),
            ..disk
        }));
        let path = std::env::temp_dir().join(format!(
            "wacos-storage-cache-test-{}.json",
            std::process::id()
        ));
        let expected = Snapshots::from([(root, snapshot)]);
        write(&path, expected.clone()).unwrap();
        assert_eq!(read(&path), expected);
        write(&path, Snapshots::new()).unwrap();
        assert!(read(&path).is_empty());
        fs::write(&path, b"broken json").unwrap();
        assert!(read(&path).is_empty());
        fs::remove_file(path).unwrap();
    }
}
