/// Single source of truth for Morrow v0.1 deterministic fuel and logical memory formulas.
pub const FUEL_SCHEDULE_VERSION: u16 = 1;
pub const MEMORY_MODEL_VERSION: u16 = 1;

/// Base logical header size for heap-allocated values.
pub const OBJ_HEADER_BYTES: u64 = 16;
/// Logical size of one value slot in a list, record, variant, or stack frame.
pub const VALUE_SLOT_BYTES: u64 = 16;
/// Logical size of one entry `(key, value)` + overhead in a sorted map.
pub const MAP_ENTRY_BYTES: u64 = 40;
/// Base logical overhead of a VM call frame.
pub const FRAME_HEADER_BYTES: u64 = 32;

/// Fuel surcharge for allocating `bytes` logical bytes: `ceil(bytes / 64)`.
pub const fn alloc_fuel(bytes: u64) -> u64 {
    if bytes == 0 {
        return 0;
    }
    bytes.saturating_add(63) / 64
}

/// Fuel surcharge for reading/comparing/copying `bytes` bytes: `ceil(bytes / 64)`.
pub const fn work_fuel(bytes: u64) -> u64 {
    if bytes == 0 {
        return 0;
    }
    bytes.saturating_add(63) / 64
}

/// Ceiling of `log2(n)`, minimum 1.
pub fn log2_ceil(n: u64) -> u64 {
    if n <= 1 {
        return 1;
    }
    let shifted = n.saturating_sub(1);
    let lz = shifted.leading_zeros();
    let bits = 64u32.saturating_sub(lz);
    u64::from(bits)
}

/// Logical bytes for a runtime-allocated UTF-8 string.
pub const fn string_logical_bytes(byte_len: u64) -> u64 {
    OBJ_HEADER_BYTES.saturating_add(byte_len)
}

/// Logical bytes for a list of `len` elements.
pub const fn list_logical_bytes(len: u64) -> u64 {
    OBJ_HEADER_BYTES.saturating_add(len.saturating_mul(VALUE_SLOT_BYTES))
}

/// Logical bytes for a sorted map of `len` entries.
pub const fn map_logical_bytes(len: u64) -> u64 {
    OBJ_HEADER_BYTES.saturating_add(len.saturating_mul(MAP_ENTRY_BYTES))
}

/// Logical bytes for a record or payload-bearing enum variant with `field_count` fields.
pub const fn record_logical_bytes(field_count: u64) -> u64 {
    OBJ_HEADER_BYTES.saturating_add(field_count.saturating_mul(VALUE_SLOT_BYTES))
}

/// Logical bytes for a VM call frame with `local_count + max_stack` slots.
pub fn frame_logical_bytes(local_count: u32, max_stack: u32) -> u64 {
    let slots = u64::from(local_count).saturating_add(u64::from(max_stack));
    FRAME_HEADER_BYTES.saturating_add(slots.saturating_mul(VALUE_SLOT_BYTES))
}

/// Fuel cost for a map lookup of size `len` with key byte length (`0` for `Int` key).
pub fn map_lookup_fuel(len: u64, str_key_bytes: Option<u64>) -> u64 {
    let steps = log2_ceil(len);
    let key_cost = str_key_bytes.map_or(1, |b| 1u64.saturating_add(work_fuel(b)));
    steps.saturating_mul(key_cost)
}

/// Fuel cost for a map insert or remove of size `len`.
pub fn map_mutate_fuel(len: u64, str_key_bytes: Option<u64>) -> u64 {
    let shift = len.saturating_add(3) / 4;
    map_lookup_fuel(len, str_key_bytes).saturating_add(shift)
}

/// Fuel cost for deterministic stable sort of `len` elements with `total_key_bytes` string bytes.
pub fn sort_fuel(len: u64, total_key_bytes: u64) -> u64 {
    let lg = log2_ceil(len);
    len.saturating_mul(lg)
        .saturating_add(lg.saturating_mul(work_fuel(total_key_bytes)))
}

/// Fuel cost for deterministic glob matching (`pattern_bytes * text_bytes`).
pub const fn glob_fuel(pattern_bytes: u64, text_bytes: u64) -> u64 {
    work_fuel(pattern_bytes.saturating_mul(text_bytes))
}

/// Fuel cost for SHA-256 hashing of `bytes` input bytes (output is 64-byte hex string).
pub const fn sha256_fuel(bytes: u64) -> u64 {
    work_fuel(bytes).saturating_mul(8)
}

/// Base fuel surcharge for scanning a JSON string of `bytes` length.
pub const fn json_decode_base_fuel(bytes: u64) -> u64 {
    1u64.saturating_add(work_fuel(bytes))
}

/// Maximum UTF-8 byte length of a regex pattern accepted by `std.regex`.
pub const REGEX_MAX_PATTERN_BYTES: usize = 1024;

/// Maximum parenthesized group nesting depth accepted by `std.regex`.
pub const REGEX_MAX_DEPTH: usize = 32;

/// Deterministic linear-time fuel charge for Thompson NFA regex compile + scan.
///
/// Precharged before scanning: `O(pattern_bytes * (text_bytes + 1))` divided by 16
/// NFA steps per fuel unit so typical patterns stay well within the default 100k budget
/// while pathological patterns are still strictly bounded.
pub const fn regex_fuel(pattern_bytes: u64, text_bytes: u64) -> u64 {
    let states = pattern_bytes.saturating_mul(2).saturating_add(4);
    let steps = states.saturating_mul(text_bytes.saturating_add(1));
    let scan_fuel = steps.saturating_add(15) / 16;
    pattern_bytes.saturating_add(scan_fuel).saturating_add(1)
}
