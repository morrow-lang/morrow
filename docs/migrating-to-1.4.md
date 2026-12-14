# Morrow 1.4.0 for configuration authors and hosts

You can now compose settings, check them and render a plan in one pure export. Choose a [named patch](patches.md) for a typed change that travels through your program. Use [strict layers](configuration.md) when a host or the CLI supplies sparse data.

## Try a machine profile

From the repository root, run these commands with Morrow 1.4.

```sh
cd examples/config
morrow config eval machine.mr --layer shared.json --layer production.json --layer atlas.json
morrow config explain machine.mr machine.web.port --layer shared.json --layer atlas.json
morrow config explain machine.mr --output-path /firewall/1 --layer shared.json --layer production.json --layer atlas.json
morrow config schema machine.mr --strict --of input
```

Atlas sets the port to 443. The export computes the firewall from that port. The input history shows who wrote it. The output report shows which edits changed the selected rule in separate evaluations. A different input can expose a different dependency. Treat reports like configuration files because they can contain sensitive data.

To try the same idea in a browser, open [Config Studio](https://morrow-lang.org/playground.html#config). Change `Some(8080)` to `Some(443)` and compare the service and firewall. Try `Some(65536)` to see the compiler reject an invalid edit.

## Upgrade a host

- Existing `--arg`, guest JSON and image-only decoding keep their behavior. Add `--strict` to check unknown keys and apply declared defaults. A layer implies strict mode. Pass an empty object for a required record whose fields all have defaults.
- Generate strict input and output schemas separately. A sparse layer can omit required keys. A complete merged document must supply them. Use strict JSON to round-trip patches. An absent key keeps a setting and `null` clears an optional setting.
- Rust hosts can enable `strict-config` on `morrow-lang`. Keep the `ConfigProgram` to render patches with `value_json` or `format_value`. A bytecode image lacks the source metadata that distinguishes generated patch fields.
- The release libraries and Python wheels include [configuration sessions](configuration-bindings.md). Local Cargo builds of `morrow-ffi` opt in with `--features config`. Use a matching header and library. For JavaScript and TypeScript, use [evalConfigLayers](../js/README.md#configuration-layers).
- Start with a zero-capacity session. Measure repeated requests before retaining results. A hit returns the original run statistics. The session checks the exact arguments and limits and refuses exports that reach host functions. Keep aggregate budgets and dependency tracking in your host.

## Compatibility

The MRBC layout, C ABI version, VM accounting schedule, transcript and checkpoint formats stay the same. Keep the original image with any recording you plan to replay. Key compiled caches by compiler version, features and all resolved sources. Check budgets after recompiling, especially for new boundary checks on collections. The [compatibility contract](../spec/compatibility.md) explains what a verified image guarantees.
