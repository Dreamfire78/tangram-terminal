//! Measurement example (on the handle API): connect to the xrdp test server in WSL, wait for the desktop, move the mouse a bit,
//! save the received image as PNG and print measurements.
//!
//! ```text
//! powershell -ExecutionPolicy Bypass -File scripts\test-xrdp-wsl.ps1 -Action Start
//! cargo run -p tangram-rdp --example rdp_snapshot -- --out notes/rdp-shots/xrdp-tls.png
//! ```
//!
//! Options: `--out <png>`, `--size <w>x<h>`, `--remotefx on|off`, `--security nla|tls` (default tls: xrdp
//! has no NLA), `--scale <percent>`, `--moves <n>` (mouse moves over xeyes), `--trust-any` (skip the pin check).
//! Target is always 127.0.0.1 with port/user/password from `%TEMP%\tangram-xrdp-test` (or `TANGRAM_XRDP_TEST_DIR`);
//! port 3389 is refused (the Windows host's own desktop).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tangram_rdp::{
    ConnectOptions, DesktopSize, Fingerprint, InputEvent, KnownHosts, Password, RdpClient,
    RdpEvent, RdpSession, SecurityMode, SessionState, SharedFrame, TrustDecision,
};

/// Counts IronRDP's fast-path trace messages that name the bitmap path/codec. Only `ironrdp_session` records
/// are looked at: connection-sequence logs could contain the Client Info PDU (with the password).
struct CodecCounter(Mutex<BTreeMap<String, u64>>);

impl log::Log for CodecCounter {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.target().starts_with("ironrdp_session")
    }
    fn log(&self, r: &log::Record<'_>) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let msg = r.args().to_string();
        let key = if msg.contains("Surface bits") {
            // e.g. `Surface bits codec_id=RemoteFx`
            format!(
                "surface bits {}",
                msg.split("codec_id=").nth(1).unwrap_or("?")
            )
        } else if msg.contains("RDP6_BITMAP_STREAM") {
            "bitmap 32bpp RDP6 planar".to_owned()
        } else if msg.contains("RLE_BITMAP_STREAM") {
            "bitmap interleaved RLE".to_owned()
        } else if msg.contains("Uncompressed raw bitmap") {
            "bitmap raw".to_owned()
        } else if r.level() <= log::Level::Warn {
            format!("{}: {msg}", r.level())
        } else {
            return;
        };
        if let Ok(mut m) = self.0.lock() {
            *m.entry(key).or_default() += 1;
        }
    }
    fn flush(&self) {}
}

static COUNTER: CodecCounter = CodecCounter(Mutex::new(BTreeMap::new()));

struct Args {
    out: PathBuf,
    width: u16,
    height: u16,
    remotefx: bool,
    security: SecurityMode,
    scale: u32,
    moves: u32,
    trust_any: bool,
    resize: Option<(u16, u16)>,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        out: PathBuf::from("notes/rdp-shots/xrdp.png"),
        width: 1024,
        height: 768,
        remotefx: true,
        security: SecurityMode::NlaOrTls,
        scale: 100,
        moves: 60,
        trust_any: false,
        resize: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut v = || it.next().ok_or(format!("missing value for {k}"));
        match k.as_str() {
            "--out" => a.out = PathBuf::from(v()?),
            "--size" => {
                let s = v()?;
                let (w, h) = s.split_once('x').ok_or("size: <w>x<h>")?;
                a.width = w.parse().map_err(|_| "size width")?;
                a.height = h.parse().map_err(|_| "size height")?;
            }
            "--remotefx" => a.remotefx = v()? == "on",
            "--security" => {
                a.security = if v()? == "nla" {
                    SecurityMode::NlaOnly
                } else {
                    SecurityMode::NlaOrTls
                };
            }
            "--scale" => a.scale = v()?.parse().map_err(|_| "scale")?,
            "--moves" => a.moves = v()?.parse().map_err(|_| "moves")?,
            "--trust-any" => a.trust_any = true,
            "--resize" => {
                let s = v()?;
                let (w, h) = s.split_once('x').ok_or("resize: <w>x<h>")?;
                a.resize = Some((
                    w.parse().map_err(|_| "resize width")?,
                    h.parse().map_err(|_| "resize height")?,
                ));
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(a)
}

fn read_test_file(dir: &std::path::Path, name: &str) -> Result<String, String> {
    std::fs::read_to_string(dir.join(name))
        .map(|s| s.trim().to_owned())
        .map_err(|e| {
            format!(
                "{}: {e} (start scripts/test-xrdp-wsl.ps1 first)",
                dir.join(name).display()
            )
        })
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let _ = log::set_logger(&COUNTER);
    log::set_max_level(log::LevelFilter::Trace);

    let dir = std::env::var_os("TANGRAM_XRDP_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-xrdp-test"));
    let port: u16 = read_test_file(&dir, "port.txt")?
        .parse()
        .map_err(|_| "port.txt")?;
    if port == 3389 {
        return Err("port 3389 is refused: it is the RDP port of this Windows host".into());
    }
    let expected = Fingerprint::from_hex(&read_test_file(&dir, "cert-sha256.txt")?)
        .ok_or("cert-sha256.txt")?;
    // A throw-away pin file: the example decides by the expected fingerprint.
    let pins_dir = tangram_testutil::TestDir::new("rdp-snapshot");
    let pins = pins_dir.join("pins.toml");
    let mut opts = ConnectOptions::new(
        "127.0.0.1",
        read_test_file(&dir, "user.txt")?,
        Password::new(read_test_file(&dir, "password.txt")?),
        KnownHosts::new(&pins),
    );
    opts.port = port;
    opts.size = DesktopSize::new(args.width, args.height, args.scale);
    opts.keyboard_layout = 0x0407;
    opts.security = args.security;
    opts.client_name = "tangram-spike".into();
    opts.remotefx = args.remotefx;

    let client = RdpClient::new().map_err(|e| e.to_string())?;
    let waker: tangram_rdp::Waker = Arc::new(|| {});
    let frame = SharedFrame::new(waker.clone());
    let session = client.connect(opts, frame.clone(), waker);
    let result = drive(&session, &frame, &args, expected);
    session.disconnect();
    let end = Instant::now() + Duration::from_secs(3);
    while !session.is_finished() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    result
}

fn drive(
    session: &RdpSession,
    frame: &SharedFrame,
    args: &Args,
    expected: Fingerprint,
) -> Result<(), String> {
    // Connect, answering the certificate prompt by the expected fingerprint.
    let deadline = Instant::now() + Duration::from_secs(30);
    let info = loop {
        for ev in session.poll_events() {
            match ev {
                RdpEvent::State(SessionState::AwaitingTrust(p)) => {
                    println!("server certificate SHA-256: {}", p.fingerprint);
                    let ok = args.trust_any || p.fingerprint == expected;
                    println!(
                        "pin check: {}",
                        if ok { "match" } else { "MISMATCH - refused" }
                    );
                    session.answer_certificate(if ok {
                        TrustDecision::Once
                    } else {
                        TrustDecision::Reject
                    });
                }
                RdpEvent::State(SessionState::Disconnected(r)) => return Err(r.to_string()),
                _ => {}
            }
        }
        if let SessionState::Connected(info) = session.state() {
            break info;
        }
        if Instant::now() > deadline {
            return Err("not connected within 30 s".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    println!(
        "connected: protocol {}, desktop {}x{}, setup {} ms",
        info.protocol,
        info.width,
        info.height,
        info.setup_time.as_millis()
    );

    // Phase 1: the login + first desktop: wait until 2 s without graphics (max. 20 s).
    let t0 = Instant::now();
    let first = pump(session, Duration::from_secs(2), Duration::from_secs(20))?;
    let s1 = session.stats();
    println!(
        "initial desktop: {} updates, {} px, {} PDUs, {} KiB in, decode {} ms, first update after {} ms, quiet after {} ms",
        s1.graphics_updates,
        s1.updated_pixels,
        s1.pdus,
        s1.bytes_in / 1024,
        s1.decode_time.as_millis(),
        first.map_or(0, |d| d.as_millis()),
        t0.elapsed().as_millis()
    );

    // Optional: dynamic resize over Display Control (deactivation/reactivation on the server side).
    if let Some((w, h)) = args.resize {
        let t = Instant::now();
        session.resize(DesktopSize::new(w, h, args.scale));
        let _ = pump(session, Duration::from_secs(2), Duration::from_secs(15))?;
        let (iw, ih) = frame.lock().size();
        println!(
            "after resize: image {iw}x{ih} ({} ms incl. debounce and 2 s quiet)",
            t.elapsed().as_millis()
        );
    }

    // Phase 2: mouse moves over xeyes (pointer follows, eyes redraw): input path and update traffic.
    if args.moves > 0 {
        let t1 = Instant::now();
        for i in 0..args.moves {
            let x = 40 + (i * 7 % 400) as u16;
            let y = 40 + (i * 3 % 200) as u16;
            session.send_input(&[InputEvent::MouseMove { x, y }]);
            // ~60 moves/s like a moving hand.
            std::thread::sleep(Duration::from_millis(16));
        }
        let _ = pump(session, Duration::from_millis(500), Duration::from_secs(5))?;
        let s2 = session.stats();
        let secs = t1.elapsed().as_secs_f64();
        println!(
            "mouse phase ({:.1} s): {} updates, {} px, {} KiB in, decode {} ms ({:.1} % of one core)",
            secs,
            s2.graphics_updates - s1.graphics_updates,
            s2.updated_pixels - s1.updated_pixels,
            (s2.bytes_in - s1.bytes_in) / 1024,
            (s2.decode_time - s1.decode_time).as_millis(),
            (s2.decode_time - s1.decode_time).as_secs_f64() * 100.0 / secs
        );
    }

    save_png(frame, &args.out)?;
    println!("saved {}", args.out.display());
    if let Ok(m) = COUNTER.0.lock() {
        for (k, n) in m.iter() {
            println!("  {k}: {n}");
        }
    }
    Ok(())
}

/// Waits until `quiet` passes without graphics updates or `max` is over. Returns when the first update came.
fn pump(session: &RdpSession, quiet: Duration, max: Duration) -> Result<Option<Duration>, String> {
    let start = Instant::now();
    let mut last = Instant::now();
    let mut first = None;
    let mut updates = session.stats().graphics_updates;
    loop {
        for ev in session.poll_events() {
            match ev {
                RdpEvent::State(SessionState::Disconnected(r)) => {
                    return Err(format!("session ended: {r}"));
                }
                RdpEvent::Resized { width, height } => println!("(resized to {width}x{height})"),
                RdpEvent::ResizeSupport(s) => println!("(resize support: {s:?})"),
                RdpEvent::Warning(w) => println!("(warning: {w})"),
                _ => {}
            }
        }
        let now = session.stats().graphics_updates;
        if now != updates {
            updates = now;
            last = Instant::now();
            first.get_or_insert_with(|| start.elapsed());
        }
        if last.elapsed() >= quiet || start.elapsed() >= max {
            return Ok(first);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn save_png(frame: &SharedFrame, path: &std::path::Path) -> Result<(), String> {
    let s = frame.lock();
    let (w, h) = s.size();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    image::save_buffer(
        path,
        s.pixels(),
        u32::from(w),
        u32::from(h),
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|e| e.to_string())
}
