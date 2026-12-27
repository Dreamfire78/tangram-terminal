use super::*;
use tangram_i18n::{Lang, Text, t, with_language};

/// The text in German (tests fix their language, no shared state).
fn de(t: &Text) -> String {
    with_language(Lang::De, || t.resolve())
}

fn en(t: &Text) -> String {
    with_language(Lang::En, || t.resolve())
}

fn usage_de(cli: &Cli) -> String {
    match cli {
        Cli::Usage(u) => de(&u.text()),
        other => panic!("{other:?}"),
    }
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn command_line() {
    assert_eq!(parse_args(&[]), Cli::Gui { open: None });
    assert_eq!(
        parse_args(&args(&["--something"])),
        Cli::Gui { open: None },
        "unknown arguments start the program as before"
    );
    assert_eq!(
        parse_args(&args(&["view", "."])),
        Cli::Send {
            op: Op::View,
            path: ".".into()
        }
    );
    assert_eq!(
        parse_args(&args(&["edit", "a b.txt"])),
        Cli::Send {
            op: Op::Edit,
            path: "a b.txt".into()
        }
    );
    assert!(usage_de(&parse_args_piped(&args(&["view"]), &|| false)).contains("Pfad fehlt"));
    assert_eq!(
        parse_args_piped(&args(&["view"]), &|| false),
        Cli::Usage(Usage::MissingPath {
            mode: tangram_proto::shell::OpenMode::View
        })
    );
    assert!(matches!(parse_args(&args(&["edit", " "])), Cli::Usage(_)));
    assert!(usage_de(&parse_args(&args(&["view", "a", "b"]))).contains("genau ein"));
    assert!(usage_de(&parse_args(&args(&["view", "--help"]))).starts_with("Aufruf"));
    assert_eq!(
        parse_args(&args(&["--open-edit", "C:\\x.txt"])),
        Cli::Gui {
            open: Some((Op::Edit, "C:\\x.txt".into()))
        }
    );
    assert_eq!(parse_args(&args(&["--open-view"])), Cli::Gui { open: None });
    // The program itself also knows the help.
    for h in ["help", "--help", "-h", "/?"] {
        assert_eq!(parse_args(&args(&[h])), Cli::Help, "{h}");
    }
}

include!("../../../crates/tangram-proto/src/tt_cli/table_tests.rs");

/// The neutral notation of the shared table (`table_tests.rs`).
fn render(cli: &Cli) -> String {
    match cli {
        Cli::Help => "help".into(),
        Cli::Version => "version".into(),
        Cli::Send { op, path } if op.is_panel() => {
            assert!(path.is_empty(), "{path}");
            match op {
                Op::System => "panel system".into(),
                _ => "panel processes".into(),
            }
        }
        Cli::Send { op, path } => format!("open {} {path}", op.name()),
        Cli::Stream { command: None } => "stream pipe".into(),
        Cli::Stream { command: Some(c) } => format!("stream cmd {}", c.join("|")),
        Cli::Usage(u) => {
            use tangram_proto::tt_cli::mode_name;
            match u {
                Usage::Hint => "usage hint".into(),
                Usage::UnknownCommand { command } => format!("usage unknown {command}"),
                Usage::MissingPath { mode } => format!("usage missing-path {}", mode_name(*mode)),
                Usage::OnePath { mode } => format!("usage one-path {}", mode_name(*mode)),
                Usage::MissingCommand => "usage missing-command".into(),
                Usage::NoArguments { command } => format!("usage no-args {command}"),
                Usage::Switch => "usage switch".into(),
            }
        }
        Cli::Switch { via, target } => format!("switch {} {target}", via.name()),
        Cli::Gui { open } => format!("gui {open:?}"),
    }
}

/// The shared table, local column: `tt` is the program with `--tt` in front.
#[test]
fn the_shared_table_holds_for_the_local_tt() {
    for (a, piped, want) in TT_TABLE {
        let mut v = vec![TT_SWITCH];
        v.extend_from_slice(a);
        let piped = *piped;
        let got = render(&parse_args_piped(&args(&v), &move || piped));
        assert_eq!(got, *want, "tt {a:?} (piped: {piped})");
    }
}

#[test]
fn version_switch() {
    assert_eq!(parse_args(&args(&["--version"])), Cli::Version);
    assert_eq!(parse_args(&args(&["-V"])), Cli::Version);
    assert_eq!(parse_args(&args(&[TT_SWITCH, "--version"])), Cli::Version);
}

/// `tt` = the program with `--tt` in front (shell function, `tt.cmd`).
#[test]
fn command_line_of_tt() {
    let tt = |a: &[&str]| {
        let mut v = vec![TT_SWITCH];
        v.extend_from_slice(a);
        parse_args_piped(&args(&v), &|| false)
    };
    assert_eq!(tt(&[]), Cli::Help, "bare tt shows the help");
    for h in ["help", "--help", "-h", "/?", "-?"] {
        assert_eq!(tt(&[h]), Cli::Help, "{h}");
    }
    assert_eq!(
        tt(&["view", "."]),
        Cli::Send {
            op: Op::View,
            path: ".".into()
        }
    );
    assert_eq!(
        tt(&["edit", "x.txt"]),
        Cli::Send {
            op: Op::Edit,
            path: "x.txt".into()
        }
    );
    // Unknown commands are errors with the help, never a program start.
    match tt(&["öffne", "x"]) {
        Cli::Usage(u) => {
            let t = de(&u.text());
            assert!(t.contains("unbekannter Befehl „öffne“"), "{t}");
            assert!(t.contains(&de(&t::ipc::usage())), "{t}");
            assert!(t.ends_with("Mehr: tt help"), "{t}");
            let e = en(&u.text());
            assert!(e.contains("unknown command “öffne”"), "{e}");
            assert!(e.contains(&en(&t::ipc::usage())), "{e}");
            assert!(e.ends_with("More: tt help"), "{e}");
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(tt(&["--open-view", "C:\\"]), Cli::Usage(_)));
    assert!(usage_de(&tt(&["view"])).starts_with("tt view: Pfad fehlt"));
}

#[test]
fn help_lists_all_commands_and_exit_codes_in_both_languages() {
    for (lang, example, commands, short_forms) in [
        (
            Lang::De,
            "Beispiele",
            ["tt view <pfad>", "tt edit <datei>"],
            ["(auch: tt mon)", "(auch: tt ps)"],
        ),
        (
            Lang::En,
            "Examples",
            ["tt view <path>", "tt edit <file>"],
            ["(also: tt mon)", "(also: tt ps)"],
        ),
    ] {
        let help = with_language(lang, || help().resolve());
        for c in commands
            .into_iter()
            .chain(["tt help", "tt -h", "tt --help"])
            .chain(short_forms)
        {
            assert!(help.contains(c), "{lang:?}: {c}");
        }
        assert!(help.contains(example), "{lang:?}");
        for code in ["0  ", "1  ", "2  "] {
            assert!(help.contains(code), "{lang:?}: exit code {code}");
        }
        assert!(
            !help.contains("tangram view"),
            "the old command name is gone"
        );
        assert!(
            help.lines().all(|l| l.chars().count() <= 80),
            "{lang:?}: fits a console"
        );
    }
}

#[cfg(windows)]
#[test]
fn paths_resolve_against_the_callers_folder() {
    let cwd = r"C:\work\proj";
    assert_eq!(resolve(".", cwd, None).unwrap(), r"C:\work\proj");
    assert_eq!(
        resolve(r"src\main.rs", cwd, None).unwrap(),
        r"C:\work\proj\src\main.rs"
    );
    assert_eq!(resolve("../other", cwd, None).unwrap(), r"C:\work\other");
    assert_eq!(resolve(r"D:\x\..\y", cwd, None).unwrap(), r"D:\y");
    assert_eq!(
        resolve("~/notes.md", cwd, Some(r"C:\Users\me")).unwrap(),
        r"C:\Users\me\notes.md"
    );
    // `\foo` keeps the drive of the caller's folder.
    assert_eq!(resolve(r"\tmp", cwd, None).unwrap(), r"C:\tmp");
    // Relative paths in a folder on a share stay on the share.
    assert_eq!(
        resolve(r"sub\a.txt", r"\\srv\share\dir", None).unwrap(),
        r"\\srv\share\dir\sub\a.txt"
    );
}

#[cfg(unix)]
#[test]
fn paths_resolve_against_the_callers_folder() {
    assert_eq!(resolve(".", "/work/proj", None).unwrap(), "/work/proj");
    assert_eq!(resolve("../x", "/work/proj", None).unwrap(), "/work/x");
    assert_eq!(resolve("/etc/hosts", "/work", None).unwrap(), "/etc/hosts");
}

#[cfg(windows)]
#[test]
fn local_and_network_paths_pass_device_paths_do_not() {
    assert_eq!(check_path(r"C:\Users\me"), Ok(PathKind::Local));
    assert_eq!(check_path(r"\\?\C:\Users\me"), Ok(PathKind::Local));
    for unc in [
        r"\\server\share",
        r"\\server\share\x",
        "//server/share/x",
        r"\/server/share",
        r"\\?\UNC\server\share\x",
        r"\\?\unc\server\share",
        r"\\localhost\C$\Temp",
        r"\\127.0.0.1\share",
    ] {
        assert_eq!(check_path(unc), Ok(PathKind::Unc), "{unc}");
    }
    for dev in [
        r"\\.\PhysicalDrive0",
        "//./PhysicalDrive0",
        r"\/.\x",
        r"\\.",
        r"\\?\GLOBALROOT\x",
        "//?/GLOBALROOT/x",
        r"\\?\Volume{12345678-0000-0000-0000-000000000000}\x",
        r"\\??\C:\x",
        r"\\?\UNC\.\x",
        r"\\server\pipe\name",
        r"\\server\PIPE",
        r"\\localhost\mailslot\x",
    ] {
        let e = check_path(dev).unwrap_err();
        assert!(matches!(e, IpcError::DevicePath(_)), "{dev}: {e:?}");
        assert!(de(&e.text()).contains("Gerätepfad"), "{dev}");
    }
    for incomplete in [r"\\server", r"\\server\", r"\\\x\y", r"\\?\UNC\server"] {
        let e = check_path(incomplete).unwrap_err();
        assert!(
            matches!(e, IpcError::IncompleteUnc(_)),
            "{incomplete}: {e:?}"
        );
        assert!(de(&e.text()).contains("vollständig"), "{incomplete}");
    }
    for rel in [r"relative\x", r"\rooted", "C:x"] {
        let e = check_path(rel).unwrap_err();
        assert!(matches!(e, IpcError::NotAbsolute(_)), "{rel}: {e:?}");
        assert!(de(&e.text()).contains("absolut"), "{rel}");
        assert!(en(&e.text()).contains("absolute"), "{rel}");
    }
    assert!(check_path("/home/user").is_err(), "a remote shell's cwd");
    assert!(check_path("C:\\a\0b").is_err());
    assert!(check_path("").is_err());
}

#[cfg(windows)]
#[test]
fn network_paths_are_unc_paths_and_network_drives() {
    let drives = |p: &str| p.starts_with("Z:");
    assert!(is_network(r"\\srv\share\x", &drives));
    assert!(is_network(r"Z:\x", &drives));
    assert!(!is_network(r"C:\x", &drives));
    assert!(
        !is_network(r"\\.\PhysicalDrive0", &drives),
        "refused anyway"
    );
}

/// Only what the user typed opens a network path at once.
#[test]
fn network_paths_from_other_origins_are_asked_first() {
    for origin in [Origin::Command, Origin::ShellCwd, Origin::Widget] {
        assert!(!needs_question(origin, false), "local: {origin:?}");
    }
    assert!(!needs_question(Origin::Command, true));
    assert!(needs_question(Origin::ShellCwd, true));
    assert!(needs_question(Origin::Widget, true));
}

#[cfg(windows)]
#[test]
fn reported_working_directories_become_windows_paths() {
    // PowerShell reports `file:///` + the provider path with slashes.
    assert_eq!(
        shell_dir("///srv/share/dir").as_deref(),
        Some(r"\\srv\share\dir")
    );
    assert_eq!(
        shell_dir("//srv/share/dir").as_deref(),
        Some(r"\\srv\share\dir")
    );
    assert_eq!(shell_dir(r"C:\Users\me").as_deref(), Some(r"C:\Users\me"));
    assert_eq!(shell_dir("/home/user"), None, "a remote shell's cwd");
    assert_eq!(shell_dir("////./x"), None);
    assert_eq!(shell_dir("//./PhysicalDrive0"), None);
}

fn req(op: Op, path: &str) -> Request {
    Request::new(op, path.into())
}

#[test]
fn output_streams_on_the_command_line() {
    let tt = |a: &[&str], piped: bool| {
        let mut v = vec![TT_SWITCH];
        v.extend_from_slice(a);
        parse_args_piped(&args(&v), &move || piped)
    };
    assert_eq!(tt(&["view"], true), Cli::Stream { command: None });
    assert_eq!(
        tt(&["view"], false),
        Cli::Usage(Usage::MissingPath {
            mode: tangram_proto::shell::OpenMode::View
        })
    );
    // A path wins over the pipe.
    assert!(matches!(tt(&["view", "x.log"], true), Cli::Send { .. }));
    assert_eq!(
        tt(&["view", "--", "ping", "-n", "2", "a b"], false),
        Cli::Stream {
            command: Some(args(&["ping", "-n", "2", "a b"]))
        }
    );
    assert_eq!(tt(&["view", "--"], true), Cli::Usage(Usage::MissingCommand));
    assert!(de(&Usage::MissingCommand.text()).contains("Befehl fehlt"));
    // Only `view` streams.
    assert!(matches!(tt(&["edit"], true), Cli::Usage(_)));
    assert!(matches!(tt(&["edit", "--", "x"], false), Cli::Usage(_)));
    // Standard input is only looked at when it matters.
    let asked = std::cell::Cell::new(false);
    let _ = parse_args_piped(&args(&[TT_SWITCH, "view", "a"]), &|| {
        asked.set(true);
        true
    });
    assert!(!asked.get());
}

#[test]
fn stream_requests_are_checked_and_older_instances_recognised() {
    let mut r = Request::new(Op::Stream, String::new());
    assert!(check_stream(&r).is_err(), "nothing said about the stream");
    r.stream = Some(StreamInfo {
        command: true,
        title: "make\u{1b}[31m -j8".into(),
    });
    let (kind, title) = check_stream(&r).unwrap();
    assert_eq!(kind, StreamKind::Command);
    assert_eq!(title, "make [31m -j8", "no control characters");
    // Through `command_for` (the checks for paths) a stream is refused: it needs the connection.
    assert!(command_for(&r, &|_| Probe::Dir).is_err());
    r.path = "/x".into();
    assert!(check_stream(&r).is_err());
    // Requests without a stream stay as they were (older instances read them).
    let plain = String::from_utf8(encode(&req(Op::View, "C:\\"))).unwrap();
    assert!(!plain.contains("stream"));
    // An answer without the mark comes from an instance that does not know streams.
    let old = decode_reply(br#"{"ok":false,"error":"unknown variant"}"#).unwrap();
    assert!(!old.stream);
    assert!(
        decode_reply(&encode(&Reply::ok().for_stream()))
            .unwrap()
            .stream
    );
    assert!(
        !String::from_utf8(encode(&Reply::ok()))
            .unwrap()
            .contains("stream")
    );
    // An older instance's parser does not know the operation.
    let wire = encode(&Request {
        stream: Some(StreamInfo {
            command: false,
            title: String::new(),
        }),
        ..Request::new(Op::Stream, String::new())
    });
    assert!(
        String::from_utf8(wire)
            .unwrap()
            .contains(r#""op":"stream""#)
    );
}

#[cfg(windows)]
#[test]
fn requests_are_checked_before_the_disk_is_touched() {
    use std::cell::Cell;
    let touched = Cell::new(false);
    let disk = |_: &str| {
        touched.set(true);
        Probe::File(10)
    };
    assert!(check_request(&req(Op::View, r"\\.\PhysicalDrive0"), &disk).is_err());
    assert!(check_request(&req(Op::View, r"relative"), &disk).is_err());
    assert!(!touched.get(), "refused paths never reach the file system");
    let ok = check_request(&req(Op::Edit, r"C:\a.txt"), &disk).unwrap();
    assert!(touched.get());
    assert_eq!(
        ok,
        OpenRequest {
            op: Op::Edit,
            path: r"C:\a.txt".into(),
            is_dir: false,
            size: 10,
            is_new: false
        }
    );
    // Network paths are opened.
    let ok = check_request(&req(Op::View, r"\\srv\share\d"), &|_| Probe::Dir).unwrap();
    assert!(ok.is_dir);
}

#[test]
fn panel_commands_take_no_arguments() {
    for (cmd, op) in [
        ("monitor", Op::System),
        ("mon", Op::System),
        ("procs", Op::Processes),
        ("ps", Op::Processes),
    ] {
        for tt in [true, false] {
            let mut a = vec![cmd];
            if tt {
                a.insert(0, TT_SWITCH);
            }
            assert_eq!(
                parse_args(&args(&a)),
                Cli::Send {
                    op,
                    path: String::new()
                },
                "{a:?}"
            );
        }
        // The text names the command as typed, like the remote `tt`.
        assert!(
            usage_de(&parse_args(&args(&[TT_SWITCH, cmd, "x"])))
                .starts_with(&format!("tt {cmd}: keine Argumente erwartet.\nAufruf:")),
        );
        assert!(usage_de(&parse_args(&args(&[cmd, "x"]))).contains("keine Argumente"));
        assert!(usage_de(&parse_args(&args(&[cmd, "--help"]))).starts_with("Aufruf"));
    }
    // Start switches for a program that is not running yet.
    assert_eq!(
        parse_args(&args(&["--open-monitor"])),
        Cli::Gui {
            open: Some((Op::System, String::new()))
        }
    );
    assert_eq!(
        parse_args(&args(&["--open-procs"])),
        Cli::Gui {
            open: Some((Op::Processes, String::new()))
        }
    );
    // The server needs no path and no disk for them; a path is refused.
    let never = |_: &str| -> Probe { panic!("no disk access") };
    assert!(matches!(
        command_for(&req(Op::System, ""), &never),
        Ok(Command::Open(OpenRequest { op: Op::System, .. }))
    ));
    assert!(command_for(&req(Op::Processes, "/x"), &never).is_err());
    assert_eq!(
        check_start_path(Op::Processes, "").map(|r| r.op),
        Ok(Op::Processes)
    );
    let is_log = |_: &str, _: u64| false;
    let spec = |op| spec_for(&command_open(op), &is_log);
    assert_eq!(spec(Op::System), BlockSpec::system());
    assert_eq!(spec(Op::Processes), BlockSpec::processes());
}

fn command_open(op: Op) -> OpenRequest {
    match command_for(&req(op, ""), &|_| Probe::Dir) {
        Ok(Command::Open(r)) => r,
        other => panic!("{other:?}"),
    }
}

#[test]
fn edit_of_a_new_file_needs_its_folder() {
    let (folder, file) = if cfg!(windows) {
        (r"C:\dir", r"C:\dir\neu.txt")
    } else {
        ("/dir", "/dir/neu.txt")
    };
    let probe = |p: &str| {
        if p == folder {
            Probe::Dir
        } else {
            Probe::Missing
        }
    };
    let r = check_request(&req(Op::Edit, file), &probe).unwrap();
    assert!(r.is_new && !r.is_dir && r.size == 0);
    // The block is an editor on a file marked as new.
    let is_log = |_: &str, _: u64| false;
    match spec_for(&r, &is_log) {
        BlockSpec::File { file: f, .. } => {
            assert_eq!(f.view, FileView::Editor);
            assert!(f.new_file);
        }
        other => panic!("{other:?}"),
    }
    // `view` of a missing file stays an error; so does a file in a folder that is not there.
    assert!(check_request(&req(Op::View, file), &probe).is_err());
    let e = check_request(&req(Op::Edit, file), &|_| Probe::Missing).unwrap_err();
    assert!(matches!(&e, IpcError::Missing(p) if p == folder), "{e:?}");
    let e = check_request(&req(Op::Edit, file), &|p| {
        if p == folder {
            Probe::File(3)
        } else {
            Probe::Missing
        }
    })
    .unwrap_err();
    assert!(matches!(e, IpcError::NotAFolder(_)), "{e:?}");
    assert!(de(&e.text()).contains("kein Ordner") && en(&e.text()).contains("not a folder"));
    // An existing file is not new.
    let r = check_request(&req(Op::Edit, file), &|_| Probe::File(4)).unwrap();
    assert!(!r.is_new);
}

#[test]
fn missing_files_and_editing_folders_fail() {
    let p = if cfg!(windows) { r"C:\x" } else { "/x" };
    let text = |e: IpcError| (de(&e.text()), en(&e.text()));
    let e = check_request(&req(Op::View, p), &|_| Probe::Missing).unwrap_err();
    let (d, n) = text(e);
    assert!(d.contains("existiert nicht") && n.contains("does not exist"));
    let e = check_request(&req(Op::Edit, p), &|_| Probe::Dir).unwrap_err();
    let (d, n) = text(e);
    assert!(d.contains("Ordner") && n.contains("is a folder"));
    let e = check_request(&req(Op::View, p), &|_| Probe::Failed("nope".into())).unwrap_err();
    let (d, n) = text(e);
    assert!(d.contains("nope") && n.contains("nope"));
    let e = check_request(&req(Op::View, p), &|_| Probe::Unreachable).unwrap_err();
    let (d, n) = text(e);
    assert!(
        d.contains("nicht erreichbar") && n.contains("not reachable"),
        "{d}"
    );
    let e = check_request(&req(Op::View, p), &|_| Probe::Busy).unwrap_err();
    assert_eq!(e, IpcError::ProbesBusy);
    let ok = check_request(&req(Op::View, p), &|_| Probe::Dir).unwrap();
    assert!(ok.is_dir);
}

/// A file system that does not answer: the caller gets "unreachable" after the limit.
#[test]
fn a_hanging_file_system_does_not_hang_the_check() {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let r = probe_within("x", Duration::from_millis(100), |_| {
        std::thread::sleep(Duration::from_secs(2));
        Probe::Dir
    });
    assert_eq!(r, Probe::Unreachable);
    assert!(start.elapsed() < Duration::from_secs(1));
    // A quick answer comes through.
    let r = probe_within("x", Duration::from_secs(5), |p| {
        assert_eq!(p, "x");
        Probe::File(3)
    });
    assert_eq!(r, Probe::File(3));
    // The limit is shorter than the time the client waits for the answer.
    assert!(PROBE_LIMIT < Duration::from_secs(4));
}

#[test]
fn commands_for_requests() {
    let p = if cfg!(windows) { r"C:\x" } else { "/x" };
    let dir = |_: &str| Probe::Dir;
    assert!(matches!(
        command_for(&req(Op::View, p), &dir),
        Ok(Command::Open(r)) if r.is_dir
    ));
    assert_eq!(
        command_for(&req(Op::Activate, ""), &dir),
        Ok(Command::Activate)
    );
    assert_eq!(
        command_for(&req(Op::NewWindow, ""), &dir),
        Ok(Command::NewWindow)
    );
    // `activate`/`new-window` never carry a path; `view` always does.
    assert!(command_for(&req(Op::Activate, p), &dir).is_err());
    assert!(command_for(&req(Op::NewWindow, p), &dir).is_err());
    assert!(command_for(&req(Op::View, ""), &dir).is_err());
}

#[test]
fn blocks_for_requests() {
    let is_log = |name: &str, size: u64| name.ends_with(".log") || size > 1000;
    let r = |op, path: &str, is_dir, size| OpenRequest {
        op,
        path: path.into(),
        is_dir,
        size,
        is_new: false,
    };
    assert_eq!(
        spec_for(&r(Op::View, "/t", true, 0), &is_log),
        BlockSpec::directory("/t")
    );
    assert_eq!(
        spec_for(&r(Op::View, "/t/app.log", false, 5), &is_log),
        BlockSpec::log("/t/app.log")
    );
    match spec_for(&r(Op::View, "/t/a.md", false, 5), &is_log) {
        BlockSpec::File { file, below, .. } => {
            assert_eq!(file.path, "/t/a.md");
            assert_eq!(file.view, FileView::Auto);
            assert!(below.is_none());
        }
        other => panic!("{other:?}"),
    }
    // `edit` always takes the editor, also for logs.
    match spec_for(&r(Op::Edit, "/t/app.log", false, 5), &is_log) {
        BlockSpec::File { file, .. } => assert_eq!(file.view, FileView::Editor),
        other => panic!("{other:?}"),
    }
}

#[test]
fn message_format() {
    let r = req(Op::View, "C:\\a b\\ä.txt");
    let bytes = encode(&r);
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(text.contains(r#""op":"view""#), "{text}");
    assert!(text.contains(r#""v":1"#), "{text}");
    assert_eq!(decode_request(&bytes).unwrap(), r);
    assert!(decode_request(br#"{"v":2,"op":"view","path":"x"}"#).is_err());
    assert!(
        decode_request(br#"{"v":1,"op":"run","path":"x"}"#).is_err(),
        "only the known operations"
    );
    assert!(decode_request(br#"{"v":1,"op":"View","path":"x"}"#).is_err());
    assert!(decode_request(b"garbage").is_err());
    assert!(decode_request(&vec![b' '; MAX_MESSAGE + 1]).is_err());
    assert_eq!(decode_reply(&encode(&Reply::ok())).unwrap(), Reply::ok());
    assert_eq!(encode(&Reply::ok()), br#"{"ok":true}"#.to_vec());
    let e = decode_reply(&encode(&Reply::error(&IpcError::Os("kaputt".into())))).unwrap();
    assert_eq!(e.error.as_deref(), Some("kaputt"));
}

/// The requests of a second start: no path in the message.
#[test]
fn message_format_of_a_second_start() {
    use tangram_config::SecondStart;
    let a = client::second_start_request(SecondStart::Focus).unwrap();
    assert_eq!(encode(&a), br#"{"v":1,"op":"activate"}"#.to_vec());
    let n = client::second_start_request(SecondStart::NewWindow).unwrap();
    assert_eq!(encode(&n), br#"{"v":1,"op":"new-window"}"#.to_vec());
    assert_eq!(client::second_start_request(SecondStart::ReadOnly), None);
    let back = decode_request(br#"{"v":1,"op":"new-window"}"#).unwrap();
    assert_eq!(back.op, Op::NewWindow);
    assert!(back.path.is_empty());
    assert!(decode_request(br#"{"v":1,"op":"new_window"}"#).is_err());
}

#[test]
fn each_configuration_has_its_own_instance() {
    let a = instance_key(Path::new("C:\\Temp\\t1\\state"));
    let b = instance_key(Path::new("C:\\Temp\\t2\\state"));
    assert_ne!(a, b);
    assert_eq!(a.len(), 16);
    assert_eq!(a, instance_key(Path::new("C:\\Temp\\t1\\state\\")));
    if cfg!(windows) {
        assert_eq!(a, instance_key(Path::new("c:/temp/T1/STATE")));
    }
}

#[cfg(windows)]
#[test]
fn pipe_name_contains_user_session_and_key() {
    let n = transport::pipe_name(Path::new("C:\\Temp\\t1\\state")).unwrap();
    assert!(n.starts_with(r"\\.\pipe\tangram-S-1-"), "{n}");
    assert!(n.ends_with(&instance_key(Path::new("C:\\Temp\\t1\\state"))));
    assert!(n.len() < 256);
}

/// A real round trip over the pipe of a test-only state folder (no other instance can have it).
#[cfg(windows)]
#[test]
fn round_trip_over_the_pipe() {
    let dir = tangram_testutil::TestDir::new("rs-ipc-test");
    assert!(matches!(
        transport::send(&dir, &req(Op::View, "C:\\")),
        Err(transport::SendError::NoInstance)
    ));
    transport::serve(&dir, |r: Request| {
        if r.path.ends_with("bad") {
            Reply::error(&IpcError::Os("nein".into())).into()
        } else {
            Reply::ok().into()
        }
    })
    .unwrap();
    // A second server for the same folder is refused (first pipe instance).
    assert!(transport::serve(&dir, |_| Reply::ok().into()).is_err());
    let ok = transport::send(&dir, &req(Op::View, "C:\\")).ok().unwrap();
    assert!(ok.ok);
    let bad = transport::send(&dir, &req(Op::Edit, "C:\\bad"))
        .ok()
        .unwrap();
    assert_eq!(bad.error.as_deref(), Some("nein"));
    // Several requests one after the other on the same pipe instance, also without a path.
    for _ in 0..3 {
        assert!(
            transport::send(&dir, &req(Op::Activate, ""))
                .ok()
                .unwrap()
                .ok
        );
    }
}

/// An output stream over the pipe: the instance keeps listening, frames go both ways, closing
/// the block ends the client's connection.
#[cfg(windows)]
#[test]
fn streams_over_the_pipe() {
    use std::io::Write;
    use tangram_proto::pipe::{Channel, Frame, FrameReader, read_frame};
    let dir = tangram_testutil::TestDir::new("rs-ipc-stream");
    let (tx, rx) = mpsc::channel();
    transport::serve(&dir, move |r: Request| {
        if r.op != Op::Stream {
            return Reply::ok().into();
        }
        let tx = tx.clone();
        Handled {
            reply: Reply::ok().for_stream(),
            take: Some(Box::new(move |c| {
                let _ = tx.send(c);
            })),
        }
    })
    .unwrap();
    let mut s = Request::new(Op::Stream, String::new());
    s.stream = Some(StreamInfo {
        command: false,
        title: String::new(),
    });
    let (reply, mut pipe) = transport::send_stream(&dir, &s).ok().unwrap();
    assert!(reply.ok && reply.stream);
    let mut conn = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    // The instance listens on meanwhile.
    assert!(
        transport::send(&dir, &req(Op::Activate, ""))
            .ok()
            .unwrap()
            .ok
    );
    // A second stream at the same time.
    let (r2, _pipe2) = transport::send_stream(&dir, &s).ok().unwrap();
    assert!(r2.ok);
    let _conn2 = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    pipe.write_all(
        &Frame::Data {
            channel: Channel::Err,
            bytes: b"oops\n".to_vec(),
        }
        .to_bytes(),
    )
    .unwrap();
    let mut fr = FrameReader::new();
    let mut buf = vec![0u8; tangram_proto::pipe::MAX_FRAME];
    let frame = loop {
        match conn.read(&mut buf) {
            Ok(n) => fr.push(&buf[..n]),
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock),
        }
        if let Some(f) = fr.next_frame().unwrap() {
            break f;
        }
    };
    assert!(
        matches!(frame, Frame::Data { channel: Channel::Err, ref bytes } if bytes == b"oops\n")
    );
    // Silence: the reader sees a tick.
    let t0 = std::time::Instant::now();
    let e = conn.read(&mut buf).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
    assert!(t0.elapsed() < Duration::from_secs(2));
    conn.write_all(&Frame::Ack.to_bytes()).unwrap();
    let mut r = pipe.try_clone().unwrap();
    let mut back = FrameReader::new();
    assert_eq!(read_frame(&mut r, &mut back).unwrap(), Some(Frame::Ack));
    // Closing the block: the client sees the end, writing fails.
    drop(conn);
    assert_eq!(read_frame(&mut r, &mut back).unwrap(), None);
    assert!(pipe.write_all(&Frame::Ack.to_bytes()).is_err());
}

/// An instance that does not know streams: an answer without the stream mark.
#[cfg(windows)]
#[test]
fn an_older_instance_answers_streams_without_the_mark() {
    let dir = tangram_testutil::TestDir::new("rs-ipc-old");
    // Like an older instance: every request answered the old way.
    transport::serve(&dir, |_| {
        Reply::error(&IpcError::InvalidRequest("op".into())).into()
    })
    .unwrap();
    let mut s = Request::new(Op::Stream, String::new());
    s.stream = Some(StreamInfo {
        command: true,
        title: "x".into(),
    });
    let (reply, _pipe) = transport::send_stream(&dir, &s).ok().unwrap();
    assert!(!reply.ok && !reply.stream);
}
