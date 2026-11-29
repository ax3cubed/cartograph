; What only TypeScript declares (XS-25): interfaces, type aliases, enums and abstract classes,
; and where a type is used.
((interface_declaration name: (type_identifier) @symbol.def.name) @symbol.def
  (#set! kind "type"))
((export_statement declaration: (interface_declaration name: (type_identifier) @symbol.def.name) @symbol.def)
  (#set! kind "type") (#set! exported "true"))
((type_alias_declaration name: (type_identifier) @symbol.def.name) @symbol.def
  (#set! kind "type"))
((export_statement declaration: (type_alias_declaration name: (type_identifier) @symbol.def.name) @symbol.def)
  (#set! kind "type") (#set! exported "true"))
((enum_declaration name: (identifier) @symbol.def.name) @symbol.def
  (#set! kind "type"))
((export_statement declaration: (enum_declaration name: (identifier) @symbol.def.name) @symbol.def)
  (#set! kind "type") (#set! exported "true"))
((abstract_class_declaration name: (type_identifier) @symbol.def.name) @symbol.def
  (#set! kind "class"))
((export_statement declaration: (abstract_class_declaration name: (type_identifier) @symbol.def.name) @symbol.def)
  (#set! kind "class") (#set! exported "true"))
