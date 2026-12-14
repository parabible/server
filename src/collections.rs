//! The hash maps the lexeme profile and the rendering groups are built with.
//!
//! The standard library seeds every map at random, so two maps holding the
//! same entries iterate them in different orders, and a ranking that left a
//! tie to iteration order answered the same request differently from one
//! request, or one process, to the next. Every ranking here breaks its ties
//! explicitly; these maps make sure one that does not still answers the same
//! way every time. Fx is also quicker than the standard hasher on the small
//! integer and string keys these maps hold, and their keys come from the
//! artifacts rather than from requests, so its lack of flooding resistance
//! costs nothing.
//!
//! Tests keep the random seeds, so a tie still left to iteration order shows
//! up as two runs disagreeing (`api::determinism_tests`) instead of being
//! hidden.

#[cfg(not(test))]
pub type Hasher = rustc_hash::FxBuildHasher;
#[cfg(test)]
pub type Hasher = std::collections::hash_map::RandomState;

pub type HashMap<K, V> = std::collections::HashMap<K, V, Hasher>;
pub type HashSet<T> = std::collections::HashSet<T, Hasher>;
