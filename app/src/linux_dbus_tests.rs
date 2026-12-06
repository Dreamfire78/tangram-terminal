//! Tests against a private D-Bus session: a stand-in for the desktop portal's file chooser and for logind's
//! sleep signal. They are `#[ignore]`d because they need a bus; `scripts/test-portal-linux.sh` starts one with
//! `dbus-run-session` (and points both `DBUS_SESSION_BUS_ADDRESS` and `DBUS_SYSTEM_BUS_ADDRESS` at it) and runs
//! them with `--ignored`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::message::Header;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant};

use crate::filedlg::{Ask, DialogError};
use crate::linuxbus::{self, Bus};
use crate::portal;
use crate::sysevents::platform as sysevents_linux;
use tangram_i18n::t;

/// What the stand-in answers and what it was asked.
#[derive(Default)]
struct Script {
    code: u32,
    uris: Vec<String>,
    seen: Vec<(String, String, Vec<String>)>,
}

struct Chooser(Arc<Mutex<Script>>);

impl Chooser {
    async fn handle(
        &self,
        method: &str,
        conn: &Connection,
        header: &Header<'_>,
        parent: String,
        options: HashMap<String, OwnedVariant>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let sender = header
            .sender()
            .ok_or_else(|| zbus::fdo::Error::Failed("no sender".into()))?
            .to_owned();
        let token = options
            .get("handle_token")
            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
            .unwrap_or_default();
        let mut keys: Vec<String> = options.keys().cloned().collect();
        keys.sort();
        let (code, uris) = {
            let mut s = self
                .0
                .lock()
                .map_err(|_| zbus::fdo::Error::Failed("lock".into()))?;
            s.seen.push((method.to_owned(), parent, keys));
            (s.code, s.uris.clone())
        };
        let path = format!(
            "/org/freedesktop/portal/desktop/request/{}/{token}",
            sender.as_str().trim_start_matches(':').replace('.', "_")
        );
        let mut results: HashMap<String, OwnedVariant> = HashMap::new();
        if code == 0 {
            let v = OwnedVariant::try_from(Variant::from(uris))
                .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
            results.insert("uris".into(), v);
        }
        // The answer is sent before the call returns: the client must have subscribed already.
        conn.emit_signal(
            Some(sender),
            path.as_str(),
            "org.freedesktop.portal.Request",
            "Response",
            &(code, results),
        )
        .await?;
        OwnedObjectPath::try_from(path).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }
}

#[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
impl Chooser {
    async fn open_file(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
        parent: String,
        _title: String,
        options: HashMap<String, OwnedVariant>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        self.handle("OpenFile", conn, &header, parent, options)
            .await
    }

    async fn save_file(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
        parent: String,
        _title: String,
        options: HashMap<String, OwnedVariant>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        self.handle("SaveFile", conn, &header, parent, options)
            .await
    }
}

fn paths(a: crate::filedlg::Answer) -> Vec<String> {
    match a {
        Ok(v) => v.iter().map(|p| p.display().to_string()).collect(),
        Err(DialogError::Unavailable) => vec!["<unavailable>".into()],
        Err(DialogError::System(e)) => vec![format!("<system: {e}>")],
    }
}

#[test]
#[ignore = "needs a private D-Bus session (scripts/test-portal-linux.sh)"]
fn portal_dialogs_against_a_stand_in() {
    let script = Arc::new(Mutex::new(Script::default()));
    let served = script.clone();
    // The stand-in lives on its own thread and runtime, like the program's own D-Bus users.
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        linuxbus::block_on(async move {
            let conn = zbus::connection::Builder::session()
                .name("org.freedesktop.portal.Desktop")
                .serve_at("/org/freedesktop/portal/desktop", Chooser(served))
                .build()
                .await
                .expect("stand-in on the bus");
            ready_tx.send(()).expect("ready");
            let _keep = conn;
            std::future::pending::<()>().await;
        });
    });
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("stand-in ready");

    // Several files; parent window of X11 form.
    {
        let mut s = script.lock().expect("lock");
        s.code = 0;
        s.uris = vec!["file:///tmp/a%20b.txt".into(), "file:///tmp/c.txt".into()];
    }
    let a = portal::run(
        &Ask::OpenFiles {
            title: t::dir::dlg_upload_files(),
        },
        0x2a00003,
    );
    assert_eq!(paths(a), ["/tmp/a b.txt", "/tmp/c.txt"]);

    // A folder.
    script.lock().expect("lock").uris = vec!["file:///var/tmp".into()];
    let a = portal::run(
        &Ask::Folder {
            title: t::dir::dlg_upload_folder(),
            ok: t::dir::dlg_upload_ok(),
        },
        0,
    );
    assert_eq!(paths(a), ["/var/tmp"]);

    // Save as.
    script.lock().expect("lock").uris = vec!["file:///tmp/out.log".into()];
    let a = portal::run(
        &Ask::SaveAs {
            title: t::dir::dlg_upload_files(),
            name: "out.log".into(),
        },
        0,
    );
    assert_eq!(paths(a), ["/tmp/out.log"]);

    // Cancelled: an empty list, not an error.
    {
        let mut s = script.lock().expect("lock");
        s.code = 1;
        s.uris.clear();
    }
    let a = portal::run(
        &Ask::OpenFiles {
            title: t::dir::dlg_upload_files(),
        },
        0,
    );
    assert!(paths(a).is_empty());

    // The dialog ended some other way: an error.
    script.lock().expect("lock").code = 2;
    let a = portal::run(
        &Ask::OpenFiles {
            title: t::dir::dlg_upload_files(),
        },
        0,
    );
    assert!(matches!(a, Err(DialogError::System(_))));

    let s = script.lock().expect("lock");
    assert_eq!(s.seen.len(), 5);
    assert_eq!(s.seen[0].0, "OpenFile");
    assert_eq!(s.seen[0].1, "x11:2a00003");
    assert!(s.seen[0].2.iter().any(|k| k == "multiple"));
    assert_eq!(s.seen[1].1, "", "no parent without an X11 window");
    assert!(s.seen[1].2.iter().any(|k| k == "directory"));
    assert!(s.seen[1].2.iter().any(|k| k == "accept_label"));
    assert_eq!(s.seen[2].0, "SaveFile");
    assert!(s.seen[2].2.iter().any(|k| k == "current_name"));
}

#[test]
#[ignore = "needs a private D-Bus session (scripts/test-portal-linux.sh)"]
fn resume_follows_logind_prepare_for_sleep() {
    let count = std::sync::atomic::AtomicU32::new(0);
    linuxbus::block_on(async {
        let mock = zbus::connection::Builder::system()
            .name("org.freedesktop.login1")
            .build()
            .await
            .expect("stand-in on the bus");
        let conn = linuxbus::connect(Bus::System).await.expect("bus");
        let watch = tokio::time::timeout(
            Duration::from_secs(3),
            sysevents_linux::watch_sleep(&conn, || {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        );
        let emit = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            for going in [true, false] {
                mock.emit_signal(
                    None::<&str>,
                    "/org/freedesktop/login1",
                    "org.freedesktop.login1.Manager",
                    "PrepareForSleep",
                    &going,
                )
                .await
                .expect("signal");
            }
        };
        let (watched, ()) = futures_util::future::join(watch, emit).await;
        assert!(watched.is_err(), "the watcher runs until the bus ends");
    })
    .expect("runtime");
    assert_eq!(
        count.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "only the signal with false (back from sleep) counts"
    );
}

/// By hand against the real portal of the desktop: `TANGRAM_PORTAL_HAND=open|folder|save`, run with
/// `--ignored --nocapture`. Prints what the dialog returned.
#[test]
#[ignore = "opens a real dialog; by hand only"]
fn real_portal_by_hand() {
    let ask = match std::env::var("TANGRAM_PORTAL_HAND").as_deref() {
        Ok("folder") => Ask::Folder {
            title: t::dir::dlg_upload_folder(),
            ok: t::dir::dlg_upload_ok(),
        },
        Ok("save") => Ask::SaveAs {
            title: t::dir::dlg_upload_files(),
            name: "test.txt".into(),
        },
        _ => Ask::OpenFiles {
            title: t::dir::dlg_upload_files(),
        },
    };
    let started = std::time::Instant::now();
    let a = portal::run(&ask, 0);
    println!("RESULT after {:?}: {:?}", started.elapsed(), paths(a));
}
