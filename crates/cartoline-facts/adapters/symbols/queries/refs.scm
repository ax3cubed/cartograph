; References (XS-25): the calls a file makes, with the receiver when there is one.
((call_expression function: (identifier) @symbol.ref.name) @symbol.ref
  (#set! role "call"))
((call_expression function: (member_expression object: (_) @symbol.ref.receiver property: (property_identifier) @symbol.ref.name)) @symbol.ref
  (#set! role "call"))
((new_expression constructor: (identifier) @symbol.ref.name) @symbol.ref
  (#set! role "new"))
((new_expression constructor: (member_expression object: (_) @symbol.ref.receiver property: (property_identifier) @symbol.ref.name)) @symbol.ref
  (#set! role "new"))
