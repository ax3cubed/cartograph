((call function: (identifier) @symbol.ref.name) @symbol.ref
  (#set! role "call"))
((call function: (attribute object: (_) @symbol.ref.receiver attribute: (identifier) @symbol.ref.name)) @symbol.ref
  (#set! role "call"))
; from a.b import c, d as e
((import_from_statement module_name: (_) @symbol.ref.spec name: (dotted_name) @symbol.ref.name @symbol.ref)
  (#set! role "import"))
((import_from_statement module_name: (_) @symbol.ref.spec name: (aliased_import name: (dotted_name) @symbol.ref.name alias: (identifier) @symbol.ref.local) @symbol.ref)
  (#set! role "import"))
