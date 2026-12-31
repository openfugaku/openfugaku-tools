//! Names for instruction entries in a PC trace, read from a host-side JSON file.
//!
//! This is presentation of an output file, done after the trace is taken. It
//! never feeds back into board construction, scheduling or execution, so the
//! board layer stays program-independent.

use std::collections::BTreeMap;
use std::path::Path;

/// Exact address to name, loaded from the `symbols` object of a JSON file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbols {
    by_addr: BTreeMap<u64, String>,
}

impl Symbols {
    /// Load `{"symbols": {"<hex address>": {"name": "...", ...}}}` from `path`.
    ///
    /// A `None` path means the caller asked for no naming. An explicit path
    /// that cannot be read or parsed is an error: a typo must not silently
    /// produce an unnamed trace after a long run.
    pub fn from_path(path: Option<&Path>) -> Result<Option<Self>, String> {
        let Some(path) = path else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        let symbols = value
            .get("symbols")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| format!("{}: no symbols object", path.display()))?;
        let mut by_addr = BTreeMap::new();
        for (address, entry) in symbols {
            let address = u64::from_str_radix(
                address.trim_start_matches("0x").trim_start_matches("0X"),
                16,
            )
            .map_err(|error| format!("{}: symbol address {address:?}: {error}", path.display()))?;
            let name = entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("{}: symbol at {address:#x} has no name", path.display()))?;
            by_addr.insert(address, name.to_owned());
        }
        Ok(Some(Self { by_addr }))
    }

    /// The name declared at exactly `pc`, if any. Nearby symbols do not label
    /// an instruction: a PC trace names addresses, not ranges.
    pub fn exact(&self, pc: u64) -> Option<&str> {
        self.by_addr.get(&pc).map(String::as_str)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.by_addr.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.by_addr.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::Symbols;
    use std::path::PathBuf;

    fn fixture(name: &str, contents: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "fujimod-symbols-{}-{name}.json",
            std::process::id()
        ));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn exact_names_only_the_declared_addresses() {
        let path = fixture(
            "exact",
            r#"{"symbols": {"1000": {"name": "start", "size": 4}, "0x1004": {"name": "loop"}, "1008": {"name": "end"}}}"#,
        );
        let symbols = Symbols::from_path(Some(&path)).unwrap().unwrap();
        assert_eq!(symbols.len(), 3);
        assert_eq!(symbols.exact(0x1000), Some("start"));
        assert_eq!(symbols.exact(0x1004), Some("loop"));
        assert_eq!(symbols.exact(0x1008), Some("end"));
        assert_eq!(symbols.exact(0x1002), None);
        assert_eq!(symbols.exact(0x100c), None);
        assert_eq!(Symbols::from_path(None).unwrap(), None);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn uppercase_hex_keys_are_accepted() {
        let path = fixture("upper", r#"{"symbols": {"0XABCDEF": {"name": "halt"}}}"#);
        let symbols = Symbols::from_path(Some(&path)).unwrap().unwrap();
        assert_eq!(symbols.exact(0xabcdef), Some("halt"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn bad_files_fail_loud() {
        let missing = std::env::temp_dir().join(format!(
            "fujimod-symbols-{}-absent.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&missing);
        assert!(Symbols::from_path(Some(&missing)).is_err());
        let invalid = fixture("invalid", "not json");
        assert!(Symbols::from_path(Some(&invalid)).is_err());
        std::fs::remove_file(invalid).unwrap();
        let no_object = fixture("no_object", r#"{"names": {}}"#);
        assert!(Symbols::from_path(Some(&no_object)).is_err());
        std::fs::remove_file(no_object).unwrap();
        let no_name = fixture("no_name", r#"{"symbols": {"1000": {"size": 4}}}"#);
        assert!(Symbols::from_path(Some(&no_name)).is_err());
        std::fs::remove_file(no_name).unwrap();
        let bad_address = fixture("bad_address", r#"{"symbols": {"zz": {"name": "x"}}}"#);
        assert!(Symbols::from_path(Some(&bad_address)).is_err());
        std::fs::remove_file(bad_address).unwrap();
    }

    #[test]
    fn an_empty_symbols_object_nothing() {
        let path = fixture("empty", r#"{"symbols": {}}"#);
        let symbols = Symbols::from_path(Some(&path)).unwrap().unwrap();
        assert!(symbols.is_empty());
        assert_eq!(symbols.exact(0), None);
        std::fs::remove_file(path).unwrap();
    }
}
