/// `MRBC` binary image magic header.
pub const MAGIC: [u8; 4] = *b"MRBC";
/// `MRBC` v2 image format: nine sections, byte-for-byte compatible with Morrow v0.2.
pub const FORMAT_VERSION_V2: u16 = 2;
/// `MRBC` v3 image format: the nine v2 sections plus `PUBLIC_CONSTS`.
pub const FORMAT_VERSION_V3: u16 = 3;
/// Newest image format version this crate reads and writes.
///
/// [`crate::encode`] always writes the lowest version that can represent a program; see
/// [`crate::codec::required_versions`].
pub const FORMAT_VERSION: u16 = FORMAT_VERSION_V3;
/// Builtin table v2: builtins 0 through 58 (Morrow v0.2).
pub const BUILTIN_TABLE_V2: u16 = 2;
/// Builtin table v3: adds the regex builtins 59 and 60.
pub const BUILTIN_TABLE_V3: u16 = 3;
/// Newest builtin dispatch table version this crate reads and writes.
pub const BUILTIN_TABLE_VERSION: u16 = BUILTIN_TABLE_V3;

/// Maximum 24-bit operand value encodable in one 32-bit instruction word.
pub const MAX_OPERAND: u32 = 0x00FF_FFFF;

/// Fixed 32-bit stack VM opcodes (low 8 bits of instruction word).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Op {
    Nop = 0x00,
    Unit = 0x01,
    True = 0x02,
    False = 0x03,
    Const = 0x04,
    Pop = 0x05,
    Dup = 0x06,
    Load = 0x07,
    Store = 0x08,
    Take = 0x09,

    Jump = 0x10,
    JumpIfFalse = 0x11,
    JumpIfTrue = 0x12,
    Call = 0x13,
    CallHost = 0x14,
    Builtin = 0x15,
    Ret = 0x16,
    Trap = 0x17,

    AddI = 0x20,
    SubI = 0x21,
    MulI = 0x22,
    DivI = 0x23,
    RemI = 0x24,
    NegI = 0x25,
    LtI = 0x26,
    LeI = 0x27,

    AddF = 0x2A,
    SubF = 0x2B,
    MulF = 0x2C,
    DivF = 0x2D,
    NegF = 0x2E,
    LtF = 0x2F,
    LeF = 0x30,

    Not = 0x32,
    Eq = 0x33,
    LtS = 0x34,
    LeS = 0x35,
    Concat = 0x36,
    ToDisplay = 0x37,

    MakeRecord = 0x40,
    FieldGet = 0x41,
    FieldSet = 0x42,
    FieldTake = 0x43,
    MakeVariant = 0x44,
    IsVariant = 0x45,
    VariantGet = 0x46,

    MakeList = 0x50,
    ListLen = 0x51,
    ListGet = 0x52,
    ListSet = 0x53,
    ListTake = 0x54,
    ListPush = 0x55,
    ListPop = 0x56,

    MakeMap = 0x60,
    MapLen = 0x61,
    MapGet = 0x62,
    MapInsert = 0x63,
    MapTake = 0x64,
    MapRemove = 0x65,
    MapEntryAt = 0x66,

    AssertEq = 0x70,
    JsonDecode = 0x71,
    JsonEncode = 0x72,
}

impl Op {
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Nop => 0x00,
            Self::Unit => 0x01,
            Self::True => 0x02,
            Self::False => 0x03,
            Self::Const => 0x04,
            Self::Pop => 0x05,
            Self::Dup => 0x06,
            Self::Load => 0x07,
            Self::Store => 0x08,
            Self::Take => 0x09,
            Self::Jump => 0x10,
            Self::JumpIfFalse => 0x11,
            Self::JumpIfTrue => 0x12,
            Self::Call => 0x13,
            Self::CallHost => 0x14,
            Self::Builtin => 0x15,
            Self::Ret => 0x16,
            Self::Trap => 0x17,
            Self::AddI => 0x20,
            Self::SubI => 0x21,
            Self::MulI => 0x22,
            Self::DivI => 0x23,
            Self::RemI => 0x24,
            Self::NegI => 0x25,
            Self::LtI => 0x26,
            Self::LeI => 0x27,
            Self::AddF => 0x2A,
            Self::SubF => 0x2B,
            Self::MulF => 0x2C,
            Self::DivF => 0x2D,
            Self::NegF => 0x2E,
            Self::LtF => 0x2F,
            Self::LeF => 0x30,
            Self::Not => 0x32,
            Self::Eq => 0x33,
            Self::LtS => 0x34,
            Self::LeS => 0x35,
            Self::Concat => 0x36,
            Self::ToDisplay => 0x37,
            Self::MakeRecord => 0x40,
            Self::FieldGet => 0x41,
            Self::FieldSet => 0x42,
            Self::FieldTake => 0x43,
            Self::MakeVariant => 0x44,
            Self::IsVariant => 0x45,
            Self::VariantGet => 0x46,
            Self::MakeList => 0x50,
            Self::ListLen => 0x51,
            Self::ListGet => 0x52,
            Self::ListSet => 0x53,
            Self::ListTake => 0x54,
            Self::ListPush => 0x55,
            Self::ListPop => 0x56,
            Self::MakeMap => 0x60,
            Self::MapLen => 0x61,
            Self::MapGet => 0x62,
            Self::MapInsert => 0x63,
            Self::MapTake => 0x64,
            Self::MapRemove => 0x65,
            Self::MapEntryAt => 0x66,
            Self::AssertEq => 0x70,
            Self::JsonDecode => 0x71,
            Self::JsonEncode => 0x72,
        }
    }

    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x00 => Some(Self::Nop),
            0x01 => Some(Self::Unit),
            0x02 => Some(Self::True),
            0x03 => Some(Self::False),
            0x04 => Some(Self::Const),
            0x05 => Some(Self::Pop),
            0x06 => Some(Self::Dup),
            0x07 => Some(Self::Load),
            0x08 => Some(Self::Store),
            0x09 => Some(Self::Take),
            0x10 => Some(Self::Jump),
            0x11 => Some(Self::JumpIfFalse),
            0x12 => Some(Self::JumpIfTrue),
            0x13 => Some(Self::Call),
            0x14 => Some(Self::CallHost),
            0x15 => Some(Self::Builtin),
            0x16 => Some(Self::Ret),
            0x17 => Some(Self::Trap),
            0x20 => Some(Self::AddI),
            0x21 => Some(Self::SubI),
            0x22 => Some(Self::MulI),
            0x23 => Some(Self::DivI),
            0x24 => Some(Self::RemI),
            0x25 => Some(Self::NegI),
            0x26 => Some(Self::LtI),
            0x27 => Some(Self::LeI),
            0x2A => Some(Self::AddF),
            0x2B => Some(Self::SubF),
            0x2C => Some(Self::MulF),
            0x2D => Some(Self::DivF),
            0x2E => Some(Self::NegF),
            0x2F => Some(Self::LtF),
            0x30 => Some(Self::LeF),
            0x32 => Some(Self::Not),
            0x33 => Some(Self::Eq),
            0x34 => Some(Self::LtS),
            0x35 => Some(Self::LeS),
            0x36 => Some(Self::Concat),
            0x37 => Some(Self::ToDisplay),
            0x40 => Some(Self::MakeRecord),
            0x41 => Some(Self::FieldGet),
            0x42 => Some(Self::FieldSet),
            0x43 => Some(Self::FieldTake),
            0x44 => Some(Self::MakeVariant),
            0x45 => Some(Self::IsVariant),
            0x46 => Some(Self::VariantGet),
            0x50 => Some(Self::MakeList),
            0x51 => Some(Self::ListLen),
            0x52 => Some(Self::ListGet),
            0x53 => Some(Self::ListSet),
            0x54 => Some(Self::ListTake),
            0x55 => Some(Self::ListPush),
            0x56 => Some(Self::ListPop),
            0x60 => Some(Self::MakeMap),
            0x61 => Some(Self::MapLen),
            0x62 => Some(Self::MapGet),
            0x63 => Some(Self::MapInsert),
            0x64 => Some(Self::MapTake),
            0x65 => Some(Self::MapRemove),
            0x66 => Some(Self::MapEntryAt),
            0x70 => Some(Self::AssertEq),
            0x71 => Some(Self::JsonDecode),
            0x72 => Some(Self::JsonEncode),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Nop => "NOP",
            Self::Unit => "UNIT",
            Self::True => "TRUE",
            Self::False => "FALSE",
            Self::Const => "CONST",
            Self::Pop => "POP",
            Self::Dup => "DUP",
            Self::Load => "LOAD",
            Self::Store => "STORE",
            Self::Take => "TAKE",
            Self::Jump => "JUMP",
            Self::JumpIfFalse => "JUMP_IF_FALSE",
            Self::JumpIfTrue => "JUMP_IF_TRUE",
            Self::Call => "CALL",
            Self::CallHost => "CALL_HOST",
            Self::Builtin => "BUILTIN",
            Self::Ret => "RET",
            Self::Trap => "TRAP",
            Self::AddI => "ADD_I",
            Self::SubI => "SUB_I",
            Self::MulI => "MUL_I",
            Self::DivI => "DIV_I",
            Self::RemI => "REM_I",
            Self::NegI => "NEG_I",
            Self::LtI => "LT_I",
            Self::LeI => "LE_I",
            Self::AddF => "ADD_F",
            Self::SubF => "SUB_F",
            Self::MulF => "MUL_F",
            Self::DivF => "DIV_F",
            Self::NegF => "NEG_F",
            Self::LtF => "LT_F",
            Self::LeF => "LE_F",
            Self::Not => "NOT",
            Self::Eq => "EQ",
            Self::LtS => "LT_S",
            Self::LeS => "LE_S",
            Self::Concat => "CONCAT",
            Self::ToDisplay => "TO_DISPLAY",
            Self::MakeRecord => "MAKE_RECORD",
            Self::FieldGet => "FIELD_GET",
            Self::FieldSet => "FIELD_SET",
            Self::FieldTake => "FIELD_TAKE",
            Self::MakeVariant => "MAKE_VARIANT",
            Self::IsVariant => "IS_VARIANT",
            Self::VariantGet => "VARIANT_GET",
            Self::MakeList => "MAKE_LIST",
            Self::ListLen => "LIST_LEN",
            Self::ListGet => "LIST_GET",
            Self::ListSet => "LIST_SET",
            Self::ListTake => "LIST_TAKE",
            Self::ListPush => "LIST_PUSH",
            Self::ListPop => "LIST_POP",
            Self::MakeMap => "MAKE_MAP",
            Self::MapLen => "MAP_LEN",
            Self::MapGet => "MAP_GET",
            Self::MapInsert => "MAP_INSERT",
            Self::MapTake => "MAP_TAKE",
            Self::MapRemove => "MAP_REMOVE",
            Self::MapEntryAt => "MAP_ENTRY_AT",
            Self::AssertEq => "ASSERT_EQ",
            Self::JsonDecode => "JSON_DECODE",
            Self::JsonEncode => "JSON_ENCODE",
        }
    }
}

/// Encode `(op, operand)` into a single 32-bit instruction word.
/// Returns `None` if `operand > MAX_OPERAND`.
pub fn encode_inst(op: Op, operand: u32) -> Option<u32> {
    if operand > MAX_OPERAND {
        return None;
    }
    let op_word = u32::from(op.to_byte());
    Some((operand << 8) | op_word)
}

/// Decode a 32-bit instruction word into `(Op, operand)`.
pub fn decode_inst(word: u32) -> Option<(Op, u32)> {
    let byte = u8::try_from(word & 0xFF).ok()?;
    let op = Op::from_byte(byte)?;
    Some((op, word >> 8))
}

/// Pack `(type_id, variant_idx)` into the 24-bit operand of `Op::MakeVariant`.
pub fn pack_variant(type_id: u16, variant_idx: u8) -> u32 {
    (u32::from(type_id) << 8) | u32::from(variant_idx)
}

/// Unpack the 24-bit operand of `Op::MakeVariant` into `(type_id, variant_idx)`.
pub fn unpack_variant(operand: u32) -> Option<(u16, u8)> {
    let type_id = u16::try_from(operand >> 8).ok()?;
    let variant_idx = u8::try_from(operand & 0xFF).ok()?;
    Some((type_id, variant_idx))
}

/// Versioned v0.1 builtin dispatch table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum BuiltinId {
    IntToString = 0,
    IntToFloat = 1,
    IntAbs = 2,
    IntMin = 3,
    IntMax = 4,

    FloatToString = 5,
    FloatToInt = 6,
    FloatAbs = 7,
    FloatFloor = 8,
    FloatCeil = 9,
    FloatRound = 10,
    FloatTrunc = 11,
    FloatSqrt = 12,

    BoolToString = 13,

    StringByteLen = 14,
    StringCharLen = 15,
    StringIsEmpty = 16,
    StringStartsWith = 17,
    StringEndsWith = 18,
    StringContains = 19,
    StringSlice = 20,
    StringSplit = 21,
    StringTrim = 22,
    StringToAsciiLower = 23,
    StringToAsciiUpper = 24,
    StringReplace = 25,
    StringParseInt = 26,
    StringParseFloat = 27,

    ListIsEmpty = 28,
    ListGetOpt = 29,
    ListSlice = 30,
    ListConcat = 31,
    ListContains = 32,
    ListReverse = 33,
    ListJoin = 34,

    MapIsEmpty = 35,
    MapGetOpt = 36,
    MapContainsKey = 37,
    MapKeys = 38,
    MapValues = 39,

    OptionIsSome = 40,
    OptionIsNone = 41,
    OptionUnwrapOr = 42,

    ResultIsOk = 43,
    ResultIsErr = 44,
    ResultUnwrapOr = 45,

    ListSort = 46,
    ListSortByKeys = 47,
    ListFirst = 48,
    ListLast = 49,

    StringStripPrefix = 50,
    StringStripSuffix = 51,
    StringFind = 52,
    StringLines = 53,
    StringMatchesGlob = 54,
    StringSha256 = 55,
    StringBytes = 56,
    StringChars = 57,
    ListToUtf8 = 58,
    RegexIsMatch = 59,
    RegexFind = 60,
    ListSha256 = 61,
    ListUnique = 62,
    ListChunk = 63,
    MapMerge = 64,
    FormatDebug = 65,
    FormatSpec = 66,
}

impl BuiltinId {
    pub const fn id(self) -> u32 {
        match self {
            Self::IntToString => 0,
            Self::IntToFloat => 1,
            Self::IntAbs => 2,
            Self::IntMin => 3,
            Self::IntMax => 4,
            Self::FloatToString => 5,
            Self::FloatToInt => 6,
            Self::FloatAbs => 7,
            Self::FloatFloor => 8,
            Self::FloatCeil => 9,
            Self::FloatRound => 10,
            Self::FloatTrunc => 11,
            Self::FloatSqrt => 12,
            Self::BoolToString => 13,
            Self::StringByteLen => 14,
            Self::StringCharLen => 15,
            Self::StringIsEmpty => 16,
            Self::StringStartsWith => 17,
            Self::StringEndsWith => 18,
            Self::StringContains => 19,
            Self::StringSlice => 20,
            Self::StringSplit => 21,
            Self::StringTrim => 22,
            Self::StringToAsciiLower => 23,
            Self::StringToAsciiUpper => 24,
            Self::StringReplace => 25,
            Self::StringParseInt => 26,
            Self::StringParseFloat => 27,
            Self::ListIsEmpty => 28,
            Self::ListGetOpt => 29,
            Self::ListSlice => 30,
            Self::ListConcat => 31,
            Self::ListContains => 32,
            Self::ListReverse => 33,
            Self::ListJoin => 34,
            Self::MapIsEmpty => 35,
            Self::MapGetOpt => 36,
            Self::MapContainsKey => 37,
            Self::MapKeys => 38,
            Self::MapValues => 39,
            Self::OptionIsSome => 40,
            Self::OptionIsNone => 41,
            Self::OptionUnwrapOr => 42,
            Self::ResultIsOk => 43,
            Self::ResultIsErr => 44,
            Self::ResultUnwrapOr => 45,
            Self::ListSort => 46,
            Self::ListSortByKeys => 47,
            Self::ListFirst => 48,
            Self::ListLast => 49,
            Self::StringStripPrefix => 50,
            Self::StringStripSuffix => 51,
            Self::StringFind => 52,
            Self::StringLines => 53,
            Self::StringMatchesGlob => 54,
            Self::StringSha256 => 55,
            Self::StringBytes => 56,
            Self::StringChars => 57,
            Self::ListToUtf8 => 58,
            Self::RegexIsMatch => 59,
            Self::RegexFind => 60,
            Self::ListSha256 => 61,
            Self::ListUnique => 62,
            Self::ListChunk => 63,
            Self::MapMerge => 64,
            Self::FormatDebug => 65,
            Self::FormatSpec => 66,
        }
    }

    pub const fn from_id(id: u32) -> Option<Self> {
        match id {
            0 => Some(Self::IntToString),
            1 => Some(Self::IntToFloat),
            2 => Some(Self::IntAbs),
            3 => Some(Self::IntMin),
            4 => Some(Self::IntMax),
            5 => Some(Self::FloatToString),
            6 => Some(Self::FloatToInt),
            7 => Some(Self::FloatAbs),
            8 => Some(Self::FloatFloor),
            9 => Some(Self::FloatCeil),
            10 => Some(Self::FloatRound),
            11 => Some(Self::FloatTrunc),
            12 => Some(Self::FloatSqrt),
            13 => Some(Self::BoolToString),
            14 => Some(Self::StringByteLen),
            15 => Some(Self::StringCharLen),
            16 => Some(Self::StringIsEmpty),
            17 => Some(Self::StringStartsWith),
            18 => Some(Self::StringEndsWith),
            19 => Some(Self::StringContains),
            20 => Some(Self::StringSlice),
            21 => Some(Self::StringSplit),
            22 => Some(Self::StringTrim),
            23 => Some(Self::StringToAsciiLower),
            24 => Some(Self::StringToAsciiUpper),
            25 => Some(Self::StringReplace),
            26 => Some(Self::StringParseInt),
            27 => Some(Self::StringParseFloat),
            28 => Some(Self::ListIsEmpty),
            29 => Some(Self::ListGetOpt),
            30 => Some(Self::ListSlice),
            31 => Some(Self::ListConcat),
            32 => Some(Self::ListContains),
            33 => Some(Self::ListReverse),
            34 => Some(Self::ListJoin),
            35 => Some(Self::MapIsEmpty),
            36 => Some(Self::MapGetOpt),
            37 => Some(Self::MapContainsKey),
            38 => Some(Self::MapKeys),
            39 => Some(Self::MapValues),
            40 => Some(Self::OptionIsSome),
            41 => Some(Self::OptionIsNone),
            42 => Some(Self::OptionUnwrapOr),
            43 => Some(Self::ResultIsOk),
            44 => Some(Self::ResultIsErr),
            45 => Some(Self::ResultUnwrapOr),
            46 => Some(Self::ListSort),
            47 => Some(Self::ListSortByKeys),
            48 => Some(Self::ListFirst),
            49 => Some(Self::ListLast),
            50 => Some(Self::StringStripPrefix),
            51 => Some(Self::StringStripSuffix),
            52 => Some(Self::StringFind),
            53 => Some(Self::StringLines),
            54 => Some(Self::StringMatchesGlob),
            55 => Some(Self::StringSha256),
            56 => Some(Self::StringBytes),
            57 => Some(Self::StringChars),
            58 => Some(Self::ListToUtf8),
            59 => Some(Self::RegexIsMatch),
            60 => Some(Self::RegexFind),
            61 => Some(Self::ListSha256),
            62 => Some(Self::ListUnique),
            63 => Some(Self::ListChunk),
            64 => Some(Self::MapMerge),
            65 => Some(Self::FormatDebug),
            66 => Some(Self::FormatSpec),
            _ => None,
        }
    }

    /// Number of arguments popped from the operand stack (including receiver).
    pub const fn arity(self) -> u32 {
        match self {
            Self::IntToString
            | Self::IntToFloat
            | Self::IntAbs
            | Self::FloatToString
            | Self::FloatToInt
            | Self::FloatAbs
            | Self::FloatFloor
            | Self::FloatCeil
            | Self::FloatRound
            | Self::FloatTrunc
            | Self::FloatSqrt
            | Self::BoolToString
            | Self::StringByteLen
            | Self::StringCharLen
            | Self::StringIsEmpty
            | Self::StringTrim
            | Self::StringToAsciiLower
            | Self::StringToAsciiUpper
            | Self::StringParseInt
            | Self::StringParseFloat
            | Self::ListIsEmpty
            | Self::ListReverse
            | Self::MapIsEmpty
            | Self::MapKeys
            | Self::MapValues
            | Self::OptionIsSome
            | Self::OptionIsNone
            | Self::ResultIsOk
            | Self::ResultIsErr
            | Self::ListSort
            | Self::ListFirst
            | Self::ListLast
            | Self::StringLines
            | Self::StringSha256
            | Self::StringBytes
            | Self::StringChars
            | Self::ListToUtf8
            | Self::ListSha256
            | Self::ListUnique
            | Self::FormatDebug => 1,
            Self::IntMin
            | Self::IntMax
            | Self::StringStartsWith
            | Self::StringEndsWith
            | Self::StringContains
            | Self::StringSplit
            | Self::ListGetOpt
            | Self::ListConcat
            | Self::ListContains
            | Self::ListJoin
            | Self::MapGetOpt
            | Self::MapContainsKey
            | Self::OptionUnwrapOr
            | Self::ResultUnwrapOr
            | Self::ListSortByKeys
            | Self::StringStripPrefix
            | Self::StringStripSuffix
            | Self::StringFind
            | Self::StringMatchesGlob
            | Self::RegexIsMatch
            | Self::ListChunk
            | Self::MapMerge
            | Self::FormatSpec => 2,
            Self::StringSlice | Self::StringReplace | Self::ListSlice | Self::RegexFind => 3,
        }
    }

    /// Lowest builtin table version that contains this builtin.
    pub const fn min_table_version(self) -> u16 {
        match self {
            Self::RegexIsMatch
            | Self::RegexFind
            | Self::ListSha256
            | Self::ListUnique
            | Self::ListChunk
            | Self::MapMerge
            | Self::FormatDebug
            | Self::FormatSpec => BUILTIN_TABLE_V3,
            _ => BUILTIN_TABLE_V2,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::IntToString => "Int.to_string",
            Self::IntToFloat => "Int.to_float",
            Self::IntAbs => "Int.abs",
            Self::IntMin => "Int.min",
            Self::IntMax => "Int.max",
            Self::FloatToString => "Float.to_string",
            Self::FloatToInt => "Float.to_int",
            Self::FloatAbs => "Float.abs",
            Self::FloatFloor => "Float.floor",
            Self::FloatCeil => "Float.ceil",
            Self::FloatRound => "Float.round",
            Self::FloatTrunc => "Float.trunc",
            Self::FloatSqrt => "Float.sqrt",
            Self::BoolToString => "Bool.to_string",
            Self::StringByteLen => "String.byte_len",
            Self::StringCharLen => "String.char_len",
            Self::StringIsEmpty => "String.is_empty",
            Self::StringStartsWith => "String.starts_with",
            Self::StringEndsWith => "String.ends_with",
            Self::StringContains => "String.contains",
            Self::StringSlice => "String.slice",
            Self::StringSplit => "String.split",
            Self::StringTrim => "String.trim",
            Self::StringToAsciiLower => "String.to_ascii_lower",
            Self::StringToAsciiUpper => "String.to_ascii_upper",
            Self::StringReplace => "String.replace",
            Self::StringParseInt => "String.parse_int",
            Self::StringParseFloat => "String.parse_float",
            Self::ListIsEmpty => "List.is_empty",
            Self::ListGetOpt => "List.get",
            Self::ListSlice => "List.slice",
            Self::ListConcat => "List.concat",
            Self::ListContains => "List.contains",
            Self::ListReverse => "List.reverse",
            Self::ListJoin => "List.join",
            Self::MapIsEmpty => "Map.is_empty",
            Self::MapGetOpt => "Map.get",
            Self::MapContainsKey => "Map.contains_key",
            Self::MapKeys => "Map.keys",
            Self::MapValues => "Map.values",
            Self::OptionIsSome => "Option.is_some",
            Self::OptionIsNone => "Option.is_none",
            Self::OptionUnwrapOr => "Option.unwrap_or",
            Self::ResultIsOk => "Result.is_ok",
            Self::ResultIsErr => "Result.is_err",
            Self::ResultUnwrapOr => "Result.unwrap_or",
            Self::ListSort => "List.sort",
            Self::ListSortByKeys => "List.sort_by_key",
            Self::ListFirst => "List.first",
            Self::ListLast => "List.last",
            Self::StringStripPrefix => "String.strip_prefix",
            Self::StringStripSuffix => "String.strip_suffix",
            Self::StringFind => "String.find",
            Self::StringLines => "String.lines",
            Self::StringMatchesGlob => "String.matches_glob",
            Self::StringSha256 => "String.sha256",
            Self::StringBytes => "String.bytes",
            Self::StringChars => "String.chars",
            Self::ListToUtf8 => "List.to_utf8",
            Self::RegexIsMatch => "Regex.is_match",
            Self::RegexFind => "Regex.find",
            Self::ListSha256 => "List.sha256",
            Self::ListUnique => "List.unique",
            Self::ListChunk => "List.chunk",
            Self::MapMerge => "Map.merge",
            Self::FormatDebug => "Format.debug",
            Self::FormatSpec => "Format.spec",
        }
    }
}

/// Maximum padding width permitted by [`BuiltinId::FormatSpec`].
pub const FORMAT_MAX_WIDTH: u16 = 256;
/// Maximum float precision permitted by [`BuiltinId::FormatSpec`].
pub const FORMAT_MAX_PRECISION: u16 = 256;

/// Alignment tag values inside [`PackedFormatSpec`].
pub const FORMAT_ALIGN_DEFAULT: u8 = 0;
pub const FORMAT_ALIGN_LEFT: u8 = 1;
pub const FORMAT_ALIGN_RIGHT: u8 = 2;
pub const FORMAT_ALIGN_CENTER: u8 = 3;

/// Integer radix tag values inside [`PackedFormatSpec`].
pub const FORMAT_RADIX_DEC: u8 = 0;
pub const FORMAT_RADIX_LOWER_HEX: u8 = 1;
pub const FORMAT_RADIX_UPPER_HEX: u8 = 2;
pub const FORMAT_RADIX_BIN: u8 = 3;
pub const FORMAT_RADIX_OCT: u8 = 4;

/// Compact bit-packed representation of an `f"..."` scalar format specifier passed to
/// [`BuiltinId::FormatSpec`] as an `Int` constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackedFormatSpec {
    pub align: u8,
    pub zero_pad: bool,
    pub radix: u8,
    pub width: u16,
    pub precision: Option<u16>,
}

impl PackedFormatSpec {
    /// Pack into a non-negative `i64` constant.
    pub fn pack(self) -> i64 {
        let mut bits: u64 = u64::from(self.align) & 0x3;
        if self.zero_pad {
            bits |= 1 << 2;
        }
        bits |= (u64::from(self.radix) & 0x7) << 3;
        bits |= (u64::from(self.width) & 0x1FF) << 8;
        if let Some(p) = self.precision {
            bits |= 1 << 6;
            bits |= (u64::from(p) & 0x1FF) << 20;
        }
        bits.cast_signed()
    }

    /// Unpack and validate an `i64` format-spec constant; returns `None` on invalid bits.
    pub fn unpack(raw: i64) -> Option<Self> {
        if raw < 0 {
            return None;
        }
        let bits = raw.cast_unsigned();
        // Reserved bits must be zero.
        let allowed_mask: u64 =
            0x3 | (1 << 2) | (0x7 << 3) | (1 << 6) | (0x1FF << 8) | (0x1FF << 20);
        if (bits & !allowed_mask) != 0 {
            return None;
        }
        let align = u8::try_from(bits & 0x3).ok()?;
        let zero_pad = ((bits >> 2) & 1) != 0;
        let radix = u8::try_from((bits >> 3) & 0x7).ok()?;
        let has_precision = ((bits >> 6) & 1) != 0;
        let width = u16::try_from((bits >> 8) & 0x1FF).ok()?;
        let prec_val = u16::try_from((bits >> 20) & 0x1FF).ok()?;
        if radix > FORMAT_RADIX_OCT
            || width > FORMAT_MAX_WIDTH
            || prec_val > FORMAT_MAX_PRECISION
            || (!has_precision && prec_val != 0)
            || (zero_pad && align != FORMAT_ALIGN_DEFAULT)
        {
            return None;
        }
        Some(Self {
            align,
            zero_pad,
            radix,
            width,
            precision: if has_precision { Some(prec_val) } else { None },
        })
    }
}
