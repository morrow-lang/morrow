; Morrow bracket pairs (Zed format: @open, @close).

("(" @open ")" @close)

("[" @open "]" @close)

("{" @open "}" @close)

(type_arguments
  "<" @open
  ">" @close)

(type_parameters
  "<" @open
  ">" @close)

(lambda_parameters
  "|" @open
  "|" @close)

(string
  "\"" @open
  "\"" @close)
