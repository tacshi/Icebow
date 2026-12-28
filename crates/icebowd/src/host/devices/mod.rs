//! This host's paired devices and computers: trusting, vouching and disowning them, tracking
//! which are connected now, and pushing sealed notices to phones while Icebow sleeps.

mod browsers;
mod pairing;
mod pushes;
mod rex;
mod simulators;

pub(in crate::host) use browsers::Browsers;
pub(crate) use browsers::LetIn;
pub use browsers::door_at;
pub(in crate::host) use pairing::{CachedPeerInfo, Devices, Pairing};
pub(crate) use pushes::ActiveErrand;
pub(in crate::host) use pushes::{Pushes, service as push_service};
pub(crate) use rex::{
    RexBlockKey, RexHubEvent, RexJobRequest, RexJobRunner, RexStreamGuard, RexStreamSubscription, icebow_client_actions,
};
pub(in crate::host) use rex::{RexBridge, RexSessionDelivery};
pub(in crate::host) use simulators::Simulators;
