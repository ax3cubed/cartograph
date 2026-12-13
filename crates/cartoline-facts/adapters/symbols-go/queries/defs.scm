; Go (XS-25): a name is exported when it starts with a capital letter.
((function_declaration name: (identifier) @symbol.def.name) @symbol.def
  (#set! kind "function"))
((function_declaration name: (identifier) @symbol.def.name) @symbol.def
  (#match? @symbol.def.name "^[A-Z]") (#set! kind "function") (#set! exported "true"))
((method_declaration receiver: (parameter_list (parameter_declaration type: [(type_identifier) @symbol.def.container (pointer_type (type_identifier) @symbol.def.container)])) name: (field_identifier) @symbol.def.name) @symbol.def
  (#set! kind "method"))
((method_declaration receiver: (parameter_list (parameter_declaration type: [(type_identifier) @symbol.def.container (pointer_type (type_identifier) @symbol.def.container)])) name: (field_identifier) @symbol.def.name) @symbol.def
  (#match? @symbol.def.name "^[A-Z]") (#set! kind "method") (#set! exported "true"))
((type_spec name: (type_identifier) @symbol.def.name) @symbol.def
  (#set! kind "type"))
((type_spec name: (type_identifier) @symbol.def.name) @symbol.def
  (#match? @symbol.def.name "^[A-Z]") (#set! kind "type") (#set! exported "true"))
