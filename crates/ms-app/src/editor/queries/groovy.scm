[(line_comment) (block_comment)] @comment
[(string_literal) (character_literal)] @string
[(decimal_integer_literal) (decimal_floating_point_literal)] @number
(type_identifier) @type
(method_invocation name: (identifier) @function)
["def" "class" "import" "package" "static" "new" "if" "else" "return"
 "try" "catch" "for" "in" "while" "final" "public" "private"] @keyword
[(true) (false)] @boolean
