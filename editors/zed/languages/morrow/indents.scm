; Morrow indentation (Zed format: @indent with @end).
;
; Neovim uses a different capture scheme; its version lives in
; editors/tree-sitter-morrow/queries/indents.scm.

(_ "{" "}" @end) @indent

(_ "[" "]" @end) @indent

(_ "(" ")" @end) @indent
