//! Running transfers of the app: downloads, uploads and copies dragged between directory blocks. A
//! transfer belongs to the block that shows its progress (the target block of a drag, otherwise the block it was
//! started in) and outlives the views of that block (they are made new after a reconnect or a user switch). It is
//! cancelled when its block or the block it reads from goes away and when the program ends.
//!
//! A transfer keeps the SSH connections it reads from or writes to open until it has ended (also while a cancelled
//! one removes its half-written file), even when no block uses them any more (for example after the block switched
//! to another folder source): the automatic disconnect waits for it, and the connections block shows it there and
//! can cancel it. "Trennen" still ends it at once.

use std::sync::Arc;
use std::time::Duration;

use tangram_fs::transfer::{self, Answer, Snapshot, Summary, Transfer, TransferSpec};
use tangram_fs::{Cause, FsError, PathStyle};
use tangram_i18n::{Text, t};
use tangram_layout::BlockId;
use tangram_ssh::ConnectionKey;

use crate::view::dir::format::{error_text, size_text};

/// What a transfer does (wording of progress and results).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verb {
    Upload,
    Download,
    Copy,
}

impl Verb {
    /// "Upload" (progress line, start of a result).
    pub fn noun(self) -> Text {
        match self {
            Verb::Upload => t::dir::verb_upload(),
            Verb::Download => t::dir::verb_download(),
            Verb::Copy => t::dir::verb_copy(),
        }
    }

    /// "3 files uploaded." (result).
    fn done(self, files: Text) -> Text {
        match self {
            Verb::Upload => t::dir::done_upload(files),
            Verb::Download => t::dir::done_download(files),
            Verb::Copy => t::dir::done_copy(files),
        }
    }
}

/// One running transfer.
pub(crate) struct Job {
    pub id: u64,
    pub block: BlockId,
    /// The block the entries come from, if that is another one than `block` (a drag between blocks).
    pub source: Option<BlockId>,
    pub verb: Verb,
    /// Target folder and its path rules (messages).
    pub dst_dir: String,
    pub dst_style: PathStyle,
    /// The target is shown by `block` (reload and select the new names when done).
    pub into_block: bool,
    /// The SSH connections of its source and target (none for a copy on this machine).
    conns: Vec<ConnectionKey>,
    transfer: Transfer,
    /// "Für alle" ticked in the conflict question.
    pub all: bool,
    /// Button with the keyboard focus in the conflict question.
    pub focus: usize,
}

impl Job {
    pub fn snapshot(&self) -> Snapshot {
        self.transfer.snapshot()
    }

    pub fn answer(&mut self, a: Answer) {
        self.transfer.answer(a, self.all);
        self.all = false;
        self.focus = 0;
    }

    pub fn cancel(&self) {
        self.transfer.cancel();
    }

    pub fn cancelling(&self) -> bool {
        self.transfer.is_cancelled()
    }
}

/// A finished transfer, for the banner of its block.
#[derive(Debug, Clone)]
pub(crate) struct Outcome {
    pub text: Text,
    pub error: bool,
    /// The target folder is shown by the block: reload it and select these names.
    pub reload: Option<(String, Vec<String>)>,
}

#[derive(Default)]
pub(crate) struct Transfers {
    jobs: Vec<Job>,
    next: u64,
    done: Vec<(BlockId, Outcome)>,
}

impl Transfers {
    /// Start a transfer shown in `block`; `conns` are the SSH connections of its source and target.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        block: BlockId,
        source: Option<BlockId>,
        verb: Verb,
        spec: TransferSpec,
        into_block: bool,
        conns: Vec<ConnectionKey>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), Text> {
        let mut conns = conns;
        conns.sort();
        conns.dedup();
        let dst_dir = spec.dst_dir.clone();
        let dst_style = spec.dst.path_style();
        let transfer = Transfer::start(spec, Some(wake)).map_err(t::dir::start_failed)?;
        self.next += 1;
        self.jobs.push(Job {
            id: self.next,
            block,
            source,
            verb,
            dst_dir,
            dst_style,
            into_block,
            conns,
            transfer,
            all: false,
            focus: 0,
        });
        Ok(())
    }

    /// The running transfers of `block` (oldest first).
    pub fn of_block(&mut self, block: BlockId) -> impl Iterator<Item = &mut Job> {
        self.jobs.iter_mut().filter(move |j| j.block == block)
    }

    /// How many running transfers read from or write into one of `blocks` (those already being cancelled do not
    /// count).
    pub fn running_in(&self, blocks: &[BlockId]) -> usize {
        self.jobs
            .iter()
            .filter(|j| {
                !j.cancelling()
                    && j.transfer.summary().is_none()
                    && (blocks.contains(&j.block) || j.source.is_some_and(|s| blocks.contains(&s)))
            })
            .count()
    }

    /// The SSH connections that transfers still use (running, or cancelled and not yet ended).
    #[cfg(test)]
    fn connections(&self) -> std::collections::BTreeSet<ConnectionKey> {
        self.jobs
            .iter()
            .flat_map(|j| j.conns.iter().cloned())
            .collect()
    }

    /// How many transfers use connection `key` (also those being cancelled, until they ended).
    pub fn count_on(&self, key: &ConnectionKey) -> usize {
        self.jobs.iter().filter(|j| j.conns.contains(key)).count()
    }

    /// Whether a transfer on connection `key` is not being cancelled yet.
    pub fn cancellable_on(&self, key: &ConnectionKey) -> bool {
        self.jobs
            .iter()
            .any(|j| j.conns.contains(key) && !j.cancelling())
    }

    /// Cancels the transfers on connection `key` (the connections block); each removes its half-written file and
    /// reports in its block as usual.
    pub fn cancel_on(&self, key: &ConnectionKey) {
        for j in self.jobs.iter().filter(|j| j.conns.contains(key)) {
            j.cancel();
        }
    }

    /// A transfer could not start: say so in `block`.
    pub fn fail(&mut self, block: BlockId, text: Text) {
        self.done.push((
            block,
            Outcome {
                text,
                error: true,
                reload: None,
            },
        ));
    }

    /// Picks up finished transfers; cancels those whose block or source block is gone (closing asked first).
    pub fn poll(&mut self, block_exists: impl Fn(BlockId) -> bool) {
        let mut i = 0;
        while i < self.jobs.len() {
            let j = &self.jobs[i];
            if !block_exists(j.block) || j.source.is_some_and(|s| !block_exists(s)) {
                j.cancel();
            }
            match j.transfer.summary() {
                Some(sum) => {
                    let j = self.jobs.remove(i);
                    if block_exists(j.block) {
                        let reload = j
                            .into_block
                            .then(|| (j.dst_dir.clone(), sum.created.clone()));
                        let (text, error) = outcome_text(j.verb, &sum, j.dst_style);
                        self.done.push((
                            j.block,
                            Outcome {
                                text,
                                error,
                                reload,
                            },
                        ));
                    }
                }
                None => i += 1,
            }
        }
    }

    /// The results of finished transfers of `block`.
    pub fn take_done(&mut self, block: BlockId) -> Vec<Outcome> {
        let mut out = Vec::new();
        self.done.retain(|(b, o)| {
            if *b == block {
                out.push(o.clone());
                false
            } else {
                true
            }
        });
        out
    }

    /// The program ends: cancel everything and give the transfers a moment to remove their temporary files.
    pub fn shutdown(&mut self) {
        for j in &self.jobs {
            j.cancel();
        }
        for j in &self.jobs {
            j.transfer.wait(Duration::from_millis(1500));
        }
        self.jobs.clear();
    }
}

fn files(n: u64) -> Text {
    t::dir::files(usize::try_from(n).unwrap_or(usize::MAX))
}

/// The message for an error of one item or of the whole transfer.
pub(crate) fn transfer_error(e: &FsError, style: PathStyle) -> Text {
    let name = style
        .file_name(e.path())
        .unwrap_or_else(|| e.path().to_owned());
    if matches!(
        e.cause(),
        Some(Cause::HelperTooOld {
            capability: "fs.write_stream"
        })
    ) {
        return t::dir::err_helper_old();
    }
    match transfer::problem(e) {
        Some(transfer::Problem::IntoItself) => t::dir::err_into_itself(t::dir::quoted(name)),
        // The path of this error is the name as it came from the source (not a path of the target).
        Some(transfer::Problem::InvalidName) => {
            t::dir::err_invalid_name(t::dir::quoted(e.path().to_owned()))
        }
        Some(transfer::Problem::TooDeep) => {
            t::dir::err_too_deep(transfer::MAX_DEPTH, t::dir::quoted(name))
        }
        Some(transfer::Problem::DiskFull) => t::dir::err_disk_full(),
        Some(transfer::Problem::FolderInTheWay) => t::dir::err_folder_in_way(t::dir::quoted(name)),
        Some(transfer::Problem::FileInTheWay) => t::dir::err_file_in_way(t::dir::quoted(name)),
        None => error_text(t::dir::quoted(name), e),
    }
}

/// Banner text after a transfer and whether it is an error.
pub(crate) fn outcome_text(verb: Verb, s: &Summary, style: PathStyle) -> (Text, bool) {
    let mut parts = Vec::new();
    if s.cancelled && s.copied == 0 {
        parts.push(t::dir::cancelled(verb.noun()));
    } else if s.cancelled {
        parts.push(t::dir::cancelled_done(
            usize::try_from(s.copied).unwrap_or(usize::MAX),
            verb.noun(),
        ));
    } else if let Some(e) = &s.fatal {
        parts.push(t::dir::cancelled_why(verb.noun(), transfer_error(e, style)));
        if s.copied > 0 {
            parts.push(verb.done(files(s.copied)));
        }
    } else {
        parts.push(verb.done(files(s.copied)));
    }
    if s.skipped > 0 {
        parts.push(t::dir::skipped(s.skipped));
    }
    if let Some(first) = s.errors.first() {
        let more = s.errors.len() - 1;
        parts.push(if more == 0 {
            t::dir::error_one(transfer_error(first, style))
        } else {
            t::dir::error_many(s.errors.len(), transfer_error(first, style))
        });
    }
    let error = s.fatal.is_some() || !s.errors.is_empty();
    (join_words(parts), error)
}

/// The sentences one after the other, separated by a space.
fn join_words(parts: Vec<Text>) -> Text {
    let mut it = parts.into_iter();
    let Some(first) = it.next() else {
        return Text::data("");
    };
    it.fold(first, t::dir::join_words)
}

/// "3 of 10 files · 45% · 12.3 MB/s" for the progress line.
pub(crate) fn progress_text(s: &Snapshot) -> Text {
    if s.phase == transfer::Phase::Scanning {
        return t::dir::progress_scanning(files(s.files_total));
    }
    let pct = |done: u64, total: u64| {
        (u128::from(done.min(total)) * 100)
            .checked_div(u128::from(total))
            .unwrap_or(0)
    };
    let pct = if s.bytes_total > 0 {
        pct(s.bytes_done, s.bytes_total)
    } else {
        pct(s.files_done, s.files_total)
    };
    let done = s.files_done.min(s.files_total);
    if s.rate >= 1.0 {
        t::dir::progress_rate(done, files(s.files_total), pct, size_text(s.rate as u64))
    } else {
        t::dir::progress(done, files(s.files_total), pct)
    }
}

/// Share done, 0..=1 (bytes, or files when there are no bytes).
pub(crate) fn fraction(s: &Snapshot) -> f32 {
    if s.bytes_total > 0 {
        (s.bytes_done.min(s.bytes_total) as f64 / s.bytes_total as f64) as f32
    } else if s.files_total > 0 {
        (s.files_done.min(s.files_total) as f64 / s.files_total as f64) as f32
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_fs::ErrorKind;
    use tangram_fs::transfer::Phase;
    use tangram_i18n::Lang::{De, En};

    fn sum() -> Summary {
        Summary::default()
    }

    fn texts(v: Verb, s: &Summary) -> (String, String, bool) {
        let (t, e) = outcome_text(v, s, PathStyle::Posix);
        (t.resolve_in(De), t.resolve_in(En), e)
    }

    /// A transfer that waits for the answer to a name conflict (it runs until answered or cancelled).
    fn waiting_transfer(
        t: &mut Transfers,
        dir: &tangram_testutil::TestDir,
        block: BlockId,
        source: Option<BlockId>,
        conns: Vec<ConnectionKey>,
    ) {
        let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
        for d in [&src, &dst] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("a.txt"), b"x").unwrap();
        }
        let fs: Arc<dyn tangram_fs::FileSystem> = Arc::new(tangram_fs::LocalFs::new());
        let spec = TransferSpec {
            src: fs.clone(),
            items: vec![src.join("a.txt").to_string_lossy().into_owned()],
            dst: fs,
            dst_dir: dst.to_string_lossy().into_owned(),
            rename: None,
            replace_without_asking: false,
            same_fs: true,
        };
        t.start(
            block,
            source,
            Verb::Copy,
            spec,
            true,
            conns,
            Arc::new(|| {}),
        )
        .unwrap();
    }

    fn wait_all_done(t: &mut Transfers, exists: impl Fn(BlockId) -> bool + Copy) {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !t.jobs.is_empty() {
            assert!(std::time::Instant::now() < end, "transfers did not end");
            t.poll(exists);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn transfers_keep_their_connections_until_they_ended() {
        let dir = tangram_testutil::TestDir::new("app-transfer-conns");
        let (a, b) = (
            ConnectionKey::new("a", "u", "a", 22),
            ConnectionKey::new("b", "u", "b", 22),
        );
        let mut t = Transfers::default();
        waiting_transfer(
            &mut t,
            &dir,
            BlockId(1),
            None,
            vec![b.clone(), a.clone(), a.clone()],
        );
        assert_eq!(
            t.connections().into_iter().collect::<Vec<_>>(),
            vec![a.clone(), b.clone()]
        );
        assert_eq!(t.count_on(&a), 1);
        // Still waiting for the answer: stays.
        t.poll(|_| true);
        assert_eq!(t.count_on(&b), 1);
        // "Übertragung abbrechen" in the connections block: cancelled, then gone with its connections.
        assert!(t.cancellable_on(&a));
        t.cancel_on(&a);
        assert!(!t.cancellable_on(&a));
        wait_all_done(&mut t, |_| true);
        assert!(t.connections().is_empty());
        assert_eq!(t.count_on(&a), 0);
        // Its block hears about it.
        assert_eq!(t.take_done(BlockId(1)).len(), 1);
    }

    #[test]
    fn closing_the_source_block_cancels_the_transfer() {
        let dir = tangram_testutil::TestDir::new("app-transfer-source");
        let a = ConnectionKey::new("a", "u", "a", 22);
        let mut t = Transfers::default();
        waiting_transfer(&mut t, &dir, BlockId(1), Some(BlockId(2)), vec![a.clone()]);
        // The block it reads from closed ("Abbrechen und schließen"); the target block stays.
        wait_all_done(&mut t, |b| b != BlockId(2));
        assert!(t.connections().is_empty());
        let done = t.take_done(BlockId(1));
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].text.resolve_in(De), "Kopieren abgebrochen.");
    }

    #[test]
    fn outcome_texts() {
        let mut s = sum();
        s.copied = 3;
        let (de, en, e) = texts(Verb::Upload, &s);
        assert_eq!(
            (de.as_str(), en.as_str(), e),
            ("3 Dateien hochgeladen.", "3 files uploaded.", false)
        );
        s.skipped = 2;
        s.errors.push(FsError::new(
            ErrorKind::PermissionDenied,
            "/srv/x.txt",
            "denied",
        ));
        let (de, en, e) = texts(Verb::Download, &s);
        assert!(e);
        assert_eq!(
            de,
            "3 Dateien heruntergeladen. 2 übersprungen. Fehler: „x.txt“: Kein Zugriff (fehlende Berechtigung)."
        );
        assert_eq!(
            en,
            "3 files downloaded. 2 skipped. Error: “x.txt”: No access (missing permission)."
        );
        let mut c = sum();
        c.cancelled = true;
        c.copied = 1;
        let (de, en, _) = texts(Verb::Copy, &c);
        assert_eq!(de, "Kopieren abgebrochen. 1 Datei war vorher fertig.");
        assert_eq!(en, "Copy canceled. 1 file was already done.");
        c.copied = 0;
        assert_eq!(texts(Verb::Upload, &c).0, "Hochladen abgebrochen.");
        let mut f = sum();
        f.fatal = Some(FsError::helper_too_old("/x", "fs.write_stream", "too old"));
        let (de, en, _) = texts(Verb::Upload, &f);
        assert!(de.contains("zu alt"));
        assert!(en.contains("too old"));
        let mut d = sum();
        d.fatal = Some(FsError::new(
            ErrorKind::Other,
            "/x",
            "No space left on device (os error 28)",
        ));
        let (de, en, _) = texts(Verb::Upload, &d);
        assert!(de.contains("kein Platz"));
        assert!(en.contains("no space left"));
        let mut many = sum();
        many.errors = vec![
            FsError::new(ErrorKind::NotFound, "/a", ""),
            FsError::new(ErrorKind::NotFound, "/b", ""),
        ];
        assert!(texts(Verb::Copy, &many).0.contains("2 Fehler, z. B."));
        assert!(texts(Verb::Copy, &many).1.contains("2 errors, e.g."));
    }

    #[test]
    fn name_conflicts_have_their_own_messages() {
        let style = PathStyle::Posix;
        let folder = FsError::new(ErrorKind::IsADirectory, "/d/a", transfer::NAME_IS_FOLDER);
        assert_eq!(
            transfer_error(&folder, style).resolve_in(En),
            "“a”: There is a folder with this name at the destination."
        );
        let itself = FsError::new(ErrorKind::InvalidPath, "/d/a", transfer::INTO_ITSELF);
        assert!(
            transfer_error(&itself, style)
                .resolve_in(De)
                .starts_with("„a“: Ein Ordner kann nicht in sich")
        );
    }

    #[test]
    fn skipped_names_and_deep_trees_are_reported() {
        // The name from a Linux server is shown whole, not cut at the `\` of the Windows target.
        let style = PathStyle::Windows;
        let bad = FsError::new(
            ErrorKind::InvalidPath,
            r"..\..\evil.txt",
            transfer::INVALID_NAME,
        );
        assert_eq!(
            transfer_error(&bad, style).resolve_in(En),
            "“..\\..\\evil.txt”: Skipped, this name is not allowed at the destination."
        );
        assert_eq!(
            transfer_error(&bad, style).resolve_in(De),
            "„..\\..\\evil.txt“: Übersprungen, dieser Name ist im Ziel nicht erlaubt."
        );
        let deep = FsError::new(ErrorKind::Other, "/srv/d/d/d", transfer::TOO_DEEP);
        assert_eq!(
            transfer_error(&deep, PathStyle::Posix).resolve_in(En),
            "“d”: Skipped, the folders are nested too deeply (more than 256 levels)."
        );
        // In the banner like other errors of single items.
        let s = Summary {
            copied: 3,
            errors: vec![bad.clone(), bad],
            ..Summary::default()
        };
        let (text, error) = outcome_text(Verb::Download, &s, style);
        assert!(error);
        assert!(
            text.resolve_in(En)
                .contains("2 errors, e.g. “..\\..\\evil.txt”: Skipped"),
            "{}",
            text.resolve_in(En)
        );
    }

    #[test]
    fn progress_texts() {
        let s = Snapshot {
            phase: Phase::Copying,
            current: "a".into(),
            files_done: 3,
            files_total: 10,
            bytes_done: 45,
            bytes_total: 100,
            rate: 0.0,
            question: None,
        };
        assert_eq!(
            progress_text(&s).resolve_in(De),
            "3 von 10 Dateien · 45\u{a0}%"
        );
        assert_eq!(progress_text(&s).resolve_in(En), "3 of 10 files · 45%");
        let fast = Snapshot {
            rate: 12_900_000.0,
            ..s
        };
        assert_eq!(
            progress_text(&fast).resolve_in(De),
            "3 von 10 Dateien · 45\u{a0}% · 12 MB/s"
        );
        assert!((fraction(&fast) - 0.45).abs() < 1e-6);
    }
}
