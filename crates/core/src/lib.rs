//! Pure domain types for corrente. No I/O, no tokio.

pub mod identity;
pub mod invite;
pub mod log;
pub mod message;
pub mod room;

pub use identity::PeerId;
pub use room::{Room, RoomId};
