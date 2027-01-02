//! X100T 1.11 USB cable attach and detach through the declared controller.
use crate::support::state;
use fujimod_catalog_configuration::RunCpuBackend;
use fujimod_emulator_boot as boot;
use fujimod_emulator_camera::{
    BootCache, ExecutionPolicy, FirmwareChoice, Library, Opened, Request, Stage, open,
};
use std::time::Instant;

fn open_x100t() -> Option<Opened> {
    let Ok(library) = Library::from_env() else {
        eprintln!("skipped: set FUJIMOD_FIRMWARE_LIBRARY");
        return None;
    };
    if library.source_record_path("x100t-111").is_none() {
        eprintln!("skipped: firmware library has no x100t-111 update");
        return None;
    }
    let request = Request {
        cache: BootCache::Bypass,
        policy: ExecutionPolicy::Exact,
        cpu_backend: Some(RunCpuBackend::Unicorn),
        ..Request::new("x100t", FirmwareChoice::Named("x100t-111".into()))
    };
    let start = Instant::now();
    let opened = open(&library, &state(), request).expect("open x100t");
    eprintln!(
        "x100t opened in {:?}, stage {:?}",
        start.elapsed(),
        opened.stage
    );
    Some(opened)
}

fn run(opened: &mut Opened, milliseconds: u64) {
    let (quantum, rate) = (opened.camera.quantum, opened.camera.ticks_per_second);
    let session = opened.session_mut();
    let end = session.board.now() + milliseconds * rate / 1000;
    while session.board.now() < end && !session.powered_off() {
        let until = end.min(session.board.now() + rate / 20);
        session
            .run_window(20_000_000_000, quantum, None, Some(until))
            .unwrap_or_else(|error| panic!("x100t run: {error}"));
    }
}

fn usb_register(opened: &Opened, offset: usize) -> u64 {
    opened.session().usb_status("usb").unwrap()["endpoint"]["registers"][offset / 4]
        .as_u64()
        .unwrap()
}

#[test]
fn x100t_usb_cable_attach_detach_returns_to_rec() {
    let Some(mut opened) = open_x100t() else {
        return;
    };
    assert_eq!(opened.stage, Stage::Rec);
    eprintln!(
        "at REC: now {} usb 0x90={:#x}",
        opened.session().board.now(),
        usb_register(&opened, 0x90)
    );
    opened.camera.usb_cable(true).expect("attach cable");
    run(&mut opened, 6_000);
    let attached = usb_register(&opened, 0x90);
    let status = boot::status(opened.session()).unwrap();
    eprintln!(
        "after attach: now {} usb 0x90={attached:#x} ui={} system={} status={}",
        opened.session().board.now(),
        status.ui_mode,
        status.system_mode,
        status.status
    );
    assert_eq!(attached & 6, 6, "controller did not enable on attach");
    opened.camera.usb_cable(false).expect("detach cable");
    run(&mut opened, 8_000);
    let detached = usb_register(&opened, 0x90);
    let status = boot::status(opened.session()).unwrap();
    eprintln!(
        "after detach: now {} usb 0x90={detached:#x} ui={} system={} status={}",
        opened.session().board.now(),
        status.ui_mode,
        status.system_mode,
        status.status
    );
    assert_eq!(detached & 6, 0, "controller did not shut down on detach");
    assert_eq!(status.ui_mode, 3, "UI did not return to REC");
    assert_eq!(
        status.system_mode, 1,
        "system mode did not return to shooting"
    );
    opened.camera.usb_cable(true).expect("reattach cable");
    run(&mut opened, 6_000);
    let reattached = usb_register(&opened, 0x90);
    eprintln!(
        "after reattach: now {} usb 0x90={reattached:#x}",
        opened.session().board.now()
    );
    assert_eq!(
        reattached & 6,
        6,
        "controller did not re-enable on reattach"
    );
}
