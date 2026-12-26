export const unit = Object.freeze({ $t: "unit" });
export const none = Object.freeze({ $t: "none" });
export const some = (v) => ({ $t: "some", v });
export const ok = (v) => ({ $t: "ok", v });
export const err = (v) => ({ $t: "err", v });
export const record = (name, fields) => ({ $t: "record", name, fields });
export const variant = (type, name, payload = []) => ({ $t: "variant", type, name, payload });

const minInt = -(1n << 63n);
const maxInt = (1n << 63n) - 1n;

function int(value) {
  if (value < minInt || value > maxInt) throw new RangeError("Int is outside the signed 64-bit range");
  return { $t: "int", v: String(value) };
}

// Schema types use nested angle brackets. Map and Result have two type arguments.
function typeArgs(type = "") {
  const start = type.indexOf("<");
  if (start === -1) return [];
  let depth = 0;
  for (let i = start + 1; i < type.length; i++) {
    if (type[i] === "," && depth === 0) return [type.slice(start + 1, i), type.slice(i + 1, -1).trim()];
    if (type[i] === "<") depth++;
    if (type[i] === ">") depth--;
  }
  return [type.slice(start + 1, -1)];
}

export function encode(value, type, types) {
  switch (typeof value) {
    case "bigint": return int(value);
    case "number":
      if (!Number.isFinite(value)) throw new RangeError("Morrow numbers must be finite");
      if (type === "Float" || !Number.isInteger(value)) return { $t: "float", v: value };
      if (!Number.isSafeInteger(value)) throw new RangeError("Use bigint for Int outside the safe integer range");
      return { $t: "int", v: String(value) };
    case "boolean": return { $t: "bool", v: value };
    case "string": return { $t: "str", v: value };
  }
  const [first, second] = typeArgs(type);
  if (Array.isArray(value)) return { $t: "list", v: value.map((v) => encode(v, first, types)) };
  if (value instanceof Map) {
    return { $t: "map", v: Array.from(value, ([k, v]) => [encode(k, first, types), encode(v, second, types)]) };
  }
  switch (value?.$t) {
    case "unit": return unit;
    case "none": return none;
    case "some": return some(encode(value.v, first, types));
    case "ok": return ok(encode(value.v, first, types));
    case "err": return err(encode(value.v, second, types));
    case "record": {
      const fields = types.find((def) => def.kind === "record" && def.name === value.name)?.fields;
      return record(value.name, value.fields.map((v, i) => encode(v, fields?.[i]?.type, types)));
    }
    case "variant": {
      const def = types.find((def) => def.kind === "enum" && def.name === value.type);
      const payload = def?.variants.find(({ name }) => name === value.name)?.payload;
      return variant(value.type, value.name, value.payload.map((v, i) => encode(v, payload?.[i], types)));
    }
    default: throw new TypeError("Expected a Morrow value");
  }
}

export function decode(value, bigInt) {
  const child = (v) => decode(v, bigInt);
  switch (value.$t) {
    case "unit": return unit;
    case "none": return none;
    case "bool":
    case "float":
    case "str": return value.v;
    case "int": {
      if (!bigInt && value.v.length <= 15) return Number(value.v);
      const exact = BigInt(value.v);
      const number = Number(exact);
      return bigInt || !Number.isSafeInteger(number) ? exact : number;
    }
    case "list": return value.v.map(child);
    case "map": return new Map(value.v.map(([k, v]) => [child(k), child(v)]));
    case "some": return some(child(value.v));
    case "ok": return ok(child(value.v));
    case "err": return err(child(value.v));
    case "record": return record(value.name, value.fields.map(child));
    case "variant": return variant(value.type, value.name, value.payload.map(child));
    default: throw new Error(`Unknown Morrow value tag ${value.$t}`);
  }
}
