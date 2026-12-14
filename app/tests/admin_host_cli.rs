//! `tangram.exe --admin-host …` is the admin helper: handled before anything else (no window, no
//! settings), only with its own strict arguments. The protocol and the checks are tested in
//! `crates/tangram-admin/tests/host_process.rs`.

#[cfg(windows)]
#[test]
fn the_helper_mode_takes_only_its_own_arguments_and_opens_nothing() {
    use std::process::Command;
    use std::time::{Duration, Instant};

    use tangram_admin::proto::{HOST_ARG, PipeId, Secret, exit};

    let exe = env!("CARGO_BIN_EXE_tangram");
    let id = PipeId::random().unwrap().to_hex();
    let secret = Secret::random().unwrap().to_hex().to_string();
    let pid = std::process::id().to_string();
    // A settings folder that must stay untouched: the helper reads no settings and writes no files.
    let dir = std::env::temp_dir().join(format!("tangram-admin-cli-{}", std::process::id()));
    let cases: Vec<(Vec<String>, i32)> = vec![
        (vec![], exit::USAGE),
        (vec!["--help".into()], exit::USAGE),
        (vec![id.clone(), pid.clone()], exit::USAGE),
        (
            vec![id.clone(), pid.clone(), secret.clone(), "x".into()],
            exit::USAGE,
        ),
        // Well formed, but there is no such pipe: ends at once.
        (vec![id.clone(), pid.clone(), secret.clone()], exit::CONNECT),
    ];
    // Warm-up: the first start of a freshly built exe can take many seconds (the virus scanner
    // checks it); that is not what the 10 s below are about. The warm-up must still end at once
    // with the usage code and its time is only reported (`--nocapture`).
    let warm = Instant::now();
    let status = Command::new(exe)
        .arg(HOST_ARG)
        .env("APPDATA", &dir)
        .env("LOCALAPPDATA", &dir)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(exit::USAGE), "warm-up");
    eprintln!("first start of the exe: {:?}", warm.elapsed());
    for (args, code) in cases {
        let started = Instant::now();
        let status = Command::new(exe)
            .arg(HOST_ARG)
            .args(&args)
            .env("APPDATA", &dir)
            .env("LOCALAPPDATA", &dir)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code), "{args:?}");
        assert!(started.elapsed() < Duration::from_secs(10), "{args:?}");
    }
    assert!(!dir.exists(), "the helper created {}", dir.display());
}
