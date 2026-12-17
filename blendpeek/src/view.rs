//! A typed view of one struct instance inside the file. Fields are looked up
//! by name through SDNA. Paths use `.` to step into embedded structs and `|`
//! for alternatives, so one call covers renamed fields across versions:
//! `mesh.int("totvert|verts_num")`, `scene.int("r.sfra")`.

use std::collections::HashSet;

use crate::dna::{Field, StructDef};
use crate::file::BlendFile;

/// Upper bound when walking linked lists, so corrupt files can't loop forever.
const LIST_LIMIT: usize = 1_000_000;

#[derive(Clone, Copy)]
pub struct SRef<'a> {
    pub f: &'a BlendFile,
    /// Struct index into `f.dna.structs`.
    pub s: usize,
    /// Absolute offset in `f.data`.
    pub off: usize,
    /// Index of the block holding this struct.
    pub block: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scalar {
    I(i64),
    F(f64),
}

impl Scalar {
    pub fn as_f64(self) -> f64 {
        match self {
            Scalar::I(i) => i as f64,
            Scalar::F(f) => f,
        }
    }
    pub fn as_i64(self) -> i64 {
        match self {
            Scalar::I(i) => i,
            Scalar::F(f) => f as i64,
        }
    }
}

impl<'a> SRef<'a> {
    pub fn def(&self) -> &'a StructDef {
        &self.f.dna.structs[self.s]
    }

    pub fn type_name(&self) -> &'a str {
        &self.def().name
    }

    /// The address this struct had when the file was saved.
    pub fn addr(&self) -> u64 {
        let bl = &self.f.blocks[self.block];
        bl.old.wrapping_add((self.off - bl.start) as u64)
    }

    /// Resolves a field path to the field and its absolute offset.
    pub fn field(&self, path: &str) -> Option<(&'a Field, usize)> {
        let dna = &self.f.dna;
        let mut s = self.s;
        let mut off = self.off;
        let mut segs = path.split('.').peekable();
        loop {
            let seg = segs.next()?;
            let def = &dna.structs[s];
            let fld = seg.split('|').find_map(|alt| def.field(alt))?;
            let foff = off + fld.offset;
            if segs.peek().is_none() {
                return Some((fld, foff));
            }
            if fld.is_ptr() {
                return None;
            }
            s = (*dna.struct_of_type.get(fld.type_idx)?)?;
            off = foff;
        }
    }

    pub fn has(&self, path: &str) -> bool {
        self.field(path).is_some()
    }

    /// An embedded (non-pointer) struct field.
    pub fn sub(&self, path: &str) -> Option<SRef<'a>> {
        let (fld, off) = self.field(path)?;
        if fld.is_ptr() {
            return None;
        }
        let s = (*self.f.dna.struct_of_type.get(fld.type_idx)?)?;
        Some(SRef { f: self.f, s, off, block: self.block })
    }

    /// Element `i` of an embedded struct array field.
    pub fn sub_at(&self, path: &str, i: usize) -> Option<SRef<'a>> {
        let (fld, off) = self.field(path)?;
        if fld.is_ptr() || i >= fld.count() {
            return None;
        }
        let s = (*self.f.dna.struct_of_type.get(fld.type_idx)?)?;
        Some(SRef { f: self.f, s, off: off + i * fld.elem_size(), block: self.block })
    }

    pub fn scalar_at(&self, fld: &Field, off: usize) -> Option<Scalar> {
        read_scalar(self.f, fld, off)
    }

    pub fn scalars(&self, path: &str) -> Option<Vec<Scalar>> {
        let (fld, off) = self.field(path)?;
        if fld.is_ptr() {
            return None;
        }
        let es = fld.elem_size();
        (0..fld.count()).map(|i| read_scalar(self.f, fld, off + i * es)).collect()
    }

    pub fn int(&self, path: &str) -> Option<i64> {
        let (fld, off) = self.field(path)?;
        if fld.is_ptr() {
            return None;
        }
        read_scalar(self.f, fld, off).map(Scalar::as_i64)
    }

    pub fn float(&self, path: &str) -> Option<f64> {
        let (fld, off) = self.field(path)?;
        if fld.is_ptr() {
            return None;
        }
        read_scalar(self.f, fld, off).map(Scalar::as_f64)
    }

    pub fn floats(&self, path: &str) -> Option<Vec<f64>> {
        Some(self.scalars(path)?.into_iter().map(Scalar::as_f64).collect())
    }

    pub fn ints(&self, path: &str) -> Option<Vec<i64>> {
        Some(self.scalars(path)?.into_iter().map(Scalar::as_i64).collect())
    }

    /// A `char name[N]` array, or a `char *` pointing at a string block.
    pub fn string(&self, path: &str) -> Option<String> {
        let (fld, off) = self.field(path)?;
        if fld.ptr == 1 && !fld.func && fld.dims.is_empty() {
            let raw = self.raw_ptr_data(fld, off)?;
            return Some(c_string(raw));
        }
        if fld.is_ptr() {
            return None;
        }
        let raw = self.f.data.get(off..off + fld.size)?;
        Some(c_string(raw))
    }

    fn raw_ptr_data(&self, fld: &Field, off: usize) -> Option<&'a [u8]> {
        let p = self.f.bytes().ptr(off, self.f.header.ptr_size)?;
        let _ = fld;
        let bi = self.f.lookup(self.block, p, false)?;
        Some(self.f.block_data(bi))
    }

    /// The bytes of the block a pointer field points at.
    pub fn raw(&self, path: &str) -> Option<&'a [u8]> {
        let (fld, off) = self.field(path)?;
        if !fld.is_ptr() {
            return None;
        }
        self.raw_ptr_data(fld, off)
    }

    /// Raw pointer value (0 if null or missing).
    pub fn ptr(&self, path: &str) -> u64 {
        self.field(path)
            .filter(|(fld, _)| fld.is_ptr() && fld.dims.is_empty())
            .and_then(|(_, off)| self.f.bytes().ptr(off, self.f.header.ptr_size))
            .unwrap_or(0)
    }

    /// Follows a single pointer field to the struct it points at.
    pub fn deref(&self, path: &str) -> Option<SRef<'a>> {
        let (fld, off) = self.field(path)?;
        if fld.ptr != 1 || fld.func || !fld.dims.is_empty() {
            return None;
        }
        let p = self.f.bytes().ptr(off, self.f.header.ptr_size)?;
        self.f.resolve(self.block, p, &fld.ty)
    }

    /// Follows a pointer to an array of `count` structs (e.g. `Attribute *attrs`
    /// with a separate count field), bounded by the size of the target block.
    pub fn deref_array(&self, path: &str, count: usize) -> Vec<SRef<'a>> {
        let Some(first) = self.deref(path) else { return Vec::new() };
        let size = first.def().size;
        if size == 0 {
            return vec![first];
        }
        let bl = &self.f.blocks[first.block];
        let max = (bl.start + bl.len).saturating_sub(first.off) / size;
        (0..count.min(max)).map(|i| SRef { off: first.off + i * size, ..first }).collect()
    }

    /// All structs in the block a pointer points at (uses the block's `nr`).
    pub fn deref_all(&self, path: &str) -> Vec<SRef<'a>> {
        let Some(first) = self.deref(path) else { return Vec::new() };
        let nr = self.f.blocks[first.block].nr;
        self.deref_array(path, nr.max(1))
    }

    /// Items of a `ListBase` field (follows `first` then each item's `next`).
    pub fn list(&self, path: &str) -> Vec<SRef<'a>> {
        let Some(lb) = self.sub(path) else { return Vec::new() };
        let mut out = Vec::new();
        let mut cur = lb.ptr("first");
        let mut seen = HashSet::new();
        let ps = self.f.header.ptr_size;
        while cur != 0 && out.len() < LIST_LIMIT && seen.insert(cur) {
            let Some(item) = self.f.resolve(self.block, cur, "void") else { break };
            // ListBase items always start with their `next` pointer, even when
            // it sits inside an embedded header struct (e.g. `modifier.next`).
            cur = self.f.bytes().ptr(item.off, ps).unwrap_or(0);
            out.push(item);
        }
        out
    }

    /// Number of items in a `ListBase` without materializing them.
    pub fn list_len(&self, path: &str) -> usize {
        self.list(path).len()
    }

    /// A `T **field` array of `count` pointers stored in its own block.
    pub fn ptr_array(&self, path: &str, count: usize) -> Vec<Option<SRef<'a>>> {
        let Some((fld, off)) = self.field(path) else { return Vec::new() };
        if fld.ptr < 2 {
            return Vec::new();
        }
        let ps = self.f.header.ptr_size;
        let Some(p) = self.f.bytes().ptr(off, ps) else { return Vec::new() };
        let Some(bi) = self.f.lookup(self.block, p, false) else { return Vec::new() };
        let bl = &self.f.blocks[bi];
        let n = count.min(bl.len / ps);
        (0..n)
            .map(|i| {
                let q = self.f.bytes().ptr(bl.start + i * ps, ps)?;
                self.f.resolve(self.block, q, &fld.ty)
            })
            .collect()
    }

    /// Pointers stored inline, e.g. `Material *mat[16]`.
    pub fn ptr_inline(&self, path: &str) -> Vec<Option<SRef<'a>>> {
        let Some((fld, off)) = self.field(path) else { return Vec::new() };
        if fld.ptr != 1 || fld.dims.is_empty() {
            return Vec::new();
        }
        let ps = self.f.header.ptr_size;
        (0..fld.count())
            .map(|i| {
                let q = self.f.bytes().ptr(off + i * ps, ps)?;
                self.f.resolve(self.block, q, &fld.ty)
            })
            .collect()
    }

    /// True if this struct is an ID datablock (its first member is `ID id`).
    pub fn is_id(&self) -> bool {
        self.def().fields.first().is_some_and(|f| f.name == "id" && f.ty == "ID" && !f.is_ptr())
    }

    /// The `ID` header of a datablock (or self if this already is an `ID`).
    pub fn id(&self) -> Option<SRef<'a>> {
        if self.type_name() == "ID" {
            return Some(*self);
        }
        if self.is_id() {
            return self.sub("id");
        }
        None
    }

    /// Full ID name including the two-letter code, e.g. `OBCube`.
    pub fn id_fullname(&self) -> Option<String> {
        self.id()?.string("name")
    }

    /// ID name without its type code, e.g. `Cube`.
    pub fn id_name(&self) -> Option<String> {
        let full = self.id_fullname()?;
        Some(full.get(2..).unwrap_or("").to_string())
    }

    pub fn id_code(&self) -> Option<String> {
        let full = self.id_fullname()?;
        Some(full.get(..2).unwrap_or("").to_string())
    }
}

impl BlendFile {
    /// Resolves an address to a struct. `decl_ty` is the declared pointee type
    /// (used for raw data blocks, which carry no struct type of their own).
    /// `from` is the block holding the pointer (it scopes data lookups).
    pub fn resolve(&self, from: usize, addr: u64, decl_ty: &str) -> Option<SRef<'_>> {
        if addr == 0 {
            return None;
        }
        let decl = self.dna.struct_named(decl_ty);
        let want_id = decl_ty == "ID" || decl.is_some_and(|d| self.dna.is_id_struct(d));
        let bi = self.lookup(from, addr, want_id)?;
        let bl = &self.blocks[bi];
        let bs = bl.sdna as usize;
        let block_struct = self.dna.structs.get(bs);
        let s = match (block_struct, decl) {
            (Some(b), _) if b.name == decl_ty => bs,
            (Some(_), _) if bs != 0 => bs,
            (_, Some(d)) => d,
            (Some(_), None) if decl_ty == "void" => bs,
            _ => return None,
        };
        if self.dna.structs[s].size > bl.len {
            return None;
        }
        Some(SRef { f: self, s, off: bl.start, block: bi })
    }

    /// The first struct stored in a block, typed by the block's SDNA index.
    pub fn block_ref(&self, bi: usize) -> Option<SRef<'_>> {
        let bl = self.blocks.get(bi)?;
        let s = bl.sdna as usize;
        let def = self.dna.structs.get(s)?;
        if def.size > bl.len {
            return None;
        }
        Some(SRef { f: self, s, off: bl.start, block: bi })
    }

    /// All `nr` structs stored in a block.
    pub fn block_elems(&self, bi: usize) -> Vec<SRef<'_>> {
        let Some(first) = self.block_ref(bi) else { return Vec::new() };
        let size = first.def().size;
        let bl = &self.blocks[bi];
        if size == 0 {
            return vec![first];
        }
        let n = bl.nr.min(bl.len / size);
        (0..n).map(|i| SRef { off: bl.start + i * size, ..first }).collect()
    }

    /// Name of the ID datablock at `addr`, if any.
    pub fn id_name_at(&self, addr: u64) -> Option<String> {
        let bi = *self.id_map.get(&addr)?;
        self.block_ref(bi)?.id_name()
    }
}

fn c_string(raw: &[u8]) -> String {
    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

pub fn read_scalar(f: &BlendFile, fld: &Field, off: usize) -> Option<Scalar> {
    let b = f.bytes();
    let es = fld.elem_size();
    match fld.ty.as_str() {
        "float" if es == 4 => b.f32(off).map(|v| Scalar::F(v as f64)),
        "double" if es == 8 => b.f64(off).map(Scalar::F),
        ty => {
            if f.dna.struct_of_type.get(fld.type_idx).copied().flatten().is_some() {
                return None;
            }
            let unsigned = ty.starts_with('u') || ty == "char" || ty == "bool";
            b.int(off, es, !unsigned).map(Scalar::I)
        }
    }
}
