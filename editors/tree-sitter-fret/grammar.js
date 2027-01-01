const LITERALS = ['true', 'false', 'null'];
const STRUCTURAL_WORDS = [
  'let', 'if', 'else', 'match', 'for', 'in', 'when', 'as', 'part', 'export', 'override',
  'slot', 'fill', 'on', 'set', 'emit', 'provide', 'consume', 'command_context',
];
const SKIN_DIRECTIVES = ['transition', 'animation', 'material'];
const NODE_DIRECTIVES = [
  'container', 'portal_host', 'portal', 'anchor_to', 'attach_to', 'visual_from', 'scroll_scope', 'flip',
  'theme', 'focus', 'input_seat', ...SKIN_DIRECTIVES,
];
const COMPONENT_ITEM_HEADS = ['state', 'computed', 'out', 'event', 'choreography'];

const CONTROL = '\\x00-\\x08\\x0b-\\x1f\\x7f-\\x9f\\u061c\\u200b-\\u200f\\u202a-\\u202e\\u2060\\u2066-\\u2069\\ufeff';
const HEX = '[0-9A-Fa-f]';
const UNICODE_SCALAR = [
  `0{0,3}${HEX}{1,3}`,
  `0{0,2}(?:[0-9A-Ca-cE-Fe-f]${HEX}|[Dd][0-7])${HEX}{2}`,
  `0?[1-9A-Fa-f]${HEX}{4}`,
  `10${HEX}{4}`,
].join('|');
const ESCAPE = new RegExp(`\\\\(?:["\\\\nrt]|u\\{(?:${UNICODE_SCALAR})\\})`);
const list = (item) => seq(item, repeat(seq(',', item)), optional(','));
// Include the keyword token when another rule recognizes it in the same state.
const identifierOr = ($, identifier, ...keywords) => choice(identifier, ...keywords.map((keyword) => alias(keyword, $.identifier)));
const line = ($) => choice($._newline, alias($._comment_newline, $.block_comment));
const lines = ($) => repeat(line($));
const continuation = ($, item) => seq(lines($), item);
const end = ($) => choice(';', line($), $._implicit_end);
const done = (rule) => seq(rule, optional(';'));
const parens = ($, item) => seq(alias($._paren_open, '('), item, alias($._paren_close, ')'));
const brackets = ($, item) => seq(alias($._bracket_open, '['), item, alias($._bracket_close, ']'));
const angles = ($, item) => seq(alias($._angle_open, '<'), item, alias($._angle_close, '>'));
const braces = ($, open, item) => seq(alias(open, '{'), item, alias($._brace_close, '}'));
const softBraces = ($, item) => braces($, $._soft_brace_open, item);
const block = ($, ...items) => braces($, $._block_open, repeat(choice(line($), ...items)));
const blockTail = ($, body) => done(continuation($, body));
const finish = ($, body) => choice(blockTail($, body), end($));
const deprecations = ($) => repeat(continuation($, $.deprecation));
const declaration = ($, keyword, ...parts) => seq(optional($.visibility), keyword, ...parts);
const typedName = ($, name, type = $.type) => seq(field('name', name), ':', field('type', continuation($, type)));
const initializer = ($, value = $._expression) => seq('=', field('value', continuation($, value)));
const valueBody = ($) => choice(seq(initializer($), end($)), blockTail($, $.pure_block));
const binding = ($, ...policy) => choice(
  seq(':', field('value', continuation($, $._expression))),
  seq('<=>', field('value', continuation($, $.writable)), ...policy),
  seq('<=>?', field('value', continuation($, $._expression)), ...policy),
);
const directive = ($, ...names) => seq('@', field('name', names.length === 1 ? names[0] : choice(...names)), $.arguments);
const standalone = ($, syntax) => seq(alias(syntax, $.directive), end($));
const when = ($, body) => {
  const clause = seq('when', field('condition', $._expression_no_record), continuation($, body));
  return done(seq(clause, repeat(seq(lines($), 'else', clause)), optional(seq(lines($), 'else', continuation($, body)))));
};
const skinMatch = ($, body) => seq('match', field('value', $._expression_no_record),
  blockTail($, block($, seq($.pattern, '=>', continuation($, body), optional(',')))));
const forward = ($) => seq(field('name', $.identifier),
  optional(seq('=', field('forward', continuation($, $.identifier)))), deprecations($));
const forwarding = ($, item) => choice(seq(item, end($)), done(softBraces($, optional(list(item)))));
const branch = ($, body, tail) => seq('if', $.if_condition, continuation($, body), optional(tail));
const binary = ($, left, operator, right = left) => seq(
  field('left', left), field('operator', operator), field('right', continuation($, right)),
);

// ExprNoRecord excludes a leading record throughout an unparenthesized Pratt
// expression. The two rule sets share node names and delimited subexpressions.
function expressions(suffix, allowRecord) {
  const rule = (name) => `_${name}${suffix}`;
  const tier = (name, next, operator, recurLeft = false, recurRight = false) => {
    return {
      [rule(name)]: ($) => choice($[rule(next)], alias($[rule(`${name}_binary`)], $.binary_expression)),
      [rule(`${name}_binary`)]: ($) => binary(
        $, $[rule(recurLeft ? name : next)], Array.isArray(operator) ? choice(...operator) : operator,
        $[rule(recurRight ? name : next)],
      ),
    };
  };
  return {
    [rule('expression')]: ($) => choice($[rule('coalesce')], alias($[rule('conditional')], $.conditional_expression)),
    [rule('conditional')]: ($) => seq(
      field('condition', $[rule('coalesce')]), '?',
      field('consequence', continuation($, $[rule('expression')])), ':',
      field('alternative', continuation($, $[rule('expression')])),
    ),
    ...tier('coalesce', 'or', '??', false, true),
    ...tier('or', 'and', '||', true),
    ...tier('and', 'equality', '&&', true),
    ...tier('equality', 'comparison', ['==', '!=']),
    ...tier('comparison', 'sum', ['<', '<=', '>', '>=']),
    ...tier('sum', 'product', ['+', '-'], true),
    ...tier('product', 'unary', ['*', '/', '%'], true),
    [rule('unary')]: ($) => choice($[rule('postfix')], alias($[rule('prefix')], $.unary_expression)),
    [rule('prefix')]: ($) => seq(
      field('operator', choice('!', '-')), field('operand', continuation($, $[rule('unary')])),
    ),
    [rule('postfix')]: ($) => choice(
      $[rule('primary')], alias($[rule('field')], $.field_expression), alias($[rule('index')], $.index_expression),
    ),
    [rule('field')]: ($) => seq(
      field('object', $[rule('postfix')]), field('operator', choice('.', '?.')),
      field('name', continuation($, choice($._member, $.tuple_index))),
    ),
    [rule('index')]: ($) => seq(
      field('object', $[rule('postfix')]), optional(seq(field('operator', '?.'), lines($))),
      brackets($, field('index', $._expression)),
    ),
    [rule('primary')]: ($) => choice(
      $._scalar, $.format_string, $.token_query, $.handle, $.match_expression,
      $.path_expression, $.call_expression, $.dot_variant, $.parenthesized_expression,
      $.tuple_expression, $.list_expression, ...(allowRecord ? [$.record_expression] : []),
    ),
  };
}

module.exports = grammar({
  name: 'fret',

  word: ($) => $.identifier,
  reserved: {
    global: () => LITERALS,
    bindable: () => [...LITERALS, ...STRUCTURAL_WORDS],
  },

  extras: ($) => [/[ \t]/, $._soft_newline, $.doc_comment, $.line_comment, $.block_comment],

  externals: ($) => [
    $._newline, $._soft_newline, $._implicit_end, $.block_comment, $._comment_newline,
    $.raw_string, $.number, $.dimension, $.percentage, $.tuple_index, $.color,
    $._paren_open, $._paren_close, $._bracket_open, $._bracket_close, $._block_open,
    $._soft_brace_open, $._brace_close, $._angle_open, $._angle_close, $._dollar, $._amp,
    $._format_open, $.format_text, $._escaped_brace, $._format_close, $._interpolation_open,
    $._interpolation_close, $.format_precision, $._string_close, $._recovery,
  ],

  conflicts: ($) => [
    // A hard line can terminate an item or continue one of these headers.
    [$.action_declaration], [$.extern_declaration], [$.const_declaration], [$.context_declaration],
    [$.state_declaration], [$.event_declaration], [$.type_declaration], [$.token_field],
    [$.struct_field], [$._export_part_item], [$.slot], [$.fill_slot], [$.node], [$.part_attachment],
    [$.skin_match, $.node_arms], [$.skin_leaf_body, $.body], [$._skin_item, $._body_item], [$.when_block], [$._mod_when_block], [$.forward_item], [$.if_node], [$.if_handler], [$.for_source], [$.track], [$.token_path],
  ],

  rules: {
    source_file: ($) => seq(
      lines($), $.revision_header, choice(line($), $._implicit_end), repeat(choice(line($), $._top_item)),
    ),
    revision_header: () => '@fret(1)',

    _top_item: ($) => choice(
      $.import_declaration, $.reexport_declaration, $.enum_declaration, $.struct_declaration,
      $.type_declaration, $.const_declaration, $.context_declaration, $.function_declaration,
      $.tokens_declaration, $.theme_declaration, $.extern_declaration, $.action_declaration, $.bus_declaration,
      $.state_declaration, $.computed_declaration, $.let_declaration, $.skin_declaration,
      $.mod_override, $.keyframes_declaration, $.keymap_declaration, $.component_declaration,
      standalone($, $._story_directive),
    ),
    visibility: ($) => seq('export', optional(parens($, 'package'))),
    package_visibility: ($) => seq('export', parens($, 'package')),
    import_declaration: ($) => seq(optional($.visibility), 'import', choice(
      seq(field('path', $._string), optional(seq('as', field('alias', $._bindable)))),
      seq($.import_list, 'from', field('path', $._string)),
    ), end($)),
    reexport_declaration: ($) => seq($.visibility, $.import_list, 'from', field('path', $._string), end($)),
    import_list: ($) => softBraces($, optional(list($.import_item))),
    import_item: ($) => choice(
      seq(field('name', $.type_identifier), optional(seq('as', field('alias', $.type_identifier)))),
      seq(field('name', $._bindable), optional(seq('as', field('alias', $._bindable)))),
    ),

    type: ($) => choice(
      seq(choice($.named_type, $.tuple_type), optional('?')),
      seq($.parenthesized_type, '?'),
    ),
    named_type: ($) => seq($.name, optional($.type_arguments)),
    discrete_type: ($) => seq($.name, optional($.type_arguments), optional('?')),
    tuple_type: ($) => parens($, seq($.type, ',', list($.type))),
    parenthesized_type: ($) => parens($, $.type),
    type_parameters: ($) => angles($, list(field('name', $.type_identifier))),
    type_arguments: ($) => angles($, list($.type)),
    enum_declaration: ($) => declaration($, 'enum', field('name', $.type_identifier),
      optional($.type_parameters), deprecations($), blockTail($, $.enum_body)),
    enum_body: ($) => softBraces($, optional(list($.enum_case))),
    enum_case: ($) => seq(field('name', $.type_identifier), optional(parens($, $._payload)), deprecations($)),
    _payload: ($) => choice($.type, list($.payload_field)),
    signature: ($) => parens($, optional($._payload)),
    payload_field: ($) => typedName($, $._argument_key),
    struct_declaration: ($) => declaration($, 'struct', field('name', $.type_identifier),
      optional($.type_parameters), deprecations($), blockTail($, $.struct_body)),
    struct_body: ($) => block($, $.struct_field),
    struct_field: ($) => seq(typedName($, $.identifier), optional(initializer($)), deprecations($), choice(',', end($))),
    type_declaration: ($) => declaration($, 'type', field('name', $.type_identifier),
      optional($.type_parameters), '=', field('type', continuation($, $.type)), deprecations($), end($)),
    const_declaration: ($) => declaration($, 'const', typedName($, $._bindable), initializer($), deprecations($), end($)),
    context_declaration: ($) => declaration($, 'context', typedName($, $._bindable), optional(initializer($)), deprecations($), end($)),
    function_declaration: ($) => declaration($, 'fn', field('name', $._bindable), optional($.type_parameters),
      $.function_parameters, '->', field('type', $.type), deprecations($), valueBody($)),
    function_parameters: ($) => parens($, optional(list($.function_parameter))),
    function_parameter: ($) => seq(typedName($, $._local_bind), optional(initializer($))),
    pure_block: ($) => braces($, $._block_open, seq(
      lines($), repeat(seq($.let_declaration, lines($))), field('result', $._expression), lines($),
    )),
    extern_declaration: ($) => seq(optional($.package_visibility), 'extern', optional('readonly'),
      typedName($, identifierOr($, $._bindable, 'readonly')),
      optional(seq('=', field('host', continuation($, $._string)))), deprecations($), end($)),
    action_declaration: ($) => seq(optional($.package_visibility), 'action', field('name', $._bindable),
      $.signature, optional(seq('=', field('host', continuation($, $._string)))), deprecations($), end($)),
    bus_declaration: ($) => seq(optional($.package_visibility), 'bus', field('name', $.type_identifier),
      deprecations($), blockTail($, $.bus_body)),
    bus_body: ($) => block($, $.extern_declaration, $.action_declaration),
    state_declaration: ($) => seq('state', typedName($, $._bindable), initializer($), deprecations($), end($)),
    computed_declaration: ($) => seq('computed', typedName($, $._bindable), deprecations($), valueBody($)),
    let_declaration: ($) => seq('let', field('pattern', $._let_pattern),
      optional(seq(':', field('type', continuation($, $.type)))), initializer($), end($)),
    _let_pattern: ($) => choice($.local_binding, $.destructure_pattern),
    destructure_pattern: ($) => parens($, seq($._let_pattern, ',', list($._let_pattern))),
    local_binding: ($) => field('name', $._local_bind),

    tokens_declaration: ($) => declaration($, 'tokens', field('name', $.type_identifier),
      optional(seq('as', field('alias', $._bindable))), deprecations($), blockTail($, $.tokens_body)),
    tokens_body: ($) => block($, $.token_group, $.token_field),
    token_group: ($) => seq(field('name', $._token_key), blockTail($, $.tokens_body)),
    token_field: ($) => seq(typedName($, $._token_key), initializer($), deprecations($), end($)),
    theme_declaration: ($) => declaration($, 'theme', field('name', $._bindable),
      optional(continuation($, $.contrast)), 'for', field('schema', $.path),
      optional(seq(optional(continuation($, $.contrast)), 'extends', field('base', $.path))),
      repeat(continuation($, choice($.deprecation, $.contrast))), blockTail($, $.theme_body)),
    contrast: () => seq('@', 'high_contrast'),
    theme_body: ($) => block($, $.theme_group, $.theme_field),
    theme_group: ($) => seq(field('name', $._token_key), blockTail($, $.theme_body)),
    theme_field: ($) => seq(field('name', $._token_key), initializer($), end($)),
    _token_key: ($) => choice($.identifier, $._string),

    skin_declaration: ($) => declaration($, 'skin', field('name', $.type_identifier),
      optional($.skin_parameters), deprecations($), blockTail($, $.skin_body)),
    skin_parameters: ($) => parens($, optional(list($.skin_parameter))),
    skin_parameter: ($) => seq(typedName($, $._bindable, $.discrete_type), optional(initializer($)), deprecations($)),
    skin_body: ($) => block($, $.part_skin, $._skin_item),
    skin_leaf_body: ($) => block($, $._skin_item),
    _skin_item: ($) => choice($.skin_spread, $.property, $.when_block, $.skin_match, $.let_declaration, standalone($, $._skin_directive)),
    skin_spread: ($) => seq('...', field('skin', $.path), optional($.arguments), end($)),
    part_skin: ($) => seq('part', field('name', $.identifier), blockTail($, $.skin_leaf_body)),
    property: ($) => seq(field('name', identifierOr($, $.identifier, 'part', 'when', 'match', 'let', 'mask')),
      ':', field('value', continuation($, $._expression)), end($)),
    skin_match: ($) => skinMatch($, $.skin_leaf_body),
    when_block: ($) => when($, $.skin_leaf_body),
    mod_override: ($) => seq('@', 'mod', 'override', field('target', $.path), blockTail($, $.mod_body)),
    mod_body: ($) => block($, $.mod_part),
    mod_part: ($) => seq('part', field('name', $.identifier), blockTail($, $.mod_part_body)),
    mod_part_body: ($) => block($, $.property, alias($._mod_when_block, $.when_block), alias($._mod_match, $.skin_match), standalone($, $._skin_directive)),
    _mod_match: ($) => skinMatch($, $.mod_part_body),
    _mod_when_block: ($) => when($, $.mod_part_body),

    keyframes_declaration: ($) => declaration($, 'keyframes', field('name', $._bindable),
      deprecations($), blockTail($, $.keyframes_body)),
    keyframes_body: ($) => block($, $.keyframe),
    keyframe: ($) => seq(field('position', choice('from', 'to', $.percentage)), blockTail($, $.keyframe_body)),
    keyframe_body: ($) => block($, $.property, seq($.emit_statement, end($))),
    choreography: ($) => seq('choreography', field('name', $._bindable), parens($, field('value', $._expression)),
      blockTail($, $.choreography_body)),
    choreography_body: ($) => block($, $.edge),
    edge: ($) => seq('from', field('from', $.edge_states), '->', field('to', $.edge_states), blockTail($, $.edge_body)),
    edge_states: ($) => choice('*', seq($.edge_state, repeat(seq('|', $.edge_state)))),
    edge_state: ($) => choice($.name, seq('.', $._member), $.boolean),
    edge_body: ($) => block($, $.handoff, $.motion_cue, $.motion_target),
    handoff: ($) => seq('handoff', ':', field('value', continuation($, $.dot_variant)), end($)),
    motion_cue: ($) => seq('cue', parens($, list($._argument)), optional($.track_offset), end($)),
    motion_target: ($) => seq($.handle, blockTail($, $.track_body)),
    track_body: ($) => block($, $.track),
    track: ($) => seq(choice(seq('play', field('name', $.name)), seq('transition', '.', field('name', $.identifier))),
      repeat(continuation($, $.track_field)), optional(continuation($, $.track_offset)), end($)),
    track_field: ($) => seq(field('name', choice('duration', 'curve', 'phase', 'reduced_motion')), ':',
      field('value', continuation($, $._expression))),
    track_offset: ($) => seq('at', field('value', $._expression)),
    keymap_declaration: ($) => seq('keymap', optional(field('name', $.type_identifier)),
      deprecations($), blockTail($, $.keymap_body)),
    keymap_body: ($) => block($, standalone($, $._shortcut_directive)),

    component_declaration: ($) => declaration($, 'component', field('name', $.type_identifier),
      optional($.type_parameters), $.component_parameters, optional(continuation($, $.wraps_clause)),
      repeat(continuation($, choice($.deprecation, $.max_depth))), blockTail($, $.component_body)),
    max_depth: ($) => seq('@', 'max_depth', parens($, seq(alias(/0|[1-9][0-9]*/, $.number), optional(seq(',', 'remaining', 'as', $._bindable))))),
    component_parameters: ($) => parens($, optional(list(choice($.component_parameter, $.root_parameter)))),
    component_parameter: ($) => seq(choice(
      seq(typedName($, identifierOr($, $._bindable, 'inout')), optional(initializer($))),
      seq('inout', '?', typedName($, $._bindable)),
      seq('inout', typedName($, $._bindable), optional(initializer($, $.state_initializer))),
    ), deprecations($)),
    state_initializer: ($) => seq('state', parens($, $._expression)),
    root_parameter: ($) => seq('...', field('name', 'root'), ':', 'Props', alias($._cap_slices, $.capabilities)),
    // Placement, BoxLayout and LayoutShared use the same exclusions as Layout.
    _cap_slices: ($) => angles($, list(seq($.type_identifier, repeat(seq('-', $.identifier))))),
    capabilities: ($) => angles($, list($.type_identifier)),
    wraps_clause: ($) => seq('wraps', field('controller', $.path)),
    component_body: ($) => block($, $.event_declaration, $.out_declaration, $.state_declaration,
      $.computed_declaration, $.choreography, $._body_item),
    event_declaration: ($) => seq('event', field('name', $._bindable), $.signature, deprecations($), end($)),
    out_declaration: ($) => seq('out', typedName($, $._bindable), deprecations($), valueBody($)),
    _body_item: ($) => choice(
      $.node, $.let_declaration, $.if_node, $.match_node, $.for_node, $.slot, $.provide_statement, $.consume_statement,
    ),
    body: ($) => block($, $._body_item),
    node: ($) => seq(field('tag', alias($._node_path, $.path)), optional(field('handle', $.handle)), optional($.actuals),
      repeat(continuation($, choice(alias($._node_directive, $.directive_attachment), $.part_attachment, $.state_scope))),
      finish($, $.node_body)),
    actuals: ($) => parens($, optional(list(choice($.root_spread, $.named_actual, $._expression,
      alias($._scroll_scope, $.directive_attachment), alias($._flip, $.directive_attachment), alias($._item_group, $.directive_attachment), alias($._wire, $.directive_attachment))))),
    root_spread: ($) => seq('...', 'root', optional(alias($._cap_slices, $.capabilities))),
    // A skin actual can be a path, call or ordered list_expression of skin applications.
    // Keep the ordinary expression tree so conditional entries retain their guards.
    named_actual: ($) => seq(field('name', $._argument_key), binding($, optional($.commit_policy))),
    commit_policy: ($) => seq('using', $.commit_trigger, repeat(seq('|', $.commit_trigger))),
    commit_trigger: () => seq('.', choice('change', 'blur', 'enter')),
    writable: ($) => prec.right(seq(repeat(seq($._symbol, '::')), field('name', $._bindable), repeat(choice($.place_field, $.place_index)))),
    place_field: ($) => seq('.', field('name', continuation($, choice($.identifier, $.tuple_index)))),
    place_index: ($) => brackets($, field('index', $._expression)),
    node_body: ($) => block($, $._body_item, $.on_handler, $.when_block, $.skin_match, $.override_part, $.export_slot, $.export_on,
      $.export_part, $.fill_slot, seq($.state_scope, end($)), $.command_context, standalone($, $._node_head_directive)),
    state_scope: ($) => seq('@', 'state_scope', parens($, field('name', $._symbol))),
    part_attachment: ($) => seq('as', optional('export'), 'part', field('name', $.identifier),
      optional(seq('=', field('forward', continuation($, $.identifier)))), optional($.part_capabilities), deprecations($)),
    part_capabilities: ($) => seq(':', continuation($, seq('Skin', $.capabilities))),
    override_part: ($) => seq('override', 'part', field('name', $.identifier), blockTail($, $.skin_leaf_body)),
    export_part: ($) => seq('export', 'part', forwarding($, $._export_part_item)),
    forward_item: ($) => forward($),
    export_slot: ($) => seq('export', 'slot', choice(end($), forwarding($, $.forward_item))),
    export_on: ($) => seq('export', 'on', forwarding($, $.forward_item)),
    _export_part_item: ($) => seq(field('name', $.identifier),
      optional(seq('=', field('forward', continuation($, $.identifier)))), optional($.part_capabilities), deprecations($)),
    slot: ($) => seq('slot', optional(field('name', $.identifier)), optional($.slot_parameters), deprecations($), finish($, $.body)),
    slot_parameters: ($) => parens($, list($.slot_parameter)),
    slot_parameter: ($) => choice(
      seq(field('name', 'anchor'), ':', 'true'),
      seq(field('name', 'handle'), ':', $.handle),
      seq(field('name', 'part'), ':', field('part', $.identifier)),
      seq(field('name', 'wire'), ':', field('role', $.controller_role)),
      seq(field('name', $._bindable), ':', field('value', $._expression)),
    ),
    fill_slot: ($) => seq('fill', optional(field('name', $.identifier)), optional($.fill_arguments),
      optional(seq('when', field('condition', $._expression_no_record))),
      optional(seq('=>', 'slot', optional(field('forward', $.identifier)), optional($.slot_parameters))), finish($, $.body)),
    fill_arguments: ($) => parens($, choice(list($.local_binding), list($.fill_argument))),
    fill_argument: ($) => seq(field('key', $._bindable), ':', field('name', $._local_bind)),
    command_context: ($) => seq('command_context', blockTail($, $.command_context_body)),
    command_context_body: ($) => block($, $.property, $.context_mask),
    context_mask: ($) => seq('mask', field('name', $.identifier), end($)),

    if_condition: ($) => choice($.if_let, $._expression_no_record),
    if_let: ($) => seq('let', $.pattern, initializer($, $._expression_no_record)),
    if_node: ($) => done(branch($, $.body, $.else_node)),
    else_node: ($) => seq(lines($), 'else', choice($.if_node, continuation($, $.body))),
    match_node: ($) => seq('match', field('value', $._expression_no_record), blockTail($, $.node_arms)),
    node_arms: ($) => block($, $.node_arm),
    node_arm: ($) => seq($.pattern, '=>', blockTail($, $.body), optional(',')),
    for_node: ($) => seq('for', field('item', $._let_pattern), optional(seq(',', field('index', $._let_pattern))),
      'in', field('source', $.for_source), blockTail($, $.body)),
    for_source: ($) => choice(
      seq(field('value', $._expression_no_record), 'key', field('key', $._expression_no_record),
        repeat(continuation($, alias($._bounded_directive, $.directive_attachment)))),
      alias($._virtual_directive, $.directive_attachment),
    ),
    provide_statement: ($) => seq('provide', field('context', $.name), binding($), end($)),
    consume_statement: ($) => seq('consume', optional('inout'), field('context', alias($._consume_name, $.name)), 'as',
      field('name', $._bindable), optional(seq(':', field('type', continuation($, $.type)))), optional(initializer($)), end($)),

    on_handler: ($) => seq('on', field('event', $.identifier), optional($.event_bindings), '=>', continuation($, $._handler_tail)),
    event_bindings: ($) => parens($, list(choice($.event_binding, $.rest_pattern))),
    event_binding: ($) => seq(optional(seq(field('key', $._argument_key), ':')), field('name', $._local_bind)),
    _handler_tail: ($) => choice(done($.handler_body), seq($._operation, end($))),
    handler_body: ($) => block($, $.let_declaration, seq($._operation, end($)), $.if_handler, $.match_handler),
    if_handler: ($) => done(branch($, $.handler_body, $.else_handler)),
    else_handler: ($) => seq(lines($), 'else', choice($.if_handler, continuation($, $.handler_body))),
    match_handler: ($) => seq('match', field('value', $._expression_no_record), blockTail($, $.handler_arms)),
    handler_arms: ($) => block($, $.handler_arm),
    handler_arm: ($) => seq($.pattern, '=>', continuation($, $._handler_tail)),
    _operation: ($) => choice($.set_statement, $.emit_statement),
    set_statement: ($) => seq('set', field('target', $.writable), initializer($)),
    emit_statement: ($) => seq('emit', choice(
      seq(field('target', $.name), $.arguments),
      seq('write_intent', parens($, seq(field('target', $.channel_target), ',', field('value', $._expression)))),
    )),
    channel_target: ($) => seq($.writable, repeat(seq('??', $.writable))),

    pattern: ($) => seq($._case, repeat(seq('|', $._case))),
    _case: ($) => choice($.tuple_pattern, $.variant_pattern, $.local_binding, $._scalar, $.negative_literal),
    tuple_pattern: ($) => parens($, seq($.pattern, ',', list($.pattern))),
    variant_pattern: ($) => seq(
      field('name', choice($.qualified_variant, seq('.', $._member))),
      optional(parens($, optional(list(choice($.pattern, $.named_pattern, $.rest_pattern))))),
    ),
    qualified_variant: ($) => seq(repeat1(seq($._symbol, '::')), $.type_identifier),
    named_pattern: ($) => seq(field('name', $._argument_key), ':', field('pattern', $.pattern)),
    rest_pattern: () => '...',
    negative_literal: ($) => seq('-', choice($.number, $.dimension, $.percentage)),

    ...expressions('', true),
    ...expressions('_no_record', false),
    path_expression: ($) => $.path,
    call_expression: ($) => seq(field('function', $.path), $.arguments),
    dot_variant: ($) => seq('.', field('name', $._member), optional($.arguments)),
    parenthesized_expression: ($) => parens($, $._expression),
    tuple_expression: ($) => parens($, seq($._expression, ',', list($._expression))),
    arguments: ($) => parens($, optional(list($._argument))),
    _argument: ($) => choice($.named_argument, $._expression),
    named_argument: ($) => seq(field('name', $._argument_key), ':', field('value', $._expression)),
    list_expression: ($) => brackets($, optional(list(choice($.spread, $._expression)))),
    record_expression: ($) => softBraces($, optional(list(choice($.spread, $.record_field)))),
    record_field: ($) => seq(field('name', $.identifier), ':', field('value', $._expression)),
    spread: ($) => seq('...', $._expression),
    match_expression: ($) => seq('match', field('value', $._expression_no_record), $.value_arms),
    value_arms: ($) => softBraces($, optional(list($.value_arm))),
    value_arm: ($) => seq($.pattern, '=>', field('value', $._expression)),

    _scalar: ($) => choice($.number, $.dimension, $.percentage, $.color, $._string, $.boolean, $.null),
    boolean: () => choice('true', 'false'),
    null: () => 'null',
    _string: ($) => choice($.string, $.raw_string),
    string: ($) => seq('"', repeat(choice($._string_text, $.escape_sequence)), alias($._string_close, '"')),
    _string_text: () => token.immediate(prec(1, new RegExp(`[^"\\\\\\n${CONTROL}]+`))),
    escape_sequence: () => token.immediate(ESCAPE),
    format_string: ($) => seq(alias($._format_open, 'f"'), repeat(choice(
      $.format_text, $.escape_sequence, alias($._escaped_brace, $.escape_sequence), $.interpolation,
    )), alias($._format_close, '"')),
    interpolation: ($) => seq(alias($._interpolation_open, '{'), $._expression,
      optional($.format_precision), alias($._interpolation_close, '}')),

    token_query: ($) => prec.right(seq(alias($._dollar, '$'), $.token_path)),
    token_path: ($) => seq(repeat(seq(field('namespace', $._bindable), '::')),
      field('schema', $._symbol), repeat($._token_path_key)),
    _token_path_key: ($) => prec.dynamic(1, choice(
      seq('.', field('key', $.identifier)), brackets($, field('key', $._string)),
    )),
    handle: ($) => seq(alias($._amp, '&'), field('name', $._bindable)),
    path: ($) => seq($._symbol, repeat(seq('::', choice($._symbol, $.type_arguments)))),
    _node_path: ($) => seq(identifierOr($, $._symbol, ...COMPONENT_ITEM_HEADS),
      repeat(seq('::', choice($._symbol, $.type_arguments)))),
    name: ($) => seq($._symbol, repeat(seq('::', $._symbol))),
    _consume_name: ($) => seq(identifierOr($, $._symbol, 'inout'), repeat(seq('::', $._symbol))),
    _symbol: ($) => choice($._bindable, $.type_identifier),
    _member: ($) => choice($.identifier, $.type_identifier),
    _bindable: ($) => reserved('bindable', $.identifier),
    _local_bind: ($) => choice($._bindable, $.discard),
    _argument_key: ($) => identifierOr($, $.identifier, ...STRUCTURAL_WORDS),
    identifier: () => /(?:[a-z][a-z0-9]*|_[a-z0-9]+)(?:_[a-z0-9]+)*/,
    type_identifier: () => /[A-Z][A-Za-z0-9]*/,
    discard: () => '_',

    _node_directive: ($) => choice($._node_head_directive, $._flip),
    _item_group: () => seq('@', field('name', 'item_group')),
    // Built-in headless roles and registered ControllerProtocol roles share one path shape.
    controller_role: ($) => seq($._bindable, '::', $.type_identifier, '::', $.type_identifier),
    _wire: ($) => seq('@', field('name', 'wire'), parens($, seq(field('role', $.controller_role), optional(',')))),
    _node_head_directive: ($) => choice($._scroll_scope, $._item_group, $._wire, $._theme,
      directive($, ...NODE_DIRECTIVES.filter((name) => name !== 'flip' && name !== 'scroll_scope' && name !== 'theme'))),
    _theme: ($) => seq('@', field('name', 'theme'), alias($._theme_arguments, $.arguments)),
    _theme_arguments: ($) => parens($, seq(
      choice(
        seq(alias($._theme_apply_argument, $.named_argument), optional(seq(',', alias($._theme_patch_argument, $.named_argument)))),
        seq(alias($._theme_patch_argument, $.named_argument), optional(seq(',', alias($._theme_apply_argument, $.named_argument)))),
      ),
      optional(','),
    )),
    _theme_apply_argument: ($) => seq(field('name', alias('apply', $.identifier)), ':', field('value', $._expression)),
    _theme_patch_argument: ($) => seq(field('name', alias('patch', $.identifier)), ':', field('value', $.theme_patch)),
    theme_patch: ($) => softBraces($, optional(list($.theme_patch_entry))),
    theme_patch_entry: ($) => seq(
      field('target', choice(
        $.token_query,
        alias($._qualified_token_path, $.token_path),
        alias($._relative_token_path, $.token_path),
      )),
      choice(
        field('group', $.theme_patch),
        seq(':', field('value', $._expression)),
      ),
    ),
    _qualified_token_path: ($) => seq(
      repeat1(seq(field('namespace', $._bindable), '::')),
      field('schema', $._symbol),
      repeat($._token_path_key),
    ),
    _relative_token_path: ($) => seq(
      field('key', choice($._argument_key, $._string)),
      repeat($._token_path_key),
    ),
    _scroll_scope: ($) => prec.right(seq('@', field('name', 'scroll_scope'), optional(alias($._empty_arguments, $.arguments)))),
    _empty_arguments: ($) => seq(alias($._paren_open, '('), alias($._paren_close, ')')),
    _flip: ($) => directive($, 'flip'),
    _skin_directive: ($) => directive($, ...SKIN_DIRECTIVES),
    _shortcut_directive: ($) => directive($, 'shortcut'),
    _bounded_directive: ($) => directive($, 'bounded'),
    _story_directive: ($) => directive($, 'story'),
    _virtual_directive: ($) => seq('@', field('name', 'virtual'), parens($, seq(
      field('adapter', $._expression), optional(seq(',', list($.virtual_option))),
    ))),
    virtual_option: ($) => seq(field('name', choice('extent', 'row_extent', 'col_extent', 'capacity', 'overscan',
      'rows', 'cols', 'frozen_rows', 'frozen_cols', 'when')), ':', field('value', $._expression)),
    deprecation: ($) => seq('@', 'deprecated', parens($, list($.deprecated_field))),
    deprecated_field: ($) => seq(field('name', choice('note', 'since', 'replace_with')), ':', field('value', $._string)),

    line_comment: () => token(seq('//', optional(seq(
      new RegExp(`[^/\\r\\n${CONTROL}]`), new RegExp(`[^\\r\\n${CONTROL}]*`),
    )))),
    doc_comment: () => token(seq('///', new RegExp(`[^\\r\\n${CONTROL}]*`))),
  },
});
