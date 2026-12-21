//! SA-04: a program that is not in `PATH` is not started from the current folder of this process, even
//! if a file of that name lies there. Its own test binary (= process) with one test: the current folder is
//! process-wide.

#[cfg(windows)]
#[test]
fn a_program_in_the_current_folder_is_not_started() {
    use std::path::PathBuf;
    use tangram_pty::{CommandSpec, PtyError, PtySize, spawn};

    let system32 = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap()
        .join("System32");
    let dir = std::env::temp_dir().join(format!("tangram-pty-cwd-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A harmless program under a name that exists nowhere else: the "planted" shell.
    let name = "tangram-planted-shell.exe";
    std::fs::copy(system32.join("cmd.exe"), dir.join(name)).unwrap();
    std::env::set_current_dir(&dir).unwrap();

    let spec = |prog: &str| {
        CommandSpec::new(prog)
            .arg("/c")
            .arg("exit 0")
            .env("PATH", system32.as_os_str())
    };
    // The planted file is not taken: with and without extension, with `.\` as a folder part.
    for prog in [
        name,
        "tangram-planted-shell",
        r".\tangram-planted-shell.exe",
    ] {
        let err = spawn(&spec(prog), PtySize::default()).err();
        assert!(
            matches!(err, Some(PtyError::Spawn { .. })),
            "{prog} must not start: {err:?}"
        );
    }
    // A program in PATH still starts (here from System32).
    let pty = spawn(&spec("cmd"), PtySize::default()).unwrap();
    let mut reader = pty.take_reader().unwrap();
    // Drain the output so ConPTY does not block; answer its cursor query.
    let _ = pty.write(b"\x1b[1;1R");
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        while matches!(std::io::Read::read(&mut reader, &mut buf), Ok(n) if n > 0) {}
    });
    assert_eq!(
        pty.wait_timeout(std::time::Duration::from_secs(10)),
        Some(0)
    );

    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
