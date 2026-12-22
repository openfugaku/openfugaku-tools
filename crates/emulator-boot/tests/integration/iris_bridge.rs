use fujimod_emulator_exr2_plan::{Plan, RefuseAdapters};

#[test]
fn the_x100t_iris_bridge_builds_with_its_declared_coarse_pulse() {
    let definition = fujimod_emulator_boot::prepare("x100t-111", &[])
        .unwrap()
        .to_json();
    let mut document = definition["devices"].clone();
    let nodes = document["nodes"].as_array_mut().unwrap();
    let kept = [
        "irq0",
        "irq1",
        "serial_gpio",
        "peripheral_12_pulseoutputs",
        "lens_bridge",
    ];
    nodes.retain(|node| kept.contains(&node["name"].as_str().unwrap_or_default()));
    let bridge = nodes
        .iter_mut()
        .find(|node| node["name"] == "lens_bridge")
        .unwrap();
    assert_eq!(bridge["model"]["options"]["coarse_pulse_units"], 1);
    // The bus that writes the bridge's registers is not part of this build.
    bridge["dependencies"] = serde_json::json!([]);
    fujimod_emulator_exr2_board::register_board_builder();
    fujimod_emulator_models::register();
    let built = Plan::parse(&serde_json::to_vec(&document).unwrap())
        .unwrap()
        .build(
            fujimod_emulator_exr2_resources::Resources::default(),
            0,
            &mut RefuseAdapters,
        )
        .unwrap();
    let iris = &built.graph.nodes[built.node_ids["lens_bridge"]].device;
    assert_eq!(iris.save()["position"], 0);
}
