#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;

const N: &str = "0123456789abcdef01234567";

fn marker(kind: &str, nonce: &str) -> Vec<u8> {
    format!("\x1b]5379;%TANGRAM-RUNAS-{kind}-{nonce}\x07").into_bytes()
}

fn prompt(nonce: &str) -> Vec<u8> {
    format!("\x1b]5379;%TANGRAM-RUNAS-PW-{nonce}:\x07").into_bytes()
}

#[test]
fn scripts_follow_the_rules_of_a_one_line_sh_c() {
    for stage in [Stage::Probe, Stage::Sudo, Stage::Su, Stage::SuCheck] {
        for user in ["root", "web-admin", "CORP\\Admin", "a.b@corp.example"] {
            let s = script(stage, user, N).unwrap();
            assert!(!s.contains('\''), "{s}");
            assert!(!s.contains('!'), "{s}");
            assert!(!s.contains('\n'), "{s}");
            // No marker as printed is in the command line.
            let text = String::from_utf8_lossy(&prompt(N)).into_owned();
            assert!(!s.contains(&text[1..]), "{s}");
            for kind in ["OK", "NEEDPW", "NOAUTH", "NOSHELL"] {
                let m = String::from_utf8_lossy(&marker(kind, N)).into_owned();
                assert!(!s.contains(&m[1..]), "{s}");
            }
        }
    }
    let sudo = script(Stage::Sudo, "root", N).unwrap();
    assert!(sudo.contains("sudo -p \"$p\" -u \"root\" -v"), "{sudo}");
    assert!(sudo.contains("exec sudo -n -i -u \"root\""), "{sudo}");
    let probe = script(Stage::Probe, "root", N).unwrap();
    assert!(probe.contains("sudo -n -u \"root\" -l \"$s\""), "{probe}");
    assert!(
        !probe.contains("-v"),
        "no PAM run without a password: {probe}"
    );
    assert!(
        script(Stage::Su, "root", N)
            .unwrap()
            .starts_with("exec su - \"root\" --session-command ")
    );
}

#[test]
fn unsafe_names_and_nonces_give_no_script() {
    for user in ["", "-root", "a b", "a'b", "a\"b", "$(id)", "#0", "a;b"] {
        assert!(script(Stage::Sudo, user, N).is_none(), "{user}");
        assert!(TermStart::new(Stage::Su, user).is_none(), "{user}");
    }
    for nonce in ["", "xyz", "12 34", "12;34"] {
        assert!(script(Stage::Probe, "root", nonce).is_none(), "{nonce}");
    }
    let t = TermStart::new(Stage::Probe, "root").unwrap();
    assert!(t.nonce.len() >= 16);
    assert!(t.channel_command().unwrap().starts_with("sh -c '"));
    assert_eq!(t.session_argv().unwrap()[..2], ["/bin/sh", "-c"]);
    assert_ne!(t.nonce, TermStart::new(Stage::Probe, "root").unwrap().nonce);
}

#[test]
fn the_filter_removes_markers_and_reports_only_its_own() {
    let mut f = MarkerFilter::new(Some(N.into()));
    let mut chunk = b"lecture\r\n".to_vec();
    chunk.extend(prompt(N));
    chunk.extend(b"after");
    chunk.extend(marker("OK", "ffff"));
    chunk.extend(marker("OK", N));
    let (out, found) = f.feed(&chunk);
    assert_eq!(out, b"lecture\r\nafter");
    assert_eq!(found, vec![Marker::Prompt, Marker::Ok]);
    // Without a nonce: removed, nothing reported (a restored session's replay).
    let mut quiet = MarkerFilter::new(None);
    let (out, found) = quiet.feed(&chunk);
    assert_eq!(out, b"lecture\r\nafter");
    assert!(found.is_empty());
}

#[test]
fn the_filter_works_across_every_chunk_boundary() {
    let mut whole = b"a\x1b[31mred\x1b]0;title\x07".to_vec();
    whole.extend(prompt(N));
    whole.extend(b"\x1b]5379;other\x07x");
    whole.extend(marker("NEEDPW", N));
    whole.extend(b"\x1b");
    let want_out = b"a\x1b[31mred\x1b]0;title\x07\x1b]5379;other\x07x\x1b".to_vec();
    for cut in 0..=whole.len() {
        for cut2 in cut..=whole.len() {
            let mut f = MarkerFilter::new(Some(N.into()));
            let mut out = Vec::new();
            let mut found = Vec::new();
            for part in [&whole[..cut], &whole[cut..cut2], &whole[cut2..]] {
                let (o, m) = f.feed(part);
                out.extend(o);
                found.extend(m);
            }
            out.extend(f.finish());
            assert_eq!(out, want_out, "cut {cut}/{cut2}");
            assert_eq!(
                found,
                vec![Marker::Prompt, Marker::NeedsPassword],
                "cut {cut}/{cut2}"
            );
        }
    }
}

#[test]
fn the_filter_holds_back_only_what_may_become_a_marker() {
    let mut f = MarkerFilter::new(Some(N.into()));
    // A typed character and a usual escape sequence pass at once.
    assert_eq!(f.feed(b"T").0, b"T");
    assert_eq!(f.feed(b"\x1b[K").0, b"\x1b[K");
    // The start of a marker waits ...
    assert_eq!(f.feed(b"\x1b]5379;%TANGRAM").0, b"");
    // ... and goes out unchanged when it turns out to be something else.
    assert_eq!(f.feed(b"X").0, b"\x1b]5379;%TANGRAMX");
    // A body that is too long or has other characters is no marker.
    let mut long = OSC.to_vec();
    long.extend(vec![b'A'; MAX_BODY + 1]);
    long.push(BEL);
    assert_eq!(f.feed(&long).0, long);
    let mut odd = OSC.to_vec();
    odd.extend(b"PW-1 2:\x07");
    assert_eq!(f.feed(&odd).0, odd);
    assert!(f.finish().is_empty());
}

// ----- the scripts with a real `sh` and fake sudo/su/getent ---------------------------------------------------

/// A folder with fake `sudo`, `su` and `getent` (behaviour from environment variables) and a fake target shell.
struct Fake {
    dir: tangram_testutil::TestDir,
}

impl Fake {
    fn new(name: &str) -> Option<Self> {
        let dir = tangram_testutil::TestDir::new(&format!("term-as-{name}"));
        let w = |f: &str, body: &str| std::fs::write(dir.join(f), body);
        // sudo: `-n -u U -l S` (policy), `-n -i -u U` (shell), `-p P -u U -v` (password, up to 2 prompts).
        w(
            "sudo",
            r#"#!/bin/sh
case "$1 $2" in
  "-n -u") [ "$FAKE_NOPW" = 1 ] || [ -f "$FAKE_DIR/validated" -a "$FAKE_SHELLOK" != 0 ] && exit 0; exit 1;;
  "-n -i") printf 'TARGET-SHELL as %s\n' "$4"; exit 0;;
  "-p "*) p=$(printf "%s" "$2" | sed "s/%%/%/g")
    if [ "$FAKE_NOPW" = 1 ]; then touch "$FAKE_DIR/validated"; exit 0; fi
    printf '%s' "$p"; read -r a
    if [ "$a" = "$FAKE_PW" ]; then
      if [ "$FAKE_NOAUTH" = 1 ]; then echo "not in sudoers"; exit 1; fi
      touch "$FAKE_DIR/validated"; exit 0
    fi
    [ "$FAKE_NOAUTH" = 1 ] && exit 1
    echo "Sorry, try again."; printf '%s' "$p"; read -r a
    [ "$a" = "$FAKE_PW" ] && { touch "$FAKE_DIR/validated"; exit 0; }; exit 1;;
esac
exit 2
"#,
        )
        .ok()?;
        // su - U -c CMD: asks, then runs CMD in the target's shell (sh here).
        w(
            "su",
            r#"#!/bin/sh
printf 'Passwort: '; read -r a
[ "$a" = "$FAKE_PW" ] || { echo "su: Authentication failure"; exit 1; }
SHELL="$FAKE_DIR/target-shell" exec sh -c "$4"
"#,
        )
        .ok()?;
        w("getent", "#!/bin/sh\necho \"$2:x:0:0::/root:/bin/bash\"\n").ok()?;
        w("target-shell", "#!/bin/sh\necho \"TARGET-SHELL $*\"\n").ok()?;
        Some(Self { dir })
    }

    /// Runs `script` with `sh`, the fakes first on `PATH` and `input` on stdin: (exit code, output).
    fn run(
        &self,
        script: &str,
        env: &[(&str, &str)],
        input: &str,
    ) -> Option<(Option<i32>, Vec<u8>)> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let sep = if cfg!(windows) { ";" } else { ":" };
        let path = format!(
            "{}{sep}{}",
            self.dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut c = Command::new("sh");
        c.arg("-c")
            .arg(format!("chmod +x \"$FAKE_DIR\"/*; {script}"))
            .env("PATH", path)
            .env("FAKE_DIR", &self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            c.env(k, v);
        }
        let mut child = c.spawn().ok()?;
        child.stdin.take()?.write_all(input.as_bytes()).ok()?;
        let out = child.wait_with_output().ok()?;
        Some((out.status.code(), out.stdout))
    }
}

/// Runs a stage and filters its output: (exit code, text, markers). `None` without a usable `sh`.
fn stage_run(
    fake: &Fake,
    stage: Stage,
    env: &[(&str, &str)],
    input: &str,
) -> Option<(Option<i32>, String, Vec<Marker>)> {
    let t = TermStart {
        stage,
        user: "root".into(),
        nonce: N.into(),
    };
    let (code, out) = fake.run(&t.script().unwrap(), env, input)?;
    let mut f = t.filter();
    let (mut text, found) = f.feed(&out);
    text.extend(f.finish());
    Some((code, String::from_utf8_lossy(&text).into_owned(), found))
}

#[test]
fn the_scripts_run_in_a_real_sh() {
    let Some(fake) = Fake::new("stages") else {
        return;
    };
    // Is there an `sh` with the fakes?
    if fake.run("exit 0", &[], "").is_none() {
        return;
    }
    let pw = "pw-of-the-test";
    // Probe: NOPASSWD → OK and the shell; a password needed → NEEDPW, exit 97, nothing run.
    let (code, text, m) = stage_run(&fake, Stage::Probe, &[("FAKE_NOPW", "1")], "").unwrap();
    assert_eq!((code, m), (Some(0), vec![Marker::Ok]), "{text}");
    assert!(text.contains("TARGET-SHELL as root"), "{text}");
    let (code, text, m) = stage_run(&fake, Stage::Probe, &[], "").unwrap();
    assert_eq!(
        (code, m),
        (Some(EXIT_NEEDS_PASSWORD), vec![Marker::NeedsPassword]),
        "{text}"
    );
    assert!(!text.contains("TARGET-SHELL"), "{text}");
    let _ = std::fs::remove_file(fake.dir.join("validated"));
    // Sudo: right password → one prompt, OK, the shell; the password never in the output.
    let env = [("FAKE_PW", pw)];
    let (code, text, m) = stage_run(&fake, Stage::Sudo, &env, &format!("{pw}\n")).unwrap();
    assert_eq!(
        (code, m),
        (Some(0), vec![Marker::Prompt, Marker::Ok]),
        "{text}"
    );
    assert!(
        text.contains("TARGET-SHELL as root") && !text.contains(pw),
        "{text}"
    );
    let _ = std::fs::remove_file(fake.dir.join("validated"));
    // Wrong password: a second prompt (the program closes there; here sudo ends after the second answer).
    let (_, text, m) = stage_run(&fake, Stage::Sudo, &env, "wrong\nwrong\n").unwrap();
    assert_eq!(m[..2], [Marker::Prompt, Marker::Prompt], "{text}");
    assert!(!text.contains("TARGET-SHELL"), "{text}");
    // No sudo rights: one prompt, NOAUTH, exit 96.
    let env2 = [("FAKE_PW", pw), ("FAKE_NOAUTH", "1")];
    let (code, text, m) = stage_run(&fake, Stage::Sudo, &env2, &format!("{pw}\n")).unwrap();
    assert_eq!(
        (code, m),
        (
            Some(EXIT_NOT_ALLOWED),
            vec![Marker::Prompt, Marker::NotAllowed]
        ),
        "{text}"
    );
    // Rules for other commands only: -v works, the shell is refused.
    let env3 = [("FAKE_PW", pw), ("FAKE_SHELLOK", "0")];
    let (code, text, m) = stage_run(&fake, Stage::Sudo, &env3, &format!("{pw}\n")).unwrap();
    assert_eq!(
        (code, m),
        (
            Some(EXIT_SHELL_REFUSED),
            vec![Marker::Prompt, Marker::ShellRefused]
        ),
        "{text}"
    );
    let _ = std::fs::remove_file(fake.dir.join("validated"));
    // su: right password → OK and the interactive target shell; wrong → no OK, su's exit code.
    let (code, text, m) = stage_run(&fake, Stage::Su, &env, &format!("{pw}\n")).unwrap();
    assert_eq!((code, m), (Some(0), vec![Marker::Ok]), "{text}");
    assert!(
        text.contains("TARGET-SHELL -i") && !text.contains(pw),
        "{text}"
    );
    let (code, text, m) = stage_run(&fake, Stage::Su, &env, "wrong\n").unwrap();
    assert_eq!((code, m), (Some(1), Vec::new()), "{text}");
    // The check before su: nothing but the marker.
    let (code, text, m) = stage_run(&fake, Stage::SuCheck, &[], "").unwrap();
    assert_eq!(
        (code, m),
        (Some(EXIT_NEEDS_PASSWORD), vec![Marker::NeedsPassword]),
        "{text}"
    );
}

/// The tree of sessions tells the user of a durable session from its start command as the daemon
/// describes it (`argv` joined with spaces, cut at 200 bytes): our own scripts only.
#[test]
fn the_user_of_a_session_comes_from_its_own_script() {
    use crate::Via;
    for user in ["root", "web-admin", "CORP\\Admin", "a.b@corp.example"] {
        for (stage, via) in [
            (Stage::Probe, Some(Via::Sudo)),
            (Stage::Sudo, Some(Via::Sudo)),
            (Stage::Su, Some(Via::Su)),
            (Stage::SuCheck, None),
        ] {
            let start = TermStart::new(stage, user).unwrap();
            let mut desc = start.session_argv().unwrap().join(" ");
            desc.truncate(200);
            assert_eq!(
                session_run_as(&desc),
                via.map(|v| (user.to_owned(), v)),
                "{desc}"
            );
        }
    }
    for other in [
        "-bash",
        "bash",
        "top",
        "/bin/sh -c top",
        "/bin/sh -c exec su - root",
        "/bin/sh -c s=$(getent passwd \"bad user\" 2>/dev/null)",
        "/bin/sh -c s=$(getent passwd \"root",
        "",
    ] {
        assert_eq!(session_run_as(other), None, "{other}");
    }
}
