# Typed patches

A patch describes a sparse change to a record. You declare it in one line, and the compiler writes the patch record and its `apply` method for you.

```morrow
type Port = Int where 0 < self && self < 65536

pub record Tls {
    cert: String = "default.pem",
    strict: Bool = true,
}

pub record Web {
    host: String,
    port: Port = 8080,
    banner: Option<String> = Some("Ready"),
    tls: Tls = Tls(),
}

pub patch TlsPatch for Tls

pub patch WebPatch for Web {
    tls: TlsPatch,
}

pub pure fn production(base: Web) -> Web {
    WebPatch(
        port: Some(443),
        banner: Some(None),
        tls: TlsPatch(cert: Some("prod.pem")),
    ).apply(base)
}
```

`production` sets the port, clears the banner and swaps the certificate. It keeps `host` and `tls.strict` from `base`.

## Rules

- **Syntax.** Write `[pub] patch Name for Target`, optionally followed by a body. `Target` must be a record declared in the same module.
- **Fields.** The patch gets one field for each `Target` field, in the same order and with the same name. A field of type `T` becomes `Option<T>` with the default `None`.
- **Keep, set and clear.** `None` keeps the base value. `Some(v)` sets it. For an option field, `Some(None)` clears it and `Some(Some(v))` sets it.
- **Apply.** `patch.apply(base)` returns a new `Target`. The method is `pure`, and it is `pub` when the patch is `pub`.
- **Nested patches.** A body line `field: SubPatch` replaces the mirrored option with a nested patch. Its default is `SubPatch()`, which changes nothing. `apply` calls `SubPatch.apply` on the base field. The field must have a record type, and a same-module `SubPatch` must patch exactly that type. You can also name a patch from another module, such as `tls: net.TlsPatch`.
- **Whole values.** Without a body line, a record field is patched as a whole value: `Some(Tls(...))` replaces it completely. Lists and maps always replace completely.
- **Name.** `patch` is a keyword only in `patch Name for ...` at the top level. Variables, functions, fields and methods named `patch` keep working.

A patch is an ordinary record after compilation. Build one with named arguments or copy one with a record update like `WebPatch(..first, host: Some("b"))`. You can store patches in lists and pass them to or from the host. The compiler adds no new bytecode and no new VM behavior.

## Refined fields

A patch keeps the target's field types, including refinements. The compiler rejects `WebPatch(port: Some(70000))`. It also rejects a dynamic value it cannot prove valid. For a computed port, match on `Port.of(value)` and handle `None` before building the patch. A patch built by the host is checked when it enters the guest, like any other record argument.

## Errors

| Code | What to check |
| --- | --- |
| `E0103`, `E0030` | Choose a nonempty target record declared in the same module. |
| `E0104` | Give the patch its own name. Avoid duplicate fields and collisions with the generated `apply` method. |
| `E0203` | Use a field name declared on the target. |
| `E0030` | Remove a default value from the patch body. |
| `E0103`, `E0030` | Choose a nested patch for the field's record type. |
| `E0103` | Break a cycle between nested patches. Replace the whole record at one of the fields. |

Very wide declarations and repeated nested defaults can hit the expansion budget (`E0112`). Use smaller patches or ordinary functions for these cases.

## JSON and host values

An in-memory patch crosses the host boundary as an ordinary record. In a strict input layer, omit a field to keep its value. For an optional target field, write `null` to clear it. A non-null value sets the field. The compiler marks declared patches in source metadata so the decoder can tell omission from an explicit clear.

Run these commands from the repository root. The [production profile](../examples/config/machine.mr) starts with a banner of `"ready"` and port 443.

```sh
morrow config eval examples/config/machine.mr --fn production --strict --arg 'edit={}'
morrow config eval examples/config/machine.mr --fn production --strict --arg 'edit={"web":{"banner":null,"port":8443}}'
```

The first command keeps the profile. The second clears the banner and changes both the service port and the firewall rule to 8443.

Strict JSON output uses the same representation. Returning a patch with no writes produces `{}`. Clearing a banner produces `{"banner":null}`. Use `morrow config schema FILE --strict --of output` or Rust’s `ConfigProgram::output_schema` for the output shape.

For an ordinary field of type `Option<Option<Int>>`, strict JSON uses `null`, `{"Some":null}` and `{"Some":42}`. The tag distinguishes the two kinds of absence. It also distinguishes `Some(())` from `None` for `Option<Unit>`.

The legacy host codec has no patch metadata. It encodes both kinds of absence as `null`. Guest JSON conversion rejects nested options with `E0320`. Use strict layers at the host boundary or an explicit tagged edit like the [editor example](../examples/config/editor.mr) in guest code.

## Tools

- `morrow fmt` keeps the `patch` declaration as written and prints an empty body as `patch Name for Target`.
- The language server includes patch declarations in the outline. Method call navigation has the same limits as handwritten methods. Renaming a target field also renames the matching patch field wherever it is used.
- The Tree-sitter grammar, the Zed extension and the VS Code grammar highlight patch declarations.
