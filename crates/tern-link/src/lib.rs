//! How a device reaches its host (`docs/protocol.md`).
//!
//! Two doors, and the carrier between machines (iroh) kept behind them: a device dials its host
//! ([`dial`]) and gets the control stream as two ordinary halves; a host listens ([`listen`])
//! and says which devices it takes ([`Gate`]). Before a device dials it pairs ([`pair`]), by
//! the digits a host on its network shows ([`Code`]) or a long code from one anywhere
//! ([`Ticket`]), which the host offers when its own screen asks ([`Linked::invite`]). Beside
//! them, the door a host keeps for its own screen on the same machine ([`open_locally`],
//! [`reach_locally`]), which gives that screen the same two halves.

mod carrier;
mod code;
mod dial;
mod listen;
mod local;
mod nearby;
mod pairing;
mod ticket;

pub use carrier::Relays;
pub use code::Code;
pub use dial::{
    DialError, Line, device_of, dial, host_name, host_of, keep_host_name, keep_reach, keep_screen, own_host, pair_with,
    paired, reach_of, screen_of, unpair,
};
pub use listen::{Gate, Hears, Invitation, Linked, Listening, Reached, Says, listen};
pub use local::{Local, LocalDoor, home, machine_name, open_locally, other, others, reach_locally};
pub use nearby::ask_leave_to_look;
pub use pairing::{PairError, pair};
pub use ticket::{Given, NotACode, Ticket};
