; Definitions (XS-25): a function, a class, a method or a function-valued constant. `kind`,
; `container` (the class a method sits in) and `exported` are what the resolver reads; a name is
; exported when an `export` statement wraps its declaration.
((function_declaration name: (identifier) @symbol.def.name) @symbol.def
  (#set! kind "function"))
((export_statement declaration: (function_declaration name: (identifier) @symbol.def.name) @symbol.def)
  (#set! kind "function") (#set! exported "true"))
((generator_function_declaration name: (identifier) @symbol.def.name) @symbol.def
  (#set! kind "function"))
((export_statement declaration: (generator_function_declaration name: (identifier) @symbol.def.name) @symbol.def)
  (#set! kind "function") (#set! exported "true"))
((class_declaration name: (_) @symbol.def.name) @symbol.def
  (#set! kind "class"))
((export_statement declaration: (class_declaration name: (_) @symbol.def.name) @symbol.def)
  (#set! kind "class") (#set! exported "true"))
((lexical_declaration (variable_declarator name: (identifier) @symbol.def.name value: [(arrow_function) (function_expression)]) @symbol.def)
  (#set! kind "function"))
((export_statement declaration: (lexical_declaration (variable_declarator name: (identifier) @symbol.def.name value: [(arrow_function) (function_expression)]) @symbol.def))
  (#set! kind "function") (#set! exported "true"))
((class_declaration name: (_) @symbol.def.container body: (class_body (method_definition name: (property_identifier) @symbol.def.name) @symbol.def))
  (#not-eq? @symbol.def.name "constructor") (#set! kind "method"))
((export_statement declaration: (class_declaration name: (_) @symbol.def.container body: (class_body (method_definition name: (property_identifier) @symbol.def.name) @symbol.def)))
  (#not-eq? @symbol.def.name "constructor") (#set! kind "method") (#set! exported "true"))
