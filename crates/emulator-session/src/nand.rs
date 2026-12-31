//! Persistent NAND is external to the powered controller and its pending work.
use super::Session;
use fujimod_emulator_devices::capability::NandStore;
use fujimod_emulator_devices::parts::nand::Nand;
impl Session {
    pub fn nand_state(&self, name: &str) -> Result<serde_json::Value, String> {
        self.board.device_save(self.node(name)?)
    }

    pub fn nand_medium(&self, name: &str) -> Result<Nand, String> {
        self.board
            .inspect_capability::<dyn NandStore, _>(self.node(name)?, |controller| {
                Ok(controller.medium().clone())
            })
    }
    pub fn retain_nand(&mut self, name: &str, medium: Nand) -> Result<(), String> {
        if !self.board.epoch_is_unexecuted() {
            return Err("retaining NAND requires an unexecuted board".into());
        }
        self.board
            .edit_capability::<dyn NandStore, _>(self.node(name)?, |controller| {
                controller.retain(medium)
            })
    }
    /// Make the next `count` program commands that touch rows
    /// `first_row..first_row + rows` of this controller's medium fail, at any
    /// pause of the run. A count of zero clears it.
    pub fn fail_nand_programs(
        &mut self,
        name: &str,
        first_row: u32,
        rows: u32,
        count: u32,
    ) -> Result<(), String> {
        self.board
            .edit_capability::<dyn NandStore, _>(self.node(name)?, |controller| {
                controller.fail_programs(first_row, rows, count)
            })
    }
}
