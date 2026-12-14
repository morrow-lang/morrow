/**
 * @file Tree-sitter grammar for Morrow v0.12
 * @license MIT
 *
 * Statement termination mirrors the reference lexer/parser in
 * `crates/morrow-syntax`: a newline ends a statement unless the parser cannot
 * accept a statement end at that point (after a binary operator, `,`, `=`,
 * `->`, `=>`, `:` or inside `(...)`/`[...]`), or the next line starts with
 * `.`, `|>` or `else`. The external scanner (`src/scanner.c`) emits the hidden
 * `_newline` token only when the parse state accepts it, and also lexes raw
 * strings `r#"..."#` with any number of `#`s.
 *
 * Contextual keywords (`pure`, `uses`, `where`, `requires`, `ensures`, `patch`) are
 * keyword tokens only where the parse state accepts them, so they stay valid
 * identifiers everywhere else, as in the reference parser.
 */

/// <reference types="tree-sitter-cli/dsl" />
// @ts-check

const PREC = {
  lambda: -1,
  pipe: 1,
  or: 2,
  and: 3,
  equality: 4,
  compare: 5,
  range: 6,
  additive: 7,
  multiplicative: 8,
  unary: 9,
  postfix: 10,
};

/**
 * @param {RuleOrLiteral} rule
 * @param {RuleOrLiteral} separator
 */
function sep1(rule, separator) {
  return seq(rule, repeat(seq(separator, rule)));
}

/** Comma-separated list with an optional trailing comma (may be empty). */
function commaSep(/** @type {RuleOrLiteral} */ rule) {
  return optional(seq(sep1(rule, ','), optional(',')));
}

/** Comma-separated list with an optional trailing comma (at least one). */
function commaSep1(/** @type {RuleOrLiteral} */ rule) {
  return seq(sep1(rule, ','), optional(','));
}

module.exports = grammar({
  name: 'morrow',

  word: $ => $.identifier,

  externals: $ => [
    $._newline,
    $.raw_string,
    $._error_sentinel,
  ],

  extras: $ => [
    /\s/,
    $.comment,
    $.doc_comment,
  ],

  supertypes: $ => [
    $._item,
    $._statement,
    $._expression,
    $._pattern,
    $._type,
  ],

  inline: $ => [
    $._terminator,
  ],

  conflicts: $ => [],

  rules: {
    source_file: $ => seq(
      optional($.shebang),
      repeat(choice($._item, ';')),
    ),

    // `#!/usr/bin/env morrow`, only as the very first line of a file.
    shebang: _ => token(seq('#!', /[^\r\n]*/)),

    _terminator: $ => choice($._newline, ';'),

    // ----- items -------------------------------------------------------------

    _item: $ => choice(
      $.import_declaration,
      $.const_declaration,
      $.type_alias_declaration,
      $.record_declaration,
      $.enum_declaration,
      $.impl_declaration,
      $.patch_declaration,
      $.function_declaration,
      $.extern_function_declaration,
      $.expect_fn_declaration,
      $.expect_const_declaration,
      $.test_declaration,
    ),

    visibility_modifier: _ => 'pub',

    pure_modifier: _ => 'pure',

    import_declaration: $ => seq(
      'import',
      field('path', $.module_path),
      optional(choice(
        seq('as', field('alias', $.identifier)),
        field('items', $.import_list),
      )),
    ),

    import_list: $ => seq(
      '{',
      commaSep1($.identifier),
      '}',
    ),

    module_path: $ => sep1($.identifier, '.'),

    const_declaration: $ => seq(
      optional($.visibility_modifier),
      'const',
      field('name', $.identifier),
      optional(seq(':', field('type', $._type))),
      '=',
      field('value', $._expression),
    ),

    type_alias_declaration: $ => seq(
      optional($.visibility_modifier),
      'type',
      field('name', $._type_identifier),
      '=',
      field('type', $._type),
      optional(field('refinement', $.refinement_clause)),
    ),

    // `where <pred> [else "message"]`: the alias is a refined type.
    refinement_clause: $ => seq(
      'where',
      field('condition', $._expression),
      optional(field('message', $.contract_message)),
    ),

    // `else "message"` after a refinement or contract predicate.
    contract_message: $ => seq('else', field('text', $.string)),

    requires_clause: $ => seq(
      'requires',
      field('condition', $._expression),
      optional(field('message', $.contract_message)),
    ),

    ensures_clause: $ => seq(
      'ensures',
      field('condition', $._expression),
      optional(field('message', $.contract_message)),
    ),

    _contract_clause: $ => choice($.requires_clause, $.ensures_clause),

    record_declaration: $ => seq(
      optional($.visibility_modifier),
      'record',
      field('name', $._type_identifier),
      field('body', $.field_declaration_list),
    ),

    field_declaration_list: $ => seq(
      '{',
      repeat(seq($.field_declaration, optional(','))),
      '}',
    ),

    field_declaration: $ => seq(
      field('name', $._field_identifier),
      ':',
      field('type', $._type),
      optional(seq('=', field('default', $._expression))),
    ),

    enum_declaration: $ => seq(
      optional($.visibility_modifier),
      'enum',
      field('name', $._type_identifier),
      field('body', $.enum_variant_list),
    ),

    enum_variant_list: $ => seq(
      '{',
      repeat(seq($.enum_variant, optional(','))),
      '}',
    ),

    enum_variant: $ => seq(
      field('name', $.identifier),
      optional(field('payload', $.variant_payload)),
    ),

    variant_payload: $ => seq('(', commaSep($._type), ')'),

    // `[pub] patch Name for Target [{ field: SubPatch, ... }]`: a typed sparse change to a
    // record, lowered by the compiler to a record of optional fields plus `apply`.
    patch_declaration: $ => seq(
      optional($.visibility_modifier),
      'patch',
      field('name', $._type_identifier),
      'for',
      field('target', $._type_identifier),
      optional(field('body', $.patch_field_list)),
    ),

    patch_field_list: $ => seq(
      '{',
      repeat(seq($.patch_field, optional(','))),
      '}',
    ),

    patch_field: $ => seq(
      field('name', $._field_identifier),
      ':',
      field('type', $._type),
    ),

    impl_declaration: $ => seq(
      'impl',
      field('type', $._type_identifier),
      field('body', $.impl_body),
    ),

    impl_body: $ => seq(
      '{',
      repeat(choice($.method_declaration, ';')),
      '}',
    ),

    method_declaration: $ => seq(
      optional($.visibility_modifier),
      optional($.pure_modifier),
      'fn',
      field('name', $.identifier),
      optional(field('type_parameters', $.type_parameters)),
      field('parameters', $.method_parameters),
      optional(seq('->', field('return_type', $._type))),
      optional(field('uses', $.uses_clause)),
      repeat(field('contract', $._contract_clause)),
      field('body', $.block),
    ),

    method_parameters: $ => seq(
      '(',
      optional(choice(
        seq($.self_parameter, optional(',')),
        seq($.self_parameter, ',', commaSep1($.parameter)),
        commaSep1($.parameter),
      )),
      ')',
    ),

    self_parameter: _ => 'self',

    type_parameters: $ => seq('<', commaSep1($._type_identifier), '>'),

    uses_clause: $ => seq('uses', '[', commaSep($.capability_path), ']'),

    capability_path: $ => sep1($.identifier, '.'),

    function_declaration: $ => seq(
      optional($.visibility_modifier),
      optional($.pure_modifier),
      'fn',
      field('name', $.identifier),
      optional(field('type_parameters', $.type_parameters)),
      field('parameters', $.parameters),
      optional(seq('->', field('return_type', $._type))),
      optional(field('uses', $.uses_clause)),
      repeat(field('contract', $._contract_clause)),
      field('body', $.block),
    ),

    extern_function_declaration: $ => seq(
      optional($.visibility_modifier),
      'extern',
      'fn',
      field('name', $.identifier),
      field('parameters', $.parameters),
      optional(seq('->', field('return_type', $._type))),
      repeat(field('contract', $._contract_clause)),
    ),

    // Contextual interface contracts: `expect` is only special before `pub` at item level.
    expect_fn_declaration: $ => seq(
      'expect',
      $.visibility_modifier,
      optional($.pure_modifier),
      'fn',
      field('name', $.identifier),
      field('parameters', $.parameters),
      optional(seq('->', field('return_type', $._type))),
      optional(field('uses', $.uses_clause)),
      repeat(field('contract', $._contract_clause)),
    ),

    expect_const_declaration: $ => seq(
      'expect',
      $.visibility_modifier,
      'const',
      field('name', $.identifier),
      optional(field('optional', $.optional_marker)),
      ':',
      field('type', $._type),
    ),

    optional_marker: _ => '?',

    parameters: $ => seq('(', commaSep($.parameter), ')'),

    parameter: $ => seq(
      field('name', $.identifier),
      ':',
      field('type', $._type),
    ),

    test_declaration: $ => seq(
      'test',
      field('name', $.string),
      optional(field('parameters', $.parameters)),
      field('body', $.test_body),
    ),

    test_body: $ => seq(
      '{',
      optional($._terminators),
      optional(seq(
        sep1(choice($.mock_declaration, $._statement), $._terminators),
        optional($._terminators),
      )),
      '}',
    ),

    mock_declaration: $ => seq(
      'mock',
      field('target', choice($.identifier, $.qualified_identifier)),
      '=',
      field('value', $.lambda_expression),
    ),

    // ----- types -------------------------------------------------------------

    _type: $ => choice(
      $._type_identifier,
      $.generic_type,
      $.qualified_type,
    ),

    generic_type: $ => seq(
      field('name', $._type_identifier),
      field('arguments', $.type_arguments),
    ),

    type_arguments: $ => seq('<', commaSep1($._type), '>'),

    qualified_type: $ => seq(
      field('module', $.identifier),
      '.',
      field('name', $._type_identifier),
    ),

    // ----- statements --------------------------------------------------------

    _terminators: $ => repeat1($._terminator),

    block: $ => seq(
      '{',
      optional($._terminators),
      optional(seq(
        sep1($._statement, $._terminators),
        optional($._terminators),
      )),
      '}',
    ),

    _statement: $ => choice(
      $.let_statement,
      $.assignment_statement,
      $.for_statement,
      $.while_statement,
      $.break_statement,
      $.continue_statement,
      $.return_statement,
      $.expression_statement,
    ),

    let_statement: $ => seq(
      'let',
      optional($.mutable_specifier),
      field('pattern', $._pattern),
      optional(seq(':', field('type', $._type))),
      '=',
      field('value', $._expression),
      optional(seq('else', field('alternative', $.block))),
    ),

    mutable_specifier: _ => 'mut',

    assignment_statement: $ => seq(
      field('left', $._expression),
      field('operator', choice('=', '+=', '-=', '*=', '/=', '%=')),
      field('right', $._expression),
    ),

    for_statement: $ => seq(
      'for',
      field('pattern', $.identifier),
      optional(seq(',', field('value', $.identifier))),
      'in',
      field('iterable', $._expression),
      field('body', $.block),
    ),

    while_statement: $ => seq(
      'while',
      field('condition', choice($._expression, $.let_condition)),
      field('body', $.block),
    ),

    break_statement: _ => 'break',

    continue_statement: _ => 'continue',

    return_statement: $ => prec.right(seq('return', optional($._expression))),

    expression_statement: $ => $._expression,

    // ----- expressions -------------------------------------------------------

    _expression: $ => choice(
      $.identifier,
      $.self,
      $.integer,
      $.byte_literal,
      $.float,
      $.boolean,
      $.string,
      $.raw_string,
      $.format_string,
      $.unit,
      $.parenthesized_expression,
      $.list_expression,
      $.map_expression,
      $.block,
      $.if_expression,
      $.match_expression,
      $.lambda_expression,
      $.unary_expression,
      $.binary_expression,
      $.pipe_expression,
      $.range_expression,
      $.call_expression,
      $.field_expression,
      $.index_expression,
      $.try_expression,
      $.variant_expression,
    ),

    self: _ => 'self',

    unit: _ => seq('(', ')'),

    parenthesized_expression: $ => seq('(', $._expression, ')'),

    list_expression: $ => seq('[', commaSep($._expression), ']'),

    map_expression: $ => seq(
      '[',
      choice(
        ':',
        commaSep1($.map_entry),
      ),
      ']',
    ),

    map_entry: $ => seq(
      field('key', $._expression),
      ':',
      field('value', $._expression),
    ),

    if_expression: $ => prec.right(seq(
      'if',
      field('condition', choice($._expression, $.let_condition)),
      field('consequence', $.block),
      optional(seq('else', field('alternative', choice($.block, $.if_expression)))),
    )),

    let_condition: $ => seq(
      'let',
      field('pattern', $._pattern),
      '=',
      field('value', $._expression),
    ),

    match_expression: $ => seq(
      'match',
      field('value', $._expression),
      field('body', $.match_block),
    ),

    match_block: $ => seq(
      '{',
      optional($._arm_separators),
      optional(seq(
        sep1($.match_arm, $._arm_separators),
        optional($._arm_separators),
      )),
      '}',
    ),

    _arm_separators: $ => repeat1(choice(',', $._terminator)),

    match_arm: $ => seq(
      field('pattern', $._pattern),
      optional(seq('if', field('guard', $._expression))),
      '=>',
      field('value', $._expression),
    ),

    lambda_expression: $ => prec.right(PREC.lambda, seq(
      field('parameters', choice($.lambda_parameters, '||')),
      field('body', $._expression),
    )),

    lambda_parameters: $ => seq('|', commaSep($.lambda_parameter), '|'),

    lambda_parameter: $ => seq(
      field('name', $.identifier),
      optional(seq(':', field('type', $._type))),
    ),

    unary_expression: $ => prec(PREC.unary, seq(
      field('operator', choice('-', '!')),
      field('operand', $._expression),
    )),

    binary_expression: $ => {
      /** @type {[number, RuleOrLiteral][]} */
      const table = [
        [PREC.or, '||'],
        [PREC.and, '&&'],
        [PREC.equality, choice('==', '!=')],
        [PREC.compare, choice('<', '<=', '>', '>=')],
        [PREC.additive, choice('+', '-')],
        [PREC.multiplicative, choice('*', '/', '%')],
      ];
      return choice(...table.map(([precedence, operator]) => prec.left(precedence, seq(
        field('left', $._expression),
        field('operator', operator),
        field('right', $._expression),
      ))));
    },

    range_expression: $ => prec.left(PREC.range, seq(
      field('start', $._expression),
      field('operator', choice('..', '..=')),
      field('end', $._expression),
    )),

    pipe_expression: $ => prec.left(PREC.pipe, seq(
      field('value', $._expression),
      '|>',
      field('function', $._expression),
    )),

    call_expression: $ => prec(PREC.postfix, seq(
      field('function', $._expression),
      field('arguments', $.arguments),
    )),

    arguments: $ => seq(
      '(',
      commaSep(choice($._expression, $.named_argument, $.spread_argument)),
      ')',
    ),

    named_argument: $ => seq(
      field('name', $._field_identifier),
      ':',
      field('value', $._expression),
    ),

    spread_argument: $ => seq('..', field('value', $._expression)),

    field_expression: $ => prec(PREC.postfix, seq(
      field('value', $._expression),
      '.',
      field('field', $._field_identifier),
    )),

    index_expression: $ => prec(PREC.postfix, seq(
      field('value', $._expression),
      '[',
      field('index', $._expression),
      ']',
    )),

    try_expression: $ => prec(PREC.postfix, seq(
      field('value', $._expression),
      '?',
    )),

    variant_expression: $ => prec(PREC.postfix, seq(
      field('path', $._expression),
      '::',
      field('name', $.identifier),
    )),

    // ----- patterns ----------------------------------------------------------

    _pattern: $ => choice(
      $.identifier,
      $.wildcard_pattern,
      $.integer,
      $.byte_literal,
      $.negative_literal,
      $.range_pattern,
      $.float,
      $.boolean,
      $.string,
      $.raw_string,
      $.scoped_identifier,
      $.constructor_pattern,
      $.or_pattern,
    ),

    wildcard_pattern: _ => '_',

    negative_literal: $ => seq('-', choice($.integer, $.float)),

    range_pattern: $ => seq(
      field('start', choice($.integer, $.byte_literal, $.negative_literal)),
      field('operator', choice('..', '..=')),
      field('end', choice($.integer, $.byte_literal, $.negative_literal)),
    ),

    or_pattern: $ => prec.left(seq($._pattern, '|', $._pattern)),

    constructor_pattern: $ => seq(
      field('type', choice($.identifier, $.qualified_identifier, $.scoped_identifier)),
      '(',
      commaSep(choice($._pattern, $.field_pattern, $.rest_pattern)),
      ')',
    ),

    field_pattern: $ => seq(
      field('name', $._field_identifier),
      ':',
      field('pattern', $._pattern),
    ),

    rest_pattern: _ => '..',

    qualified_identifier: $ => seq(
      field('module', $.identifier),
      '.',
      field('name', $.identifier),
    ),

    scoped_identifier: $ => seq(
      optional(seq(field('module', $.identifier), '.')),
      field('path', $.identifier),
      '::',
      field('name', $.identifier),
    ),

    // ----- literals ----------------------------------------------------------

    boolean: _ => choice('true', 'false'),

    integer: _ => token(choice(
      /0[xX][0-9a-fA-F][0-9a-fA-F_]*/,
      /0[bB][01][01_]*/,
      /0[oO][0-7][0-7_]*/,
      /[0-9][0-9_]*/,
    )),

    byte_literal: _ => token(seq(
      "b'",
      choice(
        /[\x20-\x26\x28-\x5b\x5d-\x7e]/,
        /\\[nrt0\\'"]/,
        /\\x[0-9a-fA-F]{2}/,
      ),
      "'",
    )),

    float: _ => token(choice(
      /[0-9][0-9_]*\.[0-9][0-9_]*([eE][+-]?[0-9][0-9_]*)?/,
      /[0-9][0-9_]*[eE][+-]?[0-9][0-9_]*/,
    )),

    string: $ => seq(
      '"',
      repeat(choice($.string_content, $.escape_sequence)),
      token.immediate('"'),
    ),

    format_string: $ => seq(
      'f"',
      repeat(choice(
        alias($._format_string_content, $.string_content),
        $.escape_sequence,
        $.brace_escape,
        $.interpolation,
      )),
      token.immediate('"'),
    ),

    string_content: _ => token.immediate(prec(3, /[^"\\\n]+/)),

    _format_string_content: _ => token.immediate(prec(3, /[^"\\{}\n]+/)),

    escape_sequence: _ => token.immediate(seq(
      '\\',
      choice(
        /[nrt0\\"]/,
        /u\{[0-9a-fA-F]+\}/,
      ),
    )),

    brace_escape: _ => token.immediate(choice('{{', '}}')),

    interpolation: $ => seq(
      token.immediate('{'),
      field('expression', $._expression),
      optional(field('format_spec', $.format_spec)),
      '}',
    ),

    format_spec: _ => token(seq(
      ':',
      choice(
        '?',
        /[<>^]([0-9]+)?(\.[0-9]+)?[xXbo]?/,
        /[0-9]+(\.[0-9]+)?[xXbo]?/,
        /\.[0-9]+[xXbo]?/,
        /[xXbo]/,
      ),
    )),

    // ----- names and comments ------------------------------------------------

    identifier: _ => /[A-Za-z_][A-Za-z0-9_]*/,

    _type_identifier: $ => alias($.identifier, $.type_identifier),

    _field_identifier: $ => alias($.identifier, $.field_identifier),

    doc_comment: _ => token(prec(2, seq('///', /[^\n]*/))),

    comment: _ => token(prec(1, seq('//', /[^\n]*/))),
  },
});
