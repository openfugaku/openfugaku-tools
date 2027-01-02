//! Faults declared on an SD card's data transfers and the faults that occurred.
use serde::{Deserialize, Serialize};

/// Direction of a multi-block data transfer on the card's data lines.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[derive(tsify::Tsify)]
#[tsify(hashmap_as_object, missing_as_null)]
pub enum DataDirection {
    Read,
    Write,
}
/// How a declared transfer fails. The guest's own driver does the recovery.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[derive(tsify::Tsify)]
#[tsify(hashmap_as_object, missing_as_null)]
pub enum DataFaultKind {
    /// The host reports SDHCI data CRC error status at the failing sector.
    #[default]
    CrcError,
    /// The card answers the command and goes silent at the failing sector: no
    /// further data, no transfer complete and no error. The host stays busy
    /// until the driver resets its lines. Its data timeout counter is not
    /// modeled, so a driver that only waits for an interrupt waits on.
    NoAnswer,
    /// All the data moves, and then the transfer complete never comes, as in
    /// `no_answer`. `after_sectors` must be zero.
    LostCompletion,
}
/// An external failure of a transfer on the card's data lines. It never
/// selects a filesystem result: the host reports what its registers would
/// show, and the guest's own recovery runs.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[derive(tsify::Tsify)]
#[tsify(hashmap_as_object, missing_as_null)]
pub struct DataFault {
    /// Omitted, a data CRC error.
    #[serde(default)]
    pub kind: DataFaultKind,
    pub direction: DataDirection,
    /// Sector whose transfer fails; `None` selects each transfer's first sector.
    pub sector: Option<u32>,
    /// Sectors after `sector` that still transfer before the failure.
    pub after_sectors: u32,
    /// Matching multi-block transfers that fail, firmware retries included.
    pub occurrences: u32,
    /// Matching transfers that still complete before the first failure.
    #[serde(default)]
    pub after_transfers: u32,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[derive(tsify::Tsify)]
#[tsify(hashmap_as_object, missing_as_null)]
pub struct DataFaultEvent {
    #[serde(default)]
    pub kind: DataFaultKind,
    pub command: u8,
    pub sector: u32,
    pub transferred: usize,
}
