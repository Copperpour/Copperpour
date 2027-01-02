//! The netlist of the schematic KiCad 11 has open (#1883).

use super::*;
use kiapi::common::types::{DocumentSpecifier, KiCadObjectType};
use kiapi::schematic::{commands as sch, types::SchematicNet};

impl KiCadIpcClient {
    /// The nets of the whole open project, each with the pins on it by sheet
    /// and UUID. Unsaved changes count, those of an open commit do not. Names
    /// are escaped as in the file, `{slash}` for a `/`.
    pub fn schematic_netlist_in(&self, schematic: DocumentSpecifier) -> Result<Vec<SchematicNet>> {
        let response = self.send_command(
            &sch::GetSchematicNetlist {
                document: Some(schematic),
                types: vec![KiCadObjectType::KotSchPin as i32],
            },
            "kiapi.schematic.commands.GetSchematicNetlist",
        )?;
        let netlist: sch::SchematicNetlistResponse =
            unpack_required(response, "GetSchematicNetlist")?;
        Ok(netlist.nets)
    }
}
