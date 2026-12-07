//! Little-endian `MRBC` v1 binary image encoder and decoder.
//!
//! The encoding is canonical: every image that [`decode`] accepts re-encodes to
//! exactly the same bytes with [`encode`].

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use morrow_core::costs::FUEL_SCHEDULE_VERSION;
use morrow_core::limits::{MAX_IMAGE_BYTES, MAX_TYPE_DEPTH};
use morrow_core::{
    ExternSig, FieldDef, FnSig, MapKeyType, TypeDef, TypeId, TypeRef, TypeTable, VariantDef,
};

use crate::opcode::{BUILTIN_TABLE_VERSION, FORMAT_VERSION, MAGIC};
use crate::program::{ConstValue, DebugEntry, DecodeError, FuncDesc, Program, TestDesc};
use crate::validate::validate;

/// Size of the fixed `MRBC` header in bytes.
pub const HEADER_LEN: usize = 20;
/// Number of sections in a v2 image.
pub const SECTION_COUNT: u32 = 9;
/// Byte offset of the `total_len` header field.
pub const TOTAL_LEN_OFFSET: usize = 12;

const CONST_TAG_INT: u8 = 0;
const CONST_TAG_FLOAT: u8 = 1;
const CONST_TAG_STRING: u8 = 2;

const TYPEDEF_TAG_RECORD: u8 = 0;
const TYPEDEF_TAG_ENUM: u8 = 1;

const TYPE_TAG_UNIT: u8 = 0;
const TYPE_TAG_BOOL: u8 = 1;
const TYPE_TAG_INT: u8 = 2;
const TYPE_TAG_FLOAT: u8 = 3;
const TYPE_TAG_STRING: u8 = 4;
const TYPE_TAG_LIST: u8 = 5;
const TYPE_TAG_MAP: u8 = 6;
const TYPE_TAG_OPTION: u8 = 7;
const TYPE_TAG_RESULT: u8 = 8;
const TYPE_TAG_RECORD: u8 = 9;
const TYPE_TAG_ENUM: u8 = 10;

const MAP_KEY_TAG_INT: u8 = 0;
const MAP_KEY_TAG_STRING: u8 = 1;

/// Bit pattern of IEEE-754 negative zero, which is never a canonical Morrow float.
const NEGATIVE_ZERO_BITS: u64 = 0x8000_0000_0000_0000;

// Minimum encoded sizes, used to bound untrusted counts before allocating.
const MIN_STRING: usize = 4;
const MIN_CONST: usize = 5;
const MIN_TYPE_REF: usize = 1;
const MIN_FIELD: usize = MIN_STRING + MIN_TYPE_REF;
const MIN_VARIANT: usize = MIN_STRING + 4;
const MIN_TYPEDEF: usize = 1 + MIN_STRING + 4;
const MIN_SIG: usize = 4 + MIN_TYPE_REF;
const MIN_EXTERN: usize = MIN_STRING + MIN_SIG;
const MIN_FUNC: usize = MIN_STRING + 1 + MIN_SIG + 16;
const MIN_WORD: usize = 4;
const MIN_DEBUG_ENTRY: usize = 28;
const MIN_TEST_DESC: usize = MIN_STRING + 8;
const MIN_TEST_MOCK: usize = 8;

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

/// Encode a `Program` into the versioned little-endian `MRBC` v1 binary format.
///
/// Counts and lengths that do not fit in `u32` saturate, which produces an image
/// that [`decode`] rejects; well-formed programs never reach that limit.
#[allow(clippy::too_many_lines)]
pub fn encode(program: &Program) -> Vec<u8> {
    let mut w = Writer::default();

    w.bytes(&MAGIC);
    w.u16(FORMAT_VERSION);
    w.u16(FUEL_SCHEDULE_VERSION);
    w.u16(BUILTIN_TABLE_VERSION);
    w.u16(0);
    w.u32(0); // total_len, patched below
    w.u32(SECTION_COUNT);

    // 1. STRINGS
    w.len(program.strings.len());
    for s in &program.strings {
        w.string(s);
    }

    // 2. CONSTS
    w.len(program.consts.len());
    for c in &program.consts {
        match *c {
            ConstValue::Int(v) => {
                w.u8(CONST_TAG_INT);
                w.bytes(&v.to_le_bytes());
            }
            ConstValue::Float(f) => {
                w.u8(CONST_TAG_FLOAT);
                w.u64(f.to_bits());
            }
            ConstValue::String(idx) => {
                w.u8(CONST_TAG_STRING);
                w.u32(idx);
            }
        }
    }

    // 3. TYPES
    let defs = program.types.defs();
    w.len(defs.len());
    for def in defs {
        match def {
            TypeDef::Record { name, fields } => {
                w.u8(TYPEDEF_TAG_RECORD);
                w.string(name);
                w.len(fields.len());
                for field in fields {
                    w.string(&field.name);
                    w.type_ref(&field.ty);
                }
            }
            TypeDef::Enum { name, variants } => {
                w.u8(TYPEDEF_TAG_ENUM);
                w.string(name);
                w.len(variants.len());
                for variant in variants {
                    w.string(&variant.name);
                    w.len(variant.payload.len());
                    for ty in &variant.payload {
                        w.type_ref(ty);
                    }
                }
            }
        }
    }

    // 4. EXTERNS
    w.len(program.externs.len());
    for ext in &program.externs {
        w.string(&ext.qualified_name);
        w.sig(&ext.sig);
    }

    // 5. FUNCS
    w.len(program.funcs.len());
    for func in &program.funcs {
        w.string(&func.name);
        w.u8(u8::from(func.is_export));
        w.sig(&func.sig);
        w.u32(func.local_count);
        w.u32(func.max_stack);
        w.u32(func.code_start);
        w.u32(func.code_len);
    }

    // 6. CODE
    w.len(program.code.len());
    for &word in &program.code {
        w.u32(word);
    }

    // 7. DEBUG
    w.len(program.debug_sources.len());
    for s in &program.debug_sources {
        w.string(s);
    }
    w.len(program.debug_entries.len());
    for e in &program.debug_entries {
        w.u32(e.func_idx);
        w.u32(e.pc);
        w.u32(e.source_id);
        w.u32(e.byte_start);
        w.u32(e.byte_end);
        w.u32(e.line);
        w.u32(e.col);
    }

    // 8. TYPEREFS
    w.len(program.type_refs.len());
    for ty in &program.type_refs {
        w.type_ref(ty);
    }

    // 9. TESTS
    w.len(program.tests.len());
    for t in &program.tests {
        w.string(&t.name);
        w.u32(t.func_idx);
        w.len(t.mocks.len());
        for &(ext_idx, mock_fn) in &t.mocks {
            w.u32(ext_idx);
            w.u32(mock_fn);
        }
    }

    let total = saturating_u32(w.out.len()).to_le_bytes();
    let end = TOTAL_LEN_OFFSET.saturating_add(total.len());
    if let Some(slot) = w.out.get_mut(TOTAL_LEN_OFFSET..end) {
        slot.copy_from_slice(&total);
    }
    w.out
}

fn saturating_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
}

impl Writer {
    fn bytes(&mut self, b: &[u8]) {
        self.out.extend_from_slice(b);
    }

    fn u8(&mut self, v: u8) {
        self.out.push(v);
    }

    fn u16(&mut self, v: u16) {
        self.bytes(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    fn len(&mut self, n: usize) {
        self.u32(saturating_u32(n));
    }

    fn string(&mut self, s: &str) {
        self.len(s.len());
        self.bytes(s.as_bytes());
    }

    fn sig(&mut self, sig: &FnSig) {
        self.len(sig.params.len());
        for p in &sig.params {
            self.type_ref(p);
        }
        self.type_ref(&sig.ret);
    }

    fn type_ref(&mut self, ty: &TypeRef) {
        // Iterative pre-order walk so that arbitrarily deep in-memory types
        // cannot overflow the native stack; such images fail to decode.
        let mut pending: Vec<&TypeRef> = Vec::new();
        pending.push(ty);
        while let Some(ty) = pending.pop() {
            match ty {
                TypeRef::Unit => self.u8(TYPE_TAG_UNIT),
                TypeRef::Bool => self.u8(TYPE_TAG_BOOL),
                TypeRef::Int => self.u8(TYPE_TAG_INT),
                TypeRef::Float => self.u8(TYPE_TAG_FLOAT),
                TypeRef::String => self.u8(TYPE_TAG_STRING),
                TypeRef::List(inner) => {
                    self.u8(TYPE_TAG_LIST);
                    pending.push(inner);
                }
                TypeRef::Map(key, value) => {
                    self.u8(TYPE_TAG_MAP);
                    self.u8(match key {
                        MapKeyType::Int => MAP_KEY_TAG_INT,
                        MapKeyType::String => MAP_KEY_TAG_STRING,
                    });
                    pending.push(value);
                }
                TypeRef::Option(inner) => {
                    self.u8(TYPE_TAG_OPTION);
                    pending.push(inner);
                }
                TypeRef::Result(ok, err) => {
                    self.u8(TYPE_TAG_RESULT);
                    // Pushed in reverse so `ok` is written first.
                    pending.push(err);
                    pending.push(ok);
                }
                TypeRef::Record(id) => {
                    self.u8(TYPE_TAG_RECORD);
                    self.u16(id.0);
                }
                TypeRef::Enum(id) => {
                    self.u8(TYPE_TAG_ENUM);
                    self.u16(id.0);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

/// Decode and validate a `Program` from `MRBC` v1 bytes.
///
/// Only images that pass every structural check and [`validate`] produce a
/// `Program`. Malformed input returns an error and never panics.
pub fn decode(bytes: &[u8]) -> Result<Program, DecodeError> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(DecodeError::new(alloc::format!(
            "image is {} bytes, exceeding the {MAX_IMAGE_BYTES}-byte limit",
            bytes.len()
        )));
    }

    let mut r = Reader { bytes, pos: 0 };
    read_header(&mut r)?;
    let program = read_sections(&mut r)?;
    let trailing = r.remaining();
    if trailing != 0 {
        return Err(DecodeError::new(alloc::format!(
            "{trailing} trailing bytes after the DEBUG section"
        )));
    }
    validate(&program)?;
    Ok(program)
}

/// Read and check the fixed 20-byte header.
fn read_header(r: &mut Reader<'_>) -> Result<(), DecodeError> {
    let image_len = r.bytes.len();

    let magic = r.take(MAGIC.len())?;
    if magic != MAGIC {
        return Err(DecodeError::new("bad magic: expected `MRBC`"));
    }
    expect_version(r.u16()?, FORMAT_VERSION, "format")?;
    expect_version(r.u16()?, FUEL_SCHEDULE_VERSION, "fuel schedule")?;
    expect_version(r.u16()?, BUILTIN_TABLE_VERSION, "builtin table")?;
    let flags = r.u16()?;
    if flags != 0 {
        return Err(DecodeError::new(alloc::format!(
            "unsupported header flags {flags:#06x}"
        )));
    }
    let total_len = r.u32()?;
    if usize::try_from(total_len).ok() != Some(image_len) {
        return Err(DecodeError::new(alloc::format!(
            "header total_len {total_len} does not match image length {image_len}"
        )));
    }
    let section_count = r.u32()?;
    if section_count != SECTION_COUNT {
        return Err(DecodeError::new(alloc::format!(
            "expected {SECTION_COUNT} sections, found {section_count}"
        )));
    }

    Ok(())
}

/// Read the seven sections in their fixed order.
#[allow(clippy::too_many_lines)]
fn read_sections(r: &mut Reader<'_>) -> Result<Program, DecodeError> {
    // 1. STRINGS
    let n = r.count(MIN_STRING, "string")?;
    let mut strings = Vec::with_capacity(n);
    for _ in 0..n {
        strings.push(r.string()?);
    }

    // 2. CONSTS
    let n = r.count(MIN_CONST, "constant")?;
    let mut consts = Vec::with_capacity(n);
    for _ in 0..n {
        consts.push(r.constant()?);
    }

    // 3. TYPES
    let n = r.count(MIN_TYPEDEF, "type")?;
    let mut types = TypeTable::new();
    for _ in 0..n {
        let def = r.type_def()?;
        types
            .push(def)
            .ok_or_else(|| DecodeError::new("too many user types for 16-bit type ids"))?;
    }

    // 4. EXTERNS
    let n = r.count(MIN_EXTERN, "extern")?;
    let mut externs = Vec::with_capacity(n);
    for _ in 0..n {
        let qualified_name = r.string()?;
        let sig = r.sig()?;
        externs.push(ExternSig {
            qualified_name,
            sig,
        });
    }

    // 5. FUNCS
    let n = r.count(MIN_FUNC, "function")?;
    let mut funcs = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.string()?;
        let is_export = match r.u8()? {
            0 => false,
            1 => true,
            other => {
                return Err(DecodeError::new(alloc::format!(
                    "function `{name}` has invalid export flag {other}"
                )));
            }
        };
        let sig = r.sig()?;
        funcs.push(FuncDesc {
            name,
            is_export,
            sig,
            local_count: r.u32()?,
            max_stack: r.u32()?,
            code_start: r.u32()?,
            code_len: r.u32()?,
        });
    }

    // 6. CODE
    let n = r.count(MIN_WORD, "code word")?;
    let mut code = Vec::with_capacity(n);
    for _ in 0..n {
        code.push(r.u32()?);
    }

    // 7. DEBUG
    let n = r.count(MIN_STRING, "debug source")?;
    let mut debug_sources = Vec::with_capacity(n);
    for _ in 0..n {
        debug_sources.push(r.string()?);
    }
    let n = r.count(MIN_DEBUG_ENTRY, "debug entry")?;
    let mut debug_entries = Vec::with_capacity(n);
    for _ in 0..n {
        debug_entries.push(DebugEntry {
            func_idx: r.u32()?,
            pc: r.u32()?,
            source_id: r.u32()?,
            byte_start: r.u32()?,
            byte_end: r.u32()?,
            line: r.u32()?,
            col: r.u32()?,
        });
    }

    // 8. TYPEREFS
    let n = r.count(MIN_TYPE_REF, "type_ref")?;
    let mut type_refs = Vec::with_capacity(n);
    for _ in 0..n {
        type_refs.push(r.type_ref(1)?);
    }

    // 9. TESTS
    let n = r.count(MIN_TEST_DESC, "test")?;
    let mut tests = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.string()?;
        let func_idx = r.u32()?;
        let mock_count = r.count(MIN_TEST_MOCK, "test mock")?;
        let mut mocks = Vec::with_capacity(mock_count);
        for _ in 0..mock_count {
            let ext_idx = r.u32()?;
            let mock_fn = r.u32()?;
            mocks.push((ext_idx, mock_fn));
        }
        tests.push(TestDesc {
            name,
            func_idx,
            mocks,
        });
    }

    Ok(Program {
        strings,
        consts,
        types,
        externs,
        funcs,
        code,
        debug_sources,
        debug_entries,
        type_refs,
        tests,
    })
}

fn expect_version(found: u16, expected: u16, what: &str) -> Result<(), DecodeError> {
    if found == expected {
        Ok(())
    } else {
        Err(DecodeError::new(alloc::format!(
            "unsupported {what} version {found} (expected {expected})"
        )))
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    const fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| DecodeError::new("image offset overflow"))?;
        let slice = self.bytes.get(self.pos..end).ok_or_else(|| {
            DecodeError::new(alloc::format!(
                "truncated image: needed {n} bytes at offset {}",
                self.pos
            ))
        })?;
        self.pos = end;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let slice = self.take(N)?;
        <[u8; N]>::try_from(slice).map_err(|_| DecodeError::new("internal slice length mismatch"))
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(u8::from_le_bytes(self.array()?))
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn usize(&mut self) -> Result<usize, DecodeError> {
        usize::try_from(self.u32()?).map_err(|_| DecodeError::new("length exceeds address space"))
    }

    /// Read an element count and reject it unless `count * min_entry` bytes remain,
    /// so allocations sized by untrusted counts stay bounded by the input length.
    fn count(&mut self, min_entry: usize, what: &str) -> Result<usize, DecodeError> {
        let n = self.usize()?;
        let fits = n
            .checked_mul(min_entry)
            .is_some_and(|need| need <= self.remaining());
        if fits {
            Ok(n)
        } else {
            Err(DecodeError::new(alloc::format!(
                "{what} count {n} exceeds the remaining {} bytes",
                self.remaining()
            )))
        }
    }

    fn string(&mut self) -> Result<String, DecodeError> {
        let len = self.usize()?;
        let raw = self.take(len)?;
        let s =
            core::str::from_utf8(raw).map_err(|_| DecodeError::new("string is not valid UTF-8"))?;
        Ok(String::from(s))
    }

    fn constant(&mut self) -> Result<ConstValue, DecodeError> {
        match self.u8()? {
            CONST_TAG_INT => Ok(ConstValue::Int(i64::from_le_bytes(self.array()?))),
            CONST_TAG_FLOAT => {
                let bits = self.u64()?;
                let value = f64::from_bits(bits);
                if !value.is_finite() {
                    return Err(DecodeError::new("float constant is not finite"));
                }
                if bits == NEGATIVE_ZERO_BITS {
                    return Err(DecodeError::new("float constant is negative zero"));
                }
                Ok(ConstValue::Float(value))
            }
            CONST_TAG_STRING => Ok(ConstValue::String(self.u32()?)),
            tag => Err(DecodeError::new(alloc::format!(
                "invalid constant tag {tag}"
            ))),
        }
    }

    fn type_def(&mut self) -> Result<TypeDef, DecodeError> {
        let tag = self.u8()?;
        let name = self.string()?;
        match tag {
            TYPEDEF_TAG_RECORD => {
                let n = self.count(MIN_FIELD, "field")?;
                let mut fields = Vec::with_capacity(n);
                for _ in 0..n {
                    let name = self.string()?;
                    let ty = self.type_ref(1)?;
                    fields.push(FieldDef { name, ty });
                }
                Ok(TypeDef::Record { name, fields })
            }
            TYPEDEF_TAG_ENUM => {
                let n = self.count(MIN_VARIANT, "variant")?;
                let mut variants = Vec::with_capacity(n);
                for _ in 0..n {
                    let name = self.string()?;
                    let payload = self.type_list()?;
                    variants.push(VariantDef { name, payload });
                }
                Ok(TypeDef::Enum { name, variants })
            }
            other => Err(DecodeError::new(alloc::format!(
                "invalid type definition tag {other} for `{name}`"
            ))),
        }
    }

    fn type_list(&mut self) -> Result<Vec<TypeRef>, DecodeError> {
        let n = self.count(MIN_TYPE_REF, "type reference")?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.type_ref(1)?);
        }
        Ok(out)
    }

    fn sig(&mut self) -> Result<FnSig, DecodeError> {
        let params = self.type_list()?;
        let ret = self.type_ref(1)?;
        Ok(FnSig { params, ret })
    }

    /// Decode a type reference at nesting level `depth` (1 for the outermost type).
    /// Recursion is bounded by `MAX_TYPE_DEPTH`.
    fn type_ref(&mut self, depth: u32) -> Result<TypeRef, DecodeError> {
        if depth > MAX_TYPE_DEPTH {
            return Err(DecodeError::new(alloc::format!(
                "type nesting exceeds the maximum depth of {MAX_TYPE_DEPTH}"
            )));
        }
        let next = depth.saturating_add(1);
        match self.u8()? {
            TYPE_TAG_UNIT => Ok(TypeRef::Unit),
            TYPE_TAG_BOOL => Ok(TypeRef::Bool),
            TYPE_TAG_INT => Ok(TypeRef::Int),
            TYPE_TAG_FLOAT => Ok(TypeRef::Float),
            TYPE_TAG_STRING => Ok(TypeRef::String),
            TYPE_TAG_LIST => Ok(TypeRef::List(Box::new(self.type_ref(next)?))),
            TYPE_TAG_MAP => {
                let key = match self.u8()? {
                    MAP_KEY_TAG_INT => MapKeyType::Int,
                    MAP_KEY_TAG_STRING => MapKeyType::String,
                    other => {
                        return Err(DecodeError::new(alloc::format!(
                            "invalid map key tag {other}"
                        )));
                    }
                };
                Ok(TypeRef::Map(key, Box::new(self.type_ref(next)?)))
            }
            TYPE_TAG_OPTION => Ok(TypeRef::Option(Box::new(self.type_ref(next)?))),
            TYPE_TAG_RESULT => {
                let ok = self.type_ref(next)?;
                let err = self.type_ref(next)?;
                Ok(TypeRef::Result(Box::new(ok), Box::new(err)))
            }
            TYPE_TAG_RECORD => Ok(TypeRef::Record(TypeId(self.u16()?))),
            TYPE_TAG_ENUM => Ok(TypeRef::Enum(TypeId(self.u16()?))),
            other => Err(DecodeError::new(alloc::format!(
                "invalid type reference tag {other}"
            ))),
        }
    }
}
