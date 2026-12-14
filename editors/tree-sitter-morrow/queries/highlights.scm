; Morrow syntax highlighting.
;
; Later patterns take precedence in Zed and Helix; Neovim uses priorities, so the
; more specific captures come last here as well.

; ----- identifiers -------------------------------------------------------------

(identifier) @variable

(parameter
  name: (identifier) @variable.parameter)

(self_parameter) @variable.builtin

(self) @variable.builtin

(lambda_parameter
  name: (identifier) @variable.parameter)

(field_identifier) @property

(field_declaration
  name: (field_identifier) @property)

; Capitalized names are types, records, enums, and variants.
((identifier) @type
  (#match? @type "^[A-Z]"))

; SCREAMING_CASE names are constants.
((identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]*$"))

(const_declaration
  name: (identifier) @constant)

; ----- types -------------------------------------------------------------------

(type_identifier) @type

((type_identifier) @type.builtin
  (#any-of? @type.builtin "Unit" "Bool" "Int" "Float" "String" "List" "Map" "Option" "Result"))

(qualified_type
  module: (identifier) @module)

(record_declaration
  name: (type_identifier) @type.definition)

(enum_declaration
  name: (type_identifier) @type.definition)

(type_alias_declaration
  name: (type_identifier) @type.definition)

(impl_declaration
  type: (type_identifier) @type)

(patch_declaration
  name: (type_identifier) @type.definition)

(patch_declaration
  target: (type_identifier) @type)

(patch_declaration
  "patch" @keyword.type)

(patch_field
  name: (field_identifier) @property)

(enum_variant
  name: (identifier) @constructor)

; ----- modules -----------------------------------------------------------------

(module_path
  (identifier) @module)

(import_declaration
  alias: (identifier) @module)

(import_list
  (identifier) @function
  (#match? @function "^[a-z_]"))

(capability_path
  (identifier) @module)

(capability_path
  (identifier) @function .)

(qualified_identifier
  module: (identifier) @module)

(scoped_identifier
  module: (identifier) @module)

(scoped_identifier
  path: (identifier) @type)

(scoped_identifier
  name: (identifier) @constructor)

(mock_declaration
  target: (identifier) @function)

(mock_declaration
  target: (qualified_identifier
    name: (identifier) @function))

; ----- functions ---------------------------------------------------------------

(function_declaration
  name: (identifier) @function)

(method_declaration
  name: (identifier) @function.method)

(extern_function_declaration
  name: (identifier) @function)

(expect_fn_declaration
  name: (identifier) @function)

(expect_const_declaration
  name: (identifier) @constant)

(optional_marker) @punctuation.special

(call_expression
  function: (identifier) @function.call)

(call_expression
  function: (field_expression
    field: (field_identifier) @function.method.call))

(pipe_expression
  function: (identifier) @function.call)

(pipe_expression
  function: (field_expression
    field: (field_identifier) @function.call))

; Record literals and variant constructors: `Point(x: 1)`, `Some(x)`.
(call_expression
  function: (identifier) @constructor
  (#match? @constructor "^[A-Z]"))

(call_expression
  function: (field_expression
    field: (field_identifier) @constructor)
  (#match? @constructor "^[A-Z]"))

(variant_expression
  name: (identifier) @constructor)

(variant_expression
  path: (identifier) @type)

(variant_expression
  path: (field_expression
    value: (identifier) @module
    field: (field_identifier) @type))

; Static associated function calls: `Point::origin()`, `mod.Point::origin()`.
(call_expression
  function: (variant_expression
    name: (identifier) @function.call)
  (#match? @function.call "^[a-z_]"))

(constructor_pattern
  type: (identifier) @constructor)

(constructor_pattern
  type: (qualified_identifier
    name: (identifier) @constructor))

((identifier) @constant.builtin
  (#any-of? @constant.builtin "None"))

((identifier) @function.builtin
  (#any-of? @function.builtin "assert" "assert_eq" "assume"))

(named_argument
  name: (field_identifier) @property)

(field_pattern
  name: (field_identifier) @property)

; ----- literals ----------------------------------------------------------------

(integer) @number

(byte_literal) @number

(float) @number.float

(boolean) @boolean

(unit) @constant.builtin

(string) @string

(raw_string) @string

(format_string) @string

(escape_sequence) @string.escape

(brace_escape) @string.escape

(interpolation
  "{" @punctuation.special
  "}" @punctuation.special)

(format_spec) @string.special

(wildcard_pattern) @variable.builtin

; ----- comments ----------------------------------------------------------------

(shebang) @keyword.directive

(comment) @comment

(doc_comment) @comment.documentation

((comment) @comment.documentation
  (#match? @comment.documentation "^//!"))

; ----- keywords ----------------------------------------------------------------

[
  "import"
  "as"
] @keyword.import

[
  "const"
  "type"
  "impl"
  "let"
  "test"
  "mock"
] @keyword

[
  "record"
  "enum"
] @keyword.type

"fn" @keyword.function

"return" @keyword.return

"extern" @keyword.modifier

"expect" @keyword.modifier

[
  "if"
  "else"
  "match"
] @keyword.conditional

[
  "for"
  "in"
  "while"
  (break_statement)
  (continue_statement)
] @keyword.repeat

(visibility_modifier) @keyword.modifier

(pure_modifier) @keyword.modifier

(uses_clause
  "uses" @keyword.modifier)

(mutable_specifier) @keyword.modifier

; Contextual v0.12 keywords: only keywords in clause position.
(refinement_clause
  "where" @keyword)

(requires_clause
  "requires" @keyword)

(ensures_clause
  "ensures" @keyword)

(contract_message
  "else" @keyword)

; ----- operators and punctuation -----------------------------------------------

[
  "+"
  "-"
  "*"
  "/"
  "%"
  "!"
  "="
  "=="
  "!="
  "<"
  "<="
  ">"
  ">="
  "&&"
  "||"
  "+="
  "-="
  "*="
  "/="
  "%="
  "|>"
  ".."
  "..="
  "->"
  "=>"
  "?"
] @operator

(lambda_parameters
  "|" @operator)

(or_pattern
  "|" @operator)

(rest_pattern) @operator

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket

(type_arguments
  "<" @punctuation.bracket
  ">" @punctuation.bracket)

(type_parameters
  "<" @punctuation.bracket
  ">" @punctuation.bracket)

[
  ","
  ";"
  ":"
  "::"
  "."
] @punctuation.delimiter
