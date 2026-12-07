//! The structured kinds of `tangram-state` (errors and notices) as catalog texts.

use tangram_i18n::{Text, t};
use tangram_state::{IoAction, StateError, StateNotice};

/// A failed state operation, worded when it is shown.
pub(crate) fn error_text(e: &StateError) -> Text {
    match e {
        StateError::Io {
            action,
            path,
            source,
        } => {
            let path = path.display();
            match action {
                IoAction::Write => t::state::io_write(source, path),
                IoAction::RenameTo => t::state::io_rename(source, path),
                IoAction::Create => t::state::io_create(source, path),
                IoAction::Read => t::state::io_read(source, path),
                IoAction::Remove => t::state::io_remove(source, path),
            }
        }
        StateError::Serialize(e) => t::state::serialize(e),
        StateError::InUse => t::state::in_use(),
    }
}

/// A hint about loading the session.
pub(crate) fn notice_text(n: &StateNotice) -> Text {
    match n {
        StateNotice::BackupRestored => t::state::backup_restored(),
        StateNotice::BackupLoadedInstead => t::state::backup_loaded_instead(),
        StateNotice::NothingRestorable => t::state::nothing_restorable(),
        StateNotice::NewerVersion => t::state::newer_version(),
        StateNotice::Repaired(n) => t::state::repaired(*n),
        StateNotice::Quarantined { file, why, kept_as } => {
            t::state::quarantined(file, kept_as.display(), why)
        }
        StateNotice::QuarantineFailed { file, why, error } => {
            t::state::quarantine_failed(error, file, why)
        }
        StateNotice::InUse { pid } => t::state::in_use_notice(pid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::{Lang, with_language};

    #[test]
    fn notices_are_worded_in_both_languages() {
        let n = StateNotice::InUse { pid: 7 };
        let de = with_language(Lang::De, || notice_text(&n).resolve());
        let en = with_language(Lang::En, || notice_text(&n).resolve());
        assert!(de.contains("anderen Instanz") && de.contains('7'), "{de}");
        assert!(en.contains("another instance") && en.contains('7'), "{en}");
        let r = with_language(Lang::En, || {
            notice_text(&StateNotice::Repaired(3)).resolve()
        });
        assert!(r.contains("3 problem(s)"), "{r}");
    }

    #[test]
    fn errors_name_the_action_and_the_path() {
        let e = StateError::Io {
            action: IoAction::Read,
            path: "x/session.json".into(),
            source: std::io::Error::other("boom"),
        };
        let de = with_language(Lang::De, || error_text(&e).resolve());
        assert!(de.starts_with("Lesen von x") && de.contains("boom"), "{de}");
        let en = with_language(Lang::En, || error_text(&e).resolve());
        assert!(en.starts_with("Reading x") && en.contains("boom"), "{en}");
    }
}
