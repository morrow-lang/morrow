/*
 * External scanner for the Morrow Tree-sitter grammar.
 *
 * It produces two tokens that a context-free lexer cannot:
 *
 * - `_newline`: a statement terminator. It is only emitted where the parser
 *   accepts the end of a statement, so newlines after binary operators, `,`,
 *   `=`, `->`, `=>`, `:` and inside `(...)` / `[...]` stay ordinary
 *   whitespace. A newline is also not a terminator when the next significant
 *   line starts with `.`, `|>` or `else`, matching the reference parser.
 * - `raw_string`: `r"..."` and `r#"..."#` with any number of `#`s. Raw strings
 *   process no escapes and may span lines.
 *
 * The scanner is stateless, so serialization is a no-op.
 */

#include "tree_sitter/parser.h"

#include <stdbool.h>
#include <stdint.h>

enum TokenType {
    NEWLINE,
    RAW_STRING,
    ERROR_SENTINEL,
};

void *tree_sitter_morrow_external_scanner_create(void) { return NULL; }

void tree_sitter_morrow_external_scanner_destroy(void *payload) { (void)payload; }

unsigned tree_sitter_morrow_external_scanner_serialize(void *payload, char *buffer) {
    (void)payload;
    (void)buffer;
    return 0;
}

void tree_sitter_morrow_external_scanner_deserialize(void *payload, const char *buffer,
                                                     unsigned length) {
    (void)payload;
    (void)buffer;
    (void)length;
}

static void advance(TSLexer *lexer) { lexer->advance(lexer, false); }

static void skip(TSLexer *lexer) { lexer->advance(lexer, true); }

static bool is_inline_space(int32_t c) { return c == ' ' || c == '\t' || c == '\r'; }

static bool is_ident_continue(int32_t c) {
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') ||
           c == '_';
}

/* Lex a raw string; the lookahead is the `r` prefix. */
static bool scan_raw_string(TSLexer *lexer) {
    unsigned hashes = 0;
    advance(lexer);
    while (lexer->lookahead == '#') {
        hashes++;
        advance(lexer);
    }
    if (lexer->lookahead != '"') {
        return false;
    }
    advance(lexer);
    for (;;) {
        if (lexer->eof(lexer)) {
            return false;
        }
        if (lexer->lookahead == '"') {
            unsigned closing = 0;
            advance(lexer);
            while (closing < hashes && lexer->lookahead == '#') {
                closing++;
                advance(lexer);
            }
            if (closing == hashes) {
                lexer->mark_end(lexer);
                lexer->result_symbol = RAW_STRING;
                return true;
            }
            continue;
        }
        advance(lexer);
    }
}

/* Whether the upcoming text is the keyword `else`; consumes lookahead only. */
static bool at_else(TSLexer *lexer) {
    const char *word = "else";
    for (unsigned i = 0; word[i] != '\0'; i++) {
        if (lexer->lookahead != (int32_t)word[i]) {
            return false;
        }
        advance(lexer);
    }
    return !is_ident_continue(lexer->lookahead);
}

/*
 * Lex a statement-terminating newline; the lookahead is `\n`. The token covers
 * the run of blank lines; the following lines are then only peeked at to decide
 * whether the statement continues.
 */
static bool scan_newline(TSLexer *lexer) {
    while (lexer->lookahead == '\n' || is_inline_space(lexer->lookahead)) {
        bool newline = lexer->lookahead == '\n';
        advance(lexer);
        if (newline) {
            lexer->mark_end(lexer);
        }
    }
    lexer->result_symbol = NEWLINE;

    /* Look past comment lines for a continuation at the start of the next line. */
    for (;;) {
        while (lexer->lookahead == '\n' || is_inline_space(lexer->lookahead)) {
            advance(lexer);
        }
        if (lexer->lookahead != '/') {
            break;
        }
        advance(lexer);
        if (lexer->lookahead != '/') {
            return true;
        }
        while (lexer->lookahead != '\n' && !lexer->eof(lexer)) {
            advance(lexer);
        }
    }

    switch (lexer->lookahead) {
    case '.':
        return false;
    case '|':
        advance(lexer);
        return lexer->lookahead != '>';
    case 'e':
        return !at_else(lexer);
    default:
        return true;
    }
}

bool tree_sitter_morrow_external_scanner_scan(void *payload, TSLexer *lexer,
                                              const bool *valid_symbols) {
    (void)payload;
    bool recovering = valid_symbols[ERROR_SENTINEL];

    while (is_inline_space(lexer->lookahead) ||
           (lexer->lookahead == '\n' && (recovering || !valid_symbols[NEWLINE]))) {
        skip(lexer);
    }

    if (lexer->lookahead == '\n') {
        return scan_newline(lexer);
    }

    if (lexer->lookahead == 'r' && valid_symbols[RAW_STRING]) {
        return scan_raw_string(lexer);
    }

    return false;
}
