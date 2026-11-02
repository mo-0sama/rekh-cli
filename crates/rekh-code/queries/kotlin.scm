;; Kotlin tags query
(class_declaration name: (identifier) @name) @definition.class
(object_declaration name: (identifier) @name) @definition.class
(function_declaration name: (identifier) @name) @definition.function

(call_expression (identifier) @name) @reference.call
