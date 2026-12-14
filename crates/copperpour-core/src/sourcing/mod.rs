//! Online lookups used by integration and EasyEDA tools.
#[cfg(feature = "jlcpcb")]
pub(crate) mod easyeda;
#[cfg(feature = "jlcpcb")]
pub(crate) mod lcsc_api;
pub(crate) use copperpour_tools_fab::sourcing::LcscCatalog;
#[cfg(feature = "jlcpcb")]
pub(crate) use copperpour_tools_fab::sourcing::{catalog, retry, Lookup};
