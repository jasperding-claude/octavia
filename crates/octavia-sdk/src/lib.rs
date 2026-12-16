mod generated {
    include!(concat!(env!("OUT_DIR"), "/octavia.rs"));
}
pub mod proto {
    use crate::generated::octavia;
    pub use octavia::{
        common::v1 as common, driver::v1 as driver, sink::v1 as sink, storage::v1 as storage,
    };
}
mod model;
pub use model::*;
pub mod sidecar;
