//! Local drives ("This computer"): real drives only, with size, free space and a cached
//! breakdown of used space into video, images, code & docs and other.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DriveKind {
    Ssd,
    Hdd,
    Removable,
    Unknown,
}

impl DriveKind {
    pub fn label(self) -> &'static str {
        match self {
            DriveKind::Ssd => "SSD",
            DriveKind::Hdd => "HDD",
            DriveKind::Removable => "Removable",
            DriveKind::Unknown => "Drive",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDrive {
    /// "Fedora", "Storage": the mount's last path part; "/" → the OS name.
    pub label: String,
    /// The shortest mount point of this device: "/", "/mnt/storage".
    pub mount: PathBuf,
    /// Every mount point of the device (btrfs subvolumes such as /home), primary first.
    pub mounts: Vec<PathBuf>,
    /// "nvme0n1p3", "sda1".
    pub device: String,
    /// "btrfs", "ext4".
    pub fs: String,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
}

impl LocalDrive {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }

    /// "NVMe SSD · btrfs"
    pub fn meta(&self) -> String {
        let bus = if self.device.starts_with("nvme") {
            "NVMe "
        } else if self.device.starts_with("sd") && self.kind != DriveKind::Removable {
            "SATA "
        } else {
            ""
        };
        format!("{bus}{} · {}", self.kind.label(), self.fs)
    }

    /// Whether `path` lives on this drive.
    pub fn contains(&self, path: &Path) -> bool {
        self.mounts.iter().any(|m| path.starts_with(m))
    }
}

/// One mount as reported by the system, before filtering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountRecord {
    pub device: String,
    pub mount: PathBuf,
    pub fs: String,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
}

const PSEUDO_FS: &[&str] = &[
    "tmpfs",
    "devtmpfs",
    "overlay",
    "squashfs",
    "efivarfs",
    "proc",
    "sysfs",
    "cgroup",
    "cgroup2",
    "autofs",
    "nsfs",
    "devpts",
    "mqueue",
    "debugfs",
    "tracefs",
    "securityfs",
    "pstore",
    "bpf",
    "configfs",
    "fusectl",
    "ramfs",
    "hugetlbfs",
    "binfmt_misc",
    "fuse.portal",
    "fuse.gvfsd-fuse",
    "zram",
];

/// Mounts that are part of the OS rather than somewhere to put files.
fn is_system_mount(m: &Path) -> bool {
    let s = m.to_string_lossy();
    s.starts_with("/boot")
        || s.starts_with("/efi")
        || s == "/recovery"
        || s.starts_with("/recovery/")
        || s.starts_with("/var/lib/snapd")
        || s.starts_with("/snap/")
        || s.contains("/flatpak")
        || s.starts_with("/proc")
        || s.starts_with("/sys")
        || s.starts_with("/dev")
        || (s.starts_with("/run") && !s.starts_with("/run/media/"))
        || s.starts_with("/var/lib/containers")
        || s.starts_with("/var/lib/docker")
}

/// Keep only real drives, one per device (the shortest mount path wins; the others are
/// remembered as extra mounts). `pinned`, if not empty, keeps only those mount points.
pub fn filter_mounts(records: Vec<MountRecord>, pinned: &[PathBuf], os_name: &str) -> Vec<LocalDrive> {
    let mut by_device: HashMap<String, Vec<MountRecord>> = HashMap::new();
    for r in records {
        if PSEUDO_FS.contains(&r.fs.as_str()) || is_system_mount(&r.mount) || r.total == 0 {
            continue;
        }
        by_device.entry(r.device.clone()).or_default().push(r);
    }
    let mut drives: Vec<LocalDrive> = by_device
        .into_values()
        .filter_map(|mut recs| {
            recs.sort_by_key(|r| (r.mount.as_os_str().len(), r.mount.clone()));
            let first = recs.first()?.clone();
            let label = if first.mount == Path::new("/") {
                os_name.to_string()
            } else {
                first
                    .mount
                    .file_name()
                    .map(|n| capitalize(&n.to_string_lossy()))
                    .unwrap_or_default()
            };
            Some(LocalDrive {
                label,
                mounts: recs.iter().map(|r| r.mount.clone()).collect(),
                mount: first.mount,
                device: first.device,
                fs: first.fs,
                kind: first.kind,
                total: first.total,
                free: first.free,
            })
        })
        .filter(|d| pinned.is_empty() || pinned.iter().any(|p| d.mounts.contains(p)))
        .collect();
    drives.sort_by_key(|d| (d.mount != Path::new("/"), d.mount.clone()));
    drives
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// "Fedora" for "Fedora Linux", "Pop!_OS" stays.
pub fn os_name() -> String {
    let name = sysinfo::System::name().unwrap_or_else(|_| "This computer".into());
    name.strip_suffix(" Linux").map(str::to_string).unwrap_or(name)
}

pub fn local_drives(pinned: &[PathBuf]) -> Vec<LocalDrive> {
    let disks = match sysinfo::Disks::new_with_refreshed_list() {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("could not list drives: {e}");
            return Vec::new();
        }
    };
    let records = disks
        .iter()
        .map(|d| MountRecord {
            device: d.name().to_string_lossy().trim_start_matches("/dev/").to_string(),
            mount: d.mount_point().to_path_buf(),
            fs: d.file_system().to_string_lossy().into_owned(),
            kind: if d.is_removable() {
                DriveKind::Removable
            } else {
                match d.kind() {
                    sysinfo::DiskKind::SSD => DriveKind::Ssd,
                    sysinfo::DiskKind::HDD => DriveKind::Hdd,
                    sysinfo::DiskKind::Unknown(_) => DriveKind::Unknown,
                }
            },
            total: d.total_space(),
            free: d.available_space(),
        })
        .collect();
    filter_mounts(records, pinned, &os_name())
}

// ---- Category breakdown ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Breakdown {
    pub video: u64,
    pub images: u64,
    pub docs: u64,
    /// `used - (video + images + docs)`, so the bar always adds up to used space.
    pub other: u64,
    pub scanned_at: SystemTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Video,
    Images,
    Docs,
    Other,
}

const VIDEO: &[&str] = &["mkv", "mp4", "m4v", "avi", "mov", "webm", "ts", "wmv"];
const IMAGES: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "heic", "raw", "cr2", "nef", "tif", "tiff",
];
const DOCS: &[&str] = &[
    "rs", "ts", "js", "cs", "cpp", "h", "py", "md", "txt", "pdf", "doc", "docx", "xls", "xlsx", "odt", "json", "toml",
    "yaml",
];

pub fn classify(name: &str) -> Category {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return Category::Other;
    };
    let ext = ext.to_ascii_lowercase();
    let ext = ext.as_str();
    // "ts" is both TypeScript and MPEG-TS; by size it's almost always video, so video wins.
    if VIDEO.contains(&ext) {
        Category::Video
    } else if IMAGES.contains(&ext) {
        Category::Images
    } else if DOCS.contains(&ext) {
        Category::Docs
    } else {
        Category::Other
    }
}

impl Breakdown {
    fn from_counts(video: u64, images: u64, docs: u64, used: u64) -> Self {
        let known = video.saturating_add(images).saturating_add(docs);
        Breakdown {
            video,
            images,
            docs,
            other: used.saturating_sub(known),
            scanned_at: SystemTime::now(),
        }
    }

    /// Older than 24 h.
    pub fn is_stale(&self, now: SystemTime) -> bool {
        now.duration_since(self.scanned_at)
            .map(|d| d > Duration::from_secs(24 * 3600))
            .unwrap_or(true)
    }
}

const SKIP: &[&str] = &["/proc", "/sys", "/dev", "/run"];

/// Walk a drive's mounts on a blocking thread at low priority, sending partial results every
/// second and a final one with `finished = true`. Unreadable entries are skipped silently.
pub fn scan_breakdown(drive: &LocalDrive, tx: mpsc::UnboundedSender<(PathBuf, Breakdown, bool)>) {
    let mounts = drive.mounts.clone();
    let key = drive.mount.clone();
    let used = drive.used();
    std::thread::Builder::new()
        .name("ferry-scan".into())
        .spawn(move || {
            lower_priority();
            let (mut v, mut i, mut d) = (0u64, 0u64, 0u64);
            let mut last = Instant::now();
            for m in &mounts {
                let walker = walkdir::WalkDir::new(m)
                    .same_file_system(true)
                    .into_iter()
                    .filter_entry(|e| !SKIP.iter().any(|s| e.path() == Path::new(s)));
                for entry in walker.filter_map(Result::ok) {
                    if !entry.file_type().is_file() {
                        continue;
                    }
                    let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                        continue;
                    };
                    let size = std::os::unix::fs::MetadataExt::blocks(&meta) * 512;
                    match classify(&entry.file_name().to_string_lossy()) {
                        Category::Video => v += size,
                        Category::Images => i += size,
                        Category::Docs => d += size,
                        Category::Other => {}
                    }
                    if last.elapsed() >= Duration::from_secs(1) {
                        if tx
                            .send((key.clone(), Breakdown::from_counts(v, i, d, used), false))
                            .is_err()
                        {
                            return;
                        }
                        last = Instant::now();
                    }
                }
            }
            let _ = tx.send((key.clone(), Breakdown::from_counts(v, i, d, used), true));
            tracing::info!(mount = %key.display(), "breakdown scan finished");
        })
        .map(|_| ())
        .unwrap_or_else(|e| tracing::warn!("could not start scan thread: {e}"));
}

/// Nice the current thread (Linux: setpriority on the thread id) so scans never compete with the UI.
fn lower_priority() {
    // SAFETY: plain syscalls with no pointers; failures are ignored.
    unsafe {
        let tid = libc::gettid();
        libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, 19);
    }
}

/// `~/.cache/ferry/breakdown.json`, keyed by mount point.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct BreakdownCache {
    pub entries: HashMap<PathBuf, Breakdown>,
}

impl BreakdownCache {
    pub fn path() -> Option<PathBuf> {
        directories::ProjectDirs::from("", "", "ferry").map(|d| d.cache_dir().join("breakdown.json"))
    }

    pub fn load() -> Self {
        Self::path().map(|p| Self::load_from(&p)).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(p) = Self::path() {
            self.save_to(&p);
        }
    }

    pub fn save_to(&self, path: &Path) {
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(self).map_err(std::io::Error::other)?)?;
            std::fs::rename(tmp, path)
        };
        if let Err(e) = write() {
            tracing::warn!("could not save breakdown cache: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(device: &str, mount: &str, fs: &str) -> MountRecord {
        MountRecord {
            device: device.into(),
            mount: mount.into(),
            fs: fs.into(),
            kind: DriveKind::Ssd,
            total: 1000,
            free: 400,
        }
    }

    #[test]
    fn filter_keeps_real_drives_only() {
        let records = vec![
            rec("nvme0n1p3", "/", "btrfs"),
            rec("nvme0n1p3", "/home", "btrfs"), // Fedora's /home subvolume
            rec("sda1", "/mnt/storage", "ext4"),
            rec("tmpfs", "/tmp", "tmpfs"),
            rec("nvme0n1p1", "/boot/efi", "vfat"),
            rec("nvme0n1p2", "/boot", "ext4"),
            rec("nvme0n1p2b", "/recovery", "vfat"), // Pop!_OS
            rec("loop0", "/var/lib/snapd/snap/core/1", "squashfs"),
            rec("sdb1", "/run/media/me/USB", "exfat"),
            rec("portal", "/run/user/1000/doc", "fuse.portal"),
        ];
        let drives = filter_mounts(records, &[], "Fedora");
        let mounts: Vec<_> = drives.iter().map(|d| d.mount.to_str().unwrap()).collect();
        assert_eq!(mounts, ["/", "/mnt/storage", "/run/media/me/USB"]);
        assert_eq!(drives[0].label, "Fedora");
        assert_eq!(drives[0].mounts, [PathBuf::from("/"), PathBuf::from("/home")]);
        assert_eq!(drives[1].label, "Storage");
        assert!(drives[0].contains(Path::new("/home/me/Videos")));
    }

    #[test]
    fn pinned_drives() {
        let records = vec![
            rec("a", "/", "ext4"),
            rec("b", "/mnt/storage", "ext4"),
            rec("c", "/mnt/x", "ext4"),
        ];
        let drives = filter_mounts(records, &["/".into(), "/mnt/storage".into()], "Pop!_OS");
        assert_eq!(drives.len(), 2);
        assert_eq!(drives[0].label, "Pop!_OS");
    }

    #[test]
    fn classification_and_other_never_negative() {
        assert_eq!(classify("Arrival (2016).MKV"), Category::Video);
        assert_eq!(classify("a.HEIC"), Category::Images);
        assert_eq!(classify("main.rs"), Category::Docs);
        assert_eq!(classify("README"), Category::Other);
        assert_eq!(classify("lib.so"), Category::Other);
        let b = Breakdown::from_counts(600, 300, 200, 1000);
        assert_eq!(b.other, 0);
        let b = Breakdown::from_counts(100, 100, 100, 1000);
        assert_eq!(b.other, 700);
    }

    #[test]
    fn cache_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("breakdown.json");
        let mut c = BreakdownCache::default();
        c.entries.insert("/".into(), Breakdown::from_counts(1, 2, 3, 10));
        c.save_to(&p);
        assert_eq!(BreakdownCache::load_from(&p).entries, c.entries);
        assert!(!c.entries[Path::new("/")].is_stale(SystemTime::now()));
    }

    #[test]
    fn meta_line() {
        let d = filter_mounts(vec![rec("nvme0n1p3", "/", "btrfs")], &[], "Fedora");
        assert_eq!(d[0].meta(), "NVMe SSD · btrfs");
    }
}
