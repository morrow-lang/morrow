; Morrow indentation (nvim-treesitter format).
;
; Zed uses a different capture scheme; its version lives in
; editors/zed/languages/morrow/indents.scm.

[
  (block)
  (test_body)
  (match_block)
  (field_declaration_list)
  (enum_variant_list)
  (variant_payload)
  (parameters)
  (arguments)
  (list_expression)
  (map_expression)
  (parenthesized_expression)
  (constructor_pattern)
  (type_arguments)
] @indent.begin

[
  "}"
  "]"
  ")"
] @indent.end @indent.branch

(type_arguments
  ">" @indent.end @indent.branch)

[
  (comment)
  (doc_comment)
] @indent.auto

(raw_string) @indent.ignore
