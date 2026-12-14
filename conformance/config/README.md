# Optional configuration host fixture

Compile [settings.mr](settings.mr) and invoke `main`. Apply [base.json](base.json) then [local.json](local.json) as strict named inputs. The canonical output must match [expected.json](expected.json) after trimming the final newline. The history for `settings.web.port` must contain the declared 8000 followed by the explicit 80.

Applying [invalid.json](invalid.json) before the same pair must fail with an out-of-range error at `settings.web.port`, attributed to the first layer. The later value cannot hide that error.

These cases test the [source-based host](../../spec/configuration.md). A bytecode-only runtime needs only the ordinary VM cases. The reference runner is [config_inputs.rs](../../crates/morrow-conformance/tests/config_inputs.rs).

Compile [edits.mr](edits.mr) and place [edits.json](edits.json) under the `changes` argument. Strict evaluation must reproduce the compact document exactly. The edits keep, clear and set a banner. The three ordinary nested options show how the same distinctions survive without a patch declaration.
