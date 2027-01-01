//! What is asked of the devices and computers that reach this one.

use std::ops::ControlFlow;

use anyhow::{Result, bail};
use icebow_proto::Call;
use serde_json::{Value, json};

use super::{By, own_screen};
use crate::host::{Host, Screen};

impl Host {
    pub(super) async fn of_devices(&self, call: Call, by: By<'_>) -> Result<ControlFlow<Value, Call>> {
        let By { from, screen, .. } = by;
        let pairing = &self.pairing;
        let answer: Result<Value> = match call {
            Call::Devices {} => Ok(json!({ "devices": pairing.devices()? })),
            Call::Push { token, sandbox, key, kind } => {
                let Some(device) = from else { bail!("Only a device elsewhere is pushed to.") };
                Ok(json!({ "pushes": self.pushes.keep(device, &token, sandbox, key.as_deref(), kind)? }))
            }
            Call::Unpush {} => {
                let Some(device) = from else { bail!("Only a device elsewhere is pushed to.") };
                self.pushes.drop_token(device)?;
                Ok(json!({ "pushes": false }))
            }
            Call::Invite {} => {
                own_screen(screen, "Devices are added and removed")?;
                let mut answer = pairing.invite().await?;
                answer["devices"] = json!(pairing.devices()?);
                Ok(answer)
            }
            Call::RemoveDevice { device } => {
                own_screen(screen, "Devices are added and removed")?;
                pairing.remove_device(&device)?;
                Ok(json!({ "devices": pairing.devices()? }))
            }
            Call::NameDevice { device, name } => {
                own_screen(screen, "Devices are added and removed")?;
                pairing.name_device(&device, &name)?;
                Ok(json!({ "devices": pairing.devices()? }))
            }
            Call::Trust { device, name } => {
                own_screen(screen, "Devices are added and removed")?;
                pairing.trust_device(&device, &name)?;
                Ok(json!({ "devices": pairing.devices()? }))
            }
            Call::Reach {} => {
                own_screen(screen, "Where a host is reached is asked")?;
                pairing.reach().await
            }
            Call::Computers {} => {
                let mut computers = pairing.computers();
                if screen == Screen::Elsewhere {
                    for comp in &mut computers {
                        for place in &mut comp.reach {
                            *place = icebow_proto::ProxySettings::redact_url(place);
                        }
                    }
                }
                Ok(json!({ "computers": computers }))
            }
            Call::Unasked { host, unasked } => {
                own_screen(screen, "Which computers a host\u{2019}s agents may ask is chosen")?;
                pairing.set_unasked(&host, unasked)?;
                Ok(json!({ "computers": pairing.computers() }))
            }
            Call::MovesUnasked { host, unasked } => {
                own_screen(screen, "Which computers a host\u{2019}s leads may move teammates to is chosen")?;
                pairing.set_moves_unasked(&host, unasked)?;
                Ok(json!({ "computers": pairing.computers() }))
            }
            Call::Introduce { host, device, name } => {
                let Some(asking) = from else { bail!("This computer\u{2019}s own screen sees its computers already.") };
                let (queued, reach) = pairing.introduce(asking, &host, &device, &name).await?;
                Ok(json!({ "introduced": host, "queued": queued, "reach": reach }))
            }
            Call::Vouch { device, name, of, mobile_only } => {
                let Some(asking) = from else { bail!("Only another computer vouches for a device.") };
                pairing.vouch(asking, &device, &name, &of, mobile_only)?;
                Ok(json!({ "vouched": device }))
            }
            Call::Disown { of } => {
                let Some(asking) = from else { bail!("Only another computer takes back a device.") };
                pairing.disown(asking, &of)?;
                Ok(Value::Null)
            }
            Call::Join { host, reach, name, screen: allowed_screen, proof, proof_ts_ms } => {
                let Some(asking) = from else { bail!("A host's own screen has no other host to bring.") };
                Ok(json!({
                    "screen": pairing.join(
                        asking,
                        &host,
                        &reach,
                        &name,
                        allowed_screen.as_ref(),
                        proof.as_deref(),
                        proof_ts_ms,
                    )?,
                    "name": self.name()
                }))
            }
            other => return Ok(ControlFlow::Continue(other)),
        };
        answer.map(ControlFlow::Break)
    }
}
