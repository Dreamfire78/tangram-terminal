//! What the server sends after the key exchange, end to end against [`super::test_server`]: the desktop size it
//! sets (connection and reactivation) and frames without encryption. Every failure ends only this session.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::borrow::Cow;

use ironrdp_pdu::mcs::{McsMessage, SendDataIndication};
use ironrdp_pdu::x224::X224;

use super::test_server::{Run, Server};
use crate::DisconnectReason;

/// A server fast-path output PDU without encryption (header 0x00): one Synchronize update (code 3, size 0).
const PLAIN_FAST_PATH: [u8; 5] = [0x00, 0x05, 0x03, 0x00, 0x00];

#[test]
fn normal_session_connects_with_the_servers_size() {
    let (run, listener) = Run::start("ok");
    let mut server = run.accept(listener);
    server.send_plain_license();
    server.activate(1280, 800);
    assert_eq!(run.wait_connected(), (1280, 800));
    run.session.disconnect();
    assert_eq!(run.wait_finished(), DisconnectReason::UserRequested);
    server.drain();
}

#[test]
fn oversized_desktop_ends_the_connection() {
    // 65535 × 65535 would be 17 GB per image (a failed allocation aborts the program); one side too large
    // is enough.
    for (w, h) in [(65535, 65535), (8193, 600), (800, 8193), (0, 600)] {
        let (run, listener) = Run::start("huge");
        let mut server = run.accept(listener);
        server.send_plain_license();
        server.activate(w, h);
        assert_eq!(
            run.wait_finished(),
            DisconnectReason::DesktopTooLarge {
                width: w,
                height: h
            },
            "{w} x {h}"
        );
        server.drain();
    }
}

#[test]
fn oversized_desktop_on_reactivation_ends_the_session() {
    let (run, listener) = Run::start("reactivate");
    let mut server = run.accept(listener);
    server.send_plain_license();
    server.activate(800, 600);
    assert_eq!(run.wait_connected(), (800, 600));
    // Deactivation-Reactivation (1.3.1.3) with a size beyond the limit.
    server.deactivate_all();
    server.activate(65535, 65535);
    assert_eq!(
        run.wait_finished(),
        DisconnectReason::DesktopTooLarge {
            width: 65535,
            height: 65535
        }
    );
    server.drain();
}

#[test]
fn unencrypted_demand_active_after_the_key_exchange_is_refused() {
    let (run, listener) = Run::start("plain-demand");
    let mut server = run.accept(listener);
    // The licensing PDU may be unencrypted (accepted), the Demand Active may not.
    server.send_plain_license();
    let demand = Server::demand_active(1024, 768);
    let X224(msg) = ironrdp_core::decode::<X224<McsMessage<'_>>>(&demand).unwrap();
    let McsMessage::SendDataRequest(r) = msg else {
        panic!("not send data")
    };
    // A Basic Security Header without SEC_ENCRYPT in front of the Share Control PDU.
    let user_data = [vec![0, 0, 0, 0], r.user_data.into_owned()].concat();
    let plain =
        ironrdp_core::encode_vec(&X224(McsMessage::SendDataIndication(SendDataIndication {
            initiator_id: r.initiator_id,
            channel_id: r.channel_id,
            user_data: Cow::Owned(user_data),
        })))
        .unwrap();
    server.send_plain(&plain);
    assert_eq!(run.wait_finished(), DisconnectReason::IntegrityFailed);
    server.drain();
}

#[test]
fn unencrypted_frames_in_the_session_are_refused() {
    // Fast path (e.g. a forged bitmap update) and a licensing PDU after the connection sequence.
    for case in ["fast-path", "license"] {
        let (run, listener) = Run::start(case);
        let mut server = run.accept(listener);
        server.send_plain_license();
        server.activate(800, 600);
        assert_eq!(run.wait_connected(), (800, 600));
        if case == "fast-path" {
            server.send_plain(&PLAIN_FAST_PATH);
        } else {
            server.send_plain_license();
        }
        assert_eq!(
            run.wait_finished(),
            DisconnectReason::IntegrityFailed,
            "{case}"
        );
        server.drain();
    }
}
