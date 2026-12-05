use alton_proto::DeviceId;
use anyhow::Result;
use rusqlite::params;

use super::{Store, now_ms};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PushPhone {
    pub token: String,
    pub sandbox: bool,
    pub key: Option<String>,
}

pub(crate) fn save_token(
    store: &mut Store,
    device: &DeviceId,
    token: &str,
    sandbox: bool,
    key: Option<&str>,
) -> Result<()> {
    store.write_tx(|tx| {
        tx.execute("DELETE FROM push_tokens WHERE token = ?1 AND device != ?2", params![token, device.0])?;
        tx.execute(
            "INSERT INTO push_tokens (device, token, sandbox, key, given_ms) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (device) DO UPDATE SET token = ?2, sandbox = ?3, key = ?4, given_ms = ?5",
            params![device.0, token, sandbox, key, now_ms()],
        )?;
        Ok(())
    })
}

pub(crate) fn drop_device_token(store: &mut Store, device: &DeviceId) -> Result<()> {
    store.write_tx(|tx| {
        tx.execute("DELETE FROM push_tokens WHERE device = ?1", [&device.0])?;
        Ok(())
    })
}

pub(crate) fn drop_token(store: &mut Store, token: &str) -> Result<()> {
    store.write_tx(|tx| {
        tx.execute("DELETE FROM push_tokens WHERE token = ?1", [token])?;
        Ok(())
    })
}

pub(crate) fn phones(store: &Store) -> Result<Vec<PushPhone>> {
    store.read_tx(|db| {
        let mut given =
            db.prepare("SELECT p.token, p.sandbox, p.key FROM push_tokens p JOIN devices d ON d.id = p.device")?;
        let rows = given
            .query_map([], |r| Ok(PushPhone { token: r.get(0)?, sandbox: r.get(1)?, key: r.get(2)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}
