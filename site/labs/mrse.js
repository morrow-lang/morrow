// Read an `MRSE` v1 sealed checkpoint envelope: an HMAC-SHA256 tag over a small header
// and an unchanged `MRCK` v1 checkpoint.
//
// Layout (little-endian): "MRSE", u16 version, u16 flags, u16 key_id length, key_id,
// u16 workflow_id length, workflow_id, u64 created_at_ms, u32 payload length, payload
// (the MRCK bytes), then the 32-byte tag over everything before it.

import { readHeader } from "./mrck.js";

const TAG_BYTES = 32;
const decoder = new TextDecoder("utf-8", { fatal: false });

const hex = (bytes) => [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");

// Decode the envelope, or return null when the bytes cannot hold one.
export function readEnvelope(bytes) {
  if (!bytes || bytes.length < 24 + TAG_BYTES) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let at = 8;
  const keyLen = view.getUint16(at, true);
  at += 2;
  if (at + keyLen + 2 > bytes.length) return null;
  const keyId = decoder.decode(bytes.subarray(at, at + keyLen));
  at += keyLen;
  const workflowLen = view.getUint16(at, true);
  const workflowAt = at + 2;
  at = workflowAt + workflowLen;
  if (at + 12 > bytes.length) return null;
  const workflowId = decoder.decode(bytes.subarray(workflowAt, at));
  const createdAtMs = Number(view.getBigUint64(at, true));
  at += 8;
  const payloadLen = view.getUint32(at, true);
  const payloadAt = at + 4;
  const tagAt = bytes.length - TAG_BYTES;
  const payload = payloadAt <= tagAt ? bytes.subarray(payloadAt, Math.min(payloadAt + payloadLen, tagAt)) : new Uint8Array();
  return {
    magic: String.fromCharCode(...bytes.subarray(0, 4)),
    version: view.getUint16(4, true),
    flags: view.getUint16(6, true),
    keyId,
    workflowAt,
    workflowId,
    createdAtMs,
    payloadAt,
    payloadLen,
    tagAt,
    tagHex: hex(bytes.subarray(tagAt)),
    inner: readHeader(payload),
  };
}

// Places a visitor can flip one bit in a sealed envelope. The HMAC tag covers every byte,
// so the opener must refuse all of them, including the one raw MRCK accepts silently.
export function sealedFlipTargets(envelope) {
  if (!envelope) return [];
  return [
    { id: "fuel-used", label: "inner fuel used counter (raw MRCK accepts this flip)", offset: envelope.payloadAt + 56, mask: 0x01, rejected: true },
    { id: "workflow", label: "workflow ID (first byte)", offset: envelope.workflowAt, mask: 0x01, rejected: true },
    { id: "hash", label: "inner program hash", offset: envelope.payloadAt + 20, mask: 0x01, rejected: true },
    { id: "tag", label: "HMAC-SHA256 tag (last byte)", offset: envelope.tagAt + TAG_BYTES - 1, mask: 0x01, rejected: true },
  ];
}
