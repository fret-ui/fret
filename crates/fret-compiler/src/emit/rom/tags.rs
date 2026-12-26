//! Project parser kinds onto the frozen v1 ROM and loop/choreography identity formats.

use fret_loader::RomRecordTag;
use fret_syntax::SyntaxKind as K;

pub(super) fn record_tag(kind: K) -> Option<RomRecordTag> {
    match kind {
        K::TypeParams => Some(RomRecordTag::TypeParams),
        K::TypeArgs => Some(RomRecordTag::TypeArgs),
        K::ConstDecl => Some(RomRecordTag::ConstDecl),
        K::ContextDecl => Some(RomRecordTag::ContextDecl),
        K::PureBlock => Some(RomRecordTag::PureBlock),
        K::Extern => Some(RomRecordTag::Extern),
        K::State => Some(RomRecordTag::State),
        K::Computed => Some(RomRecordTag::Computed),
        K::Let => Some(RomRecordTag::Let),
        K::PureAlias => Some(RomRecordTag::PureAlias),
        K::LetPattern => Some(RomRecordTag::LetPattern),
        K::LocalBind => Some(RomRecordTag::LocalBind),
        K::PayloadDecl => Some(RomRecordTag::PayloadDecl),
        K::PayloadField => Some(RomRecordTag::PayloadField),
        K::Skin => Some(RomRecordTag::Skin),
        K::SkinParam => Some(RomRecordTag::SkinParam),
        K::SkinBody => Some(RomRecordTag::SkinBody),
        K::SkinSpread => Some(RomRecordTag::SkinSpread),
        K::SkinLeafBody => Some(RomRecordTag::SkinLeafBody),
        K::PartSkin => Some(RomRecordTag::PartSkin),
        K::Property => Some(RomRecordTag::Property),
        K::ModPartBody => Some(RomRecordTag::ModPartBody),
        K::WhenBlock => Some(RomRecordTag::WhenBlock),
        K::Keyframes => Some(RomRecordTag::Keyframes),
        K::Frame => Some(RomRecordTag::Frame),
        K::Choreo => Some(RomRecordTag::Choreo),
        K::Edge => Some(RomRecordTag::Edge),
        K::EdgeStates => Some(RomRecordTag::EdgeStates),
        K::EdgeState => Some(RomRecordTag::EdgeState),
        K::Handoff => Some(RomRecordTag::Handoff),
        K::MotionCue => Some(RomRecordTag::MotionCue),
        K::MotionTarget => Some(RomRecordTag::MotionTarget),
        K::Track => Some(RomRecordTag::Track),
        K::TrackField => Some(RomRecordTag::TrackField),
        K::TrackOffset => Some(RomRecordTag::TrackOffset),
        K::Keymap => Some(RomRecordTag::Keymap),
        K::Component => Some(RomRecordTag::Component),
        K::CompParams => Some(RomRecordTag::CompParams),
        K::Param => Some(RomRecordTag::Param),
        K::WrapsClause => Some(RomRecordTag::WrapsClause),
        K::ComponentBody => Some(RomRecordTag::ComponentBody),
        K::Event => Some(RomRecordTag::Event),
        K::Out => Some(RomRecordTag::Out),
        K::Node => Some(RomRecordTag::Node),
        K::Actuals => Some(RomRecordTag::Actuals),
        K::Actual => Some(RomRecordTag::Actual),
        K::RootSpread => Some(RomRecordTag::RootSpread),
        K::Binding => Some(RomRecordTag::Binding),
        K::Policy => Some(RomRecordTag::Policy),
        K::Writable => Some(RomRecordTag::Writable),
        K::PlaceField => Some(RomRecordTag::PlaceField),
        K::PlaceIndex => Some(RomRecordTag::PlaceIndex),
        K::ChannelTarget => Some(RomRecordTag::ChannelTarget),
        K::PartSpec => Some(RomRecordTag::PartSpec),
        K::NodeBody => Some(RomRecordTag::NodeBody),
        K::OverridePart => Some(RomRecordTag::OverridePart),
        K::ExportPart => Some(RomRecordTag::ExportPart),
        K::FillSlot => Some(RomRecordTag::FillSlot),
        K::FillArg => Some(RomRecordTag::FillArg),
        K::CommandContext => Some(RomRecordTag::CommandContext),
        K::ContextEntry => Some(RomRecordTag::ContextEntry),
        K::ContextMask => Some(RomRecordTag::ContextMask),
        K::Slot | K::SlotDelegation => Some(RomRecordTag::Slot),
        K::SlotArgs => Some(RomRecordTag::SlotArgs),
        K::SlotHeadArg => Some(RomRecordTag::SlotHeadArg),
        K::Body => Some(RomRecordTag::Body),
        K::IfCond => Some(RomRecordTag::IfCond),
        K::IfLet => Some(RomRecordTag::IfLet),
        K::IfNode => Some(RomRecordTag::IfNode),
        K::ElseNode => Some(RomRecordTag::ElseNode),
        K::MatchNode => Some(RomRecordTag::MatchNode),
        K::NodeArm => Some(RomRecordTag::NodeArm),
        K::ForNode => Some(RomRecordTag::ForNode),
        K::ForSource => Some(RomRecordTag::ForSource),
        K::VirtualOpt => Some(RomRecordTag::VirtualOpt),
        K::Provide => Some(RomRecordTag::Provide),
        K::Consume => Some(RomRecordTag::Consume),
        K::On | K::ExportOn => Some(RomRecordTag::On),
        K::EventKey => Some(RomRecordTag::EventKey),
        K::BindField => Some(RomRecordTag::BindField),
        K::Handler => Some(RomRecordTag::Handler),
        K::IfHandler => Some(RomRecordTag::IfHandler),
        K::ElseHandler => Some(RomRecordTag::ElseHandler),
        K::MatchHandler => Some(RomRecordTag::MatchHandler),
        K::HandlerArm => Some(RomRecordTag::HandlerArm),
        K::SetOp => Some(RomRecordTag::SetOp),
        K::EmitOp => Some(RomRecordTag::EmitOp),
        K::Pattern => Some(RomRecordTag::Pattern),
        K::Case => Some(RomRecordTag::Case),
        K::TuplePattern => Some(RomRecordTag::TuplePattern),
        K::DotCase => Some(RomRecordTag::DotCase),
        K::VariantName => Some(RomRecordTag::VariantName),
        K::PatArg => Some(RomRecordTag::PatArg),
        K::Directive => Some(RomRecordTag::Directive),
        K::DirectiveAttachment => Some(RomRecordTag::DirectiveAttachment),
        K::DirectivePayload => Some(RomRecordTag::DirectivePayload),
        K::Arg => Some(RomRecordTag::Arg),
        K::Bom
        | K::Whitespace
        | K::Newline
        | K::BareCr
        | K::LineComment
        | K::DocComment
        | K::BlockComment
        | K::Ident
        | K::NumCandidate
        | K::Color
        | K::String
        | K::Raw
        | K::FmtOpen
        | K::FmtText
        | K::FmtEscape
        | K::InterpOpen
        | K::FmtColon
        | K::FmtPrecision
        | K::InterpClose
        | K::FmtClose
        | K::LParen
        | K::RParen
        | K::LBracket
        | K::RBracket
        | K::LBrace
        | K::RBrace
        | K::Comma
        | K::Semicolon
        | K::Dot
        | K::DotDot
        | K::ColonColon
        | K::At
        | K::Amp
        | K::Dollar
        | K::Ellipsis
        | K::BindForward
        | K::Bind
        | K::Arrow
        | K::ThinArrow
        | K::Colon
        | K::ColonEq
        | K::Eq
        | K::Question
        | K::QuestionDot
        | K::Coalesce
        | K::Or
        | K::Pipe
        | K::And
        | K::Bang
        | K::EqEq
        | K::NotEq
        | K::Lt
        | K::Le
        | K::Gt
        | K::Ge
        | K::GtGt
        | K::GtGtEq
        | K::Plus
        | K::Minus
        | K::Star
        | K::Slash
        | K::Percent
        | K::Missing
        | K::ErrorToken
        | K::Eof
        | K::Module
        | K::FretHeader
        | K::TokenTree
        | K::TokenTreeGroup
        | K::FormatTree
        | K::Fragment
        | K::ErrorNode
        | K::PackageVisibility
        | K::Import
        | K::Reexport
        | K::ImportList
        | K::ImportItem
        | K::Enum
        | K::EnumCase
        | K::Struct
        | K::Field
        | K::TypeAlias
        | K::TypeExpr
        | K::TupleType
        | K::ParenType
        | K::Turbofish
        | K::FnDecl
        | K::FnParams
        | K::FnParam
        | K::Tokens
        | K::TokenField
        | K::TokenGroup
        | K::TokenKey
        | K::Theme
        | K::ThemeField
        | K::ThemeGroup
        | K::Action
        | K::BusDecl
        | K::ModOverride
        | K::ModBody
        | K::ModPart
        | K::Ref
        | K::DeclSuffix
        | K::MaxDepth
        | K::DeprecatedField
        | K::Query
        | K::TokenPath
        | K::SurfaceKey
        | K::Name
        | K::FmtString
        | K::Interpolation
        | K::BinaryExpr
        | K::PrefixExpr
        | K::PostfixField
        | K::PostfixIndex
        | K::CallExpr
        | K::ListExpr
        | K::ListSpread
        | K::RecordExpr
        | K::RecordField
        | K::RecordSpread
        | K::MatchExpr
        | K::ValueArm
        | K::TernaryExpr
        | K::ParenExpr
        | K::TupleExpr
        | K::LiteralExpr
        | K::NameExpr
        | K::DotEnum
        | K::Selector
        | K::SelectorName
        | K::ClassSelector
        | K::StateSelector
        | K::PartTail
        | K::Attribute
        | K::PredFn
        | K::FlatSelector
        | K::ExportPartGroup
        | K::ExportOnGroup => None,
    }
}

// Only non-trivia tokens enter the hash. The numbers below are the original v1
// token IDs hashed alongside their exact UTF-8 byte lengths and spellings.
pub(super) fn hash_token_tag(kind: K) -> Option<u16> {
    let tag = frozen_token_tag(kind);
    (tag != u16::MAX).then_some(tag)
}

// u16::MAX is reserved for nodes. Both consumers reject this sentinel.
pub(crate) const fn frozen_token_tag(kind: K) -> u16 {
    match kind {
        K::Bom => 0,
        K::Whitespace => 1,
        K::Newline => 2,
        K::BareCr => 3,
        K::LineComment => 4,
        K::DocComment => 5,
        K::BlockComment => 6,
        K::Ident => 7,
        K::NumCandidate => 8,
        K::Color => 9,
        K::String => 10,
        K::Raw => 11,
        K::FmtOpen => 12,
        K::FmtText => 13,
        K::FmtEscape => 14,
        K::InterpOpen => 15,
        K::FmtColon => 16,
        K::FmtPrecision => 17,
        K::InterpClose => 18,
        K::FmtClose => 19,
        K::LParen => 20,
        K::RParen => 21,
        K::LBracket => 22,
        K::RBracket => 23,
        K::LBrace => 24,
        K::RBrace => 25,
        K::Comma => 26,
        K::Semicolon => 27,
        K::Dot => 28,
        K::DotDot => 29,
        K::ColonColon => 30,
        K::At => 31,
        K::Amp => 32,
        K::Dollar => 33,
        K::Ellipsis => 34,
        K::BindForward => 35,
        K::Bind => 36,
        K::Arrow => 37,
        K::ThinArrow => 38,
        K::Colon => 39,
        K::ColonEq => 40,
        K::Eq => 41,
        K::Question => 42,
        K::QuestionDot => 43,
        K::Coalesce => 44,
        K::Or => 45,
        K::Pipe => 46,
        K::And => 47,
        K::Bang => 48,
        K::EqEq => 49,
        K::NotEq => 50,
        K::Lt => 51,
        K::Le => 52,
        K::Gt => 53,
        K::Ge => 54,
        K::GtGt => 55,
        K::GtGtEq => 56,
        K::Plus => 57,
        K::Minus => 58,
        K::Star => 59,
        K::Slash => 60,
        K::Percent => 61,
        K::Missing => 62,
        K::ErrorToken => 63,
        K::Eof => 64,
        _ => u16::MAX,
    }
}
