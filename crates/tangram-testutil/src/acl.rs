//! Access rights of files on Windows, for tests that check they survive a write (`icacls`, no extra crate).

use std::path::Path;
use std::process::Command;

/// Gives `p` an access list of its own: the inherited entries become explicit (protected DACL) and LOCAL SERVICE
/// (S-1-5-19, `LS` in SDDL) may read it, an entry no new file in a temporary folder gets.
///
/// # Panics
/// If `icacls` fails or the entry is not there afterwards (tests only).
pub fn give_own_acl(p: &Path) {
    let out = Command::new("icacls")
        .arg(p)
        .args(["/inheritance:d", "/grant", "*S-1-5-19:(R)"])
        .output();
    match out {
        Ok(o) if o.status.success() => {}
        other => panic!("icacls failed for {}: {other:?}", p.display()),
    }
    let sddl = sddl(p);
    assert!(sddl.starts_with("D:P"), "{sddl}");
    assert!(has_own_acl(p), "{sddl}");
}

/// Whether `p` still has the access list of [`give_own_acl`] (protected, with the entry for LOCAL SERVICE).
pub fn has_own_acl(p: &Path) -> bool {
    let sddl = sddl(p);
    sddl.starts_with("D:P") && sddl.contains(";;;LS)")
}

/// The DACL of `p` as SDDL (`D:PAI(A;;FA;;;SY)…`), read with `icacls /save` (independent of the system language).
///
/// # Panics
/// If `icacls` fails (tests only).
pub fn sddl(p: &Path) -> String {
    let dir = crate::TestDir::new("acl");
    let out_file = dir.join("acl.txt");
    let out = Command::new("icacls")
        .arg(p)
        .arg("/save")
        .arg(&out_file)
        .output();
    match out {
        Ok(o) if o.status.success() => {}
        other => panic!("icacls /save failed for {}: {other:?}", p.display()),
    }
    let bytes = std::fs::read(&out_file).unwrap_or_default();
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    // Line 1: the file name; line 2: the SDDL.
    String::from_utf16_lossy(&units)
        .lines()
        .nth(1)
        .unwrap_or_default()
        .trim()
        .to_owned()
}
