//! A pause requested from another thread while the engine's thread closes the
//! engine must find either a live engine or none, never a closed one.
use crate::{Library, test_support};
use fujimod_emulator_cpu::{Cpu, Model};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

#[test]
fn a_pause_request_racing_an_engine_close_never_reaches_the_closed_engine() {
    for _ in 0..200 {
        let (identity, receive) = mpsc::channel();
        let (close, closing) = mpsc::channel::<()>();
        let engine = std::thread::spawn(move || {
            let cpu = test_support::library()
                .open(Model::CortexA7, 1 << 20)
                .unwrap();
            identity.send(cpu.identity()).unwrap();
            closing.recv().unwrap();
            drop(cpu);
        });
        let identity = receive.recv().unwrap();
        let racing = Arc::new(AtomicBool::new(true));
        let requests = {
            let racing = racing.clone();
            std::thread::spawn(move || {
                // Request pauses until the engine is gone; each is either
                // delivered to the live engine or refused as having none.
                while racing.load(Ordering::SeqCst) {
                    if Library::request_pause(identity).is_err() {
                        return;
                    }
                }
            })
        };
        close.send(()).unwrap();
        engine.join().unwrap();
        racing.store(false, Ordering::SeqCst);
        requests.join().unwrap();
        assert!(Library::request_pause(identity).is_err());
    }
}
