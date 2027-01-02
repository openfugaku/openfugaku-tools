//! X100T 1.11 resolves its calibrated ADC bands before the firmware loads
//! them, from the configuration image its body declares in NAND.
use fujimod_emulator_camera::{FirmwareChoice, Library, Request, open_unbooted};

#[test]
fn x100t_provisional_panel_reads_bands_from_the_declared_nand_image() {
    let Ok(library) = Library::from_env() else {
        eprintln!("skipped: set FUJIMOD_FIRMWARE_LIBRARY");
        return;
    };
    if library.source_record_path("x100t-111").is_none() {
        eprintln!("skipped: firmware library has no x100t-111 update");
        return;
    }
    let request = Request::new("x100t", FirmwareChoice::Named("x100t-111".into()));
    let mut opened = open_unbooted(&library, request).expect("open x100t unbooted");
    let selection = opened.resolved.reference.clone();
    let ticks = opened.camera.ticks_per_second;
    let session = opened.session_mut();
    assert!(
        session.controls.is_none(),
        "the EXR II board starts without a catalog panel"
    );
    fujimod_emulator_controls::connect_provisional(session, &selection, ticks)
        .expect("provisional panel from the declared NAND configuration");
    let state = session.control_state().expect("control state");
    let menu = state
        .inputs
        .iter()
        .find(|input| input.id == "menu_ok_button")
        .expect("menu_ok_button is on the provisional panel");
    assert!(
        menu.supported,
        "menu_ok_button must resolve its calibrated band from NAND: {:?}",
        menu.unavailable
    );
    let disp = state
        .inputs
        .iter()
        .find(|input| input.id == "disp_back_button")
        .expect("disp_back_button is on the provisional panel");
    assert!(
        disp.supported,
        "disp_back_button must resolve its calibrated band from NAND: {:?}",
        disp.unavailable
    );
}
