//! Word alignment: which original-language words a translation's word renders.
//!
//! `parents.off.u32`/`parents.dat.u32` and `children.off.u32`/`children.dat.u32`
//! are CSR arrays over artifact token numbers, written by
//! `data3/compile/src/align.rs` from the builders' `token_parents`. Only direct
//! edges are stored: a word's *coordinate* is its topmost ancestor, so a
//! parent's own words are their own coordinates and a translation aligned
//! through another edition inherits the grandparent's. The markup `/v1/text`
//! serves already carries coordinates (`data-h`), so this index is for the
//! token endpoint and the lexeme profile's renderings, not for reading.
//!
//! Two words are *aligned* when their coordinate sets intersect: directly (a
//! word and the one it renders) or through a shared original (the Greek and
//! the English word both rendering one Hebrew word). `family` is that
//! definition made walkable, and it is the one definition the server uses:
//! the lexeme profile's equivalents and renderings and the search predicate
//! `t.N.aligned.*` all go through it, which is what lets a count in the one be
//! reproduced as a search in the other.
//!
//! Absent files mean the artifacts predate alignment; that is "no alignments",
//! not an error.

use std::path::Path;

use memmap2::Mmap;

use crate::error::AppError;

struct Csr {
    off: Option<Mmap>,
    dat: Option<Mmap>,
}

impl Csr {
    fn open(dir: &Path, stem: &str) -> Result<Self, AppError> {
        let map = |name: String| -> Result<Option<Mmap>, AppError> {
            let path = dir.join(name);
            let file = match std::fs::File::open(&path) {
                Ok(file) => file,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(err) => {
                    return Err(AppError::Internal(format!(
                        "artifact {} unreadable: {err}",
                        path.display()
                    )))
                }
            };
            // Safety: artifacts are immutable once published; deploys swap the directory.
            unsafe { Mmap::map(&file) }
                .map(Some)
                .map_err(|err| AppError::Internal(format!("mmap {} failed: {err}", path.display())))
        };
        Ok(Self {
            off: map(format!("{stem}.off.u32"))?,
            dat: map(format!("{stem}.dat.u32"))?,
        })
    }

    fn get(map: &Mmap, i: usize) -> Option<u32> {
        let bytes = map.get(i * 4..i * 4 + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    /// The list for `token`, as token numbers; empty when it has none.
    fn list(&self, token: u32) -> Vec<u32> {
        let (Some(off), Some(dat)) = (&self.off, &self.dat) else {
            return Vec::new();
        };
        let (Some(lo), Some(hi)) = (
            Self::get(off, token as usize),
            Self::get(off, token as usize + 1),
        ) else {
            return Vec::new();
        };
        (lo..hi)
            .filter_map(|i| Self::get(dat, i as usize))
            .collect()
    }

    fn is_empty(&self) -> bool {
        self.dat.as_ref().is_none_or(|d| d.is_empty())
    }
}

/// Chains are short (a translation of a translation of the Greek is two hops)
/// and the compiler refuses cycles, but every walk is bounded anyway.
const MAX_DEPTH: usize = 8;

/// How a member of a token's alignment family stands to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    /// An ancestor: the token renders it.
    Renders,
    /// A descendant: it renders the token.
    RenderedBy,
    /// Neither, but both descend from one coordinate: two renderings of the
    /// same original, or two words of one edition rendering one word.
    Parallel,
}

pub struct AlignIndex {
    parents: Csr,
    children: Csr,
}

impl AlignIndex {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        Ok(Self {
            parents: Csr::open(dir, "parents")?,
            children: Csr::open(dir, "children")?,
        })
    }

    /// True when no edition carries alignments.
    pub fn is_empty(&self) -> bool {
        self.parents.is_empty()
    }

    /// The words this token directly renders, as token numbers.
    pub fn parents(&self, token: u32) -> Vec<u32> {
        self.parents.list(token)
    }

    /// Whether any token in `[lo, hi)` renders something: one subtraction on
    /// the offsets, so an unaligned edition is skipped without a walk.
    pub fn renders_any_in(&self, lo: u32, hi: u32) -> bool {
        let Some(off) = &self.parents.off else {
            return false;
        };
        matches!(
            (Csr::get(off, lo as usize), Csr::get(off, hi as usize)),
            (Some(start), Some(end)) if end > start
        )
    }

    /// The words that render this token, as token numbers.
    pub fn children(&self, token: u32) -> Vec<u32> {
        self.children.list(token)
    }

    /// The token's coordinates: its topmost ancestors, or itself when it has
    /// no parent.
    pub fn coordinates(&self, token: u32) -> Vec<u32> {
        let mut frontier = vec![token];
        let mut roots = Vec::new();
        for _ in 0..MAX_DEPTH {
            let mut next = Vec::new();
            for t in frontier.drain(..) {
                let parents = self.parents(t);
                if parents.is_empty() {
                    roots.push(t);
                } else {
                    next.extend(parents);
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        roots.sort_unstable();
        roots.dedup();
        roots
    }

    /// Every token aligned to `token`: those that answer to one of its
    /// coordinates, itself excluded, each with how it stands to the token.
    /// Sorted by token number, which within an edition is reading order.
    pub fn family(&self, token: u32) -> Vec<(u32, Relation)> {
        let ancestors = self.walk(token, true);
        let descendants = self.walk(token, false);
        let mut out: Vec<(u32, Relation)> = Vec::new();
        for coordinate in self.coordinates(token) {
            let members = std::iter::once(coordinate).chain(self.walk(coordinate, false));
            for member in members {
                if member == token || out.iter().any(|(seen, _)| *seen == member) {
                    continue;
                }
                let relation = if ancestors.contains(&member) {
                    Relation::Renders
                } else if descendants.contains(&member) {
                    Relation::RenderedBy
                } else {
                    Relation::Parallel
                };
                out.push((member, relation));
            }
        }
        out.sort_unstable_by_key(|(member, _)| *member);
        out
    }

    /// Everything reachable from `start` along parents (`up`) or children,
    /// `start` itself excluded.
    fn walk(&self, start: u32, up: bool) -> Vec<u32> {
        let mut seen: Vec<u32> = Vec::new();
        let mut frontier = vec![start];
        for _ in 0..MAX_DEPTH {
            let mut next = Vec::new();
            for t in frontier.drain(..) {
                let step = if up {
                    self.parents(t)
                } else {
                    self.children(t)
                };
                for n in step {
                    if n != start && !seen.contains(&n) {
                        seen.push(n);
                        next.push(n);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        seen
    }
}
