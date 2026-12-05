//! Linux sources as pure functions (tested on every platform): `/proc/self/mountinfo`, `/proc/diskstats` and the
//! rules which mounts and which block devices are shown.
//!
//! Mount rules:
//! 1. Several mounts on the same mount point: the last one in `mountinfo` is the visible one.
//! 2. Pseudo and virtual file systems are dropped ([`is_pseudo`]): tmpfs, proc, cgroup, overlay (container
//!    layers), squashfs (snaps), ... **`/` is never dropped**, whatever its type (overlay root of a container).
//!    Under WSL its helper mounts are dropped as well ([`is_wsl_internal`]).
//! 3. One entry per file system: mounts with the same `major:minor` (bind mounts, btrfs subvolumes, container
//!    bind mounts of host files) are merged; the entry with root `/` wins, then the shortest mount point.
//! 4. File systems that report a size of 0 are dropped after the query (done by the caller).
//!
//! Disk rule for I/O: whole disks only. On a normal system the caller takes the entries of `/sys/block` that are
//! not under `/sys/devices/virtual` (drops loop, ram, zram, dm-*, md*, nbd*) and have a size; partitions are not
//! listed in `/sys/block` at all. Without `/sys/block` (some containers) the name rule [`is_whole_disk_name`] is
//! used. dm and md devices are left out because their I/O is already counted on the member disks.

/// One line of `mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mount {
    /// `major:minor` of the file system.
    pub dev: String,
    /// Root of the mount inside the file system (`/` unless it is a bind mount of a subdirectory).
    pub root: String,
    pub mount: String,
    pub fs_type: String,
    pub source: String,
}

/// A mount that is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Selected {
    pub mount: String,
    pub device: String,
    pub fs_type: String,
    pub network: bool,
    /// WSL: a Windows drive (`/mnt/c`, 9p/drvfs).
    pub windows_drive: bool,
}

/// Decodes the octal escapes of `mountinfo` (`\040` space, `\011` tab, `\012` newline, `\134` backslash).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            let v = (u32::from(b[i + 1] - b'0') << 6)
                | (u32::from(b[i + 2] - b'0') << 3)
                | u32::from(b[i + 3] - b'0');
            if let Ok(v) = u8::try_from(v) {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses `/proc/<pid>/mountinfo`; malformed lines are skipped.
pub(crate) fn parse_mountinfo(text: &str) -> Vec<Mount> {
    let mut out = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        // id parent major:minor root mount options [optional...] - type source super-options
        if f.len() < 9 {
            continue;
        }
        let Some(sep) = f.iter().skip(6).position(|x| *x == "-").map(|p| p + 6) else {
            continue;
        };
        let (Some(fs_type), Some(source)) = (f.get(sep + 1), f.get(sep + 2)) else {
            continue;
        };
        out.push(Mount {
            dev: f[2].to_owned(),
            root: unescape(f[3]),
            mount: unescape(f[4]),
            fs_type: unescape(fs_type),
            source: unescape(source),
        });
    }
    out
}

/// Pseudo and virtual file systems that are never shown.
pub(crate) fn is_pseudo(fs_type: &str) -> bool {
    const PSEUDO: &[&str] = &[
        "autofs",
        "aufs",
        "binder",
        "binfmt_misc",
        "bpf",
        "cgroup",
        "cgroup2",
        "configfs",
        "cpuset",
        "debugfs",
        "devfs",
        "devpts",
        "devtmpfs",
        "efivarfs",
        "fusectl",
        "hugetlbfs",
        "mqueue",
        "nfsd",
        "nsfs",
        "overlay",
        "proc",
        "pstore",
        "ramfs",
        "rootfs",
        "rpc_pipefs",
        "securityfs",
        "selinuxfs",
        "smackfs",
        "squashfs",
        "sysfs",
        "tmpfs",
        "tracefs",
        "usbfs",
        "fuse.gvfsd-fuse",
        "fuse.lxcfs",
        "fuse.portal",
        "fuse.snapfuse",
        "fuse.xdg-document-portal",
    ];
    PSEUDO.contains(&fs_type)
}

/// Network file systems (may hang, shown with a mark). `9p` counts: it is a network protocol (WSL's `/mnt/c`,
/// VM shares) and can stall when the other side is busy.
pub(crate) fn is_network(fs_type: &str, source: &str) -> bool {
    const NETWORK: &[&str] = &[
        "9p",
        "afs",
        "beegfs",
        "ceph",
        "cifs",
        "coda",
        "davfs",
        "glusterfs",
        "gpfs",
        "lustre",
        "ncpfs",
        "nfs",
        "nfs4",
        "smb3",
        "smbfs",
        "sshfs",
        "fuse.ceph-fuse",
        "fuse.gcsfuse",
        "fuse.glusterfs",
        "fuse.juicefs",
        "fuse.rclone",
        "fuse.s3fs",
        "fuse.smbnetfs",
        "fuse.sshfs",
    ];
    if NETWORK.contains(&fs_type) {
        return true;
    }
    // Other FUSE file systems with a remote-looking source (`user@host:path`, `remote:`).
    fs_type.starts_with("fuse.")
        && source
            .split_once(':')
            .is_some_and(|(host, _)| !host.is_empty() && !host.contains('/'))
}

/// WSL helper mounts that are not the user's data: the GPU/driver shares and libraries below `/usr/lib/wsl`, the
/// `/init` binary, kernel headers and modules, and the WSLg folders (`/mnt/wslg`, `/mnt/wsl`). Only applied when the
/// system is WSL.
pub(crate) fn is_wsl_internal(mount: &str) -> bool {
    let under =
        |dir: &str| mount == dir || mount.strip_prefix(dir).is_some_and(|r| r.starts_with('/'));
    mount == "/init"
        || mount.starts_with("/usr/src/linux-headers-")
        || [
            "/usr/lib/wsl",
            "/usr/lib/modules",
            "/lib/modules",
            "/mnt/wslg",
            "/mnt/wsl",
        ]
        .iter()
        .any(|d| under(d))
}

/// WSL: a Windows drive mounted by WSL (9p in WSL 2, drvfs in WSL 1), e.g. `/mnt/c` from `C:\`. A UNC share
/// (`\\server\share`) mounted the same way stays a network file system.
fn is_windows_drive(fs_type: &str, source: &str) -> bool {
    matches!(fs_type, "9p" | "drvfs") && !source.starts_with("\\\\")
}

/// Applies the mount rules (see module docs, steps 1-3); the result is sorted by mount point. `wsl`: the system is
/// WSL (Windows drives are local disks with a mark, WSL helper mounts are dropped); 9p elsewhere is a network file
/// system.
pub(crate) fn select(mounts: Vec<Mount>, wsl: bool) -> Vec<Selected> {
    use std::collections::HashMap;
    // 1. Last mount per mount point.
    let mut visible: HashMap<String, Mount> = HashMap::new();
    for m in mounts {
        visible.insert(m.mount.clone(), m);
    }
    // 2. + 3. Without pseudo file systems, one per device.
    let mut by_dev: HashMap<String, Mount> = HashMap::new();
    for m in visible.into_values() {
        let root = m.mount == "/";
        if !root && (is_pseudo(&m.fs_type) || (wsl && is_wsl_internal(&m.mount))) {
            continue;
        }
        let rank = |x: &Mount| (x.root != "/", x.mount.chars().count(), x.mount.clone());
        match by_dev.get(&m.dev) {
            Some(old) if rank(old) <= rank(&m) => {}
            _ => {
                by_dev.insert(m.dev.clone(), m);
            }
        }
    }
    let mut out: Vec<Selected> = by_dev
        .into_values()
        .map(|m| {
            let windows_drive = wsl && is_windows_drive(&m.fs_type, &m.source);
            Selected {
                network: !windows_drive && is_network(&m.fs_type, &m.source),
                windows_drive,
                mount: m.mount,
                device: m.source,
                fs_type: m.fs_type,
            }
        })
        .collect();
    out.sort_by(|a, b| a.mount.cmp(&b.mount));
    out
}

/// Bytes read and written per block device from `/proc/diskstats` (sectors are always 512 bytes there).
pub(crate) fn parse_diskstats(text: &str) -> Vec<(String, u64, u64)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 10 {
            continue;
        }
        let (Ok(r), Ok(w)) = (f[5].parse::<u64>(), f[9].parse::<u64>()) else {
            continue;
        };
        out.push((
            f[2].to_owned(),
            r.saturating_mul(512),
            w.saturating_mul(512),
        ));
    }
    out
}

/// Names of virtual block devices (also used on the `/sys/block` path as a second check).
pub(crate) fn is_virtual_name(name: &str) -> bool {
    ["loop", "ram", "zram", "dm-", "md", "nbd"]
        .iter()
        .any(|p| name.starts_with(p))
}

/// Fallback without `/sys/block`: whole disks by name (no partitions, no virtual devices).
pub(crate) fn is_whole_disk_name(name: &str) -> bool {
    if name.is_empty() || is_virtual_name(name) {
        return false;
    }
    let ends_digit = name.ends_with(|c: char| c.is_ascii_digit());
    for p in ["nvme", "mmcblk"] {
        if name.starts_with(p) {
            if name.contains("boot") || name.contains("rpmb") {
                return false;
            }
            // nvme0n1p2, mmcblk0p1 are partitions.
            return !name.rsplit_once('p').is_some_and(|(head, tail)| {
                head.ends_with(|c: char| c.is_ascii_digit())
                    && !tail.is_empty()
                    && tail.chars().all(|c| c.is_ascii_digit())
            });
        }
    }
    // sda1, vdb2, xvda1, hda3 are partitions; sr0 (optical drive) is a whole device.
    if ["sd", "vd", "xvd", "hd"]
        .iter()
        .any(|p| name.starts_with(p))
    {
        return !ends_digit;
    }
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn mounts(fixture: &str) -> Vec<String> {
        select(parse_mountinfo(fixture), false)
            .into_iter()
            .map(|s| s.mount)
            .collect()
    }

    /// Ubuntu desktop with snaps, Docker and an NFS share.
    const DESKTOP: &str = "\
22 28 0:21 / /sys rw,nosuid,nodev,noexec,relatime shared:7 - sysfs sysfs rw
23 28 0:22 / /proc rw,nosuid,nodev,noexec,relatime shared:13 - proc proc rw
24 28 0:5 / /dev rw,nosuid,relatime shared:2 - devtmpfs udev rw,size=8000000k
25 24 0:23 / /dev/pts rw,nosuid,noexec,relatime shared:3 - devpts devpts rw,gid=5,mode=620
26 28 0:24 / /run rw,nosuid,nodev,noexec,relatime shared:5 - tmpfs tmpfs rw,size=1600000k
28 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw,errors=remount-ro
29 22 0:6 / /sys/kernel/security rw,nosuid,nodev,noexec,relatime shared:8 - securityfs securityfs rw
31 22 0:27 / /sys/fs/cgroup rw,nosuid,nodev,noexec,relatime shared:9 - cgroup2 cgroup2 rw
40 28 7:0 / /snap/core22/1380 ro,nodev,relatime shared:22 - squashfs /dev/loop0 ro,errors=continue
41 28 7:1 / /snap/firefox/4173 ro,nodev,relatime shared:23 - squashfs /dev/loop1 ro,errors=continue
45 28 259:1 / /boot/efi rw,relatime shared:31 - vfat /dev/nvme0n1p1 rw,fmask=0077
46 28 8:1 / /home rw,relatime shared:32 - ext4 /dev/sda1 rw
47 23 0:41 / /proc/sys/fs/binfmt_misc rw,relatime shared:33 - autofs systemd-1 rw,fd=29
50 28 0:52 / /mnt/nas rw,relatime shared:40 - nfs4 nas.local:/volume1/data rw,vers=4.2
51 28 0:53 / /mnt/win\\040share rw,relatime shared:41 - cifs //fileserver/Team\\040Docs rw,vers=3.1.1
52 28 0:54 / /home/u/remote rw,nosuid,nodev,relatime shared:42 - fuse.sshfs u@build:/srv rw,user_id=1000
60 28 0:60 / /var/lib/docker/overlay2/abc/merged rw,relatime - overlay overlay rw,lowerdir=/x
61 26 0:4 net:[4026532] /run/docker/netns/1a2b rw shared:50 - nsfs nsfs rw
62 28 259:2 /var/lib/docker/containers/abc/hosts /var/lib/docker/containers/abc/mounts/hosts rw - ext4 /dev/nvme0n1p2 rw
63 28 259:2 /srv/data /data rw,relatime - ext4 /dev/nvme0n1p2 rw
64 1000 0:70 / /run/user/1000/doc rw,nosuid,nodev,relatime - fuse.portal portal rw
65 1000 0:71 / /run/user/1000/gvfs rw,nosuid,nodev,relatime - fuse.gvfsd-fuse gvfsd-fuse rw
";

    #[test]
    fn desktop_filters_pseudo_and_merges_bind_mounts() {
        assert_eq!(
            mounts(DESKTOP),
            [
                "/",
                "/boot/efi",
                "/home",
                "/home/u/remote",
                "/mnt/nas",
                "/mnt/win share"
            ]
        );
        let sel = select(parse_mountinfo(DESKTOP), false);
        let get = |m: &str| sel.iter().find(|s| s.mount == m).unwrap();
        assert_eq!(get("/").device, "/dev/nvme0n1p2");
        assert_eq!(get("/").fs_type, "ext4");
        assert!(!get("/").network && !get("/home").network);
        assert!(get("/mnt/nas").network);
        assert!(get("/home/u/remote").network, "sshfs");
        let smb = get("/mnt/win share");
        assert!(smb.network);
        assert_eq!(smb.device, "//fileserver/Team Docs", "escapes decoded");
    }

    /// btrfs with subvolumes: one file system, several mounts (same major:minor).
    const BTRFS: &str = "\
27 1 0:26 /@ / rw,relatime shared:1 - btrfs /dev/sda2 rw,compress=zstd:1,subvol=/@
28 27 0:26 /@home /home rw,relatime shared:2 - btrfs /dev/sda2 rw,subvol=/@home
29 27 0:26 /@snapshots /.snapshots rw,relatime shared:3 - btrfs /dev/sda2 rw,subvol=/@snapshots
30 27 8:1 / /boot/efi rw,relatime shared:4 - vfat /dev/sda1 rw
";

    #[test]
    fn btrfs_subvolumes_are_one_entry_with_the_shortest_mount_point() {
        // No subvolume has root `/`: the shortest mount point wins.
        assert_eq!(mounts(BTRFS), ["/", "/boot/efi"]);
        let reversed: String = BTRFS.lines().rev().map(|l| format!("{l}\n")).collect();
        assert_eq!(
            mounts(&reversed),
            ["/", "/boot/efi"],
            "order does not matter"
        );
    }

    /// Inside a Docker container: root is overlay, host files are bind-mounted.
    const CONTAINER: &str = "\
500 400 0:120 / / rw,relatime - overlay overlay rw,lowerdir=/l
501 500 0:123 / /proc rw,nosuid,nodev,noexec,relatime - proc proc rw
502 500 0:124 / /dev rw,nosuid - tmpfs tmpfs rw,size=65536k,mode=755
510 500 259:2 /var/lib/docker/containers/abc/resolv.conf /etc/resolv.conf rw,relatime - ext4 /dev/nvme0n1p2 rw
511 500 259:2 /var/lib/docker/containers/abc/hostname /etc/hostname rw,relatime - ext4 /dev/nvme0n1p2 rw
512 500 259:2 /var/lib/docker/volumes/data/_data /data rw,relatime - ext4 /dev/nvme0n1p2 rw
";

    #[test]
    fn container_keeps_its_overlay_root_and_one_host_disk_entry() {
        // `/` is never dropped, even as overlay; the host disk's bind mounts (none with root `/`) become one entry
        // with the shortest mount point. Other overlay mounts stay hidden (DESKTOP fixture).
        let sel = select(parse_mountinfo(CONTAINER), false);
        let m: Vec<(&str, &str)> = sel
            .iter()
            .map(|s| (s.mount.as_str(), s.fs_type.as_str()))
            .collect();
        assert_eq!(m, [("/", "overlay"), ("/data", "ext4")]);
        // Also in a WSL-style (or any) setup, and with a tmpfs root (initramfs-like systems).
        assert_eq!(select(parse_mountinfo(CONTAINER), true).len(), 2);
        let tmp_root = "1 0 0:9 / / rw - tmpfs none rw\n2 1 0:10 / /tmp rw - tmpfs none rw\n";
        assert_eq!(mounts(tmp_root), ["/"]);
    }

    /// WSL 2 (taken from a real system): `/mnt/c` is 9p, the distro disk is bind-mounted below `/mnt/wslg`.
    const WSL: &str = "\
79 85 0:31 / /usr/lib/modules/6.18.58.1-microsoft-standard-WSL2 rw,nosuid,nodev,noatime - overlay none rw
81 85 0:34 / /mnt/wsl rw,relatime shared:1 - tmpfs none rw
85 69 8:48 / / rw,relatime - ext4 /dev/sdd rw,discard,errors=remount-ro,data=ordered
86 85 0:40 / /mnt/wslg rw,relatime shared:2 - tmpfs none rw
87 86 8:48 / /mnt/wslg/distro ro,relatime shared:3 - ext4 /dev/sdd rw,discard
114 85 0:2 /init /init ro - rootfs rootfs rw,size=8034240k
134 85 0:69 / /mnt/c rw,noatime - 9p C:\\134 rw,aname=drvfs;path=C:\\;uid=1000
144 119 0:74 / /run/rpc_pipefs rw,relatime shared:33 - rpc_pipefs sunrpc rw
80 85 8:16 /6.18.58.1-microsoft-standard-WSL2/linux-headers /usr/src/linux-headers-6.18.58.1-microsoft-standard-WSL2 ro,relatime - ext4 /dev/sdb ro
82 85 0:36 / /usr/lib/wsl/drivers ro,nosuid,nodev,noatime - 9p drivers ro,aname=drivers;fmask=222
113 85 0:57 / /usr/lib/wsl/lib rw,nosuid,nodev,noatime - overlay none rw
135 85 0:75 / /mnt/share rw,noatime - 9p \\134\\134nas\\134team rw,aname=drvfs;uid=1000
";

    #[test]
    fn wsl_windows_drives_are_local_and_helper_mounts_hidden() {
        let sel = select(parse_mountinfo(WSL), true);
        let m: Vec<&str> = sel.iter().map(|s| s.mount.as_str()).collect();
        assert_eq!(m, ["/", "/mnt/c", "/mnt/share"]);
        assert_eq!(sel[1].device, "C:\\");
        assert!(
            sel[1].windows_drive && !sel[1].network,
            "Windows drive, not network"
        );
        assert!(!sel[0].windows_drive && !sel[0].network);
        assert_eq!(sel[2].device, "\\\\nas\\team");
        assert!(
            sel[2].network && !sel[2].windows_drive,
            "a UNC share stays network"
        );
    }

    #[test]
    fn without_wsl_9p_is_network_and_nothing_is_hidden_by_path() {
        let sel = select(parse_mountinfo(WSL), false);
        let m: Vec<&str> = sel.iter().map(|s| s.mount.as_str()).collect();
        assert_eq!(
            m,
            [
                "/",
                "/mnt/c",
                "/mnt/share",
                "/usr/lib/wsl/drivers",
                "/usr/src/linux-headers-6.18.58.1-microsoft-standard-WSL2"
            ]
        );
        assert!(sel.iter().all(|s| !s.windows_drive));
        assert!(sel[1].network && sel[3].network);
    }

    #[test]
    fn wsl_internal_paths() {
        for yes in [
            "/init",
            "/usr/lib/wsl",
            "/usr/lib/wsl/drivers",
            "/mnt/wslg/distro",
            "/mnt/wsl",
        ] {
            assert!(is_wsl_internal(yes), "{yes}");
        }
        for no in ["/", "/mnt/c", "/mnt/wslx", "/usr/lib/wslfoo", "/initrd"] {
            assert!(!is_wsl_internal(no), "{no}");
        }
    }

    #[test]
    fn stacked_mount_hides_the_one_below() {
        let text = "\
10 1 8:1 / / rw - ext4 /dev/sda1 rw
11 10 8:2 / /mnt/x rw - ext4 /dev/sda2 rw
12 10 0:50 / /mnt/x rw - tmpfs tmpfs rw
13 10 8:3 / /mnt/y rw - xfs /dev/sda3 rw
14 10 8:4 / /mnt/y rw - ext4 /dev/sdb1 rw
";
        let sel = select(parse_mountinfo(text), false);
        let m: Vec<(&str, &str)> = sel
            .iter()
            .map(|s| (s.mount.as_str(), s.device.as_str()))
            .collect();
        assert_eq!(m, [("/", "/dev/sda1"), ("/mnt/y", "/dev/sdb1")]);
    }

    #[test]
    fn mountinfo_with_optional_fields_and_garbage() {
        let text = "\
36 35 98:0 /mnt1 /mnt2 rw,noatime master:1 shared:2 propagate_from:3 - ext3 /dev/root rw,errors=continue
garbage line
1 2 3 4 5 6 7 8 9
";
        let m = parse_mountinfo(text);
        assert_eq!(m.len(), 1);
        assert_eq!(
            m[0],
            Mount {
                dev: "98:0".into(),
                root: "/mnt1".into(),
                mount: "/mnt2".into(),
                fs_type: "ext3".into(),
                source: "/dev/root".into(),
            }
        );
        assert_eq!(unescape("a\\040b\\011c\\134d\\0"), "a b\tc\\d\\0");
    }

    #[test]
    fn network_detection() {
        assert!(is_network("nfs", "srv:/x"));
        assert!(is_network("cifs", "//srv/x"));
        assert!(is_network("fuse.rclone", "gdrive:"));
        assert!(is_network("fuse.mystery", "user@host:/path"));
        assert!(!is_network("fuse.mystery", "/dev/sdb1"));
        assert!(!is_network("fuseblk", "/dev/sdb1"));
        assert!(!is_network("ext4", "/dev/sda1"));
        assert!(!is_network("fuse.encfs", "/home/u/.crypt"));
    }

    /// Kernel 5.x/6.x layout (17-20 columns), including partitions, loop, dm and md devices.
    const DISKSTATS: &str = "\
   7       0 loop0 1520 0 6108 304 0 0 0 0 0 512 304 0 0 0 0 0 0
 259       0 nvme0n1 812345 1200 98765432 99000 654321 3000 87654320 120000 0 300000 220000 0 0 0 0 1000 500
 259       1 nvme0n1p1 300 0 12000 50 2 0 16 0 0 40 50 0 0 0 0 0 0
 259       2 nvme0n1p2 812000 1200 98753400 98900 654319 3000 87654304 120000 0 299900 218900 0 0 0 0 0 0
   8       0 sda 1000 10 2000 30 400 5 800 90 0 100 120
   8       1 sda1 999 10 1990 30 400 5 800 90 0 100 120
 253       0 dm-0 50 0 400 1 6 0 48 2 0 3 3 0 0 0 0
   9       0 md0 10 0 80 0 0 0 0 0 0 0 0
";

    #[test]
    fn diskstats_bytes() {
        let d = parse_diskstats(DISKSTATS);
        assert_eq!(d.len(), 8);
        let nvme = d.iter().find(|x| x.0 == "nvme0n1").unwrap();
        assert_eq!((nvme.1, nvme.2), (98765432 * 512, 87654320 * 512));
        let sda = d.iter().find(|x| x.0 == "sda").unwrap();
        assert_eq!((sda.1, sda.2), (2000 * 512, 800 * 512));
        assert!(parse_diskstats("8 0 sda x 1 2\n").is_empty());
    }

    #[test]
    fn whole_disk_names() {
        let whole: Vec<&str> = parse_diskstats(DISKSTATS)
            .iter()
            .filter(|d| is_whole_disk_name(&d.0))
            .map(|d| match d.0.as_str() {
                "nvme0n1" => "nvme0n1",
                "sda" => "sda",
                other => panic!("unexpected {other}"),
            })
            .collect();
        assert_eq!(whole, ["nvme0n1", "sda"]);
        for yes in ["vda", "xvdb", "mmcblk0", "sr0", "hdc"] {
            assert!(is_whole_disk_name(yes), "{yes}");
        }
        for no in [
            "vda1",
            "xvdb3",
            "mmcblk0p1",
            "mmcblk0boot0",
            "zram0",
            "ram3",
            "nbd0",
            "md127",
        ] {
            assert!(!is_whole_disk_name(no), "{no}");
        }
    }
}
