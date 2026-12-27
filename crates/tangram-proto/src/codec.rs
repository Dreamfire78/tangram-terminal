//! Wire forms of the `tangram-fs` and `tangram-sys` data types. Tags and error codes are fixed numbers;
//! unknown error codes decode as `Other`, unknown variant tags fail.

use crate::wire::{DecodeError, DecodeResult, Decoder, Encoder, Wire};
use tangram_fs::{
    Appended, ChangeKind, Chunk, Encoding, Entry, EntryKind, FileContent, FileInfo, FollowEvent,
    FollowOptions, FsError, FsEvent, LineEnding, TextFormat, UnixPermissions,
};
use tangram_sys::{
    DiskIo, DiskState, DiskUsage, NetInterface, ProcessInfo, Signal, SysError, SystemSample,
    TreeReport,
};

fn unknown<T>(what: &'static str, tag: u64) -> DecodeResult<T> {
    Err(DecodeError::UnknownTag { what, tag })
}

// ---- tangram-fs ---------------------------------------------------------------------------------------------

/// Stable wire code of a `tangram_fs::ErrorKind`.
pub fn fs_kind_code(k: tangram_fs::ErrorKind) -> u16 {
    use tangram_fs::ErrorKind as K;
    match k {
        K::Other => 0,
        K::NotFound => 1,
        K::PermissionDenied => 2,
        K::AlreadyExists => 3,
        K::NotADirectory => 4,
        K::IsADirectory => 5,
        K::ReadOnly => 6,
        K::TooLarge => 7,
        K::NotText => 8,
        K::Conflict => 9,
        K::InvalidPath => 10,
        K::Unsupported => 11,
        K::NotEmpty => 12,
        K::Disconnected => 13,
    }
}

/// `tangram_fs::ErrorKind` for a wire code; unknown codes (newer peer) are `Other`.
pub fn fs_kind_from_code(c: u16) -> tangram_fs::ErrorKind {
    use tangram_fs::ErrorKind as K;
    match c {
        1 => K::NotFound,
        2 => K::PermissionDenied,
        3 => K::AlreadyExists,
        4 => K::NotADirectory,
        5 => K::IsADirectory,
        6 => K::ReadOnly,
        7 => K::TooLarge,
        8 => K::NotText,
        9 => K::Conflict,
        10 => K::InvalidPath,
        11 => K::Unsupported,
        12 => K::NotEmpty,
        13 => K::Disconnected,
        _ => K::Other,
    }
}

impl Wire for FsError {
    fn encode(&self, e: &mut Encoder) {
        e.u16(fs_kind_code(self.kind()));
        e.str(self.path());
        e.str(self.detail());
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        let kind = fs_kind_from_code(d.u16()?);
        Ok(FsError::new(kind, d.str()?, d.str()?))
    }
}

impl Wire for EntryKind {
    fn encode(&self, e: &mut Encoder) {
        e.u8(match self {
            EntryKind::File => 0,
            EntryKind::Dir => 1,
            EntryKind::Symlink => 2,
            EntryKind::Other => 3,
        });
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => EntryKind::File,
            1 => EntryKind::Dir,
            2 => EntryKind::Symlink,
            3 => EntryKind::Other,
            t => return unknown("entry kind", t.into()),
        })
    }
}

impl Wire for UnixPermissions {
    fn encode(&self, e: &mut Encoder) {
        e.u32(self.mode);
        e.str(&self.text);
        e.str(&self.owner);
        e.str(&self.group);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            mode: d.u32()?,
            text: d.str()?,
            owner: d.str()?,
            group: d.str()?,
        })
    }
}

impl Wire for Entry {
    fn encode(&self, e: &mut Encoder) {
        e.str(&self.name);
        e.str(&self.path);
        self.kind.encode(e);
        e.u64(self.size);
        e.opt_time(self.modified);
        e.bool(self.hidden);
        e.bool(self.read_only);
        e.opt_str(self.link_target.as_deref());
        e.bool(self.target_is_dir);
        e.opt(self.permissions.as_ref(), |e, p| p.encode(e));
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            name: d.str()?,
            path: d.str()?,
            kind: EntryKind::decode(d)?,
            size: d.u64()?,
            modified: d.opt_time()?,
            hidden: d.bool()?,
            read_only: d.bool()?,
            link_target: d.opt_str()?,
            target_is_dir: d.bool()?,
            permissions: d.opt(UnixPermissions::decode)?,
        })
    }
}

impl Wire for Encoding {
    fn encode(&self, e: &mut Encoder) {
        e.u8(match self {
            Encoding::Utf8 => 0,
            Encoding::Utf8Bom => 1,
            Encoding::Utf16Le => 2,
            Encoding::Utf16Be => 3,
            Encoding::Utf16LeNoBom => 4,
            Encoding::Utf16BeNoBom => 5,
            // Only with capability `fs.encodings` (older peers do not know these codes).
            Encoding::Windows1252 => 6,
            Encoding::Iso8859_1 => 7,
            Encoding::Iso8859_15 => 8,
        });
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => Encoding::Utf8,
            1 => Encoding::Utf8Bom,
            2 => Encoding::Utf16Le,
            3 => Encoding::Utf16Be,
            4 => Encoding::Utf16LeNoBom,
            5 => Encoding::Utf16BeNoBom,
            6 => Encoding::Windows1252,
            7 => Encoding::Iso8859_1,
            8 => Encoding::Iso8859_15,
            t => return unknown("encoding", t.into()),
        })
    }
}

impl Wire for LineEnding {
    fn encode(&self, e: &mut Encoder) {
        e.u8(match self {
            LineEnding::Lf => 0,
            LineEnding::Crlf => 1,
            LineEnding::Mixed => 2,
        });
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => LineEnding::Lf,
            1 => LineEnding::Crlf,
            2 => LineEnding::Mixed,
            t => return unknown("line ending", t.into()),
        })
    }
}

impl Wire for TextFormat {
    fn encode(&self, e: &mut Encoder) {
        self.encoding.encode(e);
        self.line_ending.encode(e);
        e.bool(self.save_crlf);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            encoding: Encoding::decode(d)?,
            line_ending: LineEnding::decode(d)?,
            save_crlf: d.bool()?,
            // Not on the wire inside the format (see `Request::WriteFile`/`ReadText`).
            raw: false,
        })
    }
}

impl Wire for FileInfo {
    fn encode(&self, e: &mut Encoder) {
        e.u64(self.size);
        e.opt_time(self.modified);
        e.bool(self.read_only);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            size: d.u64()?,
            modified: d.opt_time()?,
            read_only: d.bool()?,
        })
    }
}

impl Wire for FileContent {
    fn encode(&self, e: &mut Encoder) {
        match self {
            FileContent::Text { text, format, info } => {
                e.u8(0);
                e.str(text);
                format.encode(e);
                info.encode(e);
            }
            FileContent::Binary { info } => {
                e.u8(1);
                info.encode(e);
            }
        }
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => FileContent::Text {
                text: d.str()?,
                format: TextFormat::decode(d)?,
                info: FileInfo::decode(d)?,
            },
            1 => FileContent::Binary {
                info: FileInfo::decode(d)?,
            },
            t => return unknown("file content", t.into()),
        })
    }
}

impl Wire for ChangeKind {
    fn encode(&self, e: &mut Encoder) {
        e.u8(match self {
            ChangeKind::Created => 0,
            ChangeKind::Modified => 1,
            ChangeKind::Removed => 2,
            ChangeKind::Renamed => 3,
            ChangeKind::Other => 4,
        });
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        // Unknown change kinds from a newer helper still mean "something changed".
        Ok(match d.u8()? {
            0 => ChangeKind::Created,
            1 => ChangeKind::Modified,
            2 => ChangeKind::Removed,
            3 => ChangeKind::Renamed,
            _ => ChangeKind::Other,
        })
    }
}

impl Wire for FsEvent {
    fn encode(&self, e: &mut Encoder) {
        self.kind.encode(e);
        e.list(&self.paths, |e, p| e.str(p));
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            kind: ChangeKind::decode(d)?,
            paths: d.list(Decoder::str)?,
        })
    }
}

impl Wire for Chunk {
    fn encode(&self, e: &mut Encoder) {
        e.str(&self.text);
        e.u64(self.start);
        e.u64(self.end);
        e.bool(self.wide);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            text: d.str()?,
            start: d.u64()?,
            end: d.u64()?,
            wide: d.bool()?,
        })
    }
}

impl Wire for Appended {
    fn encode(&self, e: &mut Encoder) {
        match self {
            Appended::Data(c) => {
                e.u8(0);
                c.encode(e);
            }
            Appended::Truncated { size } => {
                e.u8(1);
                e.u64(*size);
            }
        }
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => Appended::Data(Chunk::decode(d)?),
            1 => Appended::Truncated { size: d.u64()? },
            t => return unknown("appended", t.into()),
        })
    }
}

impl Wire for FollowEvent {
    fn encode(&self, e: &mut Encoder) {
        match self {
            FollowEvent::Data(c) => {
                e.u8(0);
                c.encode(e);
            }
            FollowEvent::Truncated => e.u8(1),
            FollowEvent::Rotated => e.u8(2),
            FollowEvent::Missing => e.u8(3),
            FollowEvent::Error(err) => {
                e.u8(4);
                err.encode(e);
            }
        }
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => FollowEvent::Data(Chunk::decode(d)?),
            1 => FollowEvent::Truncated,
            2 => FollowEvent::Rotated,
            3 => FollowEvent::Missing,
            4 => FollowEvent::Error(FsError::decode(d)?),
            t => return unknown("follow event", t.into()),
        })
    }
}

impl Wire for FollowOptions {
    fn encode(&self, e: &mut Encoder) {
        e.usize(self.initial_lines);
        e.duration(self.interval);
        e.u64(self.max_chunk);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            initial_lines: d.usize()?,
            interval: d.duration()?,
            max_chunk: d.u64()?,
        })
    }
}

// ---- tangram-sys --------------------------------------------------------------------------------------------

/// Stable wire code of a `tangram_sys::ErrorKind`.
pub fn sys_kind_code(k: tangram_sys::ErrorKind) -> u16 {
    use tangram_sys::ErrorKind as K;
    match k {
        K::Other => 0,
        K::NotFound => 1,
        K::PermissionDenied => 2,
        K::InvalidArgument => 3,
        K::Unsupported => 4,
        K::Disconnected => 5,
    }
}

/// `tangram_sys::ErrorKind` for a wire code; unknown codes are `Other`.
pub fn sys_kind_from_code(c: u16) -> tangram_sys::ErrorKind {
    use tangram_sys::ErrorKind as K;
    match c {
        1 => K::NotFound,
        2 => K::PermissionDenied,
        3 => K::InvalidArgument,
        4 => K::Unsupported,
        5 => K::Disconnected,
        _ => K::Other,
    }
}

impl Wire for SysError {
    fn encode(&self, e: &mut Encoder) {
        e.u16(sys_kind_code(self.kind));
        e.opt(self.os_code.as_ref(), |e, c| e.i32(*c));
        e.str(&self.message);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            kind: sys_kind_from_code(d.u16()?),
            os_code: d.opt(Decoder::i32)?,
            message: d.str()?,
        })
    }
}

impl Wire for NetInterface {
    fn encode(&self, e: &mut Encoder) {
        e.str(&self.name);
        e.f64(self.rx_per_sec);
        e.f64(self.tx_per_sec);
        e.u64(self.rx_total);
        e.u64(self.tx_total);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            name: d.str()?,
            rx_per_sec: d.f64()?,
            tx_per_sec: d.f64()?,
            rx_total: d.u64()?,
            tx_total: d.u64()?,
        })
    }
}

impl Wire for SystemSample {
    fn encode(&self, e: &mut Encoder) {
        e.u64(self.timestamp_ms);
        e.f32(self.cpu_total);
        e.list(&self.cpu_cores, |e, v| e.f32(*v));
        e.u64(self.mem_used);
        e.u64(self.mem_total);
        e.u64(self.swap_used);
        e.u64(self.swap_total);
        e.f64(self.net_rx_per_sec);
        e.f64(self.net_tx_per_sec);
        e.list(&self.interfaces, |e, i| i.encode(e));
        // Appended later; older peers ignore them.
        e.f64(self.disk_read_per_sec);
        e.f64(self.disk_write_per_sec);
        e.list(&self.disk_io, |e, x| e.nested(|e| x.encode(e)));
        e.u64(self.boot_time);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            timestamp_ms: d.u64()?,
            cpu_total: d.f32()?,
            cpu_cores: d.list(Decoder::f32)?,
            mem_used: d.u64()?,
            mem_total: d.u64()?,
            swap_used: d.u64()?,
            swap_total: d.u64()?,
            net_rx_per_sec: d.f64()?,
            net_tx_per_sec: d.f64()?,
            interfaces: d.list(NetInterface::decode)?,
            // Absent in the samples of older helpers: no disk I/O.
            disk_read_per_sec: if d.remaining() > 0 { d.f64()? } else { 0.0 },
            disk_write_per_sec: if d.remaining() > 0 { d.f64()? } else { 0.0 },
            disk_io: if d.remaining() > 0 {
                d.list(|d| d.nested(DiskIo::decode))?
            } else {
                Vec::new()
            },
            // Capability `sys.boot`; older helpers do not send it.
            boot_time: if d.remaining() > 0 { d.u64()? } else { 0 },
        })
    }
}

impl Wire for DiskIo {
    fn encode(&self, e: &mut Encoder) {
        e.str(&self.name);
        e.str(&self.model);
        e.f64(self.read_per_sec);
        e.f64(self.write_per_sec);
        e.u64(self.read_total);
        e.u64(self.write_total);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            name: d.str()?,
            model: d.str()?,
            read_per_sec: d.f64()?,
            write_per_sec: d.f64()?,
            read_total: d.u64()?,
            write_total: d.u64()?,
        })
    }
}

/// Fixed wire codes of `DiskState`; unknown codes (a newer peer) read as `Error`.
fn disk_state_code(s: DiskState) -> u8 {
    match s {
        DiskState::Ok => 0,
        DiskState::Unreachable => 1,
        DiskState::Error => 2,
    }
}

fn disk_state_from_code(c: u8) -> DiskState {
    match c {
        0 => DiskState::Ok,
        1 => DiskState::Unreachable,
        _ => DiskState::Error,
    }
}

impl Wire for DiskUsage {
    fn encode(&self, e: &mut Encoder) {
        e.str(&self.mount);
        e.str(&self.device);
        e.str(&self.fs_type);
        e.str(&self.label);
        e.bool(self.network);
        e.u8(disk_state_code(self.state));
        e.u64(self.total);
        e.u64(self.used);
        e.u64(self.free);
        e.opt(self.inodes_total.as_ref(), |e, v| e.u64(*v));
        e.opt(self.inodes_used.as_ref(), |e, v| e.u64(*v));
        e.bool(self.windows_drive);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            mount: d.str()?,
            device: d.str()?,
            fs_type: d.str()?,
            label: d.str()?,
            network: d.bool()?,
            state: disk_state_from_code(d.u8()?),
            total: d.u64()?,
            used: d.u64()?,
            free: d.u64()?,
            inodes_total: d.opt(Decoder::u64)?,
            inodes_used: d.opt(Decoder::u64)?,
            windows_drive: d.remaining() > 0 && d.bool()?,
        })
    }
}

impl Wire for ProcessInfo {
    fn encode(&self, e: &mut Encoder) {
        e.u32(self.pid);
        e.opt(self.parent_pid.as_ref(), |e, p| e.u32(*p));
        e.str(&self.name);
        e.f32(self.cpu_percent);
        e.u64(self.memory_bytes);
        e.opt_str(self.user.as_deref());
        e.str(&self.command);
        e.u64(self.start_time);
        e.opt(self.threads.as_ref(), |e, t| e.u32(*t));
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            pid: d.u32()?,
            parent_pid: d.opt(Decoder::u32)?,
            name: d.str()?,
            cpu_percent: d.f32()?,
            memory_bytes: d.u64()?,
            user: d.opt_str()?,
            command: d.str()?,
            start_time: d.u64()?,
            threads: d.opt(Decoder::u32)?,
        })
    }
}

impl Wire for Signal {
    fn encode(&self, e: &mut Encoder) {
        e.u8(match self {
            Signal::Term => 0,
            Signal::Kill => 1,
            Signal::Int => 2,
            Signal::Hup => 3,
        });
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => Signal::Term,
            1 => Signal::Kill,
            2 => Signal::Int,
            3 => Signal::Hup,
            t => return unknown("signal", t.into()),
        })
    }
}

impl Wire for TreeReport {
    fn encode(&self, e: &mut Encoder) {
        e.list(&self.terminated, |e, p| e.u32(*p));
        e.list(&self.failed, |e, (pid, err)| {
            e.u32(*pid);
            err.encode(e);
        });
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            terminated: d.list(Decoder::u32)?,
            failed: d.list(|d| Ok((d.u32()?, SysError::decode(d)?)))?,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::fmt::Debug;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    pub(crate) fn roundtrip<T: Wire + PartialEq + Debug>(v: &T) {
        let b = v.to_bytes();
        assert_eq!(&T::from_bytes(&b).unwrap(), v);
        // Every strict prefix must fail cleanly (never panic, never succeed with garbage).
        for cut in 0..b.len() {
            let _ = T::from_bytes(&b[..cut]);
        }
    }

    pub(crate) fn sample_entry() -> Entry {
        Entry {
            name: "a b.txt".into(),
            path: "/home/u/a b.txt".into(),
            kind: EntryKind::Symlink,
            size: 1 << 40,
            modified: Some(UNIX_EPOCH + Duration::new(1_700_000_000, 5)),
            hidden: true,
            read_only: false,
            link_target: Some("../x".into()),
            target_is_dir: true,
            permissions: Some(UnixPermissions {
                mode: 0o755,
                text: "rwxr-xr-x".into(),
                owner: "u".into(),
                group: "g".into(),
            }),
        }
    }

    #[test]
    fn encodings_have_fixed_codes() {
        let all = [
            Encoding::Utf8,
            Encoding::Utf8Bom,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
            Encoding::Utf16LeNoBom,
            Encoding::Utf16BeNoBom,
            Encoding::Windows1252,
            Encoding::Iso8859_1,
            Encoding::Iso8859_15,
        ];
        for (code, enc) in all.into_iter().enumerate() {
            let mut e = Encoder::new();
            enc.encode(&mut e);
            assert_eq!(e.into_bytes(), vec![code as u8], "{enc:?}");
            roundtrip(&enc);
        }
        // An unknown code (newer peer) is a decode error of this message only.
        assert!(Encoding::decode(&mut Decoder::new(&[9])).is_err());
    }

    #[test]
    fn fs_types_roundtrip() {
        roundtrip(&sample_entry());
        roundtrip(&Entry {
            modified: None,
            link_target: None,
            permissions: None,
            kind: EntryKind::Other,
            ..sample_entry()
        });
        let info = FileInfo {
            size: 3,
            modified: Some(SystemTime::now()),
            read_only: true,
        };
        let format = TextFormat {
            encoding: Encoding::Utf16Be,
            line_ending: LineEnding::Mixed,
            save_crlf: true,
            raw: false,
        };
        roundtrip(&FileContent::Text {
            text: "a\nb".into(),
            format,
            info: info.clone(),
        });
        roundtrip(&FileContent::Binary { info });
        roundtrip(&FsEvent {
            kind: ChangeKind::Renamed,
            paths: vec!["a".into(), "b".into()],
        });
        let chunk = Chunk {
            text: "x\ny".into(),
            start: 10,
            end: 14,
            wide: true,
        };
        roundtrip(&Appended::Data(chunk.clone()));
        roundtrip(&Appended::Truncated { size: 7 });
        for ev in [
            FollowEvent::Data(chunk),
            FollowEvent::Truncated,
            FollowEvent::Rotated,
            FollowEvent::Missing,
            FollowEvent::Error(FsError::new(tangram_fs::ErrorKind::NotFound, "/x", "gone")),
        ] {
            roundtrip(&ev);
        }
        let o = FollowOptions {
            initial_lines: 5,
            interval: Duration::from_millis(30),
            max_chunk: 99,
        };
        let back = FollowOptions::from_bytes(&o.to_bytes()).unwrap();
        assert_eq!(
            (back.initial_lines, back.interval, back.max_chunk),
            (5, o.interval, 99)
        );
    }

    #[test]
    fn every_fs_error_kind_has_a_stable_code() {
        use tangram_fs::ErrorKind as K;
        let all = [
            K::NotFound,
            K::PermissionDenied,
            K::AlreadyExists,
            K::NotADirectory,
            K::IsADirectory,
            K::ReadOnly,
            K::TooLarge,
            K::NotText,
            K::Conflict,
            K::InvalidPath,
            K::Unsupported,
            K::NotEmpty,
            K::Disconnected,
            K::Other,
        ];
        for k in all {
            assert_eq!(fs_kind_from_code(fs_kind_code(k)), k);
            roundtrip(&FsError::new(k, "p", "d"));
        }
        assert_eq!(fs_kind_from_code(999), K::Other);
        use tangram_sys::ErrorKind as S;
        for k in [
            S::NotFound,
            S::PermissionDenied,
            S::InvalidArgument,
            S::Unsupported,
            S::Disconnected,
            S::Other,
        ] {
            assert_eq!(sys_kind_from_code(sys_kind_code(k)), k);
        }
        assert_eq!(sys_kind_from_code(77), S::Other);
    }

    #[test]
    fn sys_types_roundtrip() {
        roundtrip(&SystemSample {
            timestamp_ms: 1,
            cpu_total: 12.5,
            cpu_cores: vec![1.0, 99.5],
            mem_used: 5,
            mem_total: 10,
            swap_used: 0,
            swap_total: 0,
            net_rx_per_sec: 1.5,
            net_tx_per_sec: 0.25,
            interfaces: vec![NetInterface {
                name: "eth0".into(),
                rx_per_sec: 1.0,
                tx_per_sec: 2.0,
                rx_total: 3,
                tx_total: 4,
            }],
            disk_read_per_sec: 4096.0,
            disk_write_per_sec: 0.5,
            disk_io: vec![
                DiskIo {
                    name: "nvme0n1".into(),
                    model: "Fast SSD".into(),
                    read_per_sec: 4096.0,
                    write_per_sec: 0.5,
                    read_total: 1 << 40,
                    write_total: 7,
                },
                DiskIo::default(),
            ],
            boot_time: 1_700_000_000,
        });
        for state in [DiskState::Ok, DiskState::Unreachable, DiskState::Error] {
            roundtrip(&DiskUsage {
                mount: "/mnt/nas".into(),
                device: "nas:/data".into(),
                fs_type: "nfs4".into(),
                label: String::new(),
                network: true,
                state,
                total: u64::MAX,
                used: 3,
                free: 4,
                inodes_total: Some(100),
                inodes_used: None,
                windows_drive: state == DiskState::Error,
            });
        }
        roundtrip(&DiskUsage::default());
        roundtrip(&ProcessInfo {
            pid: 4,
            parent_pid: Some(1),
            name: "init".into(),
            cpu_percent: 0.5,
            memory_bytes: 1024,
            user: None,
            command: "init --x".into(),
            start_time: 9,
            threads: Some(3),
        });
        for s in [Signal::Term, Signal::Kill, Signal::Int, Signal::Hup] {
            roundtrip(&s);
        }
        roundtrip(&TreeReport {
            terminated: vec![3, 2],
            failed: vec![(
                1,
                SysError::with_code(tangram_sys::ErrorKind::PermissionDenied, 5, "denied"),
            )],
        });
        assert!(Signal::from_bytes(&[9]).is_err());
    }
}

#[cfg(test)]
mod disk_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A sample as an older helper (without disk support) encodes it: no disk fields at the end.
    #[test]
    fn sample_of_an_older_helper_has_no_disk_io() {
        let s = SystemSample {
            timestamp_ms: 5,
            cpu_total: 1.0,
            cpu_cores: vec![1.0],
            mem_used: 1,
            mem_total: 2,
            interfaces: vec![NetInterface {
                name: "lo".into(),
                rx_per_sec: 0.0,
                tx_per_sec: 0.0,
                rx_total: 0,
                tx_total: 0,
            }],
            disk_read_per_sec: 9.0,
            disk_write_per_sec: 9.0,
            disk_io: vec![DiskIo::default()],
            ..SystemSample::default()
        };
        let full = s.to_bytes();
        // Old layout = new layout without the appended fields (disk I/O, then the boot time).
        let tail = {
            let mut e = Encoder::new();
            e.f64(9.0);
            e.f64(9.0);
            e.list(&s.disk_io, |e, x| e.nested(|e| x.encode(e)));
            e.u64(s.boot_time);
            e.into_bytes().len()
        };
        let old = &full[..full.len() - tail];
        let back = SystemSample::from_bytes(old).unwrap();
        assert_eq!(back.disk_io, vec![]);
        assert_eq!(
            (back.disk_read_per_sec, back.disk_write_per_sec),
            (0.0, 0.0)
        );
        assert_eq!(back.interfaces, s.interfaces);
        // A newer helper may append more after the disk I/O; this build ignores it.
        let mut newer = full.clone();
        newer.extend_from_slice(&[1, 2, 3]);
        assert_eq!(SystemSample::from_bytes(&newer).unwrap(), s);
    }

    /// `sys.boot`: a helper without it sends samples that end after the disk I/O; a program without
    /// it sees the boot time only as surplus bytes, which the protocol ignores.
    #[test]
    fn boot_time_is_compatible_in_both_directions() {
        let s = SystemSample {
            timestamp_ms: 1_700_000_100_000,
            boot_time: 1_700_000_000,
            ..SystemSample::default()
        };
        let full = s.to_bytes();
        assert_eq!(SystemSample::from_bytes(&full).unwrap(), s);
        assert_eq!(s.uptime_secs(), Some(100));
        let boot_len = {
            let mut e = Encoder::new();
            e.u64(s.boot_time);
            e.into_bytes().len()
        };
        let old = SystemSample::from_bytes(&full[..full.len() - boot_len]).unwrap();
        assert_eq!(old.boot_time, 0);
        assert_eq!(old.uptime_secs(), None, "no chip with an older helper");
        assert_eq!(old, SystemSample { boot_time: 0, ..s });
    }

    #[test]
    fn unknown_disk_state_reads_as_error() {
        let mut b = DiskUsage::default().to_bytes();
        // mount, device, fs_type, label: empty strings (one byte each), network, then the state.
        assert_eq!(b[5], 0);
        b[5] = 42;
        assert_eq!(DiskUsage::from_bytes(&b).unwrap().state, DiskState::Error);
    }
}
