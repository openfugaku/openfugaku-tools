//! Host FAT access to the very medium owned by the native SD controller.
use super::Session;
use fujimod_emulator_devices::capability::{CardSlot, GpioInputs};
use fujimod_emulator_devices::parts::sd_card::Card;
use fujimod_emulator_devices::parts::sd_card::faults::{DataFault, DataFaultEvent};
use fujimod_emulator_storage::fat;

/// SD card contacts and host controller state.
#[derive(Clone, Debug, PartialEq, serde::Serialize, tsify::Tsify)]
#[tsify(hashmap_as_object, missing_as_null)]
pub struct CardState {
    pub supported: bool,
    pub present: bool,
    pub protected: bool,
    pub busy: bool,
    pub revision: Option<u64>,
    pub capacity_bytes: u64,
    pub data_faults: Vec<DataFault>,
    pub fault_history: Vec<DataFaultEvent>,
}
impl CardState {
    /// A session without an SD card.
    pub fn unsupported() -> Self {
        Self {
            supported: false,
            present: false,
            protected: false,
            busy: false,
            revision: None,
            capacity_bytes: 0,
            data_faults: vec![],
            fault_history: vec![],
        }
    }
}
/// Card state with the FAT tree of one revision.
#[derive(Clone, Debug, serde::Serialize, tsify::Tsify)]
#[tsify(hashmap_as_object, missing_as_null)]
pub struct CardTree {
    #[serde(flatten)]
    pub state: CardState,
    pub entries: Vec<fat::CardEntry>,
}

/// Prepare a replacement medium before changing the host controller.
pub fn merge_files(medium: Card, files: &[(String, Vec<u8>)]) -> Result<Card, String> {
    if files.is_empty() {
        Ok(medium)
    } else {
        fat::merge(&medium, files)
    }
}

/// Whether the medium's root folder holds a file of this name. An unformatted
/// card holds none.
pub fn holds_root_file(medium: &Card, name: &str) -> bool {
    fat::Reader::new(medium)
        .and_then(|reader| reader.tree())
        .is_ok_and(|root| {
            root.iter()
                .any(|entry| entry.name.eq_ignore_ascii_case(name))
        })
}

impl Session {
    pub fn card_state(&self, name: &str) -> Result<CardState, String> {
        let contacts = self.contacts.get(name).ok_or("no SD host with that name")?;
        self.board
            .inspect_capability::<dyn CardSlot, _>(self.node(name)?, |host| {
                Ok(CardState {
                    supported: true,
                    present: contacts.present(),
                    protected: contacts.protected(),
                    busy: host.busy(),
                    revision: Some(host.card().revision()),
                    capacity_bytes: host.card().sectors() as u64 * 512,
                    data_faults: host.data_faults().to_vec(),
                    fault_history: host.fault_history().to_vec(),
                })
            })
    }
    /// Declare a data CRC failure on the card's data lines for later transfers.
    pub fn card_data_fault(&mut self, name: &str, fault: DataFault) -> Result<(), String> {
        self.board
            .edit_capability::<dyn CardSlot, _>(self.node(name)?, |host| {
                host.inject_data_fault(fault)
            })
    }
    pub fn card_clear_data_faults(&mut self, name: &str) -> Result<(), String> {
        self.board
            .edit_capability::<dyn CardSlot, _>(self.node(name)?, |host| host.clear_data_faults())
    }
    pub fn card_tree(&self, name: &str, revision: Option<u64>) -> Result<CardTree, String> {
        let entries = self
            .board
            .inspect_capability::<dyn CardSlot, _>(self.node(name)?, |host| {
                fat::Reader::new(host.readable_card(revision)?)?.tree()
            })?;
        Ok(CardTree {
            state: self.card_state(name)?,
            entries,
        })
    }
    pub fn card_read(
        &self,
        name: &str,
        path: &str,
        revision: Option<u64>,
        max_bytes: usize,
    ) -> Result<Vec<u8>, String> {
        if !(1..=fat::MAX_BYTES).contains(&max_bytes) {
            return Err("card reads require a bound of 1..96 MiB".into());
        }
        let bytes = self
            .board
            .inspect_capability::<dyn CardSlot, _>(self.node(name)?, |host| {
                fat::Reader::new(host.readable_card(revision)?)?.read(path, max_bytes)
            })?;
        fujimod_perf::add_bytes(fujimod_perf::ByteCounter::CardFileRead, bytes.len() as u64);
        Ok(bytes)
    }
    /// `length` bytes of a card file from byte `offset`; the file itself may
    /// be larger than a whole-file read allows.
    pub fn card_read_range(
        &self,
        name: &str,
        path: &str,
        revision: Option<u64>,
        offset: u64,
        length: usize,
    ) -> Result<Vec<u8>, String> {
        if !(1..=fat::MAX_BYTES).contains(&length) {
            return Err("card reads require a bound of 1..96 MiB".into());
        }
        let bytes = self
            .board
            .inspect_capability::<dyn CardSlot, _>(self.node(name)?, |host| {
                fat::Reader::new(host.readable_card(revision)?)?.read_range(path, offset, length)
            })?;
        fujimod_perf::add_bytes(fujimod_perf::ByteCounter::CardFileRead, bytes.len() as u64);
        Ok(bytes)
    }
    fn admit_card_contacts(
        &self,
        name: &str,
        present: bool,
        protected: bool,
    ) -> Result<(), String> {
        self.node(name)?;
        self.contacts.get(name).ok_or("no SD host with that name")?;
        if let Some(pins) = self.resources.card_pins.get(name) {
            let levels = pins.levels(present, protected);
            self.board
                .inspect_capability::<dyn GpioInputs, _>(pins.gpio, |gpio| {
                    gpio.admit_inputs(&levels)
                })?;
        }
        Ok(())
    }
    pub fn card_contacts(
        &mut self,
        name: &str,
        present: bool,
        protected: bool,
    ) -> Result<(), String> {
        let contacts = self.contacts.get(name).ok_or("no SD host with that name")?;
        if let Some(pins) = self.resources.card_pins.get(name) {
            let levels = pins.levels(present, protected);
            self.board
                .edit_capability::<dyn GpioInputs, _>(pins.gpio, |gpio| {
                    gpio.request_inputs(&levels)
                })?;
        }
        contacts.set(present, protected);
        self.board.inputs_changed(self.node(name)?)
    }
    /// Move the pads that disagree with their slot's restored contacts, as a
    /// card change at this moment does. Builds that moved only the contacts
    /// saved such states, and the firmware then goes on using a card that is
    /// gone. Pads that agree are not requested again.
    pub(super) fn align_card_pads(&mut self) -> Result<(), String> {
        for (name, pins) in &self.resources.card_pins {
            let contacts = self.contacts.get(name).ok_or("no SD host with that name")?;
            let mut levels = pins.levels(contacts.present(), contacts.protected());
            self.board
                .inspect_capability::<dyn GpioInputs, _>(pins.gpio, |gpio| {
                    for (pin, high) in std::mem::take(&mut levels) {
                        if gpio.requested_level(pin)? != high {
                            levels.push((pin, high));
                        }
                    }
                    Ok(())
                })?;
            if !levels.is_empty() {
                self.board
                    .edit_capability::<dyn GpioInputs, _>(pins.gpio, |gpio| {
                        gpio.request_inputs(&levels)
                    })?;
            }
        }
        Ok(())
    }
    pub fn card_format(
        &mut self,
        name: &str,
        options: &fat::Options,
        files: &[(String, Vec<u8>)],
    ) -> Result<(), String> {
        // Preflight activity, presence, geometry and all files before replacing
        // media. Guest formatting still happens exclusively via sector writes.
        let id = self.node(name)?;
        self.board
            .inspect_capability::<dyn CardSlot, _>(id, |host| {
                if host.busy() {
                    return Err("SD medium is busy".into());
                }
                if host.card().sectors() != options.sectors {
                    return Err("formatted card capacity differs".into());
                }
                Ok(())
            })?;
        let card = fat::format(options, files)?;
        self.board
            .edit_capability::<dyn CardSlot, _>(id, |host| host.replace_card(card).map(|_| ()))
    }
    /// Replace the medium with an explicit image, optionally adding files in one revision.
    pub fn install_card_files(
        &mut self,
        name: &str,
        medium: Option<Card>,
        files: &[(String, Vec<u8>)],
    ) -> Result<(), String> {
        let medium = match medium {
            Some(medium) => medium,
            None => self.card_medium(name)?,
        };
        let medium = merge_files(medium, files)?;
        self.insert_card(name, medium, true, false)?;
        Ok(())
    }
    pub fn card_medium(&self, name: &str) -> Result<Card, String> {
        self.board
            .inspect_capability::<dyn CardSlot, _>(self.node(name)?, |host| Ok(host.card().clone()))
    }
    pub fn initialize_card_revision(&mut self, name: &str, revision: u64) -> Result<(), String> {
        if !self.board.epoch_is_unexecuted() {
            return Err("initial card revision requires an unexecuted board".into());
        }
        self.board
            .edit_capability::<dyn CardSlot, _>(self.node(name)?, |host| {
                host.initialize_revision(revision)
            })
    }
    pub fn retain_card(
        &mut self,
        name: &str,
        card: Card,
        present: bool,
        protected: bool,
    ) -> Result<(), String> {
        if !self.board.epoch_is_unexecuted() {
            return Err("retaining external media requires an unexecuted board".into());
        }
        self.admit_card_contacts(name, present, protected)?;
        self.board
            .edit_capability::<dyn CardSlot, _>(self.node(name)?, |host| host.retain_card(card))?;
        self.card_contacts(name, present, protected)
    }
    pub fn insert_card(
        &mut self,
        name: &str,
        card: Card,
        present: bool,
        protected: bool,
    ) -> Result<Card, String> {
        self.admit_card_contacts(name, present, protected)?;
        let old = self
            .board
            .edit_capability::<dyn CardSlot, _>(self.node(name)?, |host| host.replace_card(card))?;
        self.card_contacts(name, present, protected)?;
        Ok(old)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_root_file_is_found_by_name_in_the_root_folder_only() {
        let options = fat::Options {
            sectors: 8_388_608,
            max_dirty_sectors: 131_072,
            partition_start: 2_048,
            sectors_per_cluster: 64,
            label: "TEST".into(),
            read_only_files: Vec::new(),
            filesystem: Default::default(),
        };
        let blank = Card::new(fujimod_emulator_devices::parts::sd_card::Options {
            sectors: options.sectors,
            max_dirty_sectors: options.max_dirty_sectors,
        })
        .unwrap();
        assert!(!holds_root_file(&blank, "ffinit.bin"));
        let format = |name: &str| fat::format(&options, &[(name.to_owned(), vec![1u8])]).unwrap();
        assert!(holds_root_file(&format("FFINIT.BIN"), "ffinit.bin"));
        assert!(!holds_root_file(&format("BACKUP/FFINIT.BIN"), "ffinit.bin"));
    }
}
