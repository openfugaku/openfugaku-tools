use fujimod_catalog::ReferenceCatalog;

#[test]
fn x100vi_bulk_is_valid_in_bundled_and_filesystem_catalogs() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../catalog");
    for catalog in [
        ReferenceCatalog::bundled().unwrap(),
        ReferenceCatalog::load(root).unwrap(),
    ] {
        let selection = catalog.resolve_firmware("x100vi-131").unwrap();
        let bulk = selection.bulk.unwrap();
        bulk.validate().unwrap();
        assert!(bulk.probes.iter().all(|r| bulk.window.contains(*r)));
        assert!(
            bulk.scopes
                .iter()
                .flat_map(|s| &s.ranges)
                .all(|r| bulk.window.contains(r.range()))
        );
        let state = selection.state.unwrap();
        let dram = state.regions.iter().find(|r| r.name == "dram").unwrap();
        assert_eq!(
            (bulk.window.address, bulk.window.size),
            (dram.address, dram.size)
        );
    }
}

#[test]
fn xpp_diagnostic_queries_answer_zero_and_publish_the_located_buffer() {
    // X-T2 4.41, X-T20 2.11 and GFX 50R 3.11 answer the tag 0x133 query with
    // base 0. A physical X-Pro2 5.11 in service mode answered base 0 and
    // capacity 0x80020 too (research/xpro2/usb-service-entry.md); its buffer
    // is ported from the X-T20 by scripts/locators/xpp_bulk.py.
    let catalog = ReferenceCatalog::bundled().unwrap();
    for (id, located) in [
        ("xt2-441", 0x500_2000),
        ("xt20-211", 0x500_2000),
        ("gfx50r-311", 0x7cd_e000),
        ("xpro2-511", 0x4d4_1000),
    ] {
        let bulk = catalog.bulk(id).unwrap();
        bulk.validate().unwrap();
        let fujimod_catalog_bulk::BulkSource::DirectQuery {
            query_base,
            base,
            data_offset,
            capacities,
            ..
        } = &bulk.source
        else {
            panic!("{id}: not a direct query");
        };
        assert_eq!(
            (*query_base, *base, capacities.as_slice()),
            (0, located, &[0x80020][..]),
            "{id}"
        );
        assert_eq!(
            bulk.window.address,
            located + u64::from(*data_offset),
            "{id}"
        );
        assert!(bulk.probes.iter().all(|r| bulk.window.contains(*r)), "{id}");
    }
}
