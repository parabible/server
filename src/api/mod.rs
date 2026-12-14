pub mod caching;
pub mod compute;
pub mod handlers;
pub mod routes;
pub mod state;

#[cfg(test)]
mod catalogue_tests;
#[cfg(test)]
mod determinism_tests;
#[cfg(test)]
mod doc_examples;
#[cfg(test)]
mod page_tests;
#[cfg(test)]
mod hardening_tests;
