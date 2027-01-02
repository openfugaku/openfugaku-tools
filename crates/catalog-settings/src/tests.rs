use super::*;

#[test]
fn profile_field_sources_round_trip_through_catalog_json() {
    for source in [
        ProfileFieldSource::Fill { value: 255 },
        ProfileFieldSource::BankCopy { offset: 0x9742 },
        ProfileFieldSource::BankBits {
            offset: 0x56df,
            mask: 31,
        },
        ProfileFieldSource::BankMap {
            offset: 0x218,
            mask: 0x60,
            values: vec![BankByteValue {
                input: 1,
                output: 0,
            }],
            otherwise: 0x20,
            otherwise_high: Some(0),
        },
    ] {
        let json = serde_json::to_string(&source).unwrap();
        assert_eq!(
            serde_json::from_str::<ProfileFieldSource>(&json).unwrap(),
            source
        );
    }
}

/// A sealed settings record built from the stock defaults carries no file name prefix
/// unless the layout derives it from the configuration store, as the stock defaults
/// builder does (X-M5 1.30: builder 0x15ac59c, store +0xbee and +0xbf2). Without these
/// fields the picture path is built with an empty prefix and the card refuses it.
#[test]
fn xm5_130_derives_both_file_name_prefixes_from_the_configuration() {
    let layout: FirmwareSettings = serde_json::from_str(include_str!(
        "../../../catalog/firmware/xm5/1.30/settings.generated.json"
    ))
    .unwrap();
    let profile = layout.profile.as_ref().unwrap();
    let record = &profile.records["settings"];
    let record_bytes = record.bytes;
    let prefix = |bank_offset: u64| {
        let found: Vec<_> = profile
            .derived_fields
            .iter()
            .filter(|field| {
                matches!(&field.source, ProfileFieldSource::BankCopy { offset } if *offset == bank_offset)
            })
            .collect();
        assert_eq!(
            found.len(),
            1,
            "one field copies bank offset {bank_offset:#x}"
        );
        found[0]
    };
    // The file name prefix is configuration keys 0x14b..0x14e, the Adobe RGB one 0x153..0x156.
    for (bank_offset, record_offset) in [(0x14b, 0xcee), (0x153, 0xcea)] {
        let field = prefix(bank_offset);
        assert_eq!(field.store, "settings");
        assert_eq!(field.bytes, 4);
        assert_eq!(field.offset, record_offset);
        assert!(field.offset + field.bytes <= record_bytes);
    }
}

/// AUTO POWER OFF is the byte after the language in the main record: the stock settings
/// getters read the live copy at +0x30e and +0x30f (X-T5 4.31 and 4.32: 0x12adc84 and
/// 0x12add34). The record holds that copy from its byte 8 on, after 260 bytes of its
/// own. The stock name table lists OFF as value 5.
#[test]
fn auto_power_off_follows_the_language_in_the_main_record() {
    for json in [
        include_str!("../../../catalog/firmware/xt5/4.31/settings.generated.json"),
        include_str!("../../../catalog/firmware/xt5/4.32/settings.generated.json"),
    ] {
        let layout: FirmwareSettings = serde_json::from_str(json).unwrap();
        layout.validate().unwrap();
        let record = &layout.profile.as_ref().unwrap().records["main"];
        let setting = &layout.settings["auto_power_off"];
        assert_eq!(setting.store, "main", "{}", layout.firmware_id);
        assert_eq!(setting.offset, record.defaults_offset + 0x30f - 8);
        assert_eq!(setting.offset, layout.settings["language"].offset + 1);
        assert_eq!(setting.values["off"], [5]);
        assert_eq!(setting.mask, None);
    }
}
