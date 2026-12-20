export type WasmSource = Uint8Array | ArrayBuffer | WebAssembly.Module | Response | URL | string;
export type Modules = Readonly<Record<string, string>>;

export interface Unit { readonly $t: "unit" }
export interface None { readonly $t: "none" }
export interface Some<T extends MorrowValue = MorrowValue> { readonly $t: "some"; readonly v: T }
export interface Ok<T extends MorrowValue = MorrowValue> { readonly $t: "ok"; readonly v: T }
export interface Err<T extends MorrowValue = MorrowValue> { readonly $t: "err"; readonly v: T }

export interface RecordValue<T extends readonly MorrowValue[] = readonly MorrowValue[]> {
  readonly $t: "record";
  readonly name: string;
  readonly fields: T;
}

export interface Variant<T extends readonly MorrowValue[] = readonly MorrowValue[]> {
  readonly $t: "variant";
  readonly type: string;
  readonly name: string;
  readonly payload: T;
}

export type MapKey = bigint | number | string;
export type MorrowValue = bigint | number | boolean | string | Unit | None | Some | Ok | Err
  | readonly MorrowValue[] | ReadonlyMap<MapKey, MorrowValue> | RecordValue | Variant;

export interface ValueOptions {
  /** Return every Morrow Int as bigint. By default, safe Ints return as numbers. */
  readonly bigInt?: boolean;
}

export interface Limits {
  readonly fuel?: number;
  readonly memoryBytes?: number;
  readonly callDepth?: number;
}

export interface StartOptions extends ValueOptions {
  readonly limits?: Limits;
}

/** Host parameters follow the declared Morrow extern signature. */
export type HostFunction = {
  invoke(...args: MorrowValue[]): MorrowValue | PromiseLike<MorrowValue>;
}["invoke"];

export interface CallOptions extends StartOptions {
  readonly hosts?: Readonly<Record<string, HostFunction>>;
  readonly sliceFuel?: number;
  readonly signal?: AbortSignal;
}

export interface Span {
  readonly source_id: number;
  readonly start: number;
  readonly end: number;
  readonly module?: string;
  readonly path?: string;
  readonly line?: number;
  readonly col?: number;
  readonly end_line?: number;
  readonly end_col?: number;
}

export interface Fix {
  readonly title: string;
  readonly applicability: "machine_applicable" | "maybe_incorrect" | "has_placeholders";
  readonly edits: readonly (Span & { readonly new_text: string })[];
}

export interface Diagnostic extends Span {
  readonly code: string;
  readonly severity: "error" | "warning";
  readonly message: string;
  readonly label?: string;
  readonly labels?: readonly (Span & { readonly message: string })[];
  readonly notes?: readonly string[];
  readonly hint?: string;
  readonly fixes: readonly Fix[];
}

export interface Diagnostics {
  readonly diagnostics: readonly Diagnostic[];
  readonly rendered: string;
  readonly fixes: readonly Fix[];
}

export class MorrowCompileError extends Error implements Diagnostics {
  constructor(report: Diagnostics);
  readonly diagnostics: readonly Diagnostic[];
  readonly rendered: string;
  readonly fixes: readonly Fix[];
}

export type TrapKind = "OutOfFuel" | "OutOfMemory" | "CallDepthExceeded" | "IntegerOverflow"
  | "DivisionByZero" | "FloatNotFinite" | "IndexOutOfBounds" | "KeyNotFound" | "HostError"
  | "HostTypeMismatch" | "BadBytecode" | "AssertionFailed";

export interface TrapData {
  readonly trap: TrapKind;
  readonly code: number;
  readonly message: string;
  readonly help: string;
  readonly fuel_used: number;
  readonly mem_peak: number;
  readonly frames: readonly {
    readonly func: string;
    readonly func_id: number;
    readonly pc: number;
    readonly module?: string;
    readonly line: number;
    readonly col: number;
  }[];
  readonly omitted_frames: number;
  readonly schema_version: 1;
}

export interface RunStats {
  readonly fuelUsed: number;
  readonly memPeak: number;
}

export interface TrapDetails extends RunStats {
  readonly trap: TrapData;
  readonly rendered: string;
}

export class MorrowTrapError extends Error implements TrapDetails {
  constructor(trap: TrapDetails);
  readonly trap: TrapData;
  readonly rendered: string;
  readonly fuelUsed: number;
  readonly memPeak: number;
}

export interface Signature {
  readonly name: string;
  readonly params: readonly string[];
  readonly return: string;
}

export interface ExportSignature extends Signature {
  readonly may_call: readonly string[];
}

export type TypeDefinition = {
  readonly kind: "record";
  readonly name: string;
  readonly fields: readonly { readonly name: string; readonly type: string }[];
} | {
  readonly kind: "enum";
  readonly name: string;
  readonly variants: readonly { readonly name: string; readonly payload: readonly string[] }[];
};

export type PublicConst =
  | { readonly name: string; readonly type: "Int" | "Float"; readonly value: bigint | number }
  | { readonly name: string; readonly type: "Unit"; readonly value: Unit }
  | { readonly name: string; readonly type: "Bool"; readonly value: boolean }
  | { readonly name: string; readonly type: "String"; readonly value: string }
  | { readonly name: string; readonly type: "List<String>"; readonly value: readonly string[] };

export interface ProgramSchema {
  readonly schema_version: 1;
  readonly program_sha256: string;
  readonly exports: readonly ExportSignature[];
  readonly externs: readonly Signature[];
  readonly types: readonly TypeDefinition[];
  readonly consts: readonly PublicConst[];
  readonly limits: {
    readonly fuel: number;
    readonly memory_bytes: number;
    readonly call_depth: number;
  };
}

export type CheckResult =
  | { readonly ok: true; readonly diagnostics: readonly Diagnostic[]; readonly rendered: string; readonly schema: ProgramSchema }
  | ({ readonly ok: false } & Diagnostics);

export interface ApplyFixesResult {
  readonly ok: true;
  readonly source: string;
  readonly applied: number;
}

export type TestResult = {
  readonly name: string;
  readonly fuel_used: number;
  readonly mem_peak: number;
} & ({ readonly ok: true; readonly error: null } | { readonly ok: false; readonly error: TrapData });

export interface TestReport {
  readonly ok: true;
  readonly passed: number;
  readonly failed: number;
  readonly tests: readonly TestResult[];
}

export interface ConfigOptions {
  readonly root?: string;
  readonly export?: string;
  readonly args?: readonly MorrowValue[];
  readonly limits?: Limits;
}

export type JsonValue = null | boolean | number | string | readonly JsonValue[] | JsonObject;
export interface JsonObject { readonly [key: string]: JsonValue }
export type ConfigDiffValue = null | boolean | number | bigint | string | readonly ConfigDiffValue[]
  | { readonly [key: string]: ConfigDiffValue };

export interface ConfigLayer {
  readonly name: string;
  /** A JSON object keyed by parameter name. Text preserves integer precision and duplicate keys. */
  readonly json: string;
}

export interface LayerOptions extends Omit<ConfigOptions, "args"> {
  readonly denyConflicts?: boolean;
  readonly explain?: string | null;
}

export interface LayerResult extends ConfigResult {
  readonly input_schema: JsonObject;
  readonly explanation?: JsonObject;
}

export interface ConfigResult {
  readonly ok: true;
  readonly sha256: string;
  readonly fuel_used: number;
  readonly mem_peak: number;
  readonly json: string;
  readonly json_pretty: string;
  readonly yaml: string;
  readonly toml: string | null;
  readonly toml_error: string | null;
  readonly kdl: string | null;
  readonly kdl_error: string | null;
  readonly json_schema: JsonObject;
}

export type ConfigChange = { readonly path: string } & (
  | { readonly op: "add"; readonly value: ConfigDiffValue }
  | { readonly op: "remove"; readonly old_value: ConfigDiffValue }
  | { readonly op: "replace"; readonly old_value: ConfigDiffValue; readonly value: ConfigDiffValue }
);

export interface ConfigDiffResult {
  readonly ok: true;
  readonly rendered: string;
  readonly diff: {
    readonly identical: boolean;
    readonly old_sha256: string;
    readonly new_sha256: string;
    readonly changes: readonly ConfigChange[];
  };
}

export interface ReachEdge {
  readonly export: string;
  readonly extern: string;
}

export interface ReachDiffResult {
  readonly ok: true;
  /** A new (export, extern) edge appeared or a reachable extern's signature changed. */
  readonly widened: boolean;
  /** Anything differs, including removals. */
  readonly changed: boolean;
  readonly rendered: string;
  readonly diff: {
    readonly schema_version: 1;
    readonly widened: boolean;
    readonly changed: boolean;
    readonly old_program_sha256: string | null;
    readonly new_program_sha256: string | null;
    readonly export: string | null;
    readonly added_exports: readonly string[];
    readonly removed_exports: readonly string[];
    readonly added_edges: readonly ReachEdge[];
    readonly removed_edges: readonly ReachEdge[];
    readonly signature_changes: readonly { readonly extern: string; readonly old: string; readonly new: string }[];
    readonly note: string;
  };
  /** The new program's `morrow reach --json` snapshot, to store as the next baseline. */
  readonly new_reach: unknown;
}

export interface ReachDiffOptions {
  /** Old root module source; give this or `oldReachJson`. */
  readonly oldSource?: string;
  /** A saved `morrow reach --json` snapshot. */
  readonly oldReachJson?: string;
  readonly newSource: string;
  /** Other modules by name, shared by both sides. */
  readonly libs?: Modules;
  readonly root?: string;
  readonly export?: string;
}

export interface VerifyContractResult {
  readonly ok: true;
  readonly valid: boolean;
  readonly errors: readonly string[];
}

export interface Yielded extends RunStats {
  readonly state: "yielded";
  readonly fuelRemaining: number;
}

export interface HostCall extends RunStats {
  readonly state: "host_call";
  readonly name: string;
  readonly args: readonly MorrowValue[];
}

export interface Done extends RunStats {
  readonly state: "done";
  readonly value: MorrowValue;
  readonly canonical: string;
}

export interface Trapped extends TrapDetails {
  readonly state: "trap";
}

export type StepResult = Yielded | HostCall | Done | Trapped;

export interface SnapshotResult {
  readonly state: "yielded" | "host_call";
  /** Base64-encoded `MRCK` checkpoint bytes. */
  readonly checkpoint: string;
  readonly checkpointBytes: number;
}

export interface RestoredSession {
  readonly session: Session;
  readonly step: Yielded | HostCall;
}

export type ReplayResult = {
  readonly verified: true;
  readonly callsReplayed: number;
} & (Done | Trapped);

export class Session {
  private constructor();
  step(sliceFuel?: number): StepResult;
  snapshot(): SnapshotResult;
  provide(value: MorrowValue): Trapped | undefined;
  provideError(message: string): Trapped | undefined;
  cancel(): void;
}

export class Program {
  private constructor();
  readonly sha256: string;
  readonly schema: ProgramSchema;
  readonly consts: readonly PublicConst[];
  reaches(exportName: string): readonly string[];
  /** Check the program against a `morrow bindgen` contract manifest; throws on a mismatch. */
  verifyContract(contractJson: string): void;
  /** Check this program against a canonical contract from `morrow bindgen --lang contract`. */
  verifyContractReport(contractJson: string): VerifyContractResult;
  start(exportName: string, args?: readonly MorrowValue[], options?: StartOptions): Session;
  /** Thaw a base64 `MRCK` checkpoint created by `session.snapshot()` into a new session. */
  restore(checkpoint: string, options?: StartOptions): RestoredSession;
  /** Replay a recorded Morrow transcript v1 JSON string or object offline without live host calls. */
  replay(transcript: string | JsonObject, options?: ValueOptions): ReplayResult;
  call(exportName: string, args?: readonly MorrowValue[], options?: CallOptions): Promise<Done>;
  dispose(): void;
  [Symbol.dispose](): void;
}

export class Morrow {
  private constructor();
  static load(source?: WasmSource, options?: ValueOptions): Promise<Morrow>;
  static readonly unit: Unit;
  static readonly none: None;
  static some<T extends MorrowValue>(value: T): Some<T>;
  static ok<T extends MorrowValue>(value: T): Ok<T>;
  static err<T extends MorrowValue>(error: T): Err<T>;
  static record<T extends readonly MorrowValue[]>(type: string, fields: T): RecordValue<T>;
  static variant(type: string, name: string): Variant<readonly []>;
  static variant<T extends readonly MorrowValue[]>(type: string, name: string, payload: T): Variant<T>;

  readonly importsCount: 0;
  readonly version: string;
  readonly stdModules: readonly string[];
  compile(modules: Modules, root?: string): Program;
  check(modules: Modules, root?: string): CheckResult;
  format(source: string): string;
  applyFixes(modules: Modules, root?: string): ApplyFixesResult;
  runTests(modules: Modules, root?: string, limits?: Limits): TestReport;
  evalConfig(modules: Modules, options?: ConfigOptions): ConfigResult;
  evalConfigLayers(modules: Modules, layers: readonly ConfigLayer[], options?: LayerOptions): LayerResult;
  diffConfig(oldJson: string, newJson: string): ConfigDiffResult;
  /** Static capability diff; a static upper bound on reachable externs. */
  reachDiff(options: ReachDiffOptions): ReachDiffResult;
}
