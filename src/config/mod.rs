//! 移植自 clash-verge-rev `src-tauri/src/config`。

mod clash;
#[allow(clippy::module_inception)]
mod config;
pub(crate) mod dns;
pub(crate) mod lan;
pub(crate) mod mihomo_yaml;
mod mixed_port;
mod prfitem;
pub mod profiles;
pub mod runtime;
pub(crate) mod snapshot;
mod verge;

pub(crate) use self::config::Config;
pub(crate) use self::prfitem::{
    build_remote_profile, download_subscription, prepare_remote_refresh, subscription_proxy,
};
pub use self::{clash::*, mixed_port::*, profiles::*, verge::*};
pub use clash_verge_profile::{PrfExtra, PrfItem, PrfOption, PrfSelected};

macro_rules! patch_opt_field {
    ($lv:expr, $rv:expr, $key:tt) => {
        if ($rv.$key).is_some() {
            $lv.$key = $rv.$key.clone();
        }
    };
}
pub(crate) use patch_opt_field;
