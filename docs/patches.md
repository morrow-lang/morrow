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

A patch is an ordinary record after compilation. You can build one with named arguments, copy one with a record update such as `WebPatch(..first, host: Some("b"))`, pass one to or from the host, and store one in a list. The compiler adds no new bytecode and no new VM behavior.

## Refined fields

A patch keeps the target's field types, including refinements. The compiler rejects `WebPatch(port: Some(70000))`. It also rejects a dynamic value it cannot prove valid. For a computed port, match on `Port.of(value)` and handle `None` before building the patch. A patch built by the host is checked when it enters the guest, like any other record argument.

## Errors

The compiler rejects a patch when:

- the target is missing, is not a record, has no fields, or lives in another module (`E0103`, `E0030`),
- the patch has the same name as its target (`E0104`),
- the target has a field named `apply`, or an `impl` block for the patch defines `apply` (`E0104`),
- a body line names an unknown field (`E0203`), repeats a field (`E0104`), adds a default value (`E0030`), or uses a type that is not a patch for that field (`E0103`, `E0030`),
- nested patches form a cycle, such as `APatch` nesting `BPatch` nesting `APatch` (`E0103`).

Very wide declarations and repeated nested defaults can hit the expansion budget (`E0112`). Use smaller patches or ordinary functions for these cases.

## JSON and host values

An in-memory patch crosses the host boundary as an ordinary record. In a strict input layer, omit a field to keep its value. For an optional target field, write `null` to clear it. A non-null value sets the field. The compiler marks declared patches in source metadata so the decoder can tell omission from an explicit clear.

For example, given `patch Edit for Web` and an export parameter `edit: Edit`, `{"edit":{}}` preserves the banner. With `banner: Option<String>` on `Web`, `{"edit":{"banner":null}}` clears it. Use `--strict` even with a single `--arg` when passing patch data.

Guest JSON conversion rejects nested options with `E0320`. Legacy host decoding treats `null` as outer `None` and requires nested records. Ordinary output JSON writes both `None` and `Some(None)` as `null`. For round trips, store the sparse input documents or use an explicit tagged edit like the [editor example](../examples/config/editor.mr).

## Tools

- `morrow fmt` keeps the `patch` declaration as written and prints an empty body as `patch Name for Target`.
- The language server includes patch declarations in the outline. Method call navigation has the same limits as handwritten methods. Renaming a target field also renames the matching patch field wherever it is used.
- The Tree-sitter grammar, the Zed extension and the VS Code grammar highlight patch declarations.
