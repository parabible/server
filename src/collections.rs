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

/// Distinct strings stored end to end, each with an id in the order it was
/// first added, and found again by hashing. A `Vec<String>` beside a map
/// keyed by the same strings holds every string twice, each in an allocation
/// of its own; this holds it once, in three allocations however many there
/// are. The hash is fixed and never decides an id, so the table is the same
/// from one process to the next.
#[derive(Debug, Default)]
pub struct StrTable {
    text: String,
    /// Where each string ends in `text`, by id.
    ends: Vec<u32>,
    /// Ids hashed by their string, open addressing, at most half full so a
    /// probe is short; `FREE` where free. Empty until the first string.
    slots: Vec<u32>,
}

const FREE: u32 = u32::MAX;

impl StrTable {
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    /// The string with this id.
    pub fn get(&self, id: u32) -> Option<&str> {
        let end = *self.ends.get(id as usize)? as usize;
        let start = match id {
            0 => 0,
            _ => *self.ends.get(id as usize - 1)? as usize,
        };
        self.text.get(start..end)
    }

    /// The id of a string already here.
    pub fn id(&self, string: &str) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        self.find(string).ok()
    }

    /// The id of `string`, added if it is new.
    pub fn insert(&mut self, string: &str) -> u32 {
        if (self.ends.len() + 1) * 2 > self.slots.len() {
            self.grow();
        }
        match self.find(string) {
            Ok(id) => id,
            Err(slot) => {
                let id = self.ends.len() as u32;
                self.text.push_str(string);
                let end = u32::try_from(self.text.len()).expect("a string table under 4 GB");
                self.ends.push(end);
                self.slots[slot] = id;
                id
            }
        }
    }

    /// Give back the room left over from growing.
    pub fn shrink_to_fit(&mut self) {
        self.text.shrink_to_fit();
        self.ends.shrink_to_fit();
    }

    /// The heap this holds, in bytes.
    pub fn heap_bytes(&self) -> usize {
        self.text.capacity() + 4 * (self.ends.capacity() + self.slots.capacity())
    }

    fn hash(string: &str) -> usize {
        use std::hash::Hasher as _;
        let mut hasher = rustc_hash::FxHasher::default();
        hasher.write(string.as_bytes());
        hasher.finish() as usize
    }

    /// The id of `string`, or the free slot it would take. Needs a slot free.
    fn find(&self, string: &str) -> Result<u32, usize> {
        let mask = self.slots.len() - 1;
        let mut slot = Self::hash(string) & mask;
        loop {
            match self.slots[slot] {
                FREE => return Err(slot),
                id if self.get(id) == Some(string) => return Ok(id),
                _ => slot = (slot + 1) & mask,
            }
        }
    }

    fn grow(&mut self) {
        let mask = (self.slots.len() * 2).max(8) - 1;
        let mut slots = vec![FREE; mask + 1];
        for id in 0..self.ends.len() as u32 {
            let mut slot = Self::hash(self.get(id).unwrap_or("")) & mask;
            while slots[slot] != FREE {
                slot = (slot + 1) & mask;
            }
            slots[slot] = id;
        }
        self.slots = slots;
    }
}

#[cfg(test)]
mod tests {
    use super::StrTable;

    #[test]
    fn strings_get_ids_in_the_order_they_first_appear() {
        let mut table = StrTable::default();
        assert_eq!(table.id("said"), None);
        assert_eq!(table.get(0), None);
        // More than the table starts with room for, so it grows; each twice.
        for round in 0..2 {
            for n in 0..3000u32 {
                assert_eq!(table.insert(&format!("word{n}")), n, "round {round}");
            }
        }
        assert_eq!(table.len(), 3000);
        for n in 0..3000u32 {
            assert_eq!(table.id(&format!("word{n}")), Some(n));
            assert_eq!(table.get(n), Some(format!("word{n}").as_str()));
        }
        assert_eq!(table.id("word3000"), None);
        assert_eq!(table.get(3000), None);
    }

    #[test]
    fn the_empty_string_is_a_string() {
        let mut table = StrTable::default();
        assert_eq!(table.insert("a"), 0);
        assert_eq!(table.insert(""), 1);
        assert_eq!(table.insert("b"), 2);
        assert_eq!(table.id(""), Some(1));
        assert_eq!(table.get(1), Some(""));
        assert_eq!(table.get(2), Some("b"));
    }
}
