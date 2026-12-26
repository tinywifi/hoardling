mod address;
pub mod archive;
pub mod bounded;
#[cfg(feature = "store")]
mod buffers;
#[cfg(feature = "sqlite")]
mod cipher;
pub mod clean;
mod clip;
pub mod compare;
#[cfg(feature = "ditto")]
pub mod ditto;
#[cfg(feature = "store")]
mod expire;
mod incoming;
#[cfg(feature = "store")]
mod layout;
#[cfg(feature = "sqlite")]
mod limit;
#[cfg(feature = "store")]
pub mod lock;
#[cfg(feature = "store")]
mod marks;
mod markup;
#[cfg(all(feature = "ditto", feature = "store"))]
pub mod merge;
#[cfg(feature = "store")]
mod organise;
pub mod qr;
#[cfg(feature = "store")]
mod rescue;
mod rules;
#[cfg(feature = "scripts")]
pub mod script;
#[cfg(feature = "store")]
mod search;
#[cfg(feature = "store")]
mod seen;
#[cfg(feature = "store")]
mod store;
pub mod template;
pub mod text_export;
#[cfg(feature = "store")]
mod transfer;
pub mod transform;
#[cfg(feature = "store")]
mod undo;
#[cfg(feature = "windows-formats")]
pub mod windows_formats;

pub use clip::{Capture, ClipId, Format, Kind, Origin, file_path, is_png, png_size};
#[cfg(feature = "store")]
pub use expire::Expiry;
pub use incoming::{Incoming, Skipped};
#[cfg(feature = "store")]
pub use layout::{count_clips, holds_only_ours, read_only_address};
#[cfg(feature = "store")]
pub use marks::{Marker, Marks};
#[cfg(feature = "store")]
pub use organise::{Group, GroupId, HotkeyTarget, Pin};
#[cfg(feature = "store")]
pub use rescue::Rescue;
pub use rules::{
    App, AppFormats, AppList, FileRule, Matched, PatternSpec, Problem, Reason, RuleEffect,
    RuleList, RulePart, RuleSpec, Rules, Seen, Source, Verdict, Wanted, is_blank_text,
};
#[cfg(feature = "store")]
pub use search::{Found, Match, Query, QueryError};
#[cfg(feature = "store")]
pub use store::{Added, CleanUp, Details, Error, Opened, Row, Store};
#[cfg(feature = "store")]
pub use transfer::{Clips, ImportError, Outcome, Unlock, check_backup, restore};
#[cfg(feature = "store")]
pub use undo::UNDO_MS;
