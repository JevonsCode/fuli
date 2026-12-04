//! FULI's one SQLite file and everything that reads or writes it.
//! Only the daemon opens it for writing; the `fuli` command never links this crate.

pub mod error;
pub mod index;
pub mod schema;
pub mod store;
pub mod tokenizer;

pub use error::{StoreError, StoreResult};
pub use index::{IndexEntry, IndexFilter, IndexMatch};
pub use schema::SCHEMA_VERSION;
pub use store::{DATA_DIR_ENV, DATA_DIR_NAME, DB_FILE_NAME, Store};
pub use tokenizer::{build_fts5_match_query, is_cjk, tokenize_for_index, tokenize_query_terms};
