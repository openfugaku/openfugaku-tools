//! Opt-in native X-M5 1.30 guest validation of the experimental register
//! panel through the named host touch input. No production catalog modifications,
//! physical camera or firmware modifications. This ignored test needs an explicitly
//! provided stock update.
#![cfg(feature = "xp5-startup")]

use fujimod_catalog_resolution::ResolvedConfiguration;
use fujimod_emulator_boot::xp5::{Run, RunHost};
use fujimod_emulator_cpu::ExecutionPolicy;
use fujimod_emulator_session::{SceneChange, ScenePicture};
use std::{env, fs, path::PathBuf, time::Duration};

const TOUCH_NODE: &str = "0xff926000";
const SECOND: u64 = 1_000_000_000;

fn advance(host: &mut RunHost, until: u64) {
    while host.now() < until {
        assert!(
            host.step().expect("stock guest step"),
            "guest stopped at {} before {}",
            host.now(),
            until
        );
    }
}

fn word(host: &RunHost, address: u64) -> u32 {
    let mut b = [0; 4];
    host.session()
        .board
        .inspect_physical(address, &mut b)
        .expect("read guest RAM");
    u32::from_le_bytes(b)
}

fn contact(host: &RunHost) -> (u8, u16, u16) {
    let mut b = [0; 6];
    host.session()
        .board
        .inspect_physical(0x227daec, &mut b)
        .expect("read guest contact state");
    (
        b[0],
        u16::from_le_bytes([b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
    )
}

#[test]
#[ignore = "requires locally supplied stock X-M5 1.30 firmware"]
fn stock_xm5_consumes_native_register_touch_reports() {
    let firmware = PathBuf::from(
        env::var_os("FUJIMOD_XM5_TEST_UPDATE").expect("explicit stock X-M5 update path"),
    );
    let output =
        PathBuf::from(env::var_os("FUJIMOD_XM5_TEST_OUTPUT").expect("explicit test output path"));
    fs::create_dir(&output).expect("new test output directory");
    let manifest = output.join("touch-only-manifest.toml");
    let stock = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../catalog/firmware/xm5/1.30/xp5-boot/manifest.toml");
    let mut text = fs::read_to_string(stock).expect("stock manifest");
    text.push_str(
        "\n[[window_options]]\nbase = 0xff926000\n[window_options.set]\n\
         targets = [{address=0x20, part={kind=\"xm5-touch-panel\", interrupt=102}}]\n",
    );
    fs::write(&manifest, text).expect("test-only manifest");
    let config = ResolvedConfiguration::with_overlays(
        "xm5-130",
        &[
            "xm5-130-setup-start".to_owned(),
            "xm5-130-unicorn-execution".to_owned(),
        ],
    )
    .expect("stock configuration");
    fs::create_dir(output.join("run")).expect("new run directory");
    let mut run = Run::new(
        config,
        firmware,
        ExecutionPolicy::Interactive,
        output.join("run"),
    );
    run.manifest = Some(manifest);
    run.camera_settings = [
        ("language".into(), "en".into()),
        ("setup".into(), "done".into()),
    ]
    .into();
    run.settings = Some("mode_dial=P@3000".into());
    run.scene_start = vec![SceneChange::Picture(ScenePicture::Bars)];
    run.seconds = Some(Duration::from_secs(12));
    run.wall_seconds = Some(Duration::from_secs(900));
    let mut host = RunHost::open(run).expect("open stock guest");
    let start = host.now();
    advance(&mut host, start + 8 * SECOND);
    assert_eq!(word(&host, 0x227dab0), 0, "no synthetic IRQ or input yet");
    assert_eq!(
        word(&host, 0x227da9c),
        0,
        "no touch read errors at baseline"
    );

    let controls = host
        .session()
        .control_state()
        .expect("named panel controls");
    let control = controls
        .inputs
        .iter()
        .find(|input| input.id == "touchscreen")
        .expect("opt-in touchscreen control");
    assert_eq!(
        (
            control.kind.as_str(),
            control.supported,
            control.width,
            control.height
        ),
        ("touch", true, Some(720), Some(480))
    );
    assert!(
        host.session()
            .touch_input("touchscreen", "press", 720, 0)
            .is_err()
    );
    assert!(
        host.session()
            .touch_input("touchscreen", "press", 0, 480)
            .is_err()
    );
    assert!(
        host.session()
            .touch_input("not-a-touchscreen", "press", 0, 0)
            .is_err()
    );

    for (i, (phase, x, y, flag, bytes)) in [
        ("press", 125, 350, 0x80, [0x02, 0x52, 0, 0x81, 0, 0]),
        ("drag", 240, 200, 0x80, [0x81, 0xdf, 1, 0x17, 0, 0]),
        ("release", 240, 200, 0, [0x41, 0xdf, 1, 0x17, 0, 0]),
    ]
    .into_iter()
    .enumerate()
    {
        let now = host.now();
        let (node, script) = host
            .session()
            .touch_input("touchscreen", phase, x, y)
            .expect("named native panel input");
        assert_eq!(node, TOUCH_NODE);
        host.session_mut()
            .touch(&node, &script)
            .expect("dispatch named touch report");
        advance(&mut host, now + 3 * SECOND / 5);
        let reads = word(&host, 0x227dab0);
        let errors = word(&host, 0x227da9c);
        let decoded = contact(&host);
        let mut cached = [0; 12];
        host.session()
            .board
            .inspect_physical(0x227daa1, &mut cached)
            .expect("guest's cached report");
        println!(
            "phase={phase:?} reads={reads} errors={errors} decoded={decoded:?} cache={cached:02x?}"
        );
        assert_eq!(reads, i as u32 + 1, "one completed stock read per report");
        assert_eq!(errors, 0);
        assert_eq!(decoded, (flag, x, y));
        assert_eq!(cached[..6], bytes);
        assert_eq!(cached[6..], [0xff, 0xff, 0xf0, 0xff, 0, 0]);
    }
    // With no additional touch input, no additional report should be read.
    let now = host.now();
    advance(&mut host, now + SECOND / 2);
    assert_eq!(word(&host, 0x227dab0), 3);
    assert_eq!(word(&host, 0x227da9c), 0);
}
