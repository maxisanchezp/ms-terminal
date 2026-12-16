(comment) @comment
(block (identifier) @keyword)
(attribute (identifier) @property)
(function_call (identifier) @function)
(variable_expr (identifier) @variable)
(get_attr (identifier) @property)
(template_literal) @string
(numeric_lit) @number
(bool_lit) @boolean
(null_lit) @constant
["for" "in" "if" "else"] @keyword
"=" @operator
