//! Parser for the SDNA block ("DNA1"): the self-description every .blend file
//! carries of all the C structs stored in it. Reading fields through SDNA (by
//! name, never by hard-coded offset) is what lets one reader handle files from
//! Blender 2.8 through 5.x.

use std::collections::HashMap;

use crate::bytes::Bytes;
use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct Field {
    /// Bare identifier, e.g. `next` for `*next` or `name` for `name[66]`.
    pub name: String,
    /// Declaration as stored in the file, e.g. `*next`, `name[66]`, `(*func)()`.
    pub decl: String,
    pub type_idx: usize,
    pub ty: String,
    /// Offset from the start of the owning struct.
    pub offset: usize,
    /// Total size in bytes (all array elements).
    pub size: usize,
    /// Number of leading `*` (0 for plain values).
    pub ptr: u8,
    /// Function pointer, e.g. `(*func)()`.
    pub func: bool,
    /// Array dimensions, e.g. `[3, 3]` for `vec[3][3]`.
    pub dims: Vec<usize>,
}

impl Field {
    pub fn count(&self) -> usize {
        self.dims.iter().product::<usize>().max(1)
    }
    pub fn elem_size(&self) -> usize {
        self.size / self.count().max(1)
    }
    pub fn is_ptr(&self) -> bool {
        self.ptr > 0 || self.func
    }
}

#[derive(Debug, Clone)]
pub struct StructDef {
    pub name: String,
    pub type_idx: usize,
    pub size: usize,
    pub fields: Vec<Field>,
    index: HashMap<String, usize>,
}

impl StructDef {
    pub fn field(&self, name: &str) -> Option<&Field> {
        self.index.get(name).map(|&i| &self.fields[i])
    }
}

/// Largest element count accepted for one array field (Blender's largest is 4096).
const MAX_ARRAY_ELEMS: usize = 1 << 16;

#[derive(Debug, Clone)]
pub struct Dna {
    pub types: Vec<String>,
    pub type_len: Vec<usize>,
    pub structs: Vec<StructDef>,
    pub struct_by_name: HashMap<String, usize>,
    /// For each type index, the struct index describing it (if it is a struct).
    pub struct_of_type: Vec<Option<usize>>,
    /// Number of structs whose summed field sizes disagree with their declared length.
    pub size_mismatches: usize,
}

impl Dna {
    pub fn struct_named(&self, name: &str) -> Option<usize> {
        self.struct_by_name.get(name).copied()
    }

    /// True for datablock structs: their first member is `ID id`.
    pub fn is_id_struct(&self, s: usize) -> bool {
        self.structs.get(s).and_then(|d| d.fields.first()).is_some_and(|f| f.name == "id" && f.ty == "ID" && f.ptr == 0)
    }

    pub fn parse(data: &[u8], big_endian: bool, ptr_size: usize) -> Result<Dna> {
        let b = Bytes::new(data, big_endian);
        let mut p = 0usize;
        let expect = |p: &mut usize, tag: &[u8]| -> Result<()> {
            if data.get(*p..*p + 4) != Some(tag) {
                return Err(Error::new(format!("SDNA: expected '{}' at offset {}", String::from_utf8_lossy(tag), *p)));
            }
            *p += 4;
            Ok(())
        };
        let align4 = |p: usize| (p + 3) & !3;
        // A count must be non-negative and fit in what is left of the block
        // (each entry takes at least `min_size` bytes).
        let count = |p: usize, what: &str, min_size: usize| -> Result<usize> {
            let n = b.i32(p).ok_or_else(|| Error::new(format!("SDNA: truncated {what} count")))?;
            let left = data.len().saturating_sub(p + 4);
            if n < 0 || n as usize > left / min_size {
                return Err(Error::new(format!("SDNA: bad {what} count {n}")));
            }
            Ok(n as usize)
        };

        expect(&mut p, b"SDNA")?;
        expect(&mut p, b"NAME")?;
        let n_names = count(p, "name", 1)?;
        p += 4;
        let mut names = Vec::with_capacity(n_names);
        for _ in 0..n_names {
            let (s, next) = cstr(data, p).ok_or_else(|| Error::new("SDNA: truncated names"))?;
            names.push(s);
            p = next;
        }
        p = align4(p);

        expect(&mut p, b"TYPE")?;
        let n_types = count(p, "type", 1)?;
        p += 4;
        let mut types = Vec::with_capacity(n_types);
        for _ in 0..n_types {
            let (s, next) = cstr(data, p).ok_or_else(|| Error::new("SDNA: truncated types"))?;
            types.push(s);
            p = next;
        }
        p = align4(p);

        expect(&mut p, b"TLEN")?;
        let mut type_len = Vec::with_capacity(n_types);
        for i in 0..n_types {
            type_len.push(b.u16(p + 2 * i).ok_or_else(|| Error::new("SDNA: truncated TLEN"))? as usize);
        }
        p = align4(p + 2 * n_types);

        expect(&mut p, b"STRC")?;
        let n_structs = count(p, "struct", 4)?;
        p += 4;

        let mut structs = Vec::with_capacity(n_structs);
        let mut struct_by_name = HashMap::new();
        let mut struct_of_type = vec![None; n_types];
        let mut size_mismatches = 0;
        for si in 0..n_structs {
            let t = b.u16(p).ok_or_else(|| Error::new("SDNA: truncated STRC"))? as usize;
            let nf = b.u16(p + 2).ok_or_else(|| Error::new("SDNA: truncated STRC"))? as usize;
            p += 4;
            let mut fields = Vec::with_capacity(nf);
            let mut index = HashMap::new();
            let mut off = 0usize;
            for fi in 0..nf {
                let ft = b.u16(p).ok_or_else(|| Error::new("SDNA: truncated fields"))? as usize;
                let fname = b.u16(p + 2).ok_or_else(|| Error::new("SDNA: truncated fields"))? as usize;
                p += 4;
                let decl = names.get(fname).cloned().ok_or_else(|| Error::new("SDNA: bad name index"))?;
                let ty = types.get(ft).cloned().ok_or_else(|| Error::new("SDNA: bad type index"))?;
                let (name, ptr, func, dims) = parse_decl(&decl);
                // Real arrays have at most a few thousand elements.
                let count = dims
                    .iter()
                    .try_fold(1usize, |a, &d| a.checked_mul(d))
                    .filter(|&n| n > 0 && n <= MAX_ARRAY_ELEMS)
                    .ok_or_else(|| Error::new(format!("SDNA: bad array size in '{decl}'")))?;
                let elem = if ptr > 0 || func { ptr_size } else { type_len.get(ft).copied().unwrap_or(0) };
                let size = elem.saturating_mul(count);
                index.entry(name.clone()).or_insert(fi);
                fields.push(Field { name, decl, type_idx: ft, ty, offset: off, size, ptr, func, dims });
                off = off.saturating_add(size);
            }
            let name = types.get(t).cloned().ok_or_else(|| Error::new("SDNA: bad struct type"))?;
            let size = type_len.get(t).copied().unwrap_or(off);
            if size != off {
                size_mismatches += 1;
            }
            struct_by_name.entry(name.clone()).or_insert(si);
            if let Some(slot) = struct_of_type.get_mut(t) {
                *slot = Some(si);
            }
            structs.push(StructDef { name, type_idx: t, size, fields, index });
        }

        Ok(Dna { types, type_len, structs, struct_by_name, struct_of_type, size_mismatches })
    }
}

fn cstr(data: &[u8], p: usize) -> Option<(String, usize)> {
    let rest = data.get(p..)?;
    let end = rest.iter().position(|&c| c == 0)?;
    Some((String::from_utf8_lossy(&rest[..end]).into_owned(), p + end + 1))
}

/// Splits a declaration like `**mat`, `vec[3][3]` or `(*func)()` into
/// (identifier, pointer depth, is function pointer, array dimensions).
pub fn parse_decl(decl: &str) -> (String, u8, bool, Vec<usize>) {
    let func = decl.starts_with("(*");
    let s = decl.trim_start_matches('(');
    let ptr = s.chars().take_while(|&c| c == '*').count() as u8;
    let s = s.trim_start_matches('*');
    let name: String = s.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    let mut dims = Vec::new();
    if !func {
        let mut rest = &s[name.len()..];
        while let Some(open) = rest.find('[') {
            let Some(close) = rest[open..].find(']') else { break };
            if let Ok(n) = rest[open + 1..open + close].trim().parse::<usize>() {
                dims.push(n);
            }
            rest = &rest[open + close + 1..];
        }
    }
    (name, ptr, func, dims)
}

#[cfg(test)]
mod tests {
    use super::parse_decl;

    #[test]
    fn declarations() {
        assert_eq!(parse_decl("*next"), ("next".into(), 1, false, vec![]));
        assert_eq!(parse_decl("**mat"), ("mat".into(), 2, false, vec![]));
        assert_eq!(parse_decl("name[66]"), ("name".into(), 0, false, vec![66]));
        assert_eq!(parse_decl("vec[3][3]"), ("vec".into(), 0, false, vec![3, 3]));
        assert_eq!(parse_decl("(*func)()"), ("func".into(), 1, true, vec![]));
        assert_eq!(parse_decl("*mtex[18]"), ("mtex".into(), 1, false, vec![18]));
    }
}
