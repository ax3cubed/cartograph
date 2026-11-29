; Type uses: an annotation, a generic's name, an `extends` or `implements` clause.
((type_annotation (type_identifier) @symbol.ref.name @symbol.ref)
  (#set! role "type"))
((generic_type name: (type_identifier) @symbol.ref.name @symbol.ref)
  (#set! role "type"))
((implements_clause (type_identifier) @symbol.ref.name @symbol.ref)
  (#set! role "type"))
((extends_clause value: (identifier) @symbol.ref.name @symbol.ref)
  (#set! role "type"))
