pub mod funs;
pub mod init;

use std::{collections::HashMap, hash::BuildHasherDefault};

use nohash_hasher::NoHashHasher;

pub type PageMap = HashMap<usize, Vec<u8>, BuildHasherDefault<NoHashHasher<usize>>>;

/// Error returned by [`Page::write`] when a write would allocate a new page past the cap set by
/// [`Page::set_max_pages`]. Writes into already-allocated pages never hit the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaxPagesError;

impl std::fmt::Display for MaxPagesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("maximum page count reached")
    }
}

impl std::error::Error for MaxPagesError {}

#[derive(Debug)]
pub struct Page {
    pagesize: usize,
    pub page: PageMap,
    max_pages: Option<usize>,
}
