//! Auto-generated protobuf types from the vendored KiCad IPC API .proto files.
//! These are compiled by prost-build in build.rs.

pub mod kiapi {
    pub mod common {
        include!(concat!(env!("OUT_DIR"), "/kiapi.common.rs"));

        pub mod types {
            include!(concat!(env!("OUT_DIR"), "/kiapi.common.types.rs"));
        }

        pub mod commands {
            include!(concat!(env!("OUT_DIR"), "/kiapi.common.commands.rs"));
        }

        pub mod project {
            include!(concat!(env!("OUT_DIR"), "/kiapi.common.project.rs"));
        }

        pub mod tasks {
            include!(concat!(env!("OUT_DIR"), "/kiapi.common.tasks.rs"));
        }
    }

    pub mod board {
        include!(concat!(env!("OUT_DIR"), "/kiapi.board.rs"));

        pub mod types {
            include!(concat!(env!("OUT_DIR"), "/kiapi.board.types.rs"));
        }

        pub mod commands {
            include!(concat!(env!("OUT_DIR"), "/kiapi.board.commands.rs"));
        }

        pub mod jobs {
            include!(concat!(env!("OUT_DIR"), "/kiapi.board.jobs.rs"));
        }

        pub mod tasks {
            include!(concat!(env!("OUT_DIR"), "/kiapi.board.tasks.rs"));
        }
    }

    pub mod schematic {
        include!(concat!(env!("OUT_DIR"), "/kiapi.schematic.rs"));

        pub mod commands {
            include!(concat!(env!("OUT_DIR"), "/kiapi.schematic.commands.rs"));
        }

        pub mod types {
            include!(concat!(env!("OUT_DIR"), "/kiapi.schematic.types.rs"));
        }

        pub mod jobs {
            include!(concat!(env!("OUT_DIR"), "/kiapi.schematic.jobs.rs"));
        }

        pub mod tasks {
            include!(concat!(env!("OUT_DIR"), "/kiapi.schematic.tasks.rs"));
        }
    }
}
