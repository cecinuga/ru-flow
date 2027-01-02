//! Asks the operating system what kind of drive a file is on.

use crate::options::DriveKind;
use std::path::Path;

/// The kind of drive that holds `path`, or would hold it if it doesn't exist yet.
pub fn drive_kind(path: &Path) -> DriveKind {
    std::path::absolute(path).map_or(DriveKind::Unknown, |path| ask(&path))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn ask(path: &Path) -> DriveKind {
    use rustix::io::Errno;
    for path in path.ancestors() {
        match rustix::fs::statfs(path) {
            Ok(fs) => return classify(&fs),
            // Not there yet: ask the folder above.
            Err(Errno::NOENT | Errno::NOTDIR) => {}
            Err(_) => break,
        }
    }
    DriveKind::Unknown
}

#[cfg(target_os = "linux")]
fn classify(fs: &rustix::fs::StatFs) -> DriveKind {
    // Some platforms have a signed or a wider type here, but every number fits in 32 bits.
    let magic = fs.f_type as u32;
    if LOCAL.contains(&magic) {
        DriveKind::Local
    } else if NETWORK.contains(&magic) {
        DriveKind::Network
    } else {
        DriveKind::Unknown // such as FUSE, which can be sshfs or a local disk
    }
}

/// The numbers are in `linux/magic.h`, or in the sources of the filesystem.
#[cfg(target_os = "linux")]
const LOCAL: &[u32] = &[
    0xEF53,      // ext2, ext3, ext4
    0x5846_5342, // XFS
    0x9123_683E, // Btrfs
    0x2FC1_2FC1, // ZFS
    0xCA45_1A4E, // bcachefs
    0xF2F5_2010, // F2FS
    0x3153_464A, // JFS
    0x5265_4973, // ReiserFS
    0x3434,      // NILFS2
    0x2405_1905, // UBIFS
    0xF15F,      // eCryptfs
    0x0102_1994, // tmpfs
    0x8584_58F6, // ramfs
    0x794C_7630, // overlayfs
    0x6175_6673, // aufs
    0x5346_544E, // NTFS
    0x7366_746E, // NTFS3
    0x4D44,      // FAT
    0x2011_BAB0, // exFAT
    0x482B,      // HFS+
    0x1501_3346, // UDF
    0x9660,      // ISO 9660
    0x7371_7368, // SquashFS
    0xE0F5_E1E2, // EROFS
];

#[cfg(target_os = "linux")]
const NETWORK: &[u32] = &[
    0x6969,      // NFS
    0x517B,      // SMB 1, the old driver
    0xFF53_4D42, // CIFS
    0xFE53_4D42, // SMB 2 and 3
    0x0102_1997, // 9p, such as /mnt/c in WSL
    0x5346_414F, // AFS
    0x6B41_4653, // AFS, the driver in the kernel
    0x7375_7245, // Coda
    0x564C,      // NetWare
    0x00C3_6400, // Ceph
    0x0BD0_0BD0, // Lustre
    0x4750_4653, // GPFS
    0x1983_0326, // BeeGFS
    0xAAD7_AAEA, // PanFS
    0x2003_0528, // OrangeFS
    0xBEEF_DEAD, // StorNext
    // Disks that several computers use at the same time.
    0x0116_1970, // GFS2
    0x7461_636F, // OCFS2
    // Folders that a virtual machine shares with its host.
    0x786F_4256, // VirtualBox
    0xBACB_ACBC, // VMware
    0x7C7C_6673, // Parallels
];

#[cfg(target_os = "macos")]
fn classify(fs: &rustix::fs::StatFs) -> DriveKind {
    const MNT_LOCAL: u32 = 0x1000; // from sys/mount.h
    if fs.f_flags & MNT_LOCAL != 0 {
        DriveKind::Local
    } else {
        DriveKind::Network
    }
}

#[cfg(windows)]
fn ask(path: &Path) -> DriveKind {
    match ask_root(path) {
        // A link can lead to another drive, and only the real path shows it.
        DriveKind::Local => path
            .ancestors()
            .find_map(|p| p.canonicalize().ok())
            .map_or(DriveKind::Local, |real| ask_root(&real)),
        kind => kind,
    }
}

#[cfg(windows)]
fn ask_root(path: &Path) -> DriveKind {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::System::WindowsProgramming::{
        DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOTE, DRIVE_REMOVABLE,
    };
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return DriveKind::Unknown;
    };
    let letter = match prefix.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => return DriveKind::Network,
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
        _ => return DriveKind::Unknown,
    };
    let root = [letter, b':', b'\\', 0].map(u16::from);
    // SAFETY: `root` ends with a zero and outlives the call.
    match unsafe { GetDriveTypeW(root.as_ptr()) } {
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_CDROM | DRIVE_RAMDISK => DriveKind::Local,
        DRIVE_REMOTE => DriveKind::Network,
        _ => DriveKind::Unknown,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn ask(_path: &Path) -> DriveKind {
    DriveKind::Unknown
}
