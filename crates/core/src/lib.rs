pub mod archive;
#[cfg(feature = "store")]
mod buffers;
mod clip;
pub mod compare;
#[cfg(feature = "store")]
mod expire;
#[cfg(feature = "store")]
mod organise;
pub mod qr;
mod rules;
#[cfg(feature = "scripts")]
pub mod script;
#[cfg(feature = "store")]
mod search;
#[cfg(feature = "store")]
mod store;
pub mod transform;
#[cfg(feature = "store")]
mod undo;

pub use clip::{Capture, ClipId, Format, Kind, Origin};
#[cfg(feature = "store")]
pub use expire::Expiry;
#[cfg(feature = "store")]
pub use organise::{Group, GroupId, HotkeyTarget, Pin};
pub use rules::{PatternSpec, RuleError, RuleSpec, Rules};
#[cfg(feature = "store")]
pub use search::{Found, Match, Query, QueryError};
#[cfg(feature = "store")]
pub use store::{Added, Details, Error, Opened, Row, Store};
#[cfg(feature = "store")]
pub use undo::UNDO_MS;
