//! How a device reaches its host (`docs/protocol.md`).
//!
//! Two doors, and the carrier between machines (iroh) kept behind them: a device dials its host
//! ([`dial`]) and gets the control stream as two ordinary halves; a host listens ([`listen`])
//! and says which devices it takes ([`Gate`]). Beside them, the pairing code a host makes
//! ([`Ticket`]) and where a host's own screen finds it on the same machine ([`socket`]).

mod carrier;
mod dial;
mod listen;
mod local;
mod ticket;

pub use carrier::Relays;
pub use dial::{DialError, Line, dial};
pub use listen::{Gate, Hears, Listening, Reached, Says, listen};
pub use local::{home, machine_name, socket};
pub use ticket::{Ticket, TicketError};
