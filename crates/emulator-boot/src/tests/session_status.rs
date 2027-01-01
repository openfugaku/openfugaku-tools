//! Boot status of synthetic sessions. No camera files needed.
use super::*;
use fujimod_emulator_devices::{Cx, Device, capability::ScanoutSource};
use fujimod_framebuffer::frame::{Frame, State};

/// A display controller that presents one configured graphics window.
struct Display;

impl ScanoutSource for Display {
    fn metadata(&self) -> Value {
        json!({"instances": [{"instance": 0, "graphics": [{"channels": [
            {"enabled": true, "configured": true, "width": 640, "height": 480}
        ]}]}]})
    }
    fn frame(
        &self,
        _: usize,
        _: bool,
        _: &mut dyn FnMut(u64, usize) -> Result<Vec<u8>, String>,
        _: bool,
    ) -> Result<Option<Frame>, String> {
        Ok(Some(Frame {
            raw: Vec::new(),
            rgb: Some(vec![0; 3]),
            png: None,
            state: State::None,
            width: 1,
            height: 1,
        }))
    }
    fn main_frame(
        &self,
        _: usize,
        _: bool,
        _: &mut dyn FnMut(u64, usize) -> Result<Vec<u8>, String>,
        _: bool,
    ) -> Result<Option<Frame>, String> {
        Ok(None)
    }
}

impl Device for Display {
    fn name(&self) -> &'static str {
        "display"
    }
    fn read(&mut self, _: &mut Cx<'_>, _: u64, _: u8) -> u64 {
        0
    }
    fn write(&mut self, _: &mut Cx<'_>, _: u64, _: u8, _: u64) {}
    fn save(&self) -> Value {
        json!({})
    }
    fn scanout_source(&self) -> Option<&(dyn ScanoutSource + 'static)> {
        Some(self)
    }
}

/// A session of `configuration` whose RAM holds the words `at_rec`'s firmware has at REC.
fn session(configuration: &str, at_rec: &Observation) -> Session {
    const RAM: (u64, usize) = (0xc0_0000, 0x20_0000);
    let graph: factory::Graph = serde_json::from_value(json!({
        "processors":[{"model":"cortex-r5f","registers":[],"released":true,"mprofile":null,"rprofile":{"cp14_identity":21930,"tcm":{"btcm":{"bytes":4096,"reset":1879048193},"atcm":{"bytes":8192,"reset":4294934529u32}}}}],
        "ram":[{"base":RAM.0,"size":RAM.1}],
        "dma_mappings":[{"address":RAM.0,"physical":RAM.0,"size":RAM.1,"permissions":3}],
        "mappings":[{"core":0,"address":RAM.0,"physical":RAM.0,"size":RAM.1,"permissions":7}],
        "peripherals":[],"decoders":[],"instructions_per_tick":[24,1]
    }))
    .unwrap();
    let mut bus = Bus::new(Mode::Strict);
    let display = bus
        .register_windows(
            vec![fujimod_emulator_devices::graph::Mapping {
                base: 0x1000,
                size: 0x1000,
            }],
            Box::new(Display),
        )
        .unwrap();
    let board = graph
        .build(
            factory::Options::new(fujimod_catalog_configuration::RunEngine::Unicorn),
            bus,
            None,
        )
        .unwrap();
    board.write_physical(RAM.0, &vec![0; RAM.1]).unwrap();
    for (address, word) in [
        (at_rec.ui_mode, at_rec.rec_mode),
        (at_rec.system_mode, 1),
        (at_rec.readiness.override_address, 1),
    ] {
        board.write_physical(address, &word.to_le_bytes()).unwrap();
    }
    Session {
        definition: json!({"configuration_id": configuration, "overlays": []}),
        board,
        controls: None,
        contact_driver: None,
        initial_positions: Default::default(),
        resources: Default::default(),
        nodes: BTreeMap::from([("scanout".into(), display)]),
        contacts: BTreeMap::new(),
        power_cycle: None,
        window_action: None,
        recording_frames: Default::default(),
    }
}

fn kept(session: &Session) -> Option<Arc<Observation>> {
    let key = observation_key(session);
    OBSERVATIONS.lock().unwrap().get(&key).cloned()
}

#[test]
fn each_configuration_is_observed_by_its_own_facts() {
    let x70 = prepare("x70-110-rec", &[]).unwrap().observation;
    // The X70's REC words sit at other addresses than the X-E2S firmware's.
    let sessions = [session("x70-110-rec", &x70), session("xe2s-111", &x70)];
    for _ in 0..2 {
        assert_eq!(status(&sessions[0]).unwrap().status, "rec");
        assert_eq!(status(&sessions[1]).unwrap().status, "running");
    }
    // The kept facts say where to look; the words are read each time.
    sessions[0]
        .board
        .write_physical(x70.ui_mode, &(x70.rec_mode + 1).to_le_bytes())
        .unwrap();
    assert_eq!(status(&sessions[0]).unwrap().status, "running");
}

#[test]
fn kept_facts_answer_without_resolving_the_configuration_again() {
    let x70 = prepare("x70-110-rec", &[]).unwrap().observation;
    let resolvable = session("x70-110-rec", &x70);
    status(&resolvable).unwrap();
    let facts = kept(&resolvable).expect("the first use keeps the facts");

    // The catalog has no such configuration, so resolving it fails.
    let session = session("kept-facts-test", &x70);
    for _ in 0..2 {
        assert!(status(&session).is_err());
        assert!(screenshot(&session).is_err());
        assert!(scanout_node(&session).is_err());
        assert!(kept(&session).is_none(), "a failure is not kept");
    }

    OBSERVATIONS
        .lock()
        .unwrap()
        .insert(observation_key(&session), facts);
    assert_eq!(status(&session).unwrap().status, "rec");
    assert!(screenshot(&session).unwrap().starts_with(b"\x89PNG"));
    assert_eq!(scanout_node(&session).unwrap(), "scanout");
}
