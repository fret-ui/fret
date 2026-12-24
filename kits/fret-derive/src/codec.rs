use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;
use syn::{
    Data, DeriveInput, Error, Fields, GenericArgument, PathArguments, Result, Type, ext::IdentExt,
};

// Mirror Types::abi_hash. Anonymous records, lists and tuples are interned by shape.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Shape {
    Scalar(u16),
    Optional(Box<Shape>),
    Node(u8, String, Vec<(String, Option<Shape>)>),
}

impl Shape {
    fn hash(&self) -> u64 {
        fn string(out: &mut Vec<u8>, name: &str) {
            out.extend((name.len() as u32).to_le_bytes());
            out.extend(name.as_bytes());
        }
        let mut bytes = Vec::new();
        let mut seen = BTreeMap::new();
        let mut work = vec![self];
        while let Some(mut ty) = work.pop() {
            bytes.push(u8::from(matches!(ty, Self::Optional(_))));
            if let Self::Optional(inner) = ty {
                ty = inner;
            }
            match ty {
                Self::Scalar(id) => bytes.extend(id.to_le_bytes()),
                Self::Node(kind, name, members) => {
                    let next = seen.len() as u32;
                    if let Some(index) = seen.get(ty).copied() {
                        bytes.push(0xff);
                        bytes.extend(u32::to_le_bytes(index));
                        continue;
                    }
                    seen.insert(ty, next);
                    bytes.extend([0xfe, *kind]);
                    string(&mut bytes, name);
                    bytes.extend((members.len() as u32).to_le_bytes());
                    for (field, child) in members {
                        string(&mut bytes, field);
                        bytes.push(u8::from(child.is_none()));
                    }
                    work.extend(
                        members
                            .iter()
                            .rev()
                            .map(|(_, ty)| ty.as_ref().unwrap_or(&Self::Scalar(0))),
                    );
                }
                Self::Optional(_) => unreachable!(),
            }
        }
        let mut hash = [0; 8];
        hash.copy_from_slice(&blake3::hash(&bytes).as_bytes()[..8]);
        u64::from_le_bytes(hash)
    }
}

struct FieldCodec {
    shape: Shape,
    encode: TokenStream,
    decode: TokenStream,
}

fn field(ty: &Type, data: &syn::Path, checks: &mut TokenStream) -> Result<FieldCodec> {
    let unsupported = || Error::new_spanned(ty, "expected a Fret scalar, Option<T> or Vec<T>");
    let Type::Path(path) = ty else {
        return Err(unsupported());
    };
    let segment = path.path.segments.last().ok_or_else(unsupported)?;
    let name = segment.ident.to_string();
    let (id, kind) = match name.as_str() {
        "bool" => (0, quote!(Bool)),
        "i32" | "i64" | "u32" => (1, quote!(I64)),
        "u64" => (2, quote!(U64)),
        "f32" | "f64" => (3, quote!(F64)),
        "Length" => (6, quote!(Length)),
        "Color" => (9, quote!(Color)),
        "String" | "SmolStr" => (11, quote!(Str)),
        "Arc" | "Vec" | "Option" => {
            let PathArguments::AngleBracketed(args) = &segment.arguments else {
                return Err(unsupported());
            };
            let Some(GenericArgument::Type(inner)) = args.args.first() else {
                return Err(unsupported());
            };
            if name == "Arc" {
                if !matches!(inner, Type::Path(t) if t.path.is_ident("str")) {
                    return Err(unsupported());
                }
                (11, quote!(Str))
            } else {
                let FieldCodec {
                    shape,
                    encode,
                    decode,
                } = field(inner, data, checks)?;
                // Containers have structural codecs, not blanket UiValueCodec impls.
                let expected = if name == "Vec" {
                    quote!(::std::vec::Vec<#inner>)
                } else {
                    quote!(::core::option::Option<#inner>)
                };
                checks.extend(quote!(let _: fn(#ty) -> #expected = |value| value;));
                return Ok(if name == "Vec" {
                    FieldCodec {
                        shape: Shape::Node(3, String::new(), vec![(String::new(), Some(shape))]),
                        encode: quote!(#data::UiValue::List(::core::convert::Into::into(::core::iter::Iterator::collect::<::core::option::Option<::std::vec::Vec<_>>>(::core::iter::Iterator::map(::core::iter::IntoIterator::into_iter(value), |value| ::core::option::Option::Some(#encode)))?))),
                        decode: quote!(::core::iter::Iterator::collect::<::core::option::Option<::std::vec::Vec<_>>>(::core::iter::Iterator::map(value.as_list()?.iter(), |value| ::core::option::Option::Some(#decode)))?),
                    }
                } else {
                    if matches!(shape, Shape::Optional(_)) {
                        return Err(unsupported());
                    }
                    FieldCodec {
                        shape: Shape::Optional(Box::new(shape)),
                        encode: quote!(match value { ::core::option::Option::None => #data::UiValue::Null, ::core::option::Option::Some(value) => #encode }),
                        decode: quote!(match value { #data::UiValue::Null => ::core::option::Option::None, value => ::core::option::Option::Some(#decode) }),
                    }
                });
            }
        }
        _ => return Err(unsupported()),
    };
    checks.extend(quote! {
        ::core::assert!(::core::matches!(<#ty as #data::UiValueCodec>::KIND, #data::ValueKind::#kind), "Fret field codec kind mismatch");
    });
    if id == 6 {
        return Ok(FieldCodec {
            shape: Shape::Scalar(id),
            encode: quote!(#data::validate_abi_length(value).then_some(#data::UiValue::Length(value))?),
            decode: quote!({ let value = <#ty as #data::UiValueCodec>::decode(value)?; #data::validate_abi_length(value).then_some(value)? }),
        });
    }
    Ok(FieldCodec {
        shape: Shape::Scalar(id),
        encode: quote!(<#ty as #data::UiValueCodec>::encode(value)?),
        decode: quote!(<#ty as #data::UiValueCodec>::decode(value)?),
    })
}

pub(super) fn expand(input: &DeriveInput) -> Result<TokenStream> {
    let mut package = String::from("blueprint");
    let mut data: syn::Path = syn::parse_quote!(::fret_data);
    let name = &input.ident;
    let mut authored = name.unraw().to_string();
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("ui_codec")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("package") {
                package = meta.value()?.parse::<syn::LitStr>()?.value();
            } else if meta.path.is_ident("name") {
                authored = meta.value()?.parse::<syn::LitStr>()?.value();
            } else if meta.path.is_ident("data_crate") {
                data = meta.value()?.parse()?;
            } else {
                return Err(meta.error("expected package, name or data_crate"));
            }
            Ok(())
        })?;
    }
    if !input.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &input.generics,
            "UiCodec requires a concrete type",
        ));
    }
    let mut checks = TokenStream::new();
    let mut members = Vec::new();
    let mut arms = Vec::new();
    let mut cases = Vec::new();
    let mut payloads = false;
    let is_enum = matches!(input.data, Data::Enum(_));
    let variants: Vec<_> = match &input.data {
        Data::Struct(s) => vec![(None, &s.fields)],
        Data::Enum(e) => e
            .variants
            .iter()
            .map(|v| (Some(&v.ident), &v.fields))
            .collect(),
        _ => {
            return Err(Error::new_spanned(
                name,
                "UiCodec requires a struct or enum",
            ));
        }
    };
    for (tag, (variant, fields)) in variants.into_iter().enumerate() {
        let tag = tag as u64;
        let constructor = variant.map_or_else(|| quote!(Self), |case| quote!(Self::#case));
        let named = matches!(fields, Fields::Named(_));
        let count = fields.len();
        let single = !named && count == 1 && is_enum;
        let mut shapes = Vec::new();
        let mut patterns = Vec::new();
        let mut values = Vec::new();
        let mut decoders = Vec::new();
        for (i, f) in fields.iter().enumerate() {
            let FieldCodec {
                shape,
                encode,
                decode,
            } = field(&f.ty, &data, &mut checks)?;
            let var = format_ident!("field_{i}");
            let key = f.ident.as_ref().map(|ident| quote!(#ident:));
            shapes.push((
                f.ident
                    .as_ref()
                    .map_or_else(|| i.to_string(), |n| n.unraw().to_string()),
                Some(shape),
            ));
            patterns.push(quote!(#key #var));
            values.push(quote!({ let value = #var; #encode }));
            let source = if single {
                quote!(payload)
            } else {
                quote!(&items[#i])
            };
            decoders.push(quote!(#key { let value = #source; #decode }));
        }
        let wrap = |parts: &[TokenStream]| match fields {
            Fields::Unit => quote!(#constructor),
            Fields::Named(_) => quote!(#constructor { #(#parts),* }),
            Fields::Unnamed(_) => quote!(#constructor ( #(#parts),* )),
        };
        let pattern = wrap(&patterns);
        let result = wrap(&decoders);
        let encode = if single {
            values[0].clone()
        } else {
            quote!(#data::UiValue::List(::core::convert::Into::into([#(#values),*])))
        };
        let decode = if single {
            result.clone()
        } else {
            quote!({let items = payload.as_list()?; if items.len()!=#count {return ::core::option::Option::None;} #result})
        };
        if let Some(v) = variant {
            let label = v.unraw().to_string();
            if matches!(fields, Fields::Unit) {
                members.push((label, None));
                arms.push(quote!(#pattern => #data::UiValue::U64(#tag)));
                cases.push(quote!((#tag,::core::option::Option::None) => #result));
            } else {
                payloads = true;
                members.push((
                    label,
                    if single {
                        shapes.remove(0).1
                    } else {
                        Some(Shape::Node(u8::from(!named), String::new(), shapes))
                    },
                ));
                arms.push(quote!(#pattern => #data::UiValue::List(::core::convert::Into::into([#data::UiValue::U64(#tag),#encode]))));
                cases.push(quote!((#tag,::core::option::Option::Some(payload)) => #decode));
            }
        } else {
            members = shapes;
            arms.push(quote!(#pattern => #encode));
            cases.push(decode);
        }
    }
    let hash = Shape::Node(
        if is_enum { 2 } else { 0 },
        format!("{package}::{authored}"),
        members,
    )
    .hash();
    let kind = if is_enum && !payloads {
        quote!(U64)
    } else {
        quote!(List)
    };
    let decode = if is_enum {
        quote!({
            let pair = match payload {
                #data::UiValue::U64(tag) => (*tag,::core::option::Option::None::<&#data::UiValue>),
                #data::UiValue::List(list) => {
                    let [#data::UiValue::U64(tag),value] = list.as_ref() else {return ::core::option::Option::None};
                    (*tag,::core::option::Option::Some(value))
                }
                _ => return ::core::option::Option::None,
            };
            match pair { #(#cases,)* _ => return ::core::option::Option::None }
        })
    } else {
        cases.remove(0)
    };
    Ok(quote! {
        const _: () = { #checks };
        impl #name { pub const TYPE_LAYOUT_HASH: u64 = #hash; }
        impl #data::UiCodecLayout for #name {
            const TYPE_LAYOUT_HASH: u64 = #hash;
            fn borrow_owned_scalar<'a>(value: #data::UiValue) -> ::core::option::Option<<Self as #data::UiValueCodec>::Borrowed<'a>> where Self: #data::UiValueCodec {
                <Self as #data::UiValueCodec>::decode(&value)
            }
        }
        impl #data::UiValueCodec for #name {
            const KIND: #data::ValueKind = #data::ValueKind::#kind;
            type Borrowed<'a> = Self;
            fn encode(self) -> ::core::option::Option<#data::UiValue> {
                ::core::option::Option::Some(match self { #(#arms),* })
            }
            fn decode(payload: &#data::UiValue) -> ::core::option::Option<Self> {
                ::core::option::Option::Some(#decode)
            }
            fn borrow(value: &#data::UiValue) -> ::core::option::Option<Self> {
                <Self as #data::UiValueCodec>::decode(value)
            }
        }
    })
}
