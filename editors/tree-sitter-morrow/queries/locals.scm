; Morrow scopes, definitions, and references (nvim-treesitter format).

; ----- scopes ------------------------------------------------------------------

[
  (source_file)
  (impl_declaration)
  (function_declaration)
  (method_declaration)
  (test_declaration)
  (block)
  (lambda_expression)
  (match_arm)
  (for_statement)
  (while_statement)
  (if_expression)
] @local.scope

; ----- definitions -------------------------------------------------------------

(import_declaration
  path: (module_path
    (identifier) @local.definition.import .))

(import_declaration
  alias: (identifier) @local.definition.import)

(import_list
  (identifier) @local.definition.import)

(const_declaration
  name: (identifier) @local.definition.constant)

(type_alias_declaration
  name: (type_identifier) @local.definition.type)

(record_declaration
  name: (type_identifier) @local.definition.type)

(patch_declaration
  name: (type_identifier) @local.definition.type)

(field_declaration
  name: (field_identifier) @local.definition.field)

(enum_declaration
  name: (type_identifier) @local.definition.enum)

(enum_variant
  name: (identifier) @local.definition.enum)

(function_declaration
  name: (identifier) @local.definition.function)

(method_declaration
  name: (identifier) @local.definition.method)

(type_parameters
  (type_identifier) @local.definition.type)

(extern_function_declaration
  name: (identifier) @local.definition.function)

(expect_fn_declaration
  name: (identifier) @local.definition.function)

(parameter
  name: (identifier) @local.definition.parameter)

(lambda_parameter
  name: (identifier) @local.definition.parameter)

(for_statement
  pattern: (identifier) @local.definition.var)

(for_statement
  value: (identifier) @local.definition.var)

(let_statement
  pattern: (identifier) @local.definition.var)

(let_condition
  pattern: (identifier) @local.definition.var)

(match_arm
  pattern: (identifier) @local.definition.var)

; Bindings nested in constructor patterns: `Some(x)`, `Point(x, y: py, ..)`.
(constructor_pattern
  "("
  (identifier) @local.definition.var)

(field_pattern
  pattern: (identifier) @local.definition.var)

; ----- references --------------------------------------------------------------

(identifier) @local.reference
