//! A controller that closes its client has said goodbye when `close` returns,
//! so the owner releases it even if the program exits at once.
#![cfg(feature = "relay")]
use fujimod_usb_proxy::{Client, Message, protocol::VERSION};
use fujimod_webrtc::{HostEvent, LoopbackRoom};
use std::time::{Duration, Instant};

#[test]
fn a_closed_client_has_said_goodbye_when_close_returns() {
    let room = LoopbackRoom::start("http://127.0.0.1:1420").unwrap();
    let link = room.link().to_owned();
    let controller = std::thread::spawn(move || {
        futures_lite::future::block_on(async {
            let mut client = Client::connect(&link, "").await.unwrap();
            let started = Instant::now();
            client.close().await;
            (started.elapsed(), client)
        })
    });
    let goodbye = futures_lite::future::block_on(async {
        let HostEvent::Controller(_, mut owner) = room.room().next_event().await.unwrap() else {
            panic!("controller expected");
        };
        let hello = Message::decode(&owner.receive().await.unwrap()).unwrap();
        assert!(matches!(hello, Message::Hello { .. }), "{hello:?}");
        let ready = Message::Ready {
            version: VERSION,
            id: "goodbye-test".into(),
        };
        owner.send(ready.encode().unwrap()).await.unwrap();
        Message::decode(&owner.receive().await.unwrap()).unwrap()
    });
    assert!(
        matches!(&goodbye, Message::Goodbye { reason } if reason == "done"),
        "{goodbye:?}"
    );
    // `close` returned once the I/O thread had the goodbye acknowledged and
    // exited, not at its one-second limit.
    let (closing, client) = controller.join().unwrap();
    assert!(closing < Duration::from_millis(900), "{closing:?}");
    drop(client);
}
