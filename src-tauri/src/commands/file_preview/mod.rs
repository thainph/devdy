//! File viewer backends: probing, encoding, ranged reads, archives, SQLite,
//! structured formats and Quick Look. Path confinement goes through
//! `files::preview_allows` for every command here.

pub mod archive;
pub mod encoding;
pub mod probe;
pub mod quicklook;
pub mod range;
pub mod sqlite;
pub mod structured;
