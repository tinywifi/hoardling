pub mod backup_plan;
pub mod backups;
pub mod buffers;
pub mod cli;
pub mod cli_output;
pub mod clipboard;
pub mod commands;
pub mod cues;
pub mod data_folder;
pub mod direction;
pub mod draft;
pub mod edit_view;
pub mod external;
pub mod features;
#[cfg(windows)]
pub mod fonts;
pub mod groups_view;
pub mod hands;
pub mod health;
pub mod help;
pub mod history_view;
pub mod hotkeys;
pub mod images;
pub mod instance;
pub mod keeper;
pub mod keymap;
pub mod keys;
pub mod lang;
#[cfg(test)]
mod lang_file;
mod limits;
pub mod listing;
pub mod lock_run;
pub mod lock_work;
pub mod log;
pub mod notice_queue;
mod notice_view;
pub mod notices;
pub mod opening;
pub mod palette;
pub mod paste_run;
pub mod peers;
pub mod picture_files;
pub mod pictures;
pub mod preview;
pub mod programs;
pub mod reader;
pub mod recording;
pub mod rows;
pub mod rules_view;
pub mod screens;
pub mod script_thread;
pub mod scripts;
pub mod settings;
pub mod settings_file;
pub mod settings_view;
pub mod shape;
pub mod startup;
pub mod status_view;
pub mod sync_net;
pub mod sync_run;
pub mod sync_view;
pub mod themes;
mod tidy;
pub mod timers;
pub mod transfer_view;
pub mod transfer_work;
pub mod unlock_view;
pub mod update;
pub mod vault;
pub mod view;
pub mod worker;
pub mod wrap;

pub use hoardling_ui::*;

// The desk of the tests outside, for a test that needs what only the crate can do.
#[cfg(test)]
extern crate self as hoardling;
#[cfg(test)]
#[path = "../tests/desk/mod.rs"]
mod desk;
