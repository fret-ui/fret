(line_comment) @comment
(doc_comment) @comment.documentation
(block_comment) @comment

(revision_header) @attribute
(directive "@" @attribute name: _ @attribute)
(directive_attachment "@" @attribute name: _ @attribute)
(contrast "@" @attribute "high_contrast" @attribute)
(max_depth "@" @attribute "max_depth" @attribute)
(deprecation "@" @attribute "deprecated" @attribute)
(mod_override "@" @attribute "mod" @attribute)

[
  "import" "export" "package" "from" "as" "enum" "struct" "type" "const" "context" "fn"
  "extern" "readonly" "secret" "action" "bus" "state" "computed" "let" "tokens" "theme" "extends" "skin"
  "component" "wraps" "inout" "event" "out" "slot" "fill" "part" "override" "provide" "consume"
  "if" "else" "match" "for" "in" "key" "set" "emit" "write_intent" "on" "when" "using"
  "keyframes" "to" "choreography" "handoff" "cue" "at" "play" "transition" "keymap"
  "command_context" "state_scope" "mask"
] @keyword

["<=>" "<=>?" "=>" "->" "=" "?" "?." "..." "|" "!"] @operator
(binary_expression operator: _ @operator)
(unary_expression operator: _ @operator)
(interpolation "{" @punctuation.special "}" @punctuation.special)
["(" ")" "[" "]" "{" "}"] @punctuation.bracket
["," "." ";" ":" "::"] @punctuation.delimiter
(type_arguments "<" @punctuation.bracket ">" @punctuation.bracket)
(type_parameters "<" @punctuation.bracket ">" @punctuation.bracket)
(capabilities "<" @punctuation.bracket ">" @punctuation.bracket)

[(string) (raw_string) (format_text)] @string
(format_string "f\"" @string "\"" @string)
(escape_sequence) @string.escape
[(number) (dimension) (percentage) (format_precision)] @number
(color) @number.color
[(boolean) (null)] @constant.builtin
(slot_parameter "true" @constant.builtin)
(fill_argument "true" @constant.builtin)

((node tag: (path (identifier) @tag.builtin .))
 (#any-of? @tag.builtin "box" "row" "col" "flow" "grid" "grid_lanes" "stack" "frame"
                        "spacer" "text" "rich_text" "rich" "text_input" "text_area" "button"
                        "sprite" "nine_slice" "icon" "image" "scroll_view" "scroll" "viewport"
                        "host_slot" "render_slot" "canvas" "custom"))
((node tag: (path (type_identifier) @tag.builtin .))
 (#any-of? @tag.builtin "TextInput" "TextArea"))
(node tag: (path [(identifier) (type_identifier)] @tag .))
(component_declaration name: _ @tag)
(wraps_clause controller: (path [(identifier) (type_identifier)] @tag .))
(path [(identifier) (type_identifier)] @namespace . "::" . [(identifier) (type_identifier)])
(name [(identifier) (type_identifier)] @namespace . "::")

((name [(identifier) (type_identifier)] @type.builtin .)
 (#any-of? @type.builtin "Secret" "Props" "Skin" "Bool" "Int" "u64" "Number" "Ratio" "RatioScale"
                         "Length" "NonPercentLength" "Angle" "Duration" "Color" "Gradient" "String"
                         "RichSpan" "RichText" "Size" "TrackSize" "List" "RowKey"))
(root_parameter name: _ @variable.parameter "Props" @type.builtin)
(part_capabilities "Skin" @type.builtin)
(named_type (name [(identifier) (type_identifier)] @type .))
(discrete_type (name [(identifier) (type_identifier)] @type .))
(theme_declaration name: _ @type schema: (path [(identifier) (type_identifier)] @type .))
(theme_declaration base: (path [(identifier) (type_identifier)] @type .))
(enum_case name: _ @constant)
(dot_variant name: _ @constant)
(dot_variant "." @constant)
(variant_pattern "." @constant)
(qualified_variant (type_identifier) @constant .)
(variant_pattern name: (identifier) @constant)
(commit_trigger ["change" "blur" "enter"] @constant)

(function_declaration name: _ @function)
(call_expression function: (path [(identifier) (type_identifier)] @function.call .))
(call_expression function: (path [(identifier) (type_identifier)] @function.call . (type_arguments) .))
(action_declaration name: _ @function)
(emit_statement target: (name [(identifier) (type_identifier)] @function.call .))
(on_handler event: _ @function)
(event_declaration name: _ @function)
(const_declaration name: _ @constant)

(handle "&" @label name: _ @label)
(token_query "$" @variable.special)
(token_path namespace: _ @namespace)
(token_path schema: _ @namespace ["." "["])
(token_path schema: _ @variable.special)
(token_path key: _ @variable.special)
(token_path ["." "::" "[" "]"] @variable.special)
(import_declaration alias: _ @namespace)
(import_item alias: _ @namespace)
(tokens_declaration alias: _ @namespace)

(property name: _ @property)
(named_actual name: _ @property)
(named_argument name: _ @property)
(struct_field name: _ @property)
(payload_field name: _ @property)
(record_field name: _ @property)
(token_group name: (identifier) @property)
(token_field name: (identifier) @property)
(theme_group name: (identifier) @property)
(theme_field name: (identifier) @property)
(track_field name: _ @property)
(virtual_option name: _ @property)
(deprecated_field name: _ @property)
(field_expression name: _ @property)
(place_field name: _ @property)
(slot_parameter name: _ @property)
(part_skin name: _ @property)
(mod_part name: _ @property)
(part_attachment name: _ @property)
(part_attachment forward: _ @property)
(override_part name: _ @property)
(forward_item name: _ @property)
(forward_item forward: _ @property)
(export_part name: _ @property)
(export_part forward: _ @property)
(event_binding key: _ @property)
(fill_argument key: _ @property)
(named_pattern name: _ @property)

(function_parameter name: (identifier) @variable.parameter)
(component_parameter name: (identifier) @variable.parameter)
(skin_parameter name: (identifier) @variable.parameter)
(event_binding name: (identifier) @variable.parameter)
(fill_argument name: (identifier) @variable.parameter)
(discard) @variable.builtin
(type_identifier) @type
(identifier) @variable
