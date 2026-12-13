//! This host's paired devices and computers: trusting, vouching and disowning them, tracking
//! which are connected now, and pushing sealed notices to phones while Alton sleeps.

mod pairing;
mod pushes;
mod rex;

pub(in crate::host) use pairing::{CachedPeerInfo, Devices, Pairing};
pub(crate) use pushes::ActiveErrand;
pub(in crate::host) use pushes::{Pushes, service as push_service};
pub(in crate::host) use rex::{RexBridge, RexSessionDelivery};
pub(crate) use rex::{RexDataTarget, RexJobRequest, RexJobRunner, RexLiveStream, alton_client_actions};
