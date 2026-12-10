//! Canonical host/plugin contracts and the load-time structural verifier.
//!
//! A [`ContractManifest`] is the host-language-neutral description of what a plugin program
//! must provide (exports and public constants) and which host functions it may import
//! (externs). [`verify_contract`] checks a loaded `Program` against it by structure, so every
//! host language, generated binding, and the C ABI share one verifier and one set of messages.
//!
//! A plugin may import any *subset* of the contract's externs; it must provide every
//! contract export and every non-optional constant.

use morrow_bytecode::Program;
use morrow_core::json::JsonWriter;
use morrow_core::sha256::sha256_hex;

use super::{
    CanonicalSignature, Obj, as_array, as_str, push_str_list, reachable_names, read_canonical_item,
    string_list,
};
use crate::json_read;

/// Version of the JSON document produced by [`ContractManifest::to_json`].
pub const CONTRACT_VERSION: u32 = 1;

/// One export or extern of a contract, in canonical structural form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractItem {
    /// Runtime name: qualified for externs (`zdeck.git_branches`), plain for exports.
    pub name: String,
    pub signature: CanonicalSignature,
    /// Optional capability ceiling (`Some(vec![])` for `pure`, `Some(caps)` for `uses [...]`).
    /// Omitted from JSON when `None`.
    pub uses: Option<Vec<String>>,
}

/// A public constant the plugin must (or may) declare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractConst {
    pub name: String,
    /// Morrow type name: `Unit`, `Bool`, `Int`, `Float`, `String`, or `List<String>`.
    pub ty: String,
    /// `true` when the plugin may omit the constant; a declared one must still match.
    pub optional: bool,
}

/// Canonical, versioned contract between a host and its plugins.
///
/// JSON form (keys and items sorted; see [`to_json`](Self::to_json)):
///
/// ```json
/// {"schema_version":1,"interface":"zdeck",
///  "exports":[{"name":"complete","signature":"(zdeck.Context) -> List<String>",
///              "types":{"zdeck.Context":"record { line: String }"}}],
///  "externs":[{"name":"zdeck.env","signature":"(String) -> Option<String>","types":{}}],
///  "consts":[{"name":"COMMANDS","type":"List<String>","optional":false}],
///  "contract_sha256":"<hex SHA-256 of the document without this key>"}
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContractManifest {
    /// Interface module whose externs the contract governs (`zdeck`). When set, only program
    /// externs named `<interface>.<name>` are checked; externs of other modules are left to
    /// the linker. When `None`, every program extern must appear in the contract.
    pub interface: Option<String>,
    /// Exports every plugin must provide, sorted by name.
    pub exports: Vec<ContractItem>,
    /// Host functions a plugin may import, sorted by qualified name.
    pub externs: Vec<ContractItem>,
    /// Public constants, sorted by name.
    pub consts: Vec<ContractConst>,
}

impl ContractManifest {
    /// Build a contract from items in any order; they are sorted and de-duplicated by name.
    pub fn new(
        interface: Option<String>,
        mut exports: Vec<ContractItem>,
        mut externs: Vec<ContractItem>,
        mut consts: Vec<ContractConst>,
    ) -> Self {
        for item in exports.iter_mut().chain(externs.iter_mut()) {
            if let Some(uses) = &mut item.uses {
                uses.sort_unstable();
                uses.dedup();
            }
        }
        exports.sort_by(|a, b| a.name.cmp(&b.name));
        exports.dedup_by(|a, b| a.name == b.name);
        externs.sort_by(|a, b| a.name.cmp(&b.name));
        externs.dedup_by(|a, b| a.name == b.name);
        consts.sort_by(|a, b| a.name.cmp(&b.name));
        consts.dedup_by(|a, b| a.name == b.name);
        Self {
            interface,
            exports,
            externs,
            consts,
        }
    }

    /// The contract a reference program defines: its exports, its externs (only those of
    /// `interface` when given), and its root `pub const`s as required constants.
    pub fn from_program(program: &Program, interface: Option<&str>) -> Self {
        let exports = program
            .funcs
            .iter()
            .filter(|f| f.is_export)
            .map(|f| ContractItem {
                name: f.name.clone(),
                signature: CanonicalSignature::of(&program.types, &f.sig),
                uses: None,
            })
            .collect();
        let externs = program
            .externs
            .iter()
            .filter(|ext| interface.is_none_or(|iface| in_interface(iface, &ext.qualified_name)))
            .map(|ext| ContractItem {
                name: ext.qualified_name.clone(),
                signature: CanonicalSignature::of(&program.types, &ext.sig),
                uses: None,
            })
            .collect();
        let consts = program
            .pub_consts
            .iter()
            .map(|c| ContractConst {
                name: c.name.clone(),
                ty: c.value.type_name().to_owned(),
                optional: false,
            })
            .collect();
        Self::new(interface.map(str::to_owned), exports, externs, consts)
    }

    fn body(&self) -> JsonWriter {
        let mut w = JsonWriter::new();
        w.push_raw("{\"schema_version\":");
        w.push_u32(CONTRACT_VERSION);
        w.push_raw(",\"interface\":");
        match &self.interface {
            Some(name) => w.push_str(name),
            None => w.push_null(),
        }
        for (key, items) in [("exports", &self.exports), ("externs", &self.externs)] {
            w.push_raw(",\"");
            w.push_raw(key);
            w.push_raw("\":[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    w.push_char(',');
                }
                push_contract_item(&mut w, item);
            }
            w.push_char(']');
        }
        w.push_raw(",\"consts\":[");
        for (i, c) in self.consts.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"name\":");
            w.push_str(&c.name);
            w.push_raw(",\"type\":");
            w.push_str(&c.ty);
            w.push_raw(",\"optional\":");
            w.push_bool(c.optional);
            w.push_char('}');
        }
        w.push_char(']');
        w
    }

    /// Lowercase hex SHA-256 of the canonical document without its `contract_sha256` key.
    pub fn contract_sha256(&self) -> String {
        let mut body = self.body();
        body.push_char('}');
        sha256_hex(body.as_str().as_bytes())
    }

    /// Canonical JSON. Equal contracts always produce byte-identical output.
    pub fn to_json(&self) -> String {
        let mut w = self.body();
        w.push_raw(",\"contract_sha256\":");
        w.push_str(&self.contract_sha256());
        w.push_char('}');
        w.into_string()
    }

    /// Parse a contract document. A present `contract_sha256` must match the content.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let root = json_read::parse(text)?;
        let obj = Obj::new(&root, "contract")?;
        obj.version(CONTRACT_VERSION)?;
        let interface = obj.opt_string("interface")?.map(str::to_owned);
        let mut sections = [Vec::new(), Vec::new()];
        for (key, out) in ["exports", "externs"].into_iter().zip(sections.iter_mut()) {
            for (i, raw) in obj.opt_array(key)?.iter().enumerate() {
                let path = format!("contract.{key}[{i}]");
                let (name, signature) = read_canonical_item(raw, &path)?;
                let item_obj = Obj::new(raw, &path)?;
                let uses = match item_obj.get("uses") {
                    None => None,
                    Some(raw_uses) => {
                        let uses_path = item_obj.sub("uses");
                        let list = string_list(as_array(raw_uses, &uses_path)?, &uses_path)?;
                        Some(list)
                    }
                };
                out.push(ContractItem {
                    name,
                    signature,
                    uses,
                });
            }
        }
        let mut consts = Vec::new();
        for (i, raw) in obj.opt_array("consts")?.iter().enumerate() {
            let item = Obj::new(raw, &format!("contract.consts[{i}]"))?;
            consts.push(ContractConst {
                name: item.string("name")?.to_owned(),
                ty: item.string("type")?.to_owned(),
                optional: item.opt_bool("optional")?.unwrap_or(false),
            });
        }
        let [exports, externs] = sections;
        let counts = (exports.len(), externs.len(), consts.len());
        let manifest = Self::new(interface, exports, externs, consts);
        if counts
            != (
                manifest.exports.len(),
                manifest.externs.len(),
                manifest.consts.len(),
            )
        {
            return Err(String::from(
                "contract lists an export, extern, or const twice",
            ));
        }
        if let Some(raw) = obj.get("contract_sha256") {
            let claimed = as_str(raw, "contract.contract_sha256")?;
            let actual = manifest.contract_sha256();
            if claimed != actual {
                return Err(format!(
                    "contract_sha256 is {claimed}, but the contract content hashes to {actual}"
                ));
            }
        }
        Ok(manifest)
    }

    /// Check `program` against this contract and collect every violation, in a stable order:
    /// exports, then externs, then constants.
    pub fn verify(&self, program: &Program) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        for expected in &self.exports {
            match program.find_export(&expected.name) {
                Some((func_idx, func)) => {
                    let found = CanonicalSignature::of(&program.types, &func.sig);
                    if let Err(err) = expected.signature.check("export", &expected.name, &found) {
                        errors.push(err);
                    }
                    if let Some(allowed) = &expected.uses {
                        let disallowed: Vec<String> = reachable_names(program, func_idx)
                            .into_iter()
                            .filter(|name| !allowed.iter().any(|cap| cap == name))
                            .collect();
                        if !disallowed.is_empty() {
                            let list = disallowed
                                .iter()
                                .map(|name| format!("`{name}`"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            let contract_desc = if allowed.is_empty() {
                                String::from("`pure`")
                            } else {
                                format!("`uses [{}]`", allowed.join(", "))
                            };
                            errors.push(format!(
                                "export `{}` reaches disallowed extern(s) {list}, violating contract {contract_desc}",
                                expected.name
                            ));
                        }
                    }
                }
                None => errors.push(format!(
                    "plugin does not export `{}`, which the contract requires",
                    expected.name
                )),
            }
        }
        for ext in &program.externs {
            if let Some(iface) = &self.interface
                && !in_interface(iface, &ext.qualified_name)
            {
                continue;
            }
            let Some(expected) = self.externs.iter().find(|e| e.name == ext.qualified_name) else {
                let owner = self.interface.as_ref().map_or_else(
                    || String::from("the contract"),
                    |iface| format!("the `{iface}` interface"),
                );
                errors.push(format!(
                    "plugin imports extern `{}`, which {owner} does not declare",
                    ext.qualified_name
                ));
                continue;
            };
            let found = CanonicalSignature::of(&program.types, &ext.sig);
            if let Err(err) = expected.signature.check("extern", &expected.name, &found) {
                errors.push(err);
            }
        }
        for expected in &self.consts {
            match program.find_pub_const(&expected.name) {
                Some(found) => {
                    let actual = found.value.type_name();
                    if actual != expected.ty {
                        errors.push(format!(
                            "public constant `{}` has `{actual}`, expected `{}`",
                            expected.name, expected.ty
                        ));
                    }
                }
                None if expected.optional => {}
                None => errors.push(format!(
                    "plugin must declare `pub const {}: {}`",
                    expected.name, expected.ty
                )),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

/// Write `{"name":..,"signature":..,"types":{..}[,"uses":[..]]}` for one contract item.
fn push_contract_item(w: &mut JsonWriter, item: &ContractItem) {
    w.push_raw("{\"name\":");
    w.push_str(&item.name);
    w.push_raw(",\"signature\":");
    w.push_str(&item.signature.signature);
    w.push_raw(",\"types\":{");
    for (i, (ty, def)) in item.signature.types.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_str(ty);
        w.push_char(':');
        w.push_str(def);
    }
    w.push_char('}');
    if let Some(uses) = &item.uses {
        let mut sorted: Vec<String> = uses.clone();
        sorted.sort_unstable();
        sorted.dedup();
        w.push_raw(",\"uses\":");
        push_str_list(w, &sorted);
    }
    w.push_char('}');
}

/// `true` for `iface.name` (one level below the interface module, not a nested module).
fn in_interface(iface: &str, qualified: &str) -> bool {
    qualified
        .strip_prefix(iface)
        .and_then(|rest| rest.strip_prefix('.'))
        .is_some_and(|short| !short.is_empty() && !short.contains('.'))
}

/// Check that `program` satisfies the contract in `contract_json`.
///
/// Returns every violation; a malformed contract is reported as a single error.
pub fn verify_contract(program: &Program, contract_json: &str) -> Result<(), Vec<String>> {
    let contract = ContractManifest::from_json(contract_json)
        .map_err(|err| vec![format!("invalid contract: {err}")])?;
    contract.verify(program)
}

#[cfg(all(test, feature = "compiler"))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{SourceSet, compile};

    fn build(modules: &[(&str, &str)]) -> std::sync::Arc<Program> {
        let mut sources = SourceSet::new();
        for (name, text) in modules {
            sources.add(*name, *text).unwrap();
        }
        compile(
            &sources,
            modules.first().unwrap().0,
            &morrow_core::CompileLimits::default(),
        )
        .map_err(|e| e.to_string())
        .unwrap()
    }

    const IFACE: &str = "\
pub record Point { x: Int, y: Int }
pub extern fn log(msg: String) -> Unit
pub extern fn lookup(key: String) -> Option<Int>
pub extern fn place(p: Point) -> Bool
";

    fn reference() -> ContractManifest {
        let program = build(&[
            (
                "root",
                "import host\n\
                 pub const NAME: String = \"ref\"\n\
                 pub fn run(p: host.Point) -> Int {\n\
                   host.log(\"x\")\n\
                   if host.place(p) { host.lookup(\"k\").unwrap_or(0) } else { 0 }\n\
                 }\n",
            ),
            ("host", IFACE),
        ]);
        ContractManifest::from_program(&program, Some("host"))
    }

    #[test]
    fn json_round_trips_and_is_hashed() {
        let contract = reference();
        let json = contract.to_json();
        assert!(json.starts_with("{\"schema_version\":1,\"interface\":\"host\",\"exports\":[{\"name\":\"run\",\"signature\":\"(host.Point) -> Int\",\"types\":{\"host.Point\":\"record { x: Int, y: Int }\"}}]"), "{json}");
        assert!(json.contains("{\"name\":\"NAME\",\"type\":\"String\",\"optional\":false}"));
        assert_eq!(ContractManifest::from_json(&json).unwrap(), contract);
        let tampered = json.replace("y: Int", "y: Float");
        assert!(
            ContractManifest::from_json(&tampered)
                .unwrap_err()
                .contains("contract_sha256")
        );
    }

    #[test]
    fn accepts_a_plugin_using_a_subset_of_externs() {
        let contract = reference().to_json();
        let plugin = build(&[
            (
                "plugin",
                "import host\npub const NAME: String = \"p\"\n\
                 pub fn run(p: host.Point) -> Int { host.log(\"hi\")\n p.x }\n",
            ),
            ("host", IFACE),
        ]);
        assert_eq!(verify_contract(&plugin, &contract), Ok(()));
    }

    #[test]
    fn rejects_mismatched_exports_externs_and_consts() {
        let contract = reference().to_json();
        let other_iface = IFACE
            .replace("x: Int, y: Int", "x: Int, y: Float")
            .replace("-> Option<Int>", "-> Int");
        let plugin = build(&[
            (
                "plugin",
                "import host\npub const NAME: Int = 3\n\
                 pub fn run(p: host.Point) -> String { if host.lookup(\"k\") == 1 { \"a\" } else { \"b\" } }\n",
            ),
            ("host", &other_iface),
        ]);
        let errors = verify_contract(&plugin, &contract).unwrap_err();
        assert_eq!(
            errors,
            vec![
                "export `run` has signature `(host.Point) -> String`, but the contract expects `(host.Point) -> Int`".to_owned(),
                "extern `host.lookup` has signature `(String) -> Int`, but the contract expects `(String) -> Option<Int>`".to_owned(),
                // Every extern the plugin's copy of the interface declares is checked, called or not.
                "type `host.Point` of extern `host.place` is `record { x: Int, y: Float }`, but the contract expects `record { x: Int, y: Int }`".to_owned(),
                "public constant `NAME` has `Int`, expected `String`".to_owned(),
            ]
        );

        let plugin = build(&[
            (
                "plugin",
                "import host\npub fn run(p: host.Point) -> Int { 1 }\n\
                 pub fn helper(p: host.Point) -> Bool { host.place(p) }\n",
            ),
            ("host", &other_iface),
        ]);
        let errors = verify_contract(&plugin, &contract).unwrap_err();
        assert_eq!(
            errors,
            vec![
                "type `host.Point` of export `run` is `record { x: Int, y: Float }`, but the contract expects `record { x: Int, y: Int }`".to_owned(),
                "extern `host.lookup` has signature `(String) -> Int`, but the contract expects `(String) -> Option<Int>`".to_owned(),
                "type `host.Point` of extern `host.place` is `record { x: Int, y: Float }`, but the contract expects `record { x: Int, y: Int }`".to_owned(),
                "plugin must declare `pub const NAME: String`".to_owned(),
            ]
        );
    }

    #[test]
    fn rejects_undeclared_externs_and_missing_exports() {
        let contract = reference().to_json();
        let plugin = build(&[
            (
                "plugin",
                "import host\npub const NAME: String = \"p\"\npub fn other() -> Int { host.secret() }\n",
            ),
            ("host", "pub extern fn secret() -> Int\n"),
        ]);
        assert_eq!(
            verify_contract(&plugin, &contract).unwrap_err(),
            vec![
                "plugin does not export `run`, which the contract requires".to_owned(),
                "plugin imports extern `host.secret`, which the `host` interface does not declare"
                    .to_owned(),
            ]
        );
        let errors = verify_contract(&plugin, "{\"schema_version\":2}").unwrap_err();
        assert!(
            errors
                .first()
                .unwrap()
                .contains("unsupported schema_version 2"),
            "{errors:?}"
        );
    }
}
