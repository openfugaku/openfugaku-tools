use fujimod_catalog::ReferenceCatalog;

#[test]
fn located_bulk_profiles_validate_with_or_without_a_firmware_record() {
    let catalog = ReferenceCatalog::bundled().unwrap();
    for (id, product, internal) in [
        ("xe4-201", "X-E4", "1.43"),
        ("xt30ii-204", "X-T30 II", "1.46"),
        ("gfx100rf-113", "GFX100RF", "1.57"),
    ] {
        let profile = catalog.bulk(id).unwrap();
        profile.validate().unwrap();
        assert_eq!(
            (&*profile.product, &*profile.internal_version),
            (product, internal)
        );
        assert!(catalog.bulk_profiles().any(|item| item.firmware_id == id));
    }

    let xe4 = catalog
        .resolve_firmware("xe4-201")
        .expect("the registered X-E4 firmware and body should resolve");
    assert_eq!(xe4.firmware.id, "xe4-201");
    assert_eq!(xe4.body.id, "xe4");
    assert_eq!(xe4.soc.id, "xp4");
    assert!(xe4.execution.is_none());
    assert!(catalog.execution("xe4-201").is_none());

    // The X-T30 II body record describes its board and its storage slot; its
    // firmware record resolves on it without an execution profile.
    assert!(
        catalog
            .body("xt30ii")
            .is_some_and(|body| body.hardware.is_some() && !body.storage_slots.is_empty())
    );
    let xt30ii = catalog
        .resolve_firmware("xt30ii-204")
        .expect("the registered X-T30 II firmware and body should resolve");
    assert_eq!(xt30ii.body.id, "xt30ii");
    assert_eq!(xt30ii.soc.id, "xp4");
    assert!(xt30ii.execution.is_none());
    // The GFX100RF body is registered with firmware 1.12; 1.13 has only its bulk profile.
    assert!(catalog.body("gfx100rf").is_some());
    assert!(catalog.firmware("gfx100rf-112").is_some());
    assert!(catalog.firmware("gfx100rf-113").is_none());
    assert!(catalog.execution("gfx100rf-113").is_none());
    assert!(catalog.resolve_firmware("gfx100rf-113").is_err());

    assert!(catalog.bulk("unreported-100").is_none());
}
