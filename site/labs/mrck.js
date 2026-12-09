// Read the fixed header of an `MRCK` v1 execution checkpoint, and flip single bits.
//
// Layout (little-endian): "MRCK", u16 format, u16 fuel schedule, u16 builtin table,
// u16 flags, u32 total length, 32-byte program SHA-256, then u64 fuel limit,
// u64 fuel used, u64 memory limit, u64 peak memory, u32 call depth limit, u32 export.

const HEADER_BYTES = 88;

export function base64ToBytes(text) {
  const binary = atob(text);
  return Uint8Array.from(binary, (ch) => ch.charCodeAt(0));
}

export function bytesToBase64(bytes) {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

// Decode the header fields, or return null when the bytes are too short to hold one.
export function readHeader(bytes) {
  if (bytes.length < HEADER_BYTES) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const u64 = (offset) => Number(view.getBigUint64(offset, true));
  const hex = [...bytes.subarray(16, 48)].map((b) => b.toString(16).padStart(2, "0")).join("");
  return {
    magic: String.fromCharCode(...bytes.subarray(0, 4)),
    format: view.getUint16(4, true),
    fuelSchedule: view.getUint16(6, true),
    builtinTable: view.getUint16(8, true),
    pendingHostCall: (view.getUint16(10, true) & 1) === 1,
    totalLen: view.getUint32(12, true),
    programSha256: hex,
    fuelLimit: u64(48),
    fuelUsed: u64(56),
    memLimit: u64(64),
    memPeak: u64(72),
    callDepthLimit: view.getUint32(80, true),
    exportIdx: view.getUint32(84, true),
  };
}

// Places a visitor can flip one bit. `rejected` says whether the validator must refuse.
export const FLIP_TARGETS = [
  { id: "hash", label: "program hash (byte 20)", offset: 20, mask: 0x01, rejected: true },
  { id: "magic", label: "magic bytes (byte 0)", offset: 0, mask: 0x20, rejected: true },
  { id: "length", label: "declared length (byte 12)", offset: 12, mask: 0x01, rejected: true },
  { id: "fuel-limit", label: "fuel limit, raised by 65,536 (byte 50)", offset: 50, mask: 0x01, rejected: true },
  { id: "fuel-used", label: "fuel used counter (byte 56)", offset: 56, mask: 0x01, rejected: false },
];

// Return a copy of `bytes` with one bit inverted.
export function flipBit(bytes, offset, mask) {
  const next = Uint8Array.from(bytes);
  if (offset < next.length) next[offset] ^= mask;
  return next;
}
