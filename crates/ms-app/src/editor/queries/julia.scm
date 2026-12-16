[(line_comment) (block_comment)] @comment
[(string_literal) (command_literal)] @string
[(integer_literal) (float_literal)] @number
(boolean_literal) @boolean
(call_expression (identifier) @function)
(macro_identifier) @function
["function" "end" "for" "while" "if" "else" "elseif" "begin" "return"
 "module" "using" "import" "export" "struct" "const" "let" "try" "catch"] @keyword
