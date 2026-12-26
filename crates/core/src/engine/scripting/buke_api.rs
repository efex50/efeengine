//! Engine adapter for the shared `buke.*` host registrations in `buke-rt` (owner `engine`, v1).

use efevm::{HostRegistry, RegistryError};

use super::ScriptHost;
use super::api_engine::OWNER;

pub(crate) fn register_buke_api(r: &mut HostRegistry<ScriptHost>) -> Result<(), RegistryError> {
    ::buke_rt::register_with_owner(r, OWNER)
}
