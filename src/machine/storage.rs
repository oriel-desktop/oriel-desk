//! Removable and external storage, as UDisks2 has it on the system bus:
//! drives and their filesystems, what they are called and how full they
//! are, mounting them, and safely ejecting or powering them off.
//!
//! Only non-system block devices backed by a physical drive are listed,
//! which leaves out internal disks (that would want administrator
//! authorization to mount), loop images and ignored partitions.

use std::collections::HashMap;
use std::ffi::{CString, OsStr};
use std::os::unix::ffi::OsStrExt;

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::bus::{self, Props};

pub const UDISKS2: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const LOOP: &str = "org.freedesktop.UDisks2.Loop";

/// What sort of external hardware a volume lives on, for its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// USB flash drive or generic removable media.
    Usb,
    /// External hard disk or SSD.
    Drive,
    /// SD / MMC / memory card.
    Card,
    /// Optical disc (CD, DVD, Blu-ray).
    Optical,
}

/// Live filesystem usage, from `statvfs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    pub used: u64,
    pub free: u64,
}

impl Space {
    /// How full the filesystem is, from `0.0` to `1.0`.
    pub fn ratio(&self) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        (self.used as f64 / self.total as f64).clamp(0.0, 1.0) as f32
    }
}

/// One removable or external volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    /// The `org.freedesktop.UDisks2.Block` object path carrying the filesystem.
    pub path: String,
    /// The backing `org.freedesktop.UDisks2.Drive` object path, if any.
    pub drive: Option<String>,
    /// The backing `org.freedesktop.UDisks2.Encrypted` block path, if this is
    /// an unlocked LUKS volume.
    pub crypto: Option<String>,
    /// What to call it in the interface.
    pub name: String,
    /// The drive's vendor and model, when distinct from `name`.
    pub model: String,
    /// Filesystem type (`vfat`, `exfat`, `ext4`, `ntfs`…), if known.
    pub fs: String,
    pub kind: Kind,
    /// Block size in bytes as reported by UDisks2.
    pub size: u64,
    /// First mount point path, while mounted.
    pub mount: Option<String>,
    /// Live filesystem space while mounted.
    pub space: Option<Space>,
    /// Whether the backing drive supports `Drive.Eject`.
    pub ejectable: bool,
    /// Whether the backing drive supports `Drive.PowerOff`.
    pub can_power_off: bool,
}

impl Volume {
    pub fn mounted(&self) -> bool {
        self.mount.is_some()
    }

    /// Total capacity in bytes: filesystem total when mounted, else block size.
    pub fn total_bytes(&self) -> u64 {
        self.space.map_or(self.size, |s| s.total)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Storage {
    /// Whether UDisks2 answered on the system bus.
    pub there: bool,
    /// External volumes: mounted ones first, then by name and path.
    pub volumes: Vec<Volume>,
}

/// What happened when a volume was ejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EjectOutcome {
    /// Unmounted and ejected / powered off (safe to unplug).
    SafeToRemove,
    /// Unmounted this volume, while another volume on the same drive stays mounted.
    UnmountedOnly,
}

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

#[derive(Clone, Debug, Default)]
struct DriveInfo {
    vendor: String,
    model: String,
    bus: String,
    removable: bool,
    media_removable: bool,
    ejectable: bool,
    can_power_off: bool,
    optical: bool,
    media_compat: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct BlockInfo {
    drive: String,
    crypto: String,
    label: String,
    hint_name: String,
    hint_ignore: bool,
    hint_system: bool,
    fs: String,
    size: u64,
    mounts: Option<Vec<String>>,
    is_loop: bool,
}

/// Reads all external/removable volumes UDisks2 knows of.
pub fn read() -> Storage {
    let Ok(objects) =
        bus::call::<_, Objects>(UDISKS2, ROOT, OBJECT_MANAGER, "GetManagedObjects", &())
    else {
        return Storage::default();
    };
    let mut drives: HashMap<String, DriveInfo> = HashMap::new();
    let mut blocks: HashMap<String, BlockInfo> = HashMap::new();

    for (path, mut ifaces) in objects {
        let path = path.to_string();
        if let Some(d) = ifaces.remove(DRIVE) {
            let d = Props(d);
            drives.insert(
                path.clone(),
                DriveInfo {
                    vendor: d.string("Vendor").trim().to_owned(),
                    model: d.string("Model").trim().to_owned(),
                    bus: d.string("ConnectionBus"),
                    removable: d.flag("Removable"),
                    media_removable: d.flag("MediaRemovable"),
                    ejectable: d.flag("Ejectable"),
                    can_power_off: d.flag("CanPowerOff"),
                    optical: d.flag("Optical"),
                    media_compat: d.get::<Vec<String>>("MediaCompatibility").unwrap_or_default(),
                },
            );
        }
        if let Some(b) = ifaces.remove(BLOCK) {
            let b = Props(b);
            let mounts = ifaces.remove(FILESYSTEM).map(|fs| {
                let fs = Props(fs);
                let raw = fs.get::<Vec<Vec<u8>>>("MountPoints").unwrap_or_default();
                decode_mount_points(raw)
            });
            blocks.insert(
                path,
                BlockInfo {
                    drive: object_path(&b, "Drive"),
                    crypto: object_path(&b, "CryptoBackingDevice"),
                    label: b.string("IdLabel").trim().to_owned(),
                    hint_name: b.string("HintName").trim().to_owned(),
                    hint_ignore: b.flag("HintIgnore"),
                    hint_system: b.flag("HintSystem"),
                    fs: b.string("IdType"),
                    size: b.get::<u64>("Size").unwrap_or(0),
                    mounts,
                    is_loop: ifaces.contains_key(LOOP),
                },
            );
        }
    }

    Storage {
        there: true,
        volumes: collect_volumes(&drives, &blocks, statvfs_space),
    }
}

fn object_path(props: &Props, key: &str) -> String {
    props
        .get::<OwnedObjectPath>(key)
        .map(|p| p.to_string())
        .filter(|p| !p.is_empty() && p != "/")
        .unwrap_or_default()
}

/// Decodes UDisks2 `MountPoints` (`aay`, each NUL-terminated) into paths.
fn decode_mount_points(raw: Vec<Vec<u8>>) -> Vec<String> {
    raw.into_iter()
        .filter_map(|mut bytes| {
            while bytes.last() == Some(&0) {
                bytes.pop();
            }
            if bytes.is_empty() {
                return None;
            }
            Some(OsStr::from_bytes(&bytes).to_string_lossy().into_owned())
        })
        .collect()
}

fn collect_volumes(
    drives: &HashMap<String, DriveInfo>,
    blocks: &HashMap<String, BlockInfo>,
    stat_space: impl Fn(&str) -> Option<Space>,
) -> Vec<Volume> {
    let mut volumes = Vec::new();
    for (path, block) in blocks {
        let Some(mounts) = &block.mounts else {
            continue;
        };
        if block.hint_ignore || block.is_loop {
            continue;
        }
        // Follow CryptoBackingDevice for unlocked LUKS volumes to find the real
        // backing block and drive.
        let mut backing = block;
        let mut crypto_path = None;
        for _ in 0..4 {
            if backing.crypto.is_empty() {
                break;
            }
            let Some(next) = blocks.get(&backing.crypto) else {
                break;
            };
            if crypto_path.is_none() {
                crypto_path = Some(backing.crypto.clone());
            }
            backing = next;
        }
        if backing.hint_ignore || backing.is_loop {
            continue;
        }
        let drive_path = if !backing.drive.is_empty() {
            backing.drive.clone()
        } else {
            block.drive.clone()
        };
        let Some(drive) = drives.get(&drive_path) else {
            continue;
        };
        if block.hint_system || backing.hint_system {
            continue;
        }
        if mounts.iter().any(|m| is_system_mount(m)) {
            continue;
        }
        let mount = mounts.first().cloned();
        let space = mount.as_deref().and_then(&stat_space);
        let hw_model = join_vendor_model(&drive.vendor, &drive.model);
        let name = if !block.hint_name.is_empty() {
            block.hint_name.clone()
        } else if !block.label.is_empty() {
            block.label.clone()
        } else if !hw_model.is_empty() {
            hw_model.clone()
        } else if block.size > 0 {
            format_bytes(block.size)
        } else {
            path.rsplit('/').next().unwrap_or(path).to_owned()
        };
        let model = if hw_model.eq_ignore_ascii_case(&name) {
            String::new()
        } else {
            hw_model
        };
        let kind = classify_drive(drive);
        volumes.push(Volume {
            path: path.clone(),
            drive: Some(drive_path),
            crypto: crypto_path,
            name,
            model,
            fs: block.fs.clone(),
            kind,
            size: block.size,
            mount,
            space,
            ejectable: drive.ejectable,
            can_power_off: drive.can_power_off,
        });
    }
    volumes.sort_by(|a, b| {
        (!a.mounted())
            .cmp(&(!b.mounted()))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.path.cmp(&b.path))
    });
    volumes
}

fn is_system_mount(path: &str) -> bool {
    matches!(
        path.trim_end_matches('/'),
        "" | "/boot" | "/boot/efi" | "/efi" | "/home" | "/usr" | "/var" | "/etc" | "/nix"
    )
}

fn classify_drive(drive: &DriveInfo) -> Kind {
    if drive.optical {
        return Kind::Optical;
    }
    if drive.bus == "sdio"
        || drive.media_compat.iter().any(|m| {
            m.starts_with("flash_sd")
                || m.starts_with("flash_mmc")
                || m.starts_with("flash_ms")
                || m.starts_with("flash_cf")
        })
    {
        return Kind::Card;
    }
    if drive.removable || drive.media_removable {
        Kind::Usb
    } else {
        Kind::Drive
    }
}

fn join_vendor_model(vendor: &str, model: &str) -> String {
    let vendor = vendor.trim();
    let model = model.trim();
    if model.is_empty() {
        vendor.to_owned()
    } else if vendor.is_empty() || model.to_lowercase().starts_with(&vendor.to_lowercase()) {
        model.to_owned()
    } else {
        format!("{vendor} {model}")
    }
}

fn statvfs_space(mount_point: &str) -> Option<Space> {
    let c = CString::new(mount_point).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let unit = if st.f_frsize > 0 {
        st.f_frsize as u64
    } else {
        st.f_bsize as u64
    };
    let total = (st.f_blocks as u64).saturating_mul(unit);
    if total == 0 {
        return None;
    }
    let free = (st.f_bavail as u64).saturating_mul(unit);
    let raw_free = (st.f_bfree as u64).saturating_mul(unit);
    let used = total.saturating_sub(raw_free);
    Some(Space { total, used, free })
}

/// Formats bytes in decimal units (KB, MB, GB, TB), matching USB drive labels
/// and GNOME Files.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: &[(&str, f64)] = &[
        ("TB", 1_000_000_000_000.0),
        ("GB", 1_000_000_000.0),
        ("MB", 1_000_000.0),
        ("KB", 1_000.0),
    ];
    for &(unit, scale) in UNITS {
        if bytes as f64 >= scale {
            let value = bytes as f64 / scale;
            let num = if value >= 100.0 {
                format!("{value:.0}")
            } else {
                let s = format!("{value:.1}");
                s.strip_suffix(".0").unwrap_or(&s).to_owned()
            };
            return format!("{num} {unit}");
        }
    }
    format!("{bytes} B")
}

fn empty_options() -> HashMap<&'static str, Value<'static>> {
    HashMap::new()
}

/// Mounts a filesystem block device and returns its mount point. If it was
/// already mounted (e.g. by another volume monitor), returns the existing mount
/// point.
pub fn mount(block_path: &str) -> Result<String, String> {
    let opts = empty_options();
    match bus::call::<_, String>(UDISKS2, block_path, FILESYSTEM, "Mount", &(opts,)) {
        Ok(path) => Ok(path),
        Err(err) => {
            if (err.contains("AlreadyMounted") || err.contains("is already mounted"))
                && let Ok(props) = bus::properties(UDISKS2, block_path, FILESYSTEM)
            {
                let raw = props
                    .get::<Vec<Vec<u8>>>("MountPoints")
                    .unwrap_or_default();
                if let Some(existing) = decode_mount_points(raw).into_iter().next() {
                    return Ok(existing);
                }
            }
            Err(err)
        }
    }
}

/// Unmounts a volume and, when no other mounted volumes remain on the same
/// physical drive, ejects or powers off the drive so it is safe to unplug.
pub fn eject(volume: &Volume) -> Result<EjectOutcome, String> {
    if volume.mount.is_some() {
        let opts = empty_options();
        if let Err(err) = bus::tell(UDISKS2, &volume.path, FILESYSTEM, "Unmount", &(opts,))
            && !err.contains("NotMounted")
            && !err.contains("is not mounted")
        {
            return Err(err);
        }
    }
    if let Some(crypto) = &volume.crypto {
        let opts = empty_options();
        if let Err(err) = bus::tell(UDISKS2, crypto, ENCRYPTED, "Lock", &(opts,))
            && !err.contains("not unlocked")
            && !err.contains("NotMounted")
        {
            return Err(err);
        }
    }
    let Some(drive) = &volume.drive else {
        return Ok(EjectOutcome::SafeToRemove);
    };
    let still_mounted = read()
        .volumes
        .iter()
        .any(|v| v.path != volume.path && v.drive.as_deref() == Some(drive) && v.mounted());
    if still_mounted {
        return Ok(EjectOutcome::UnmountedOnly);
    }
    if volume.ejectable {
        let opts = empty_options();
        bus::tell(UDISKS2, drive, DRIVE, "Eject", &(opts,))?;
    } else if volume.can_power_off {
        let opts = empty_options();
        bus::tell(UDISKS2, drive, DRIVE, "PowerOff", &(opts,))?;
    }
    Ok(EjectOutcome::SafeToRemove)
}

/// Whether an error from UDisks2 indicates the device is busy (open files or
/// working directories on the mount point).
pub fn is_busy(err: &str) -> bool {
    let lower = err.to_lowercase();
    lower.contains("devicebusy") || lower.contains("target is busy") || lower.contains("is busy")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb_drive(vendor: &str, model: &str) -> DriveInfo {
        DriveInfo {
            vendor: vendor.into(),
            model: model.into(),
            bus: "usb".into(),
            removable: true,
            media_removable: true,
            ejectable: false,
            can_power_off: true,
            optical: false,
            media_compat: Vec::new(),
        }
    }

    #[test]
    fn decodes_nul_terminated_mount_points() {
        let mounts = decode_mount_points(vec![
            b"/run/media/alice/MY USB\0".to_vec(),
            b"\0".to_vec(),
            b"/mnt/usb".to_vec(),
        ]);
        assert_eq!(mounts, ["/run/media/alice/MY USB", "/mnt/usb"]);
    }

    #[test]
    fn formats_decimal_sizes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1_500), "1.5 KB");
        assert_eq!(format_bytes(512_000_000), "512 MB");
        assert_eq!(format_bytes(16_000_000_000), "16 GB");
        assert_eq!(format_bytes(12_400_000_000), "12.4 GB");
        assert_eq!(format_bytes(12_460_000_000), "12.5 GB");
        assert_eq!(format_bytes(2_000_000_000_000), "2 TB");
    }

    #[test]
    fn filters_system_and_resolves_names_and_luks() {
        let mut drives = HashMap::new();
        drives.insert("/drives/nvme".into(), DriveInfo {
            vendor: "Samsung".into(),
            model: "980 PRO".into(),
            bus: "pci".into(),
            ..DriveInfo::default()
        });
        drives.insert("/drives/usb".into(), usb_drive("SanDisk", "SanDisk Ultra"));
        drives.insert("/drives/sd".into(), DriveInfo {
            vendor: "Generic".into(),
            model: "SD Card".into(),
            bus: "sdio".into(),
            removable: true,
            can_power_off: false,
            ..DriveInfo::default()
        });

        let mut blocks = HashMap::new();
        // Internal root partition: filtered out.
        blocks.insert("/blocks/nvme0n1p2".into(), BlockInfo {
            drive: "/drives/nvme".into(),
            label: "Arch".into(),
            hint_system: true,
            mounts: Some(vec!["/".into()]),
            size: 500_000_000_000,
            ..BlockInfo::default()
        });
        // Ignored partition on USB: filtered out.
        blocks.insert("/blocks/sdb2".into(), BlockInfo {
            drive: "/drives/usb".into(),
            hint_ignore: true,
            mounts: Some(vec!["/run/media/alice/efi".into()]),
            ..BlockInfo::default()
        });
        // Mounted USB partition with label.
        blocks.insert("/blocks/sdb1".into(), BlockInfo {
            drive: "/drives/usb".into(),
            label: "WORK".into(),
            fs: "exfat".into(),
            size: 32_000_000_000,
            mounts: Some(vec!["/run/media/alice/WORK".into()]),
            ..BlockInfo::default()
        });
        // Unmounted SD card without label (falls back to vendor+model).
        blocks.insert("/blocks/mmcblk0p1".into(), BlockInfo {
            drive: "/drives/sd".into(),
            fs: "vfat".into(),
            size: 64_000_000_000,
            mounts: Some(vec![]),
            ..BlockInfo::default()
        });
        // Encrypted LUKS container + unlocked cleartext volume on USB.
        blocks.insert("/blocks/sdb3".into(), BlockInfo {
            drive: "/drives/usb".into(),
            size: 16_000_000_000,
            ..BlockInfo::default()
        });
        blocks.insert("/blocks/dm-0".into(), BlockInfo {
            crypto: "/blocks/sdb3".into(),
            label: "Secret".into(),
            fs: "ext4".into(),
            size: 16_000_000_000,
            mounts: Some(vec!["/run/media/alice/Secret".into()]),
            ..BlockInfo::default()
        });

        let vols = collect_volumes(&drives, &blocks, |p| {
            Some(Space {
                total: 32_000_000_000,
                used: if p.ends_with("WORK") { 8_000_000_000 } else { 1_000_000_000 },
                free: 24_000_000_000,
            })
        });
        assert_eq!(vols.len(), 3);
        // Mounted volumes sorted alphabetically first ("Secret", "WORK"), then unmounted ("Generic SD Card").
        assert_eq!(vols[0].name, "Secret");
        assert_eq!(vols[0].drive.as_deref(), Some("/drives/usb"));
        assert_eq!(vols[0].crypto.as_deref(), Some("/blocks/sdb3"));
        assert_eq!(vols[0].model, "SanDisk Ultra");

        assert_eq!(vols[1].name, "WORK");
        assert_eq!(vols[1].kind, Kind::Usb);
        assert_eq!(vols[1].space.unwrap().used, 8_000_000_000);

        assert_eq!(vols[2].name, "Generic SD Card");
        assert_eq!(vols[2].model, "");
        assert_eq!(vols[2].kind, Kind::Card);
        assert!(!vols[2].mounted());
    }
}
