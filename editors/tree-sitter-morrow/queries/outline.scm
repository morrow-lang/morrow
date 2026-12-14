; Morrow symbol outline (Zed format: @item, @name, @context).

(import_declaration
  "import" @context
  path: (_) @name) @item

(const_declaration
  (visibility_modifier)? @context
  "const" @context
  name: (_) @name) @item

(type_alias_declaration
  (visibility_modifier)? @context
  "type" @context
  name: (_) @name) @item

(record_declaration
  (visibility_modifier)? @context
  "record" @context
  name: (_) @name) @item

(field_declaration
  name: (_) @name) @item

(enum_declaration
  (visibility_modifier)? @context
  "enum" @context
  name: (_) @name) @item

(enum_variant
  name: (_) @name) @item

(impl_declaration
  "impl" @context
  type: (_) @name) @item

(patch_declaration
  (visibility_modifier)? @context
  "patch" @context
  name: (_) @name
  "for" @context
  target: (_) @context) @item

(patch_field
  name: (_) @name) @item

(method_declaration
  (visibility_modifier)? @context
  (pure_modifier)? @context
  "fn" @context
  name: (_) @name) @item

(function_declaration
  (visibility_modifier)? @context
  (pure_modifier)? @context
  "fn" @context
  name: (_) @name) @item

(extern_function_declaration
  (visibility_modifier)? @context
  "extern" @context
  "fn" @context
  name: (_) @name) @item

(expect_fn_declaration
  "expect" @context
  (visibility_modifier) @context
  (pure_modifier)? @context
  "fn" @context
  name: (_) @name) @item

(expect_const_declaration
  "expect" @context
  (visibility_modifier) @context
  "const" @context
  name: (_) @name) @item

(test_declaration
  "test" @context
  name: (_) @name) @item
