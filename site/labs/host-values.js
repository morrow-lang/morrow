// Host values for the stepped VM: typed replies and flight-recorder transcripts.
//
// The WASM runtime speaks two typed JSON forms. Stepped runs use the `$t` form
// (`{"$t":"int","v":"5"}`), and transcripts use the recorder form (`{"int":"5"}`).
// This module turns the plain JSON a visitor types into the `$t` form, guided by the
// extern's return type from the compiled schema, and converts `$t` values into the
// recorder form. No DOM access, so Node can import it for checks.

// Parse a type name such as `Map<String, List<host.Quote>>` into { name, args }.
export function parseType(text) {
  let pos = 0;
  const src = String(text);
  const skip = () => { while (src[pos] === " ") pos++; };
  function type() {
    skip();
    const start = pos;
    while (pos < src.length && /[A-Za-z0-9_.]/.test(src[pos])) pos++;
    const name = src.slice(start, pos);
    if (!name) throw new Error(`cannot read type \`${src}\``);
    const args = [];
    skip();
    if (src[pos] === "<") {
      pos++;
      for (;;) {
        args.push(type());
        skip();
        if (src[pos] === ",") { pos++; continue; }
        if (src[pos] === ">") { pos++; break; }
        throw new Error(`cannot read type \`${src}\``);
      }
    }
    return { name, args };
  }
  const parsed = type();
  skip();
  if (pos !== src.length) throw new Error(`cannot read type \`${src}\``);
  return parsed;
}

function isObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function intText(value, what) {
  if (typeof value === "number" && Number.isSafeInteger(value)) return String(value);
  if (typeof value === "string" && /^-?\d+$/.test(value)) return String(BigInt(value));
  throw new Error(`expected an integer for ${what}`);
}

const utf8 = new TextEncoder();

function compareUtf8(a, b) {
  const x = utf8.encode(a);
  const y = utf8.encode(b);
  const shared = Math.min(x.length, y.length);
  for (let i = 0; i < shared; i++) {
    if (x[i] !== y[i]) return x[i] - y[i];
  }
  return x.length - y.length;
}

// A variant written as "Name", {"Name": payload}, or {"Name": [payload, ...]}.
function variantParts(value, typeName) {
  if (typeof value === "string") return { name: value, payload: [] };
  if (isObject(value)) {
    const keys = Object.keys(value);
    if (keys.length === 1) return { name: keys[0], payload: value[keys[0]] };
  }
  throw new Error(`expected a variant of ${typeName}, such as "Name" or {"Name": value}`);
}

function payloadList(payload, count, label) {
  if (count === 0) return [];
  if (count === 1) return [payload];
  if (Array.isArray(payload) && payload.length === count) return payload;
  throw new Error(`expected ${count} fields for ${label}`);
}

// Convert plain JSON into the `$t` typed form for `typeText`. `schema.types` describes
// the records and enums the program knows.
export function plainToTagged(value, typeText, schema) {
  const types = new Map(((schema && schema.types) || []).map((t) => [t.name, t]));
  function convert(v, ty) {
    switch (ty.name) {
      case "Unit":
        if (v !== null) throw new Error("expected null for Unit");
        return { $t: "unit" };
      case "Bool":
        if (typeof v !== "boolean") throw new Error("expected true or false for Bool");
        return { $t: "bool", v };
      case "Int":
        return { $t: "int", v: intText(v, "Int") };
      case "Float":
        if (typeof v !== "number" || !Number.isFinite(v)) throw new Error("expected a finite number for Float");
        return { $t: "float", v };
      case "String":
        if (typeof v !== "string") throw new Error("expected a string for String");
        return { $t: "str", v };
      case "List":
        if (!Array.isArray(v)) throw new Error("expected an array for List");
        return { $t: "list", v: v.map((item) => convert(item, ty.args[0])) };
      case "Map": {
        if (!isObject(v)) throw new Error("expected an object for Map");
        const intKeys = ty.args[0].name === "Int";
        const entries = Object.keys(v).map((key) => [
          intKeys ? { $t: "int", v: intText(key, "an Int map key") } : { $t: "str", v: key },
          convert(v[key], ty.args[1]),
        ]);
        // Morrow maps are sorted: Int keys by value, String keys by UTF-8 bytes.
        entries.sort(intKeys
          ? (a, b) => (BigInt(a[0].v) < BigInt(b[0].v) ? -1 : 1)
          : (a, b) => compareUtf8(a[0].v, b[0].v));
        return { $t: "map", v: entries };
      }
      case "Option":
        return v === null ? { $t: "none" } : { $t: "some", v: convert(v, ty.args[0]) };
      case "Result": {
        const { name, payload } = variantParts(v, "Result");
        if (name === "Ok") return { $t: "ok", v: convert(payload, ty.args[0]) };
        if (name === "Err") return { $t: "err", v: convert(payload, ty.args[1]) };
        throw new Error('expected {"Ok": value} or {"Err": value} for Result');
      }
      default: {
        const def = types.get(ty.name);
        if (def && def.kind === "record") {
          if (!isObject(v)) throw new Error(`expected an object for ${ty.name}`);
          const fields = def.fields.map((field) => {
            const fieldType = parseType(field.type);
            if (!(field.name in v) && fieldType.name !== "Option") {
              throw new Error(`missing field \`${field.name}\` in ${ty.name}`);
            }
            return convert(field.name in v ? v[field.name] : null, fieldType);
          });
          return { $t: "record", name: ty.name, fields };
        }
        if (def && def.kind === "enum") {
          const { name, payload } = variantParts(v, ty.name);
          const variant = def.variants.find((candidate) => candidate.name === name);
          if (!variant) throw new Error(`unknown variant \`${name}\` for ${ty.name}`);
          const payloadTypes = variant.payload || [];
          const items = payloadList(payload, payloadTypes.length, `${ty.name}.${name}`);
          return {
            $t: "variant",
            type: ty.name,
            name,
            payload: items.map((item, i) => convert(item, parseType(payloadTypes[i]))),
          };
        }
        throw new Error(`cannot build a reply of type ${ty.name} from JSON`);
      }
    }
  }
  return convert(value, parseType(typeText));
}

// Convert a `$t` typed value into the recorder form used by transcripts.
export function taggedToRecorded(tagged) {
  const many = (values) => values.map(taggedToRecorded);
  const variant = (type, name, fields) => ({ variant: { type, name, fields } });
  switch (tagged && tagged.$t) {
    case "unit": return { unit: null };
    case "bool": return { bool: tagged.v };
    case "int": return { int: String(tagged.v) };
    case "float": return { float: tagged.v };
    case "str": return { string: tagged.v };
    case "list": return { list: many(tagged.v) };
    case "map": return {
      map: tagged.v.map(([key, value]) => [
        key.$t === "int" ? { int: String(key.v) } : { string: key.v },
        taggedToRecorded(value),
      ]),
    };
    case "record": return { record: { type: tagged.name, fields: many(tagged.fields) } };
    case "none": return variant("Option", "None", []);
    case "some": return variant("Option", "Some", [taggedToRecorded(tagged.v)]);
    case "ok": return variant("Result", "Ok", [taggedToRecorded(tagged.v)]);
    case "err": return variant("Result", "Err", [taggedToRecorded(tagged.v)]);
    case "variant": return variant(tagged.type, tagged.name, many(tagged.payload));
    default: throw new Error("unknown typed value from the runtime");
  }
}

// Replies a visitor configured for host calls: { "host.fn": [reply, reply, ...] }.
// Each extern answers its calls in order and starts over when the list runs out.
export class ReplyBook {
  constructor(replies) {
    if (!isObject(replies)) throw new Error("host replies must be a JSON object keyed by extern name");
    for (const [name, list] of Object.entries(replies)) {
      if (!Array.isArray(list) || list.length === 0) {
        throw new Error(`replies for \`${name}\` must be a non-empty JSON array, one entry per call`);
      }
    }
    this.replies = replies;
    this.used = new Map();
  }

  static parse(text) {
    let parsed;
    try {
      parsed = JSON.parse(String(text).trim() || "{}");
    } catch (err) {
      throw new Error(`host replies are not valid JSON: ${err.message}`);
    }
    return new ReplyBook(parsed);
  }

  // An independent copy that continues from the same position in every reply list.
  clone() {
    const copy = new ReplyBook(this.replies);
    copy.used = new Map(this.used);
    return copy;
  }

  // The next reply for `name`, or undefined when the visitor configured none.
  next(name) {
    const list = this.replies[name];
    if (!list) return undefined;
    const index = this.used.get(name) || 0;
    this.used.set(name, index + 1);
    return list[index % list.length];
  }
}

// Build the transcript JSON `debug_open` and `replay` accept.
export function buildTranscript({ programSha256, exportName, args, limits, calls, outcome, stats }) {
  return {
    version: 1,
    program_sha256: programSha256,
    export: exportName,
    args: args.map(taggedToRecorded),
    limits: { fuel: limits.fuel, memory_bytes: limits.memory, call_depth: limits.depth },
    calls: calls.map((call) => ({
      extern: call.extern,
      args: call.args.map(taggedToRecorded),
      host_fuel: 0,
      reply: call.error !== undefined ? { err: call.error } : { ok: taggedToRecorded(call.reply) },
    })),
    outcome: outcome.trap
      ? { trap: outcome.trap, message: outcome.message }
      : { value: taggedToRecorded(outcome.value) },
    stats: { fuel_used: stats.fuel_used, mem_peak: stats.mem_peak },
  };
}

// Render a recorder-form value the way Morrow source would write it.
export function recordedToText(value) {
  const many = (values) => values.map(recordedToText).join(", ");
  if (value === null || typeof value !== "object") return String(value);
  if ("unit" in value) return "()";
  if ("bool" in value) return String(value.bool);
  if ("int" in value) return String(value.int);
  if ("float" in value) return Number.isInteger(value.float) ? `${value.float}.0` : String(value.float);
  if ("string" in value) return JSON.stringify(value.string);
  if ("list" in value) return `[${many(value.list)}]`;
  if ("map" in value) {
    return `[${value.map.map(([k, v]) => `${recordedToText(k)}: ${recordedToText(v)}`).join(", ")}]`;
  }
  if ("record" in value) return `${value.record.type}(${many(value.record.fields)})`;
  if ("variant" in value) {
    const { name, fields } = value.variant;
    return fields.length ? `${name}(${many(fields)})` : name;
  }
  return JSON.stringify(value);
}

// Turn a recorder-form value back into the plain JSON a visitor types, using the
// schema's record field names. The inverse of plainToTagged plus taggedToRecorded.
export function recordedToPlain(value, schema) {
  const types = new Map(((schema && schema.types) || []).map((t) => [t.name, t]));
  function convert(v) {
    if (v === null || typeof v !== "object") return v;
    if ("unit" in v) return null;
    if ("bool" in v) return v.bool;
    if ("int" in v) {
      const n = Number(v.int);
      return Number.isSafeInteger(n) ? n : String(v.int);
    }
    if ("float" in v) return v.float;
    if ("string" in v) return v.string;
    if ("list" in v) return v.list.map(convert);
    if ("map" in v) return Object.fromEntries(v.map.map(([k, val]) => [String(convert(k)), convert(val)]));
    if ("record" in v) {
      const def = types.get(v.record.type);
      const names = def && def.kind === "record" ? def.fields.map((f) => f.name) : [];
      return Object.fromEntries(v.record.fields.map((field, i) => [names[i] || `field${i}`, convert(field)]));
    }
    if ("variant" in v) {
      const { type, name, fields } = v.variant;
      if (type === "Option") return name === "None" ? null : convert(fields[0]);
      if (type === "Result") return { [name]: convert(fields[0]) };
      if (!fields.length) return name;
      return { [name]: fields.length === 1 ? convert(fields[0]) : fields.map(convert) };
    }
    return null;
  }
  return convert(value);
}

// A harmless plain reply of `typeText`: zero, empty, false-free defaults, the first enum
// variant, and `Ok` for a Result. Used to simulate a host call nobody recorded.
export function defaultPlain(typeText, schema) {
  const types = new Map(((schema && schema.types) || []).map((t) => [t.name, t]));
  function make(ty, depth) {
    if (depth > 8) return null;
    switch (ty.name) {
      case "Unit": return null;
      case "Bool": return true;
      case "Int": return 0;
      case "Float": return 0;
      case "String": return "";
      case "List": return [];
      case "Map": return {};
      case "Option": return null;
      case "Result": return { Ok: make(ty.args[0], depth + 1) };
      default: {
        const def = types.get(ty.name);
        if (def && def.kind === "record") {
          return Object.fromEntries(def.fields.map((f) => [f.name, make(parseType(f.type), depth + 1)]));
        }
        if (def && def.kind === "enum" && def.variants.length) {
          const first = def.variants[0];
          const payload = (first.payload || []).map((p) => make(parseType(p), depth + 1));
          if (!payload.length) return first.name;
          return { [first.name]: payload.length === 1 ? payload[0] : payload };
        }
        return null;
      }
    }
  }
  return make(parseType(typeText), 0);
}

// Enum-typed fields of a record reply (or of the record inside `Ok`), each with its
// variant names: [{ path: ["decision"], variants: ["Approved", ...] }]. A bare enum
// reply has the empty path.
export function enumChoices(typeText, schema) {
  const types = new Map(((schema && schema.types) || []).map((t) => [t.name, t]));
  const variantsOf = (ty) => {
    const def = types.get(ty.name);
    return def && def.kind === "enum" && def.variants.every((v) => !(v.payload || []).length)
      ? def.variants.map((v) => v.name)
      : null;
  };
  let ty = parseType(typeText);
  const prefix = [];
  if (ty.name === "Result") {
    ty = ty.args[0];
    prefix.push("Ok");
  }
  const bare = variantsOf(ty);
  if (bare) return [{ path: prefix, variants: bare }];
  const def = types.get(ty.name);
  if (!def || def.kind !== "record") return [];
  return def.fields
    .map((f) => ({ path: [...prefix, f.name], variants: variantsOf(parseType(f.type)) }))
    .filter((choice) => choice.variants);
}

// A copy of plain JSON `value` with the value at `path` replaced.
export function setPath(value, path, next) {
  if (!path.length) return next;
  const copy = Array.isArray(value) ? [...value] : { ...(value || {}) };
  copy[path[0]] = setPath(copy[path[0]], path.slice(1), next);
  return copy;
}
