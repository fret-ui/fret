//! Resolve legacy source types into the shared ABI type graph.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use fret_loader::*;
use fret_syntax::{
    SyntaxKind as K, SyntaxNode,
    ast::{self, AstNode},
};

use crate::linker::LinkedProgram;
pub(crate) use crate::model::types::{
    EncodedTypes, Substitution, Ty, TypeError, Types, base, builtin, nullable, optional,
};

use super::{key, name};

#[derive(Debug)]
enum Constructor {
    Tuple,
    List,
    Secret,
    Adapter,
    Nominal(usize, u32),
}

/// The portion of a parameter type that can constrain a type argument.
#[derive(Debug)]
pub(super) struct InferencePattern(Rc<Pattern>);

#[derive(Debug)]
enum Pattern {
    Fixed,
    Parameter(String),
    Nullable(Rc<Pattern>),
    Apply(Constructor, Vec<Rc<Pattern>>),
}

impl InferencePattern {
    pub(super) fn new(
        program: &LinkedProgram,
        module: usize,
        node: &ast::TypeExpr,
        parameters: &[String],
        bound: &Substitution,
    ) -> Option<Self> {
        let variables = parameters
            .iter()
            .filter(|key| !bound.contains_key(*key))
            .map(|key| (key.clone(), Rc::new(Pattern::Parameter(key.clone()))))
            .collect::<BTreeMap<_, _>>();
        if variables.is_empty() {
            return None;
        }
        let pattern = Pattern::parse(program, module, node, &variables, 0)?;
        (!matches!(pattern.as_ref(), Pattern::Fixed)).then_some(Self(pattern))
    }

    pub(super) fn infer(&self, types: &Types, value: Ty, bound: &mut Substitution) {
        self.0.infer(types, value, bound);
    }
}

// NonPercentLength shares the binary Length type. Preserve its source-level
// constraint through alias substitution before the ROM representation erases it.
pub(super) fn non_percent_length(
    program: &LinkedProgram,
    module: usize,
    ty: ast::TypeExpr,
) -> bool {
    fn resolve(
        program: &LinkedProgram,
        module: usize,
        ty: ast::TypeExpr,
        subst: &BTreeMap<String, bool>,
        remaining: &mut usize,
    ) -> Option<bool> {
        *remaining = remaining.checked_sub(1)?;
        if let Some(inner) = ty.grouping().and_then(|group| group.inner()) {
            return resolve(program, module, inner, subst, remaining);
        }
        let Some(name) = ty.name().as_ref().map(name) else {
            return Some(false);
        };
        let args = ty.arguments();
        if args.is_none() {
            if let Some(&constraint) = subst.get(&name) {
                return Some(constraint);
            }
            if name == "NonPercentLength" {
                return Some(true);
            }
        }
        let Some(symbol) = program.resolve(module, &name) else {
            return Some(false);
        };
        let Some(alias) = ast::TypeAlias::cast(symbol.node.clone()) else {
            return Some(false);
        };
        let params = alias.type_params();
        let bindings = params
            .iter()
            .flat_map(ast::TypeParams::names)
            .zip(args.iter().flat_map(ast::TypeArgs::types))
            .map(|(param, arg)| {
                Some((
                    param.text().to_owned(),
                    resolve(program, module, arg, subst, remaining)?,
                ))
            })
            .collect::<Option<_>>()?;
        resolve(
            program,
            symbol.module,
            alias.type_expr()?,
            &bindings,
            remaining,
        )
    }

    resolve(program, module, ty, &BTreeMap::new(), &mut 128).unwrap_or(false)
}

impl Pattern {
    fn parse(
        program: &LinkedProgram,
        module: usize,
        node: &ast::TypeExpr,
        variables: &BTreeMap<String, Rc<Self>>,
        depth: usize,
    ) -> Option<Rc<Self>> {
        if depth >= 128 {
            return None;
        }
        let parse =
            |child: ast::TypeExpr| Self::parse(program, module, &child, variables, depth + 1);
        let inner = if let Some(tuple) = node.tuple() {
            Self::apply(
                Constructor::Tuple,
                tuple.elements().map(parse).collect::<Option<_>>()?,
            )
        } else if let Some(group) = node.grouping() {
            parse(group.inner()?)?
        } else {
            let name = node.name().map(|n| name(&n))?;
            let arguments = if let Some(args) = node.arguments() {
                args.types().map(parse).collect::<Option<Vec<_>>>()?
            } else {
                Vec::new()
            };
            if arguments.is_empty() {
                variables
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| Rc::new(Self::Fixed))
            } else if arguments
                .iter()
                .all(|arg| matches!(arg.as_ref(), Self::Fixed))
            {
                Rc::new(Self::Fixed)
            } else {
                let constructor = match name.as_str() {
                    "List" => Constructor::List,
                    "Secret" => Constructor::Secret,
                    "VirtualAdapter" => Constructor::Adapter,
                    _ => {
                        let symbol = program.resolve(module, &name)?;
                        if let Some(alias) = ast::TypeAlias::cast(symbol.node.clone()) {
                            let params = alias.type_params()?;
                            if params.names().count() != arguments.len() {
                                return None;
                            }
                            let variables = params
                                .names()
                                .map(|key| key.text().to_owned())
                                .zip(arguments)
                                .collect();
                            let derived = Self::parse(
                                program,
                                symbol.module,
                                &alias.type_expr()?,
                                &variables,
                                depth + 1,
                            )?;
                            return Some(Self::with_nullability(derived, node.is_nullable()));
                        }
                        Constructor::Nominal(symbol.module, symbol.node.range().start)
                    }
                };
                Self::apply(constructor, arguments)
            }
        };
        Some(Self::with_nullability(inner, node.is_nullable()))
    }

    fn apply(constructor: Constructor, arguments: Vec<Rc<Self>>) -> Rc<Self> {
        if arguments
            .iter()
            .all(|arg| matches!(arg.as_ref(), Self::Fixed))
        {
            Rc::new(Self::Fixed)
        } else {
            Rc::new(Self::Apply(constructor, arguments))
        }
    }

    fn with_nullability(pattern: Rc<Self>, is_nullable: bool) -> Rc<Self> {
        if is_nullable && !matches!(pattern.as_ref(), Self::Fixed | Self::Nullable(_)) {
            Rc::new(Self::Nullable(pattern))
        } else {
            pattern
        }
    }

    fn infer(&self, types: &Types, value: Ty, bound: &mut Substitution) {
        if value == TY_NULL_LITERAL {
            return;
        }
        match self {
            Self::Fixed => {}
            Self::Parameter(key) => {
                bound.entry(key.clone()).or_insert(value);
            }
            Self::Nullable(pattern) => pattern.infer(types, base(value), bound),
            Self::Apply(constructor, args) => match constructor {
                Constructor::Tuple => {
                    if let Some(ty) = types.get(value).filter(|ty| {
                        ty.kind == NominalTypeKind::Tuple && ty.members.len() == args.len()
                    }) {
                        for (pattern, (_, field)) in args.iter().zip(&ty.members) {
                            pattern.infer(types, *field, bound);
                        }
                    }
                }
                Constructor::Nominal(module, offset) => {
                    if let Some(ty) = types.get(value).filter(|ty| {
                        ty.origin == Some((*module, *offset)) && ty.arguments().len() == args.len()
                    }) {
                        for (pattern, &arg) in args.iter().zip(ty.arguments()) {
                            pattern.infer(types, arg, bound);
                        }
                    }
                }
                Constructor::List | Constructor::Adapter => {
                    if let Some(ty) = types.get(value)
                        && (matches!(constructor, Constructor::List)
                            && ty.kind == NominalTypeKind::List
                            || matches!(constructor, Constructor::Adapter) && ty.adapter)
                        && let Some(elem) = types.list_elem(value)
                        && let [pattern] = args.as_slice()
                    {
                        pattern.infer(types, elem, bound);
                    }
                }
                Constructor::Secret => {
                    if let [pattern] = args.as_slice() {
                        let inner = types.secret_inner(value).map_or(value, |inner| {
                            if optional(value) {
                                nullable(inner)
                            } else {
                                inner
                            }
                        });
                        pattern.infer(types, inner, bound);
                    }
                }
            },
        }
    }
}

impl Types {
    pub(crate) fn resolve(
        &mut self,
        program: &LinkedProgram,
        module: usize,
        node: &ast::TypeExpr,
        subst: &Substitution,
    ) -> Result<Ty, TypeError> {
        let ty = if let Some(tuple) = node.tuple() {
            let items = tuple
                .elements()
                .map(|t| self.resolve(program, module, &t, subst))
                .collect::<Result<Vec<_>, _>>()?;
            self.tuple(items)?
        } else if let Some(inner) = node.grouping().and_then(|t| t.inner()) {
            self.resolve(program, module, &inner, subst)?
        } else {
            let name = node.name().map(|n| name(&n)).ok_or(TypeError::Unknown)?;
            let args = node
                .arguments()
                .into_iter()
                .flat_map(|a| a.types().collect::<Vec<_>>())
                .collect::<Vec<_>>();
            if name == "AssetRef" {
                match args.as_slice() {
                    [arg] => match arg.name().map(|n| super::name(&n)).as_deref() {
                        Some("Icon") => TY_ASSET_ICON_ID,
                        Some("Image") => TY_ASSET_IMAGE_ID,
                        Some("Cue") => TY_ASSET_CUE_ID,
                        Some("Font") => TY_ASSET_FONT_ID,
                        Some("Cursor") => TY_ASSET_CURSOR_ID,
                        _ => return Err(TypeError::Unknown),
                    },
                    _ => return Err(TypeError::Unknown),
                }
            } else {
                let args = args
                    .iter()
                    .map(|t| self.resolve(program, module, t, subst))
                    .collect::<Result<Vec<_>, _>>()?;
                self.named(program, module, &name, &args, subst)?
            }
        };
        Ok(if node.is_nullable() { nullable(ty) } else { ty })
    }

    pub(crate) fn named(
        &mut self,
        program: &LinkedProgram,
        module: usize,
        n: &str,
        args: &[Ty],
        subst: &Substitution,
    ) -> Result<Ty, TypeError> {
        match (n, args) {
            ("List", &[ty]) => return self.list(ty),
            ("Secret", &[ty]) => return self.secret(ty),
            ("VirtualAdapter", &[ty]) => return self.virtual_adapter(ty),
            ("TextStyle", []) => return self.text_style(),
            ("VirtualCell", &[ty]) => return self.virtual_cell(ty),
            (_, []) => {
                if let Some(ty) = subst.get(n).copied().or_else(|| builtin(n)) {
                    return Ok(ty);
                }
            }
            _ => {}
        }
        if let Some(symbol) = program.resolve(module, n) {
            self.declaration(program, symbol.module, &symbol.node, args)
        } else if args.is_empty() && schema::PRELUDE_ENUMS.iter().any(|(name, _)| *name == n) {
            self.prelude_enum(n)
        } else if n == "RowKey" && args.is_empty() {
            Ok(TY_U64_ID)
        } else {
            Err(TypeError::Unknown)
        }
    }

    pub(crate) fn declaration(
        &mut self,
        program: &LinkedProgram,
        module: usize,
        node: &SyntaxNode,
        args: &[Ty],
    ) -> Result<Ty, TypeError> {
        let declaration = (module, node.range().start);
        if let Some(ty) = self.declared_type(declaration, args) {
            return Ok(ty);
        }
        let params = ast::child::<ast::TypeParams>(node);
        let names = params
            .as_ref()
            .map(|p| p.names().map(|t| t.text().to_owned()).collect::<Vec<_>>())
            .unwrap_or_default();
        if names.len() != args.len() {
            return Err(TypeError::Unknown);
        }
        // Exact recursive nominals reserve an id before resolving their fields. A
        // changing specialization must still terminate within the source depth budget.
        self.begin_declaration(declaration)?;
        let subst = names.into_iter().zip(args.iter().copied()).collect();
        let result = self.define(program, module, node, &subst, args);
        self.end_declaration(declaration);
        result
    }

    fn define(
        &mut self,
        program: &LinkedProgram,
        module: usize,
        node: &SyntaxNode,
        subst: &Substitution,
        args: &[Ty],
    ) -> Result<Ty, TypeError> {
        let origin = (module, node.range().start);
        if let Some(alias) = ast::TypeAlias::cast(node.clone()) {
            let t = alias.type_expr().ok_or(TypeError::Unknown)?;
            let ty = self.resolve(program, module, &t, subst)?;
            self.cache_alias(origin, args, ty);
            return Ok(ty);
        }
        let kind = match node.kind() {
            K::Struct => NominalTypeKind::Struct,
            K::Enum => NominalTypeKind::Enum,
            _ => return Err(TypeError::Unknown),
        };
        let package = program
            .modules
            .get(module)
            .and_then(|m| program.packages.get(m.package))
            .ok_or(TypeError::Unknown)?;
        let n = ast::child::<ast::Name>(node)
            .map(|n| name(&n))
            .ok_or(TypeError::Unknown)?;
        let ty = self.reserve_nominal(
            origin,
            kind,
            format!("{}::{n}", package.manifest.name),
            args.to_vec(),
        )?;
        let mut members = Vec::new();
        let mut units = BTreeSet::new();
        if let Some(decl) = ast::Struct::cast(node.clone()) {
            for field in decl.fields() {
                let n = field.key().map(|k| key(&k)).ok_or(TypeError::Unknown)?;
                let t = field.type_expr().ok_or(TypeError::Unknown)?;
                members.push((n, self.resolve(program, module, &t, subst)?));
            }
        } else if let Some(decl) = ast::Enum::cast(node.clone()) {
            for (i, case) in decl.cases().enumerate() {
                let n = case.name().map(|n| name(&n)).ok_or(TypeError::Unknown)?;
                let field = if let Some(payload) = case.payload() {
                    self.payload(program, module, &payload, subst)?
                        .ok_or(TypeError::Unknown)?
                } else {
                    units.insert(u16::try_from(i).map_err(|_| TypeError::Capacity)?);
                    // Unit variants still occupy a table slot. Bool is a public
                    // verifier-valid placeholder, distinguished by the unit bit.
                    TY_BOOL_ID
                };
                members.push((n, field));
            }
        }
        self.define_nominal(ty, members, units)?;
        Ok(ty)
    }

    pub(crate) fn payload(
        &mut self,
        program: &LinkedProgram,
        module: usize,
        payload: &ast::PayloadDecl,
        subst: &Substitution,
    ) -> Result<Option<Ty>, TypeError> {
        if let Some(t) = payload.positional() {
            return self.resolve(program, module, &t, subst).map(Some);
        }
        let fields = payload
            .fields()
            .map(|field| {
                let n = field.key().map(|k| key(&k)).ok_or(TypeError::Unknown)?;
                let ty = self.resolve(
                    program,
                    module,
                    &field.type_expr().ok_or(TypeError::Unknown)?,
                    subst,
                )?;
                Ok((n, ty))
            })
            .collect::<Result<Vec<_>, TypeError>>()?;
        if fields.is_empty() {
            Ok(None)
        } else {
            self.anonymous(NominalTypeKind::Struct, fields).map(Some)
        }
    }
}
