//! Query traits, combinators, borrows, iterators, prepared queries, views, and query cache.

mod borrow;
mod cache;
mod combinators;
mod fetch;
mod prepared;
#[cfg(test)]
mod tests;
mod view;

pub use borrow::{Batch, BatchedIter, QueryBorrow, QueryIter, QueryMut};
#[cfg(feature = "std")]
pub(crate) use cache::QueryCache;
pub(crate) use cache::{assert_borrow, assert_distinct, CachedQuery};
pub use combinators::{Or, Satisfies, With, Without};
pub use fetch::{Access, Added, Changed, Fetch, Mut, Query, QueryShared, Ticks};
pub use prepared::{PreparedQuery, PreparedQueryBorrow, PreparedQueryIter};
pub use view::{PreparedView, View, ViewBorrow};
