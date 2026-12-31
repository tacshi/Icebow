//! Named-server network allowlist policy, per-process HTTP proxy, and Linux sandbox forwarder.

#[cfg(unix)]
pub(crate) mod forwarder;
pub(in crate::host::plugins) mod policy;
pub(in crate::host::plugins) mod proxy;

#[cfg(test)]
mod tests;

pub(in crate::host::plugins) use policy::{NetworkPermission, SharedNetworkPolicy, parse_config_target};
pub(in crate::host::plugins) use proxy::{PluginProxy, ProxyEndpoint};
