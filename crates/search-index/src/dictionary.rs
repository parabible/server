//! A dictionary the compile interned against: a text file whose line N is the
//! string with id N.
//!
//! Every stage of the compile shares its dictionaries, so every reader of the
//! artifacts opens some of them, and each needs both directions: the string
//! of an id and the id of a string. Read into a `Vec<String>` beside a map
//! keyed by the same strings, a dictionary is held twice with every string in
//! an allocation of its own (the 2.9 MB of feature values were 23 MB in
//! 383,000 allocations). Here it is the file's text, once, with where each
//! line begins and a hash of the lines that can be asked for.

use std::path::Path;

pub struct Dictionary {
    /// The file, with any `\r\n` made `\n`.
    text: String,
    /// Where each line begins in `text`, by id, and after them where a line
    /// after the last would begin: one past the end of the last line's
    /// newline, or of the place its newline would be.
    starts: Vec<u32>,
    /// Ids hashed by their line: open addressing, at most half full so a
    /// probe is short, `FREE` where free. Only the lines `open` was told to
    /// keep are here; a line that stands twice goes by its later id.
    slots: Vec<u32>,
}

const FREE: u32 = u32::MAX;

impl Dictionary {
    /// The dictionary in the file at `path`. `findable` says, of an id and
    /// its line, whether `id` should find it: readers differ over the empty
    /// line and over id 0, which the compile keeps for "none".
    pub fn open(path: &Path, findable: impl Fn(u32, &str) -> bool) -> std::io::Result<Self> {
        Self::new(std::fs::read_to_string(path)?, findable)
    }

    /// The dictionary whose file holds `text`.
    pub fn new(mut text: String, findable: impl Fn(u32, &str) -> bool) -> std::io::Result<Self> {
        if text.contains("\r\n") {
            text = text.replace("\r\n", "\n");
        }
        if text.len() >= FREE as usize {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "a dictionary too large for 32-bit offsets",
            ));
        }
        let mut starts: Vec<u32> =
            Vec::with_capacity(text.bytes().filter(|b| *b == b'\n').count() + 2);
        if !text.is_empty() {
            starts.push(0);
        }
        starts.extend(
            text.bytes()
                .enumerate()
                .filter(|(_, byte)| *byte == b'\n')
                .map(|(at, _)| at as u32 + 1),
        );
        // A last line without a newline ends where its newline would be.
        if !text.is_empty() && !text.ends_with('\n') {
            starts.push(text.len() as u32 + 1);
        }
        starts.shrink_to_fit();
        let mut dictionary = Self {
            text,
            starts,
            slots: Vec::new(),
        };
        let kept: Vec<u32> = (0..dictionary.len() as u32)
            .filter(|id| findable(*id, dictionary.get(*id).unwrap_or("")))
            .collect();
        if !kept.is_empty() {
            let mask = (kept.len() * 2).next_power_of_two() - 1;
            let mut slots = vec![FREE; mask + 1];
            for id in kept {
                let line = dictionary.get(id).unwrap_or("");
                let mut slot = Self::hash(line) & mask;
                while slots[slot] != FREE && dictionary.get(slots[slot]) != Some(line) {
                    slot = (slot + 1) & mask;
                }
                slots[slot] = id;
            }
            dictionary.slots = slots;
        }
        Ok(dictionary)
    }

    fn hash(line: &str) -> usize {
        use std::hash::Hasher;
        let mut hasher = rustc_hash::FxHasher::default();
        hasher.write(line.as_bytes());
        hasher.finish() as usize
    }

    /// How many lines the file has: one more than the highest id.
    pub fn len(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The string with this id.
    #[inline]
    pub fn get(&self, id: u32) -> Option<&str> {
        let &[start, next] = self.starts.get(id as usize..id as usize + 2)? else {
            return None;
        };
        // SAFETY: `start` and `next` are neighbours in `starts`.
        Some(unsafe { self.line(start, next) })
    }

    /// The line that begins at `start`, where `next` is where the one after
    /// it begins. Profiles and passages read a value for every word they
    /// count, so this is as cheap as indexing a `Vec<String>` was: the checks
    /// a slice of a `str` makes were all settled when `new` cut the lines.
    ///
    /// # Safety
    ///
    /// `start` and `next` must be neighbours in `starts`. `new` took those
    /// from the text's own line breaks and nothing changes either afterwards,
    /// so `start` is 0 or one past a newline and `next - 1` is at a newline
    /// or the end of the text: in bounds, in order, and on character
    /// boundaries, a newline being one byte.
    #[inline]
    unsafe fn line(&self, start: u32, next: u32) -> &str {
        debug_assert!(self.text.get(start as usize..next as usize - 1).is_some());
        self.text.get_unchecked(start as usize..next as usize - 1)
    }

    /// The id of a string, if it is one `open` was told to keep.
    pub fn id(&self, line: &str) -> Option<u32> {
        let mask = self.slots.len().checked_sub(1)?;
        let mut slot = Self::hash(line) & mask;
        loop {
            match self.slots[slot] {
                FREE => return None,
                id if self.get(id) == Some(line) => return Some(id),
                _ => slot = (slot + 1) & mask,
            }
        }
    }

    /// Every line in id order, kept or not.
    pub fn iter(&self) -> impl Iterator<Item = &str> + '_ {
        self.starts
            .windows(2)
            // SAFETY: a window of `starts` is two neighbours.
            .map(|line| unsafe { self.line(line[0], line[1]) })
    }
}

#[cfg(test)]
mod tests {
    use super::Dictionary;
    use std::collections::HashMap;

    fn not_empty(_: u32, line: &str) -> bool {
        !line.is_empty()
    }

    /// The lines as `BufRead::lines` gives them, which is how every
    /// dictionary was read.
    fn lines(text: &str) -> Vec<String> {
        use std::io::BufRead;
        text.as_bytes().lines().map(Result::unwrap).collect()
    }

    #[test]
    fn a_dictionary_reads_as_its_lines_did() {
        for text in [
            "",
            "\n",
            "\n\n",
            "a",
            "a\n",
            "\nGEN\nGEN|1\n\nשׁמע\nGEN\n",
            "\nGEN\nGEN|1\n\nשׁמע\nGEN",
            "\r\nGEN\r\nGEN|1\r\n",
            "x\r\ny\rz\r\n\r",
        ] {
            let expected = lines(text);
            let dictionary = Dictionary::new(text.to_string(), not_empty).unwrap();
            assert_eq!(dictionary.len(), expected.len(), "{text:?}");
            assert_eq!(dictionary.is_empty(), expected.is_empty(), "{text:?}");
            assert_eq!(dictionary.iter().collect::<Vec<_>>(), expected, "{text:?}");
            for (id, line) in expected.iter().enumerate() {
                assert_eq!(dictionary.get(id as u32), Some(line.as_str()), "{text:?}");
            }
            assert_eq!(dictionary.get(expected.len() as u32), None, "{text:?}");
            // The map every reader built: a line that stands twice goes by
            // its later id.
            let ids: HashMap<&str, u32> = expected
                .iter()
                .enumerate()
                .filter(|(_, line)| !line.is_empty())
                .map(|(id, line)| (line.as_str(), id as u32))
                .collect();
            for line in expected
                .iter()
                .map(String::as_str)
                .chain(["", "GE", "GEN|", "b"])
            {
                assert_eq!(
                    dictionary.id(line),
                    ids.get(line).copied(),
                    "{text:?} {line:?}"
                );
            }
        }
    }

    #[test]
    fn only_the_lines_asked_for_are_found() {
        let text = "\nart\n\nnoun\n";
        let all = Dictionary::new(text.to_string(), |_, _| true).unwrap();
        // The later of the two empty lines.
        assert_eq!(all.id(""), Some(2));
        let after_first = Dictionary::new("art\n\nnoun\n".to_string(), |id, _| id > 0).unwrap();
        assert_eq!(after_first.id("art"), None);
        assert_eq!(after_first.get(0), Some("art"));
        assert_eq!(after_first.id(""), Some(1));
        assert_eq!(after_first.id("noun"), Some(2));
        let none = Dictionary::new(text.to_string(), |_, _| false).unwrap();
        assert_eq!(none.id("art"), None);
        assert_eq!(none.get(1), Some("art"));
    }
}
