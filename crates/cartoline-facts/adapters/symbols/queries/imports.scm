; Import bindings: the name a file imports, what it calls it, and the specifier it comes from.
((import_statement (import_clause (named_imports (import_specifier name: (identifier) @symbol.ref.name alias: (identifier)? @symbol.ref.local) @symbol.ref)) source: (string) @symbol.ref.spec)
  (#set! role "import"))
((import_statement (import_clause (identifier) @symbol.ref.local @symbol.ref) source: (string) @symbol.ref.spec)
  (#set! role "import") (#set! name "default"))
((import_statement (import_clause (namespace_import (identifier) @symbol.ref.local @symbol.ref)) source: (string) @symbol.ref.spec)
  (#set! role "import") (#set! name "*"))
; const x = require("y"), const { a, b: c } = require("y")
((variable_declarator name: (identifier) @symbol.ref.local @symbol.ref value: (call_expression function: (identifier) @_r arguments: (arguments (string) @symbol.ref.spec)))
  (#eq? @_r "require") (#set! role "import") (#set! name "*"))
((variable_declarator name: (object_pattern (shorthand_property_identifier_pattern) @symbol.ref.name @symbol.ref.local @symbol.ref) value: (call_expression function: (identifier) @_r arguments: (arguments (string) @symbol.ref.spec)))
  (#eq? @_r "require") (#set! role "import"))
((variable_declarator name: (object_pattern (pair_pattern key: (property_identifier) @symbol.ref.name value: (identifier) @symbol.ref.local) @symbol.ref) value: (call_expression function: (identifier) @_r arguments: (arguments (string) @symbol.ref.spec)))
  (#eq? @_r "require") (#set! role "import"))
; export { a, b as c } from "y" and export * from "y": names this file serves from another one.
((export_statement (export_clause (export_specifier name: (identifier) @symbol.ref.name alias: (identifier)? @symbol.ref.local) @symbol.ref) source: (string) @symbol.ref.spec)
  (#set! role "reexport"))
((export_statement "*" source: (string) @symbol.ref.spec) @symbol.ref
  (#set! role "reexport") (#set! name "*"))
