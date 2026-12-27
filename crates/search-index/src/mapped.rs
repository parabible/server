//! The compiled search artifacts, mapped rather than built.
//!
//! Everything here is either an mmap or a small side table read once at open.
//! Nothing is copied into the heap per token or per scope, so resident memory
//! tracks what the kernel decides to keep rather than the size of the corpus --
//! which is the point of the exercise.
//!
//! Layout is documented in `data3/compile/src/search.rs`. This file only has to
//! agree with it, and the two are pinned to the same croaring version because
//! the Frozen bitmap layout is what gets mapped.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use croaring::{Bitmap, BitmapView, Frozen};
use memmap2::Mmap;
use roaring::RoaringBitmap;

use crate::dictionary::Dictionary;
use crate::{EditionId, ScopeKind, TextUnitId, TokenKey};

pub const N_SCOPES: usize = 5;
/// corpus_rank u8 | pad u8 x3 | position default u32 | bhs u32 | lxx u32
const SLUGMETA_BYTES: usize = 16;

#[derive(Debug, Clone, Copy, Default)]
pub struct SlugMeta {
    pub corpus_rank: u8,
    pub position_default: u32,
    pub position_bhs: u32,
    pub position_lxx: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("reading {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{0}")]
    Malformed(String),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> OpenError + '_ {
    move |source| OpenError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn map_file(path: &Path) -> Result<Mmap, OpenError> {
    let file = File::open(path).map_err(io(path))?;
    // Safety: the artifact directory is read-only for the server's lifetime.
    // A concurrent rewrite would be a deployment error, not something the type
    // system can prevent -- releases swap the directory symlink instead.
    unsafe { Mmap::map(&file) }.map_err(io(path))
}

fn read_lines(path: &Path) -> Result<Vec<String>, OpenError> {
    BufReader::new(File::open(path).map_err(io(path))?)
        .lines()
        .collect::<Result<_, _>>()
        .map_err(io(path))
}

/// Where each posting begins in its blob and how long it is: an `.idx` file,
/// `key \t offset \t len` to a line, mapped as the compiler wrote it.
///
/// Read into a map keyed by `String` the two tables were 113 MB of heap in
/// 1.1 million allocations for 35 MB of text, a third of what the server
/// held before its first request. A key is found by hashing it to its line.
struct Offsets {
    table: Mmap,
    /// Where each key's line begins in `table`, hashed by the key: open
    /// addressing, at most half full so a probe is short, `NO_LINE` where
    /// free. A key that stands twice goes to its later line.
    slots: Vec<u32>,
}

/// No line: a free slot of `Offsets::slots`.
const NO_LINE: u32 = u32::MAX;

impl Offsets {
    fn open(path: &Path) -> Result<Self, OpenError> {
        let table = map_file(path)?;
        if table.len() >= NO_LINE as usize {
            return Err(OpenError::Malformed(format!(
                "{} is too large for 32-bit offsets",
                path.display()
            )));
        }
        if let Err(err) = std::str::from_utf8(&table) {
            return Err(io(path)(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                err,
            )));
        }
        let lines = table.iter().filter(|byte| **byte == b'\n').count() + 1;
        let mask = (lines * 2).next_power_of_two() - 1;
        let mut slots = vec![NO_LINE; mask + 1];
        let mut offset = 0usize;
        for line in table.split(|byte| *byte == b'\n') {
            if let Some((key, at, len)) = Self::fields(line) {
                if Self::number(at).is_none() || Self::number(len).is_none() {
                    return Err(OpenError::Malformed(format!(
                        "{}: bad offset record for {}",
                        path.display(),
                        String::from_utf8_lossy(key)
                    )));
                }
                let mut slot = Self::hash(key) & mask;
                while slots[slot] != NO_LINE
                    && Self::fields(Self::line_at(&table, slots[slot])).map(|(other, _, _)| other)
                        != Some(key)
                {
                    slot = (slot + 1) & mask;
                }
                slots[slot] = offset as u32;
            }
            offset += line.len() + 1;
        }
        Ok(Self { table, slots })
    }

    /// A line as its key, offset and length, or `None` when it has fewer
    /// than three fields. The key may itself contain tabs (feature values
    /// are arbitrary text), so the two numbers are taken from the right.
    fn fields(line: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let mut parts = line.rsplitn(3, |byte| *byte == b'\t');
        let (len, offset, key) = (parts.next()?, parts.next()?, parts.next()?);
        Some((key, offset, len))
    }

    fn number(field: &[u8]) -> Option<usize> {
        std::str::from_utf8(field).ok()?.parse().ok()
    }

    fn hash(key: &[u8]) -> usize {
        use std::hash::Hasher;
        let mut hasher = rustc_hash::FxHasher::default();
        hasher.write(key);
        hasher.finish() as usize
    }

    /// The line of `table` that begins at `offset`, without its newline.
    fn line_at(table: &[u8], offset: u32) -> &[u8] {
        let rest = table.get(offset as usize..).unwrap_or_default();
        &rest[..rest
            .iter()
            .position(|byte| *byte == b'\n')
            .unwrap_or(rest.len())]
    }

    /// The offset and length recorded for `key`.
    fn get(&self, key: &str) -> Option<(usize, usize)> {
        let key = key.as_bytes();
        let mask = self.slots.len().checked_sub(1)?;
        let mut slot = Self::hash(key) & mask;
        loop {
            match self.slots[slot] {
                NO_LINE => return None,
                offset => match Self::fields(Self::line_at(&self.table, offset)) {
                    Some((found, at, len)) if found == key => {
                        return Some((Self::number(at)?, Self::number(len)?))
                    }
                    _ => slot = (slot + 1) & mask,
                },
            }
        }
    }

    /// Every key with its offset and length, in no order that means
    /// anything, as the map this replaced gave them.
    fn iter(&self) -> impl Iterator<Item = (&str, usize, usize)> + '_ {
        let lines = self
            .slots
            .iter()
            .copied()
            .filter(|offset| *offset != NO_LINE);
        lines.filter_map(|offset| {
            let (key, at, len) = Self::fields(Self::line_at(&self.table, offset))?;
            Some((
                std::str::from_utf8(key).ok()?,
                Self::number(at)?,
                Self::number(len)?,
            ))
        })
    }
}

/// A u32 array file, viewed in place.
struct U32Map(Mmap);

impl U32Map {
    fn open(path: &Path) -> Result<Self, OpenError> {
        let map = map_file(path)?;
        if map.len() % 4 != 0 {
            return Err(OpenError::Malformed(format!(
                "{} is not a whole number of u32s",
                path.display()
            )));
        }
        Ok(Self(map))
    }

    fn get(&self, i: usize) -> Option<u32> {
        let base = i * 4;
        let bytes = self.0.get(base..base + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    fn len(&self) -> usize {
        self.0.len() / 4
    }
}

pub struct MappedIndex {
    editions: Vec<String>,
    edition_ids: HashMap<String, EditionId>,
    /// `slugs.txt`: a text unit's slug by its id, and back.
    slugs: Dictionary,

    /// Feature name (as the compiler saw it) -> its dictionary index.
    features: HashMap<String, usize>,

    bitmaps: Mmap,
    bitmap_idx: Offsets,
    scopepost: Mmap,
    scopepost_idx: Offsets,

    tok2scope: Vec<U32Map>,
    tok2unit: U32Map,
    tok2local: U32Map,
    segoff: Vec<U32Map>,
    segdata: Vec<U32Map>,
    scoperaw: Vec<U32Map>,
    slugmeta: Mmap,

    /// edition id -> [lo, hi) token range. Tokens are numbered in edition order,
    /// so this is both the edition filter and the token -> edition lookup.
    edition_ranges: Vec<(EditionId, u32, u32)>,
    token_count: u32,

    /// The compiler numbers parallel scopes densely over the slugs it saw in the
    /// token scan, while the query engine uses the slug id itself as the parallel
    /// scope id. Everything public here speaks slug ids; this is the translation
    /// into the artifacts' numbering. Slugs with no tokens map to `u32::MAX`.
    slug_to_parallel: Vec<u32>,

    /// edition id -> the text units it has tokens in. Lets a range that covers
    /// an edition entirely be recognised without materialising its tokens.
    edition_units: Vec<RoaringBitmap>,
}

impl MappedIndex {
    pub fn open(dir: &Path) -> Result<Self, OpenError> {
        let editions = read_lines(&dir.join("editions.txt"))?;
        let edition_ids = editions
            .iter()
            .enumerate()
            .skip(1)
            .map(|(i, slug)| (slug.clone(), EditionId(i as u16)))
            .collect();

        let slugs_path = dir.join("slugs.txt");
        let slugs = Dictionary::open(&slugs_path, |id, _| id > 0).map_err(io(&slugs_path))?;

        // The compiler names features after the token columns, so `case` arrives
        // as `case_`. Canonicalise on open, since the query side normalises the
        // other way and the two must meet somewhere.
        let mut features = HashMap::new();
        for line in read_lines(&dir.join("features.idx"))? {
            if let Some((index, name)) = line.split_once('\t') {
                let Ok(index) = index.parse() else {
                    return Err(OpenError::Malformed(format!("bad feature index: {line}")));
                };
                features.insert(crate::normalize_feature_key(name).to_string(), index);
            }
        }

        let scope_files = |stem: &str| -> Result<Vec<U32Map>, OpenError> {
            (0..N_SCOPES)
                .map(|k| U32Map::open(&dir.join(format!("{stem}.{k}.u32"))))
                .collect()
        };

        let mut edition_ranges = Vec::new();
        for line in read_lines(&dir.join("edranges.idx"))? {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() != 3 {
                continue;
            }
            let (Ok(id), Ok(lo), Ok(hi)) =
                (parts[0].parse::<u16>(), parts[1].parse(), parts[2].parse())
            else {
                return Err(OpenError::Malformed(format!("bad edition range: {line}")));
            };
            edition_ranges.push((EditionId(id), lo, hi));
        }
        let token_count = edition_ranges.iter().map(|r| r.2).max().unwrap_or(0);

        let mut index = Self {
            editions,
            edition_ids,
            slugs,
            features,
            bitmaps: map_file(&dir.join("bitmaps.bin"))?,
            bitmap_idx: Offsets::open(&dir.join("bitmaps.idx"))?,
            scopepost: map_file(&dir.join("scopepost.bin"))?,
            scopepost_idx: Offsets::open(&dir.join("scopepost.idx"))?,
            tok2scope: scope_files("tok2scope")?,
            tok2unit: U32Map::open(&dir.join("tok2unit.u32"))?,
            tok2local: U32Map::open(&dir.join("tok2local.u32"))?,
            segoff: scope_files("segoff")?,
            segdata: scope_files("segdata")?,
            scoperaw: scope_files("scoperaw")?,
            slugmeta: map_file(&dir.join("slugmeta.bin"))?,
            edition_ranges,
            token_count,
            slug_to_parallel: Vec::new(),
            edition_units: Vec::new(),
        };

        if index.tok2unit.len() != index.token_count as usize {
            return Err(OpenError::Malformed(format!(
                "tok2unit covers {} tokens but the edition ranges cover {}",
                index.tok2unit.len(),
                index.token_count
            )));
        }

        // scoperaw.4 is parallel-dense -> slug; invert it.
        index.slug_to_parallel = vec![u32::MAX; index.slugs.len()];
        let parallel = &index.scoperaw[scope_index(ScopeKind::Parallel)];
        for dense in 0..parallel.len() {
            let Some(slug) = parallel.get(dense) else {
                continue;
            };
            let Some(slot) = index.slug_to_parallel.get_mut(slug as usize) else {
                return Err(OpenError::Malformed(format!(
                    "parallel scope {dense} names slug {slug}, beyond the {} in slugs.txt",
                    index.slugs.len()
                )));
            };
            if *slot != u32::MAX {
                return Err(OpenError::Malformed(format!(
                    "slug {slug} is named by two parallel scopes"
                )));
            }
            *slot = dense as u32;
        }

        // One pass over tok2unit, a few milliseconds at open, so that
        // `range=bible` over Bible editions can be seen for the no-op it is.
        let edition_count = index
            .edition_ranges
            .iter()
            .map(|(id, _, _)| id.0 as usize + 1)
            .max()
            .unwrap_or(0);
        index.edition_units = vec![RoaringBitmap::new(); edition_count];
        for (id, lo, hi) in &index.edition_ranges {
            // Tokens of an edition run in reading order, so consecutive ones
            // mostly share a unit; dropping those repeats leaves a list the size
            // of the edition's verses to sort rather than of its tokens.
            let mut units = Vec::with_capacity(32_768);
            for uuid in *lo..*hi {
                match index.tok2unit.get(uuid as usize) {
                    None | Some(0) => {}
                    Some(unit) if units.last() == Some(&unit) => {}
                    Some(unit) => units.push(unit),
                }
            }
            units.sort_unstable();
            units.dedup();
            index.edition_units[id.0 as usize] =
                RoaringBitmap::from_sorted_iter(units).unwrap_or_default();
        }
        Ok(index)
    }

    /// Text units an edition has tokens in.
    pub fn edition_text_units(&self, id: EditionId) -> Option<&RoaringBitmap> {
        self.edition_units.get(id.0 as usize)
    }

    pub fn token_count(&self) -> u32 {
        self.token_count
    }

    pub fn edition_count(&self) -> usize {
        self.editions.len()
    }

    pub fn edition_id(&self, slug: &str) -> Option<EditionId> {
        self.edition_ids.get(slug).copied()
    }

    pub fn edition_slug(&self, id: EditionId) -> Option<&str> {
        self.editions.get(id.0 as usize).map(String::as_str)
    }

    pub fn text_unit_count(&self) -> usize {
        self.slugs.len()
    }

    pub fn text_unit_id(&self, slug: &str) -> Option<TextUnitId> {
        self.slugs.id(slug).map(TextUnitId)
    }

    pub fn text_unit_slug(&self, id: TextUnitId) -> Option<&str> {
        self.slugs.get(id.0)
    }

    pub fn slug_meta(&self, id: TextUnitId) -> SlugMeta {
        let base = id.0 as usize * SLUGMETA_BYTES;
        let Some(rec) = self.slugmeta.get(base..base + SLUGMETA_BYTES) else {
            return SlugMeta::default();
        };
        let word = |i: usize| u32::from_le_bytes(rec[i..i + 4].try_into().unwrap());
        SlugMeta {
            corpus_rank: rec[0],
            position_default: word(4),
            position_bhs: word(8),
            position_lxx: word(12),
        }
    }

    /// Tokens of one edition. The numbering is edition-ordered, so this is a
    /// range insert rather than a stored posting list.
    pub fn edition_tokens(&self, id: EditionId) -> RoaringBitmap {
        let mut bitmap = RoaringBitmap::new();
        if let Some((_, lo, hi)) = self.edition_ranges.iter().find(|r| r.0 == id) {
            bitmap.insert_range(*lo..*hi);
        }
        bitmap
    }

    pub fn token_edition(&self, uuid: u32) -> Option<EditionId> {
        self.edition_ranges
            .iter()
            .find(|(_, lo, hi)| (*lo..*hi).contains(&uuid))
            .map(|(id, _, _)| *id)
    }

    pub fn token_key(&self, uuid: u32) -> Option<TokenKey> {
        Some(TokenKey {
            edition: self.token_edition(uuid)?,
            token_id: self.tok2local.get(uuid as usize)?,
        })
    }

    pub fn token_text_unit(&self, uuid: u32) -> Option<TextUnitId> {
        match self.tok2unit.get(uuid as usize) {
            None | Some(0) => None,
            Some(id) => Some(TextUnitId(id)),
        }
    }

    /// Scope id of a token, or `None` where it has no scope at this level.
    /// The artifacts spell that `u32::MAX`, because 0 is a real scope.
    ///
    /// Parallel answers in slug ids, which is what the query engine uses.
    pub fn token_scope(&self, uuid: u32, scope: ScopeKind) -> Option<u32> {
        if matches!(scope, ScopeKind::Parallel) {
            return self.token_text_unit(uuid).map(|unit| unit.0);
        }
        match self.tok2scope[scope_index(scope)].get(uuid as usize) {
            None | Some(u32::MAX) => None,
            Some(id) => Some(id),
        }
    }

    /// One past the largest scope id, so callers can index by scope id.
    pub fn scope_capacity(&self, scope: ScopeKind) -> usize {
        match scope {
            ScopeKind::Parallel => self.slugs.len(),
            _ => self.scoperaw[scope_index(scope)].len(),
        }
    }

    /// The scope's source node id -- the last tie-break when hits sort equally.
    /// A parallel scope is its text unit, so it is its own id.
    pub fn scope_raw_id(&self, scope: ScopeKind, id: u32) -> u32 {
        match scope {
            ScopeKind::Parallel => id,
            _ => self.scoperaw[scope_index(scope)]
                .get(id as usize)
                .unwrap_or(0),
        }
    }

    /// Translate a public scope id into the artifacts' numbering.
    fn dense_scope(&self, scope: ScopeKind, id: u32) -> Option<u32> {
        match scope {
            ScopeKind::Parallel => match self.slug_to_parallel.get(id as usize) {
                None | Some(&u32::MAX) => None,
                Some(&dense) => Some(dense),
            },
            _ => Some(id),
        }
    }

    /// Members of a scope, as contiguous `[lo, hi]` token runs.
    fn scope_segments(&self, scope: ScopeKind, id: u32) -> impl Iterator<Item = (u32, u32)> + '_ {
        let kind = scope_index(scope);
        let dense = self.dense_scope(scope, id);
        let (start, end) = match dense {
            Some(dense) => (
                self.segoff[kind].get(dense as usize).unwrap_or(0) as usize,
                self.segoff[kind].get(dense as usize + 1).unwrap_or(0) as usize,
            ),
            None => (0, 0),
        };
        (start..end).filter_map(move |i| {
            let lo = self.segdata[kind].get(i * 2)?;
            let hi = self.segdata[kind].get(i * 2 + 1)?;
            Some((lo, hi))
        })
    }

    pub fn scope_tokens(&self, scope: ScopeKind, id: u32) -> RoaringBitmap {
        let mut bitmap = RoaringBitmap::new();
        self.scope_tokens_into(scope, id, &mut bitmap);
        bitmap
    }

    /// Accumulate into an existing bitmap. A corpus-wide range covers tens of
    /// thousands of text units, and allocating one bitmap per unit just to OR it
    /// away dominated those queries.
    pub fn scope_tokens_into(&self, scope: ScopeKind, id: u32, out: &mut RoaringBitmap) {
        for (lo, hi) in self.scope_segments(scope, id) {
            out.insert_range(lo..hi.saturating_add(1));
        }
    }

    /// The edition a scope belongs to. Syntactic scope ids are edition-local, so
    /// any member token answers; the lowest is used because it is also the sort key.
    pub fn scope_edition(&self, scope: ScopeKind, id: u32) -> Option<EditionId> {
        self.scope_segments(scope, id)
            .next()
            .and_then(|(lo, _)| self.token_edition(lo))
    }

    pub fn scope_text_units(&self, scope: ScopeKind, id: u32) -> Vec<TextUnitId> {
        if matches!(scope, ScopeKind::Parallel) {
            return vec![TextUnitId(id)];
        }
        #[allow(clippy::let_and_return)]
        let mut units: Vec<TextUnitId> = self
            .scope_segments(scope, id)
            .flat_map(|(lo, hi)| (lo..=hi).filter_map(|uuid| self.token_text_unit(uuid)))
            .collect();
        units.sort_unstable();
        units.dedup();
        units
    }

    /// Tokens of a text unit. The parallel scope is keyed by text unit, so its
    /// segments already are exactly this.
    pub fn text_unit_tokens(&self, id: TextUnitId) -> RoaringBitmap {
        self.scope_tokens(ScopeKind::Parallel, id.0)
    }

    /// Matching members of a text unit, without allocating its token bitmap.
    /// Each segment belongs entirely to the unit, so only the filter's tokens
    /// within that segment need to be visited.
    pub fn text_unit_matching_tokens<'a>(
        &'a self,
        id: TextUnitId,
        filter: &'a RoaringBitmap,
    ) -> impl Iterator<Item = u32> + 'a {
        self.scope_segments(ScopeKind::Parallel, id.0)
            .flat_map(move |(lo, hi)| filter.range(lo..=hi))
    }

    /// Scope postings come out in the artifacts' parallel numbering; the rest of
    /// the API speaks slug ids.
    fn parallel_to_slug(&self, dense: u32) -> Option<u32> {
        self.scoperaw[scope_index(ScopeKind::Parallel)].get(dense as usize)
    }

    fn view(map: &Mmap, offset: usize, len: usize) -> Option<RoaringBitmap> {
        let bytes = map.get(offset..offset + len)?;
        // Safety: written by pb3-compile with the pinned croaring version, and
        // the writer pads every entry to the 32-byte alignment Frozen requires.
        let view = unsafe { BitmapView::deserialize::<Frozen>(bytes) };
        Some(to_roaring(&view))
    }

    /// Whether the index has a feature by this name, as a query names it
    /// (`case`, or the column name `case_`).
    pub fn has_feature(&self, name: &str) -> bool {
        self.features
            .contains_key(crate::normalize_feature_key(name))
    }

    /// The features the index has, in dictionary order.
    pub fn feature_names(&self) -> Vec<&str> {
        let mut names: Vec<(&usize, &String)> = self.features.iter().map(|(n, i)| (i, n)).collect();
        names.sort_unstable();
        names.into_iter().map(|(_, n)| n.as_str()).collect()
    }

    /// Tokens carrying a feature value. `None` distinguishes "no such value" --
    /// which makes the whole term empty -- from "value present but no tokens".
    pub fn feature_tokens(&self, feature: &str, value: &str) -> Option<RoaringBitmap> {
        let fi = self.features.get(feature)?;
        let (offset, len) = self.bitmap_idx.get(&format!("f{fi}:{value}"))?;
        Self::view(&self.bitmaps, offset, len)
    }

    /// Scopes containing a token with this feature value.
    ///
    /// These postings are not partitioned by edition. The union over all
    /// editions is a superset of the union over the queried ones, and
    /// candidates are afterwards verified against edition-filtered token sets,
    /// so a scope from an unqueried edition counts zero and drops out. The
    /// result is identical; only the candidate set is wider.
    pub fn feature_scopes(
        &self,
        scope: ScopeKind,
        feature: &str,
        value: &str,
    ) -> Option<RoaringBitmap> {
        let fi = self.features.get(feature)?;
        let kind = scope_index(scope);
        let (offset, len) = self.scopepost_idx.get(&format!("s{kind}:{fi}:{value}"))?;
        let posted = Self::view(&self.scopepost, offset, len)?;
        if !matches!(scope, ScopeKind::Parallel) {
            return Some(posted);
        }
        let mut out = RoaringBitmap::new();
        for dense in posted.iter() {
            if let Some(slug) = self.parallel_to_slug(dense) {
                out.insert(slug);
            }
        }
        Some(out)
    }
}

/// What a search term can ask for, edition by edition: every feature value
/// with postings and how many of an edition's tokens carry it, and the scopes
/// an edition's tokens belong to. Read off the postings, so it is whatever the
/// artifacts hold rather than a list someone has to keep up.
pub struct Vocabulary {
    /// Feature names by dictionary index, as a query names them (`case`).
    pub features: Vec<String>,
    /// (feature index, value) of each posting, in that order: of two
    /// postings of one feature, the lesser has the lesser value.
    pub postings: Vec<(usize, String)>,
    /// Edition id -> (posting, tokens of the edition carrying it). Postings
    /// the edition has no tokens in are left out.
    counts: Vec<Vec<(u32, u32)>>,
    /// Edition id -> the scopes at least one of its tokens belongs to.
    scopes: Vec<Vec<ScopeKind>>,
}

impl Vocabulary {
    /// (posting, tokens carrying it) for each posting the edition has.
    pub fn counts(&self, id: EditionId) -> &[(u32, u32)] {
        self.counts.get(id.0 as usize).map_or(&[], Vec::as_slice)
    }

    pub fn scopes(&self, id: EditionId) -> &[ScopeKind] {
        self.scopes.get(id.0 as usize).map_or(&[], Vec::as_slice)
    }
}

impl MappedIndex {
    /// One pass over the postings, a fraction of a second; callers cache it.
    pub fn vocabulary(&self) -> Vocabulary {
        let mut features = vec![String::new(); self.features.values().max().map_or(0, |i| i + 1)];
        for (name, &index) in &self.features {
            features[index] = name.clone();
        }

        // Edition ranges in token order, so a posting's [min, max] picks out the
        // few editions worth asking: most values live in one language.
        let mut ranges = self.edition_ranges.clone();
        ranges.sort_unstable_by_key(|r| r.1);
        let edition_count = ranges
            .iter()
            .map(|r| r.0 .0 as usize + 1)
            .max()
            .unwrap_or(0);

        // By feature and then value, so that a posting's number says where
        // its value stands among its feature's: whoever lists a feature's
        // values in their order (after their counts, as `/v1/features` does)
        // compares two numbers and no text.
        let mut keyed: Vec<(usize, &str, usize, usize)> = self
            .bitmap_idx
            .iter()
            .filter_map(|(key, offset, len)| {
                let (feature, value) = key.strip_prefix('f')?.split_once(':')?;
                let feature = feature.parse::<usize>().ok()?;
                let named = !features.get(feature).is_none_or(String::is_empty);
                named.then_some((feature, value, offset, len))
            })
            .collect();
        keyed.sort_unstable();

        let mut postings = Vec::new();
        let mut counts = vec![Vec::new(); edition_count];
        for (feature, value, offset, len) in keyed {
            let Some(bytes) = self.bitmaps.get(offset..offset + len) else {
                continue;
            };
            // Safety: as in `view`.
            let view = unsafe { BitmapView::deserialize::<Frozen>(bytes) };
            let (Some(min), Some(max)) = (view.minimum(), view.maximum()) else {
                continue;
            };
            let posting = postings.len() as u32;
            postings.push((feature, value.to_string()));
            let first = ranges.partition_point(|r| r.2 <= min);
            for &(id, lo, hi) in ranges[first..].iter().take_while(|r| r.1 <= max) {
                let n = view.range_cardinality(lo..hi);
                if n > 0 {
                    counts[id.0 as usize].push((posting, n as u32));
                }
            }
        }

        let mut scopes = vec![Vec::new(); edition_count];
        for &(id, lo, hi) in &ranges {
            scopes[id.0 as usize] = [
                ScopeKind::Phrase,
                ScopeKind::Clause,
                ScopeKind::Sentence,
                ScopeKind::Verse,
                ScopeKind::Parallel,
            ]
            .into_iter()
            .filter(|&scope| (lo..hi).any(|uuid| self.token_scope(uuid, scope).is_some()))
            .collect();
        }

        Vocabulary {
            features,
            postings,
            counts,
            scopes,
        }
    }
}

fn scope_index(scope: ScopeKind) -> usize {
    match scope {
        ScopeKind::Phrase => 0,
        ScopeKind::Clause => 1,
        ScopeKind::Sentence => 2,
        ScopeKind::Verse => 3,
        ScopeKind::Parallel => 4,
    }
}

/// The artifacts are CRoaring; the query engine is the `roaring` crate.
///
/// CRoaring can dump a whole bitmap into a sorted slice in one pass, and
/// `roaring` can absorb a sorted sequence without searching for the insertion
/// point. Going value-by-value instead costs about 2x on the broad postings --
/// `part_of_speech=verb` is 216k values, and these conversions sit on the hot
/// path of every query.
fn to_roaring(view: &BitmapView) -> RoaringBitmap {
    RoaringBitmap::from_sorted_iter(view.to_vec()).unwrap_or_default()
}

/// Only used to build a bitmap for tests; keeps croaring out of the public API.
#[doc(hidden)]
pub fn croaring_from(values: &[u32]) -> Bitmap {
    Bitmap::of(values)
}

#[cfg(test)]
mod offsets_tests {
    use super::{Offsets, OpenError};

    fn offsets(name: &str, text: &[u8]) -> Result<Offsets, OpenError> {
        let path =
            std::env::temp_dir().join(format!("pb3-offsets-{}-{name}.idx", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let opened = Offsets::open(&path);
        std::fs::remove_file(&path).unwrap();
        opened
    }

    #[test]
    fn a_key_is_found_wherever_its_line_stands() {
        let text = "f0:noun\t0\t16\nf0:verb\t16\t8\ns4:2:to fill, fulfill\t24\t248\nf10:\t272\t5\n";
        for (name, text) in [
            ("ended", text.to_string()),
            ("unended", text.trim_end().to_string()),
            ("crlf", text.replace('\n', "\r\n")),
        ] {
            let table = offsets(name, text.as_bytes()).unwrap();
            assert_eq!(table.get("f0:noun"), Some((0, 16)));
            assert_eq!(table.get("f0:verb"), Some((16, 8)));
            assert_eq!(table.get("s4:2:to fill, fulfill"), Some((24, 248)));
            assert_eq!(table.get("f10:"), Some((272, 5)));
            for missing in [
                "",
                "f0",
                "f0:",
                "f0:nou",
                "f0:nouns",
                "f0:noun\t0",
                "f1:noun",
            ] {
                assert_eq!(table.get(missing), None, "{missing:?}");
            }
        }
    }

    #[test]
    fn a_key_may_hold_tabs_and_a_later_line_replaces_an_earlier() {
        let table = offsets(
            "tabs",
            b"f3:a\tb\t1\t2\nshort\t7\nf3:a\t3\t4\n\nf3:a\tb\t5\t6\n",
        )
        .unwrap();
        assert_eq!(table.get("f3:a\tb"), Some((5, 6)));
        assert_eq!(table.get("f3:a"), Some((3, 4)));
        // A line of two fields is no record, as it never was.
        assert_eq!(table.get("short"), None);
        let mut listed = table.iter().collect::<Vec<_>>();
        listed.sort_unstable();
        assert_eq!(listed, vec![("f3:a", 3, 4), ("f3:a\tb", 5, 6)]);
    }

    #[test]
    fn a_record_whose_numbers_are_not_numbers_is_refused() {
        for text in ["f0:noun\tx\t16\n", "f0:noun\t0\t-1\n", "f0:noun\t0\t\n"] {
            assert!(matches!(
                offsets("bad", text.as_bytes()),
                Err(OpenError::Malformed(_))
            ));
        }
    }

    /// Both of the artifacts' tables answer as the map read from their lines
    /// did: every key with its own numbers, and nothing else when listed.
    /// Needs the compiled artifacts and passes vacuously without.
    #[test]
    fn the_artifacts_tables_answer_as_their_lines_read() {
        let dir = std::env::var("PB3_ARTIFACT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../data3/build/artifacts")
            });
        for name in ["bitmaps.idx", "scopepost.idx"] {
            let Ok(lines) = super::read_lines(&dir.join(name)) else {
                return;
            };
            let mut read: std::collections::HashMap<&str, (usize, usize)> = Default::default();
            for line in &lines {
                let mut parts = line.rsplitn(3, '\t');
                let (Some(len), Some(offset), Some(key)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                read.insert(key, (offset.parse().unwrap(), len.parse().unwrap()));
            }
            assert!(!read.is_empty());
            let table = Offsets::open(&dir.join(name)).unwrap();
            for (key, numbers) in &read {
                assert_eq!(table.get(key), Some(*numbers), "{name}: {key}");
            }
            let mut listed = 0usize;
            for (key, offset, len) in table.iter() {
                assert_eq!(read.get(key), Some(&(offset, len)), "{name}: {key}");
                listed += 1;
            }
            assert_eq!(listed, read.len(), "{name}");
        }
    }

    /// The artifacts' postings are numbered by feature and then value, which
    /// is what lets a list of a feature's values be ordered by number. Needs
    /// the compiled artifacts and passes vacuously without.
    #[test]
    fn the_artifacts_postings_stand_in_the_order_of_their_values() {
        let dir = std::env::var("PB3_ARTIFACT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../data3/build/artifacts")
            });
        let Ok(index) = super::MappedIndex::open(&dir) else {
            return;
        };
        let vocabulary = index.vocabulary();
        assert!(!vocabulary.postings.is_empty());
        assert!(vocabulary.postings.windows(2).all(|two| two[0] < two[1]));
    }

    #[test]
    fn an_empty_table_holds_nothing() {
        let table = offsets("empty", b"").unwrap();
        assert_eq!(table.get("f0:noun"), None);
        assert_eq!(table.iter().count(), 0);
    }
}
