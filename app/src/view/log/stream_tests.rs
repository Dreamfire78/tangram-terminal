#![allow(clippy::unwrap_used)]

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;

fn rules() -> RuleSet {
    RuleSet::new(&[])
}

fn texts(lines: &[NewLine]) -> Vec<(String, Option<Channel>, u64)> {
    lines
        .iter()
        .map(|l| (l.text.to_string(), l.channel, l.start))
        .collect()
}

fn s(t: &str, c: Channel, i: u64) -> (String, Option<Channel>, u64) {
    (t.to_owned(), Some(c), i)
}

#[test]
fn channels_are_split_on_their_own() {
    let r = rules();
    let mut sp = Splitter::new();
    let mut out = Vec::new();
    sp.push(Channel::Out, b"a1 ", &r, &mut out);
    // A line of standard error between the pieces of one of standard output.
    sp.push(Channel::Err, b"e1\r\n", &r, &mut out);
    sp.push(Channel::Out, b"a2\nb\n", &r, &mut out);
    assert_eq!(
        texts(&out),
        vec![
            s("e1", Channel::Err, 0),
            s("a1 a2", Channel::Out, 1),
            s("b", Channel::Out, 2)
        ]
    );
    assert!(!sp.has_partial());
    sp.push(Channel::Out, b"prompt> ", &r, &mut out);
    assert!(sp.has_partial());
    out.clear();
    sp.flush(&r, &mut out);
    assert_eq!(texts(&out), vec![s("prompt> ", Channel::Out, 3)]);
}

#[test]
fn lines_are_decoded_one_by_one() {
    let r = rules();
    let mut sp = Splitter::new();
    let mut out = Vec::new();
    // UTF-8, then Windows-1252 ("Größe"), then binary garbage.
    sp.push(Channel::Out, "Grüße\n".as_bytes(), &r, &mut out);
    sp.push(Channel::Out, b"Gr\xf6\xdfe\n", &r, &mut out);
    sp.push(Channel::Out, b"\xff\xfe\x00\x01\n", &r, &mut out);
    assert_eq!(&*out[0].text, "Grüße");
    assert_eq!(&*out[1].text, "Größe");
    assert!(out[2].text.contains('\u{FFFD}'));
}

#[test]
fn long_lines_come_in_pieces_without_splitting_characters() {
    let r = rules();
    let mut sp = Splitter::new();
    let mut out = Vec::new();
    // "ä" (2 bytes) so that the cut at MAX_LINE_BYTES falls inside one.
    let long = "x".to_owned() + &"ä".repeat(model::MAX_LINE_BYTES);
    sp.push(Channel::Out, long.as_bytes(), &r, &mut out);
    assert!(!out.is_empty());
    for l in &out {
        assert!(!l.text.contains('\u{FFFD}'), "a character was cut");
        assert!(l.text.len() <= model::MAX_LINE_BYTES);
    }
    sp.flush(&r, &mut out);
    let joined: String = out.iter().map(|l| l.text.to_string()).collect();
    assert_eq!(joined, long);
}

fn no_wake() -> Waker {
    Arc::new(|| {})
}

fn line(i: u64) -> NewLine {
    model::stream_line(&format!("line {i}"), i, Channel::Out, &rules())
}

#[test]
fn a_full_feed_drops_the_oldest_lines_and_counts_them() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let w = wakes.clone();
    let feed = Feed::with_limits(
        Arc::new(rules()),
        Arc::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
        }),
        3,
        usize::MAX,
    );
    feed.push((0..5).map(line).collect());
    feed.finish(StreamEnd::Exit(3));
    feed.finish(StreamEnd::Lost);
    let t = feed.take();
    assert_eq!(t.skipped, 2);
    assert_eq!(
        t.lines.iter().map(|l| l.start).collect::<Vec<_>>(),
        vec![2, 3, 4]
    );
    assert_eq!(t.end, Some(StreamEnd::Exit(3)), "the first end counts");
    assert!(wakes.load(Ordering::Relaxed) >= 2);
    let t = feed.take();
    assert!(t.lines.is_empty() && t.skipped == 0 && t.end.is_none());

    // The byte limit: one line always stays.
    let feed = Feed::with_limits(Arc::new(rules()), no_wake(), 100, 8);
    feed.push((0..3).map(line).collect());
    let t = feed.take();
    assert_eq!((t.lines.len(), t.skipped), (1, 2));
}

/// A local connection fed from pieces; records what was written.
struct Fake {
    input: VecDeque<io::Result<Vec<u8>>>,
    written: Arc<Mutex<Vec<u8>>>,
    dropped: Arc<AtomicBool>,
}

impl StreamConn for Fake {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.input.pop_front() {
            Some(Ok(p)) => {
                buf[..p.len()].copy_from_slice(&p);
                Ok(p.len())
            }
            Some(Err(e)) => Err(e),
            None => Err(io::ErrorKind::WouldBlock.into()),
        }
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.written.lock().unwrap().extend_from_slice(data);
        Ok(())
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

fn fake(pieces: Vec<io::Result<Vec<u8>>>) -> (Box<Fake>, Arc<Mutex<Vec<u8>>>, Arc<AtomicBool>) {
    let written = Arc::new(Mutex::new(Vec::new()));
    let dropped = Arc::new(AtomicBool::new(false));
    (
        Box::new(Fake {
            input: pieces.into(),
            written: written.clone(),
            dropped: dropped.clone(),
        }),
        written,
        dropped,
    )
}

fn data(c: Channel, b: &[u8]) -> Vec<u8> {
    Frame::Data {
        channel: c,
        bytes: b.to_vec(),
    }
    .to_bytes()
}

#[test]
fn a_local_stream_is_read_to_its_end_and_acknowledged() {
    let mut all = data(Channel::Out, b"a\nb");
    all.extend(data(Channel::Err, b"oops\n"));
    all.extend(Frame::End(StreamEnd::Exit(3)).to_bytes());
    // Frames cut anywhere.
    let (a, b) = all.split_at(5);
    let (conn, written, dropped) = fake(vec![Ok(a.to_vec()), Ok(b.to_vec())]);
    let feed = Feed::new(Arc::new(rules()), no_wake());
    read_local(conn, feed.clone());
    let t = feed.take();
    assert_eq!(
        texts(&t.lines),
        vec![
            s("a", Channel::Out, 0),
            s("oops", Channel::Err, 1),
            s("b", Channel::Out, 2)
        ]
    );
    assert_eq!(t.end, Some(StreamEnd::Exit(3)));
    assert_eq!(*written.lock().unwrap(), Frame::Ack.to_bytes());
    assert!(dropped.load(Ordering::Acquire));
}

#[test]
fn a_local_stream_that_breaks_off_is_lost() {
    let (conn, _, _) = fake(vec![Ok(data(Channel::Out, b"x\n")), Ok(Vec::new())]);
    let feed = Feed::new(Arc::new(rules()), no_wake());
    read_local(conn, feed.clone());
    let t = feed.take();
    assert_eq!(t.lines.len(), 1);
    assert_eq!(t.end, Some(StreamEnd::Lost));

    // A bad frame too.
    let (conn, _, _) = fake(vec![Ok(vec![0, 0, 0, 0, 1])]);
    let feed = Feed::new(Arc::new(rules()), no_wake());
    read_local(conn, feed.clone());
    assert_eq!(feed.take().end, Some(StreamEnd::Lost));
}

#[test]
fn closing_drops_the_local_connection() {
    // Silent connection: only ticks.
    let (conn, written, dropped) = fake(Vec::new());
    let feed = Feed::new(Arc::new(rules()), no_wake());
    let f = feed.clone();
    let t = std::thread::spawn(move || read_local(conn, f));
    std::thread::sleep(Duration::from_millis(20));
    assert!(!dropped.load(Ordering::Acquire));
    feed.close();
    t.join().unwrap();
    assert!(dropped.load(Ordering::Acquire));
    assert!(written.lock().unwrap().is_empty());
    assert!(feed.take().end.is_none(), "closed, not ended");
}
