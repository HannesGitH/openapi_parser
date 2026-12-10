use std::collections::HashMap;

use super::super::interface::*;

use crate::parse::intermediate::{strip_ref_prefix, AnnotatedObj, Primitive};
use crate::{cpf, parse::intermediate};

#[allow(non_upper_case_globals)]
static empty_str: String = String::new();

pub(super) struct SchemeAdder<'a> {
    class_prefix: &'a str,
    class_suffix: &'a str,
    vars_should_be_final: bool,
    /// Emit map-backed lazy models instead of eager typed models.
    #[allow(dead_code)]
    lazy: bool,
    complete_iast: Option<&'a intermediate::IntermediateFormat<'a>>,
}

impl<'a> SchemeAdder<'a> {
    pub(super) fn new(
        class_prefix: &'a str,
        class_suffix: &'a str,
        vars_should_be_final: bool,
        lazy: bool,
    ) -> Self {
        Self {
            class_prefix,
            class_suffix,
            vars_should_be_final,
            lazy,
            complete_iast: None,
        }
    }

    pub(super) fn set_complete_iast(
        &mut self,
        intermediate: &'a intermediate::IntermediateFormat<'a>,
    ) {
        self.complete_iast = Some(intermediate);
    }

    /// Thin wrapper that asks the shared
    /// [`crate::parse::intermediate::IntermediateFormat::resolve_iast`]
    /// classifier whether the given IAST resolves (after transitively
    /// following `Reference`s) to a raw Dart primitive without
    /// `.toJson()` / `.fromJson()`.
    ///
    /// `Enum` and `Never` are intentionally NOT counted as primitive: the
    /// generator emits a real Dart enum class for the former and
    /// `UnknownBEAMObject` (which implements `BEAMSerde`) for the latter,
    /// both of which are (de)serialized via `.fromJson` / `.toJson()`. The
    /// shared resolver already classifies them as their own
    /// [`ResolvedRef`](crate::parse::intermediate::ResolvedRef) variants.
    fn iast_resolves_to_primitive(&self, iast: &intermediate::IAST<'a>) -> bool {
        match self.complete_iast {
            Some(iformat) => iformat.resolve_iast(iast).is_primitive(),
            None => false,
        }
    }

    pub(super) fn add_schemes(&self, out: &mut Vec<File>) {
        let mut scheme_files = Vec::new();
        for scheme in self.complete_iast.unwrap().schemes.iter() {
            let sanitized_scheme_name = sanitize(scheme.name);
            let mut parsed = self.parse_named_iast(
                format!(
                    "{}{}",
                    sanitized_scheme_name,
                    if scheme.is_inherently_nullable {
                        "NonNull"
                    } else {
                        ""
                    }
                )
                .as_str(),
                &scheme.obj,
                0,
            );

            if scheme.is_inherently_nullable {
                // The nullable wrapper conforms to null or to whatever its
                // non-null inner type conforms to (lazy union discrimination).
                let nullable_check_conform = format!(
                    "\n    static bool checkConform(dynamic json, {{bool deep = true}}) =>\n        json == null || BEAM{n}NonNullModel.checkConform(json, deep: deep);\n\n    {sig} =>\n        json == null ? const [] : BEAM{n}NonNullModel.checkConformityErrors(json, path: path, deep: deep);\n{m}",
                    n = sanitized_scheme_name,
                    sig = CONFORMITY_ERRORS_SIG,
                    m = conforms_member("toJson()", "    ")
                );
                // lol irgendwann sollte man mal auf ne templating engine umsteigen
                cpf!(
                    parsed.content,
                    "
class BEAM{}Model implements BEAMSerde {{

    const BEAM{}Model(this.value);
    final BEAM{}NonNullModel? value;
    factory BEAM{}Model.fromJson(Map<String, dynamic>? json) {{
        if (json == null) {{
            return BEAM{}Model(null);
        }}
        return BEAM{}Model(BEAM{}NonNullModel.fromJson(json));
    }}

    toJson() => value?.toJson();
{}}}
                        ",
                    sanitized_scheme_name,
                    sanitized_scheme_name,
                    sanitized_scheme_name,
                    sanitized_scheme_name,
                    sanitized_scheme_name,
                    sanitized_scheme_name,
                    sanitized_scheme_name,
                    nullable_check_conform,
                );
            }
            let file = File {
                path: std::path::PathBuf::from(format!("{}.dart", sanitized_scheme_name)),
                content: parsed.content,
            };
            scheme_files.push(file);
            scheme_files.extend(parsed.files);
        }
        // add barrel file
        scheme_files.push(File {
            path: std::path::PathBuf::from("schemes.dart"),
            content: {
                let mut content = String::new();
                for file in scheme_files.iter() {
                    content.push_str(&format!("export '{}';\n", file.path.display()));
                }
                content
            },
        });
        // put all scheme files into the scheme directory
        out.extend(scheme_files.into_iter().map(|f| File {
            path: std::path::PathBuf::from(format!("schemes/{}", f.path.display())),
            content: f.content,
        }));
    }

    pub(super) fn class_name(&self, name: &str) -> String {
        format!(
            "{}{}{}",
            self.class_prefix,
            sanitize(name),
            self.class_suffix
        )
    }

    pub(super) fn parse_named_iast(
        &self,
        name: &str,
        iast: &intermediate::IAST,
        depth: usize,
    ) -> ParsedIast {
        match iast {
            intermediate::IAST::Object(annotated_obj) => {
                let doc_str = mk_doc_str(name, annotated_obj, 0);
                let alg_type = &annotated_obj.value;
                use intermediate::AlgType;
                match alg_type {
                    AlgType::Sum(sum) => {
                        let generated = self.generate_sum_type(name, &doc_str, sum, depth);
                        ParsedIast {
                            content: generated.content,
                            files: generated.files,
                            special_case: None,
                            nullable: annotated_obj.nullable,
                            optional: annotated_obj.optional,
                            is_binary: false,
                        }
                    }
                    AlgType::DiscriminatedSum(discrimination) => {
                        let generated = self.generate_discriminated_sum_type(
                            name,
                            &doc_str,
                            discrimination,
                            depth,
                        );
                        ParsedIast {
                            content: generated.content,
                            files: generated.files,
                            special_case: None,
                            nullable: annotated_obj.nullable,
                            optional: annotated_obj.optional,
                            is_binary: false,
                        }
                    }
                    AlgType::Product(product) => {
                        let generated = self.generate_product_type(name, &doc_str, product, depth);
                        ParsedIast {
                            content: generated.content,
                            files: generated.files,
                            special_case: None,
                            nullable: annotated_obj.nullable,
                            optional: annotated_obj.optional,
                            is_binary: false,
                        }
                    }
                }
            }
            intermediate::IAST::Reference(annotated_ref) => {
                let link = annotated_ref.path;
                let trimmed_link = sanitize(strip_ref_prefix(link));
                ParsedIast {
                    // some references are nullable also (this should not be, but leons vibes introduce them nontheless), so we need to add the serde import anyway
                    content: format!(
                        "// ignore_for_file: unused_import\nimport '{}utils/serde.dart';\nexport '{}schemes/{}.dart';\nimport '{}schemes/{}.dart';\n",
                        "../".repeat(depth + 1),
                        "../".repeat(depth + 1),
                        trimmed_link,
                        "../".repeat(depth + 1),
                        trimmed_link,
                    ),
                    files: vec![],
                    special_case: Some(GenerationSpecialCase {
                        type_name: self.class_name(&trimmed_link),
                        reason: GenerationSpecialCaseType::Link(trimmed_link),
                    }),
                    nullable: annotated_ref.nullable,
                    optional: annotated_ref.optional,
                    // is binary: NO
                    is_binary: false,
                }
            }
            intermediate::IAST::Primitive(annotated_obj) => {
                let doc_str = mk_doc_str(name, annotated_obj, 0);
                let mk_type_def = |name: &str, typ: &str, omit_import: bool| {
                    let mut ret = String::new();
                    if !omit_import {
                        ret.push_str(&format!(
                            "// ignore_for_file: unused_import\nimport '../{}utils/serde.dart';\n\n",
                            "../".repeat(depth)
                        ));
                        ret.push_str("import 'dart:typed_data';\n");
                    }
                    let name = self.class_name(name);
                    ret.push_str(&format!("{}typedef {} = {};\n", doc_str, name, typ));
                    ret
                };
                match &annotated_obj.value {
                    intermediate::types::Primitive::Enum(allowed_values) => {
                        let enum_code = self.generate_primitive_sum_type(
                            name,
                            &doc_str,
                            &allowed_values
                                .iter()
                                .map(|v| AllowedValue {
                                    value: v.value.as_str(),
                                    is_string: v.is_string,
                                    description: empty_str.as_str(),
                                })
                                .collect::<Vec<_>>(),
                        );
                        let mut ret = String::new();
                        ret.push_str(&mk_type_def(name, &enum_code.class_name, false));

                        ret.push_str(&enum_code.content);
                        ParsedIast {
                            content: ret,
                            files: vec![],
                            // enums are not considered primitive because e.g. they need to be parsed with .fromJson
                            special_case: None,
                            nullable: annotated_obj.nullable,
                            optional: annotated_obj.optional,
                            is_binary: false,
                        }
                    }
                    intermediate::types::Primitive::List(inner_iast) => {
                        let mut inner_name = &format!("{}_", name);
                        let mut inner = self.parse_named_iast(&inner_name, inner_iast, depth);
                        let mut file_dependencies = Vec::new();

                        for f in inner.files.into_iter() {
                            file_dependencies.push(f);
                        }

                        if let Some(GenerationSpecialCase {
                            type_name: _,
                            reason: GenerationSpecialCaseType::Link(internal_type_name),
                        }) = &inner.special_case
                        {
                            println!("list of link: {}", internal_type_name);
                            inner_name = internal_type_name;
                        }

                        let outer_name = format!("List<{}>", self.class_name(&inner_name));

                        inner
                            .content
                            .push_str(&mk_type_def(name, &outer_name, true));

                        ParsedIast {
                            content: inner.content,
                            files: file_dependencies,
                            special_case: Some(GenerationSpecialCase {
                                reason: GenerationSpecialCaseType::List(
                                    // the type of elements in the list
                                    self.class_name(&inner_name),
                                    // Whether the elements in the list are
                                    // a primitive Dart value (no
                                    // `.toJson` / `.fromJson`). True for
                                    // inline primitives, AND for `$ref`s
                                    // whose target scheme resolves to a
                                    // primitive typedef (`typedef Foo =
                                    // String;` etc). Enums are NOT
                                    // primitive here because the generator
                                    // emits a real Dart enum class with
                                    // `.fromJson` for them. The chain-
                                    // following is handled by the shared
                                    // resolver, so multi-hop refs
                                    // (`Alias -> Id -> string`) behave the
                                    // same as a direct ref.
                                    self.iast_resolves_to_primitive(inner_iast),
                                ),
                                //XXX: use `self.class_name(name)` if we want the left part of the typedef
                                // e.g. BEAM_v2_billing_subscriptions_subscribeMethods_postResponseModel
                                // or user `outer_name` for the right part
                                // e.g. List<BEAMSubscriptionModel>
                                type_name: outer_name,
                            }),
                            nullable: annotated_obj.nullable,
                            optional: annotated_obj.optional,
                            is_binary: false,
                        }
                    }
                    intermediate::types::Primitive::Binary => {
                        let typ = to_dart_prim(&annotated_obj.value);
                        ParsedIast {
                            content: mk_type_def(name, &typ, false),
                            files: vec![],
                            special_case: Some(GenerationSpecialCase {
                                reason: GenerationSpecialCaseType::Primitive,
                                type_name: typ,
                            }),
                            nullable: annotated_obj.nullable,
                            optional: annotated_obj.optional,
                            is_binary: true,
                        }
                    }
                    intermediate::types::Primitive::Never => {
                        let typ = to_dart_prim(&annotated_obj.value);
                        ParsedIast {
                            content: mk_type_def(name, &typ, false),
                            files: vec![],
                            special_case: None,
                            // this is never nullable, as its never (simplifies usage a bit, by not having to set an explicit value)
                            nullable: false,
                            optional: annotated_obj.optional,
                            is_binary: false,
                        }
                    }
                    _ => {
                        let typ = to_dart_prim(&annotated_obj.value);
                        ParsedIast {
                            content: mk_type_def(name, &typ, false),
                            files: vec![],
                            special_case: Some(GenerationSpecialCase {
                                reason: GenerationSpecialCaseType::Primitive,
                                type_name: typ,
                            }),
                            nullable: annotated_obj.nullable,
                            optional: annotated_obj.optional,
                            is_binary: false,
                        }
                    }
                }
            }
        }
    }

    /// Builds the shared members every generated union exposes inside its
    /// sealed-class body:
    ///
    ///   * a short-named **redirecting factory constructor** per variant, so
    ///     callers can build an arm without spelling out its long wrapper
    ///     class name (`Union.code200(value)` / `Union.variant0(value)`), and
    ///   * an exhaustive `T match<T>({...})` dispatcher over the arms.
    ///
    /// Each entry of `variants` is `(short_name, subclass, value_type)`, where
    /// `subclass` is the concrete wrapper subtype identifier (including its
    /// trailing `_`) and `value_type` is the type its `value` field holds.
    fn union_members(class_name: &str, variants: &[(String, String, String)]) -> String {
        let mut s = String::new();
        for (short, subclass, value_type) in variants {
            s.push_str(&format!(
                "\n\tfactory {}.{}({} value) = {};",
                class_name, short, value_type, subclass
            ));
        }
        s.push_str("\n\n\tT match<T>({");
        for (short, _subclass, value_type) in variants {
            s.push_str(&format!(
                "\n\t\trequired T Function({} value) {},",
                value_type, short
            ));
        }
        s.push_str("\n\t}) => switch (this) {");
        for (short, subclass, _value_type) in variants {
            s.push_str(&format!("\n\t\t{} t => {}(t.value),", subclass, short));
        }
        s.push_str("\n\t};");
        s
    }

    /// Human-readable type name for `conformityErrors`' `expected`, matching
    /// what `checkConform` tests against: primitive typedefs resolve to their
    /// Dart primitive (`String`, `int`, `num`, `bool`), maps are `object`,
    /// lists `List`, generated classes their schema name.
    fn expected_name(&self, dart_type: &str) -> String {
        if dart_type.starts_with("Map") {
            return "object".to_string();
        }
        if dart_type.starts_with("List") {
            return "List".to_string();
        }
        let Some(stripped) = dart_type
            .strip_prefix(self.class_prefix)
            .and_then(|t| t.strip_suffix(self.class_suffix))
        else {
            return dart_type.to_string();
        };
        let iast = self.complete_iast.unwrap();
        let mut current = iast.schemes.iter().find(|s| sanitize(s.name) == stripped);
        // Follow `$ref` chains to a primitive typedef (bounded for cycles).
        for _ in 0..32 {
            let Some(scheme) = current else { break };
            match &scheme.obj {
                intermediate::IAST::Primitive(p) => match &p.value {
                    Primitive::Enum(_) | Primitive::Never => break,
                    other => return self.expected_name(&to_dart_prim(other)),
                },
                intermediate::IAST::Reference(r) => current = iast.find_scheme(r.path),
                _ => break,
            }
        }
        stripped.to_string()
    }

    /// Dart statements appending property `prop`'s mismatches (read from the
    /// map `json`) to `errors`. Mirrors [`prop_conforms_expr`] exactly so that
    /// "no errors" coincides with `checkConform`.
    fn prop_conformity_stmts(&self, prop: &Property) -> String {
        let p = child_path_expr(prop.name);
        let core = match &prop.prop_type {
            PropertyType::Normal => format!(
                "if (deep) errors.addAll({}.checkConformityErrors(v, path: {}, deep: deep));",
                prop.typ, p
            ),
            PropertyType::Primitive(PrimitivePropertyType::List {
                inner_type,
                inner_is_primitive,
                inner_expected,
            }) => {
                let pi = format!("{}[$i]'", &p[..p.len() - 1]);
                let elem = if *inner_is_primitive {
                    format!(
                        "if (e is! {}) errors.add(BeamConformErr.mismatch({}, '{}', e));",
                        inner_type,
                        pi,
                        dart_str_escape(inner_expected)
                    )
                } else {
                    format!(
                        "errors.addAll({}.checkConformityErrors(e, path: {}, deep: deep));",
                        inner_type, pi
                    )
                };
                format!(
                    "if (v is! List) {{\n      errors.add(BeamConformErr.mismatch({}, 'List', v));\n    }} else if (deep) {{\n      for (var i = 0; i < v.length; i++) {{\n        final e = v[i];\n        {}\n      }}\n    }}",
                    p, elem
                )
            }
            PropertyType::Primitive(PrimitivePropertyType::Default) => format!(
                "if (v is! {}) errors.add(BeamConformErr.mismatch({}, '{}', v));",
                prop.typ,
                p,
                dart_str_escape(&self.expected_name(&prop.typ))
            ),
        };
        let body = if prop.nullable {
            format!("if (v != null) {{\n    {}\n    }}", core)
        } else {
            core
        };
        format!(
            "    {{\n    final v = json['{}'];\n    {}\n    }}\n",
            prop.name, body
        )
    }

    /// Display name of a non-discriminated union arm for `one of A | B`.
    fn variant_display_name(&self, variant: &SumVariantClass) -> String {
        match &variant.special_case {
            Some(GenerationSpecialCase {
                reason: GenerationSpecialCaseType::Primitive,
                type_name,
            }) => self.expected_name(type_name),
            Some(GenerationSpecialCase {
                reason: GenerationSpecialCaseType::List(..),
                ..
            }) => "List".to_string(),
            Some(GenerationSpecialCase {
                reason: GenerationSpecialCaseType::Link(internal),
                ..
            }) => self.expected_name(&self.class_name(internal)),
            None => variant.short_name.clone(),
        }
    }

    /// The Dart boolean expression deciding whether raw `json` matches a union
    /// variant, shared by the lazy discriminator and the union `checkConform`.
    /// `deep_arg` is "" (top-level discriminator) or ", deep: deep" (nested in
    /// another `checkConform`, so the flag propagates).
    fn variant_conform_test(&self, variant: &SumVariantClass, deep_arg: &str) -> String {
        match &variant.special_case {
            Some(GenerationSpecialCase {
                reason: GenerationSpecialCaseType::Primitive,
                type_name,
            }) => format!("json is {}", type_name),
            Some(GenerationSpecialCase {
                reason: GenerationSpecialCaseType::List(..),
                ..
            }) => "json is List".to_string(),
            Some(GenerationSpecialCase {
                reason: GenerationSpecialCaseType::Link(internal),
                ..
            }) => {
                let vt = self.class_name(internal);
                if self
                    .complete_iast
                    .unwrap()
                    .resolve_ref(internal)
                    .is_primitive()
                {
                    format!("json is {}", vt)
                } else {
                    format!("{}.checkConform(json{})", vt, deep_arg)
                }
            }
            None => format!("{}.checkConform(json{})", variant.class_name, deep_arg),
        }
    }

    fn generate_sum_type(
        &self,
        name: &str,
        doc_str: &str,
        sum: &[intermediate::types::SumVariant],
        depth: usize,
    ) -> GeneratedCode {
        let class_name = self.class_name(name);
        let mut file_dependencies = Vec::new();
        let mut sub_file_dependencies = Vec::new();

        let index_to_name = |idx: &String| format!("{}{}", name, idx);

        let mut variants = Vec::new();

        for (
            index,
            intermediate::types::SumVariant {
                name: union_inner_name,
                typ: iast,
            },
        ) in sum.iter().enumerate()
        {
            let sanitized_inner_name = sanitize(union_inner_name);
            let mut variant_name = index_to_name(&sanitized_inner_name);
            let parsed = self.parse_named_iast(&variant_name, iast, depth + 1);
            if let Some(GenerationSpecialCase {
                type_name: _,
                reason: GenerationSpecialCaseType::Link(internal_type_name),
            }) = &parsed.special_case
            {
                variant_name = index_to_name(&internal_type_name);
            }
            file_dependencies.push(File {
                path: std::path::PathBuf::from(format!("{}/{}.dart", name, sanitized_inner_name)),
                content: parsed.content,
            });
            variants.push(SumVariantClass {
                class_name: self.class_name(&variant_name),
                special_case: parsed.special_case,
                // Prefer the `$ref` schema name; inline arms fall back to
                // `variant{N}`.
                short_name: short_variant_name(union_inner_name, index),
            });
            for f in parsed.files.into_iter() {
                sub_file_dependencies.push(f);
            }
        }

        let mut content = String::new();

        content.push_str(&format!(
            "import '../{}utils/serde.dart';\n",
            "../".repeat(depth)
        ));

        for f in file_dependencies.iter() {
            content.push_str(&format!("import '{}';\n", f.path.display()));
            content.push_str(&format!("export '{}';\n", f.path.display()));
        }

        content.push_str(&format!(
            "\n{}sealed class {} implements BEAMSerde {{\n\t{}{}();",
            doc_str,
            class_name,
            if self.vars_should_be_final {
                "const "
            } else {
                ""
            },
            class_name
        ));
        content.push_str("\n\n\t@Deprecated(\"not deprecated, but usage is highly discouraged, as its not deterministic\")");
        if self.lazy {
            // Under --lazy the variant `fromJson` only wraps (no throw), so
            // discrimination can't rely on catching parse failures. Instead
            // pick the first variant whose `checkConform` accepts `json`.
            content.push_str(&format!(
                "\n\tfactory {}.fromJson(dynamic json) {{",
                class_name
            ));
            for variant in variants.iter() {
                content.push_str(&format!(
                    "\n\t\tif ({}) return {}_.fromJson(json);",
                    self.variant_conform_test(variant, ""),
                    variant.class_name
                ));
            }
            content.push_str(&format!(
                "\n\t\tthrow BEAMUnknownValueError('$json conforms to no {} variant');\n\t}}",
                class_name
            ));
        } else {
            content.push_str(&format!(
                "\n\tfactory {}.fromJson(dynamic json) {{\n\t\tfinal errors = <String,Object>{{}};",
                class_name
            ));
            for variant in variants.iter() {
                content.push_str(&format!(
                    "\n\t\ttry{{\n\t\t\treturn {}_.fromJson(json);\n\t\t}} catch(e) {{errors['{}']=e;}}",
                    variant.class_name, variant.class_name
                ));
            }
            content.push_str(&format!(
                "\n\t\tthrow BEAMUnionParseMultiError(errors);\n\t}}",
            ));
        }

        // Arms are named by their `$ref` schema name where available, falling
        // back to a positional `variant{N}` for inline arms.
        let member_variants: Vec<(String, String, String)> = variants
            .iter()
            .map(|variant| {
                let value_type_name = match &variant.special_case {
                    Some(GenerationSpecialCase {
                        reason: GenerationSpecialCaseType::Link(internal_type_name),
                        ..
                    }) => self.class_name(internal_type_name),
                    _ => variant.class_name.clone(),
                };
                (
                    variant.short_name.clone(),
                    format!("{}_", variant.class_name),
                    value_type_name,
                )
            })
            .collect();
        content.push_str(&Self::union_members(&class_name, &member_variants));

        // Union conformance = any variant conforms; mirrors the lazy
        // discriminator so the two agree. Emitted in every mode so the
        // `conforms` instance check is available on eager unions too.
        content.push_str(
            "\n\n\tstatic bool checkConform(dynamic json, {bool deep = true}) =>\n\t\t",
        );
        if variants.is_empty() {
            content.push_str("false");
        } else {
            let tests: Vec<String> = variants
                .iter()
                .map(|v| self.variant_conform_test(v, ", deep: deep"))
                .collect();
            content.push_str(&tests.join("\n\t\t|| "));
        }
        content.push_str(";\n");
        content.push_str(&union_conformity_errors(&one_of_union(
            variants.iter().map(|v| self.variant_display_name(v)),
        )));
        content.push_str(&conforms_member("toJson()", "\t"));

        content.push_str("\n}\n\n");

        for variant in variants.iter() {
            let not_built = &variant.special_case;
            let value_type_name = match not_built {
                Some(GenerationSpecialCase {
                    type_name: _,
                    reason: GenerationSpecialCaseType::Link(internal_type_name),
                }) => &self.class_name(internal_type_name),
                _ => &variant.class_name,
            };

            content.push_str(&format!(
                "class {}_ extends {} {{\n",
                variant.class_name, class_name
            ));
            content.push_str(&format!(
                "  {}{} value;\n",
                if self.vars_should_be_final {
                    "final "
                } else {
                    ""
                },
                value_type_name
            ));
            content.push_str(&format!(
                "  {}{}_(this.value);\n",
                if self.vars_should_be_final {
                    "const "
                } else {
                    ""
                },
                variant.class_name
            ));
            content.push_str(&format!(
                "\n  @override\n  dynamic toJson() => {};\n",
                match not_built {
                    Some(GenerationSpecialCase {
                        reason: GenerationSpecialCaseType::Primitive,
                        type_name: _,
                    }) => "value".to_string(),
                    Some(GenerationSpecialCase {
                        reason: GenerationSpecialCaseType::List(inner_type, is_primitive),
                        type_name: _,
                    }) =>
                        if *is_primitive {
                            format!("value.map((e) => e as {}).toList()", inner_type)
                        } else {
                            format!("value.map((e) => e.toJson()).toList()")
                        },
                    _ => "value.toJson()".to_string(),
                }
            ));
            content.push_str(&format!(
                "  factory {}_.fromJson(dynamic json) => \n\t\t{}_({});\n",
                variant.class_name,
                variant.class_name,
                match not_built {
                    Some(GenerationSpecialCase {
                        reason: GenerationSpecialCaseType::Primitive,
                        type_name: _,
                    }) => "json".to_string(),
                    Some(GenerationSpecialCase {
                        reason: GenerationSpecialCaseType::List(inner_type, is_primitive),
                        type_name: _,
                    }) =>
                        if *is_primitive {
                            format!("(json as List).map((e) => e as {}).toList()", inner_type)
                        } else {
                            format!(
                                "(json as List).map((e) => {}.fromJson(e)).toList()",
                                inner_type
                            )
                        },
                    _ => format!("{}.fromJson(json)", value_type_name),
                }
            ));
            content.push_str("}\n\n");
        }

        file_dependencies.extend(sub_file_dependencies.into_iter().map(|f| File {
            path: std::path::PathBuf::from(format!("{}/{}", name, f.path.display())),
            content: f.content,
        }));
        GeneratedCode {
            content,
            files: file_dependencies,
        }
    }

    /// Generates the "super" response union for an endpoint that has more
    /// than one status code.
    ///
    /// Unlike [`Self::generate_sum_type`], each arm is keyed by its HTTP
    /// status `code` rather than by the resolved schema name, so two codes
    /// that point at the *same* schema (e.g. `400`, `401`, `403` all using
    /// one error model) produce distinct arms instead of colliding into a
    /// single duplicated class.
    ///
    /// In addition to the (discouraged, non-deterministic) try-each
    /// `fromJson`, it exposes `fromCode(int statusCode, json)` which decodes
    /// the arm matching the status code, or returns `null` for an unknown
    /// code. The per-code response schemas themselves are generated by the
    /// caller and only referenced here via `import_path`.
    ///
    /// `depth` is the same value passed to [`Self::parse_named_iast`] for the
    /// per-code responses, so the `utils/serde.dart` import resolves
    /// identically to the other generated schema files in the directory.
    pub(super) fn generate_response_union(
        &self,
        super_name: &str,
        variants: &[ResponseUnionVariant],
        depth: usize,
    ) -> String {
        let class_name = self.class_name(super_name);
        let final_kw = if self.vars_should_be_final {
            "final "
        } else {
            ""
        };
        let const_kw = if self.vars_should_be_final {
            "const "
        } else {
            ""
        };
        // Per-code wrapper class name. Keying on the status code keeps arms
        // unique even when two codes resolve to the same value type.
        let variant_class =
            |v: &ResponseUnionVariant| self.class_name(&format!("{}_{}", super_name, v.code));

        let mut content = String::new();
        content.push_str(&format!(
            "import '../{}utils/serde.dart';\n",
            "../".repeat(depth)
        ));
        for v in variants {
            content.push_str(&format!("import '{}';\n", v.import_path));
            content.push_str(&format!("export '{}';\n", v.import_path));
        }

        // The union implements `BeamStatusCodeResponse` (itself a
        // `BEAMSerde`) so a handler can recognise status-code-keyed responses
        // via `is BeamStatusCodeResponse` and decode them through `fromCode`.
        content.push_str(&format!(
            "\n/// {}\nsealed class {} implements BeamStatusCodeResponse {{\n\t{}{}();",
            super_name, class_name, const_kw, class_name
        ));

        // Try-each `fromJson`: order-dependent and ambiguous when arms share
        // a shape, hence discouraged in favour of `fromCode`.
        content.push_str("\n\n\t@Deprecated(\"not deprecated, but usage is highly discouraged, as its not deterministic\")");
        content.push_str(&format!(
            "\n\tfactory {}.fromJson(dynamic json) {{\n\t\tfinal errors = <String,Object>{{}};",
            class_name
        ));
        for v in variants {
            let vc = variant_class(v);
            content.push_str(&format!(
                "\n\t\ttry{{\n\t\t\treturn {}_.fromJson(json);\n\t\t}} catch(e) {{errors['{}']=e;}}",
                vc, vc
            ));
        }
        content.push_str("\n\t\tthrow BEAMUnionParseMultiError(errors);\n\t}");

        // Deterministic status-code dispatch, as a switch expression.
        content.push_str(&format!(
            "\n\n\tstatic {}? fromCode(int statusCode, dynamic json) {{\n\t\treturn switch (statusCode) {{",
            class_name
        ));
        // A `default` response (if any) becomes the wildcard arm; otherwise
        // an unknown code yields null.
        let mut default_arm = "null".to_string();
        for v in variants {
            let vc = variant_class(v);
            if v.code == "default" {
                default_arm = format!("{}_.fromJson(json)", vc);
            } else if let Ok(code_num) = v.code.parse::<u16>() {
                content.push_str(&format!("\n\t\t\t{} => {}_.fromJson(json),", code_num, vc));
            }
            // Non-numeric, non-"default" codes (e.g. ranges like "2XX")
            // can't be matched by an int switch; they remain reachable only
            // through `fromJson`.
        }
        content.push_str(&format!("\n\t\t\t_ => {},\n\t\t}};\n\t}}", default_arm));

        // Each arm is named by its status `code` (e.g. `code200`).
        let member_variants: Vec<(String, String, String)> = variants
            .iter()
            .map(|v| {
                (
                    format!("code{}", sanitize(&v.code)),
                    format!("{}_", variant_class(v)),
                    v.value_type.clone(),
                )
            })
            .collect();
        content.push_str(&Self::union_members(&class_name, &member_variants));

        // Conformance = any arm's value type conforms (status codes are not
        // part of the JSON, so this can't tell arms apart — it only answers
        // "is this a valid response body for this endpoint").
        content.push_str(
            "\n\n\tstatic bool checkConform(dynamic json, {bool deep = true}) =>\n\t\t",
        );
        if variants.is_empty() {
            content.push_str("false");
        } else {
            let tests: Vec<String> = variants
                .iter()
                .map(|v| match (&v.list_inner_type, v.is_primitive) {
                    (Some(inner), true) => format!(
                        "(json is List && (!deep || json.every((e) => e is {})))",
                        inner
                    ),
                    (Some(inner), false) => format!(
                        "(json is List && (!deep || json.every((e) => {}.checkConform(e, deep: deep))))",
                        inner
                    ),
                    (None, true) => format!("json is {}", v.value_type),
                    (None, false) => format!("{}.checkConform(json, deep: deep)", v.value_type),
                })
                .collect();
            content.push_str(&tests.join("\n\t\t|| "));
        }
        content.push_str(";\n");
        content.push_str(&union_conformity_errors(&one_of_union(variants.iter().map(
            |v| match &v.list_inner_type {
                Some(_) => "List".to_string(),
                None => self.expected_name(&v.value_type),
            },
        ))));
        content.push_str(&conforms_member("toJson()", "\t"));

        content.push_str("\n}\n\n");

        for v in variants {
            let vc = variant_class(v);
            let to_json = match (&v.list_inner_type, v.is_primitive) {
                (Some(inner), true) => format!("value.map((e) => e as {}).toList()", inner),
                (Some(_), false) => "value.map((e) => e.toJson()).toList()".to_string(),
                (None, true) => "value".to_string(),
                (None, false) => "value.toJson()".to_string(),
            };
            let from_json = match (&v.list_inner_type, v.is_primitive) {
                (Some(inner), true) => {
                    format!("(json as List).map((e) => e as {}).toList()", inner)
                }
                (Some(inner), false) => {
                    format!("(json as List).map((e) => {}.fromJson(e)).toList()", inner)
                }
                (None, true) => "json".to_string(),
                (None, false) => format!("{}.fromJson(json)", v.value_type),
            };
            content.push_str(&format!("class {}_ extends {} {{\n", vc, class_name));
            content.push_str(&format!("  {}{} value;\n", final_kw, v.value_type));
            content.push_str(&format!("  {}{}_(this.value);\n", const_kw, vc));
            content.push_str(&format!(
                "\n  @override\n  dynamic toJson() => {};\n",
                to_json
            ));
            content.push_str(&format!(
                "  factory {}_.fromJson(dynamic json) => \n\t\t{}_({});\n",
                vc, vc, from_json
            ));
            content.push_str("}\n\n");
        }

        content
    }

    /// Generates a discriminated sum type (tagged union).
    /// Similar to `generate_sum_type` but simpler - parses the discriminator key first
    /// and switches on it instead of using try-catch.
    fn generate_discriminated_sum_type(
        &self,
        name: &str,
        doc_str: &str,
        discrimination: &intermediate::types::Discrimination,
        depth: usize,
    ) -> GeneratedCode {
        let class_name = self.class_name(name);
        let file_dependencies = Vec::new();

        // Build variants from discrimination map
        let mut variants: Vec<DiscriminatedVariant> = Vec::new();

        // Several discriminator values may map to the same schema (e.g. a
        // `z.enum([...])` tag on one arm). Emit one wrapper class per
        // referenced schema and collect all values that select it.
        // `arms` keeps every (value, variant index) pair, in mapping order,
        // for the switch expressions.
        let mut arms: Vec<(&str, usize)> = Vec::new();
        for (discriminator_value, annotated_ref) in discrimination.map.iter() {
            let trimmed_link = sanitize(strip_ref_prefix(annotated_ref.path));
            let referenced_type_name = self.class_name(&trimmed_link);
            let variant_index = match variants
                .iter()
                .position(|v| v.referenced_type_name == referenced_type_name)
            {
                Some(i) => i,
                None => {
                    let index = variants.len();
                    variants.push(DiscriminatedVariant {
                        class_name: self.class_name(&format!("{}{}", name, trimmed_link)),
                        referenced_type_name,
                        // Discriminated arms are always `$ref`s, so use the
                        // referenced schema name.
                        short_name: short_variant_name(&trimmed_link, index),
                    });
                    index
                }
            };
            arms.push((discriminator_value, variant_index));
        }

        let mut content = String::new();

        content.push_str(&format!(
            "import '../{}utils/serde.dart';\n",
            "../".repeat(depth)
        ));

        // Import all referenced types
        for variant in variants.iter() {
            let referenced_type_name = &variant.referenced_type_name;
            let trimmed = referenced_type_name
                .strip_prefix(self.class_prefix)
                .unwrap_or(referenced_type_name)
                .strip_suffix(self.class_suffix)
                .unwrap_or(referenced_type_name);
            content.push_str(&format!(
                "import '../{}schemes/{}.dart';\n",
                "../".repeat(depth),
                trimmed
            ));
        }

        // Sealed class definition
        content.push_str(&format!(
            "\n{}sealed class {} implements BEAMSerde {{\n\t{}{}();",
            doc_str,
            class_name,
            if self.vars_should_be_final {
                "const "
            } else {
                ""
            },
            class_name
        ));

        // fromJson factory with switch on discriminator
        content.push_str(&format!(
            "\n\n\tfactory {}.fromJson(Map<String, dynamic> json) {{\n",
            class_name
        ));
        content.push_str(&format!(
            "\t\tfinal discriminator = json['{}'];\n",
            discrimination.key
        ));
        content.push_str("\t\treturn switch(discriminator) {\n");

        for (discriminator_value, variant_index) in arms.iter() {
            let variant = &variants[*variant_index];
            content.push_str(&format!(
                "\t\t\t'{}' => {}_({}.fromJson(json)),\n",
                discriminator_value, variant.class_name, variant.referenced_type_name
            ));
        }

        content.push_str(&format!(
            "\t\t\t_ => throw BEAMUnknownValueError('{}: unknown discriminator value $discriminator'),\n",
            class_name
        ));
        content.push_str("\t\t};\n");
        content.push_str("\t}\n");

        // Each arm is named by its referenced schema.
        let member_variants: Vec<(String, String, String)> = variants
            .iter()
            .map(|variant| {
                (
                    variant.short_name.clone(),
                    format!("{}_", variant.class_name),
                    variant.referenced_type_name.clone(),
                )
            })
            .collect();
        content.push_str(&Self::union_members(&class_name, &member_variants));

        // Conformance = valid discriminator whose referenced type conforms.
        content.push_str("\n\n\tstatic bool checkConform(dynamic json, {bool deep = true}) {\n");
        content.push_str("\t\tif (json is! Map<String, dynamic>) return false;\n");
        content.push_str(&format!(
            "\t\treturn switch(json['{}']) {{\n",
            discrimination.key
        ));
        for (discriminator_value, variant_index) in arms.iter() {
            content.push_str(&format!(
                "\t\t\t'{}' => !deep || {}.checkConform(json, deep: deep),\n",
                discriminator_value, variants[*variant_index].referenced_type_name
            ));
        }
        content.push_str("\t\t\tdynamic _ => false,\n\t\t};\n\t}\n");
        // Errors mirror the tag dispatch: a known tag reports the selected
        // variant's own (path-precise) errors; an unknown tag is one error at
        // the discriminator key.
        let tag_values: Vec<&str> = arms.iter().map(|(value, _)| *value).collect();
        content.push_str(&format!(
            "\n\t{} {{\n\t\tif (json is! Map<String, dynamic>) return [BeamConformErr.mismatch(path, 'object', json)];\n\t\tfinal tag = json['{}'];\n\t\treturn switch(tag) {{\n",
            CONFORMITY_ERRORS_SIG, discrimination.key
        ));
        for (discriminator_value, variant_index) in arms.iter() {
            content.push_str(&format!(
                "\t\t\t'{}' => deep ? {}.checkConformityErrors(json, path: path, deep: deep) : const [],\n",
                discriminator_value, variants[*variant_index].referenced_type_name
            ));
        }
        content.push_str(&format!(
            "\t\t\tdynamic _ => [BeamConformErr.enumMismatch({}, '{}', tag)],\n\t\t}};\n\t}}\n",
            child_path_expr(discrimination.key),
            dart_str_escape(&format!("one of {}", tag_values.join("|")))
        ));
        content.push_str(&conforms_member("toJson()", "\t"));

        content.push_str("\n}\n\n");

        // Generate variant classes
        for variant in variants.iter() {
            content.push_str(&format!(
                "class {}_ extends {} {{\n",
                variant.class_name, class_name
            ));
            content.push_str(&format!(
                "  {}{} value;\n",
                if self.vars_should_be_final {
                    "final "
                } else {
                    ""
                },
                variant.referenced_type_name
            ));
            content.push_str(&format!(
                "  {}{}_({} this.value);\n",
                if self.vars_should_be_final {
                    "const "
                } else {
                    ""
                },
                variant.class_name,
                variant.referenced_type_name
            ));
            content.push_str("\n  @override\n  dynamic toJson() => value.toJson();\n");
            content.push_str("}\n\n");
        }

        GeneratedCode {
            content,
            files: file_dependencies,
        }
    }

    /// this is an enum
    /// return (enum_name, content)
    pub(super) fn generate_primitive_sum_type(
        &self,
        name: &str,
        doc_str: &str,
        allowed_values: &[AllowedValue],
    ) -> EnumCode {
        let class_name = format!("{}{}", self.class_prefix, sanitize(name));
        // (sanitized_value, enum_value, is_string, description)
        let allowed_values_str = allowed_values
            .iter()
            .map(|v| (&v.value, sanitize(v.value), v.is_string, &v.description))
            .collect::<Vec<(_, _, _, _)>>();
        let mut content = String::new();
        content.push_str(&format!(
            "\n{}enum {} implements BEAMSerde {{\n",
            doc_str, class_name
        ));
        for (orig_value, enum_value, _, desc) in allowed_values_str.iter() {
            content.push_str(&format!("\n  /// {}\n", orig_value));
            content.push_str(&format!("  ///{}\n", desc.replace("\n", "\n  ///")));
            content.push_str(&format!("  t_{},\n", enum_value));
        }
        content.push_str(&"\t;\n\n\t@override\n\tdynamic toJson() => switch(this) {\n");
        for (orig_value, enum_value, is_string, _) in allowed_values_str.iter() {
            content.push_str(&format!(
                "\t\tt_{} => {},\n",
                enum_value,
                if *is_string {
                    format!("'{}'", orig_value)
                } else {
                    orig_value.to_string()
                }
            ));
        }
        content.push_str(&format!(
            "\t}};\n\tfactory {}.fromJson(dynamic json) => switch(json) {{\n",
            class_name
        ));
        let allows_unspecified = allowed_values_str
            .iter()
            .any(|(_, enum_value, _, _)| enum_value == "unspecified");
        for (orig_value, enum_value, is_string, _) in allowed_values_str.iter() {
            content.push_str(&format!(
                "\t\t{} => t_{},\n",
                if *is_string {
                    format!("'{}'", orig_value)
                } else {
                    orig_value.to_string()
                },
                enum_value
            ));
        }
        content.push_str(&format!(
            "\t\tdynamic s => {}",
            if allows_unspecified {
                "t_unspecified".to_string()
            } else {
                format!(
                    "throw BEAMUnknownValueError('{}: unknown value $s'),\n",
                    class_name
                )
            }
        ));
        content.push_str("  };\n");
        // Conformance check for union discrimination: does `json` match a
        // known value? `deep` is irrelevant for a leaf enum.
        content.push_str("\n\tstatic bool checkConform(dynamic json, {bool deep = true}) => switch(json) {\n");
        for (orig_value, _, is_string, _) in allowed_values_str.iter() {
            content.push_str(&format!(
                "\t\t{} => true,\n",
                if *is_string {
                    format!("'{}'", orig_value)
                } else {
                    orig_value.to_string()
                }
            ));
        }
        content.push_str(&format!(
            "\t\tdynamic _ => {},\n\t}};\n",
            if allows_unspecified { "true" } else { "false" }
        ));
        let member_values: Vec<&str> = allowed_values_str
            .iter()
            .map(|(orig_value, _, _, _)| orig_value.as_ref())
            .collect();
        content.push_str(&format!(
            "\n\t{} =>\n\t\tcheckConform(json, deep: deep) ? const [] : [BeamConformErr.enumMismatch(path, '{}', json)];\n",
            CONFORMITY_ERRORS_SIG,
            dart_str_escape(&format!("one of {}", member_values.join("|")))
        ));
        content.push_str(&conforms_member("toJson()", "\t"));
        content.push_str("}\n");
        EnumCode {
            class_name,
            content,
        }
    }

    fn generate_product_type(
        &self,
        name: &str,
        doc_str: &str,
        product: &HashMap<&str, intermediate::IAST>,
        depth: usize,
    ) -> GeneratedCode {
        let class_name = self.class_name(name);
        let mut file_dependencies = Vec::new();
        let mut file_sub_dependencies = Vec::new();
        let mut properties: Vec<Property> = Vec::new();

        let mut extra_content = String::new();
        // `Uint8List` (dart:typed_data) is only referenced when the type has
        // at least one binary property.
        let mut needs_typed_data = false;

        let sorted_props = {
            let mut props = product.iter().collect::<Vec<_>>();
            props.sort_by_key(|(p_name, _)| p_name.to_string());
            props
        };
        for (p_name, iast) in sorted_props.iter() {
            let sanitized_p_name = sanitize(p_name);
            if let intermediate::IAST::Primitive(prim) = &iast {
                if matches!(prim.value, intermediate::types::Primitive::Binary) {
                    needs_typed_data = true;
                }
                let (prim_type, prim_data) = match &prim.value {
                    intermediate::types::Primitive::Enum(allowed_values) => {
                        let full_name = format!("{}_{}", name, sanitized_p_name);
                        let enum_code = self.generate_primitive_sum_type(
                            &full_name,
                            doc_str,
                            &allowed_values
                                .iter()
                                .map(|v| AllowedValue {
                                    value: v.value.as_str(),
                                    is_string: v.is_string,
                                    description: empty_str.as_str(),
                                })
                                .collect::<Vec<_>>(),
                        );
                        extra_content.push_str(&enum_code.content);
                        (enum_code.class_name, PropertyType::Normal)
                    }
                    intermediate::types::Primitive::List(inner_iast) => {
                        let mut full_name = &format!("{}_{}", name, sanitized_p_name);
                        let parsed = self.parse_named_iast(&full_name, inner_iast, depth + 1);

                        if let Some(GenerationSpecialCase {
                            type_name: _,
                            reason: GenerationSpecialCaseType::Link(internal_type_name),
                        }) = &parsed.special_case
                        {
                            println!("list of link (product){} {}", internal_type_name, full_name);
                            full_name = internal_type_name;
                        }

                        file_dependencies.push(File {
                            path: std::path::PathBuf::from(format!(
                                "{}/{}.dart",
                                name, sanitized_p_name
                            )),
                            content: parsed.content,
                        });
                        for f in parsed.files.into_iter() {
                            file_sub_dependencies.push(f);
                        }
                        let inner_class_name = self.class_name(&full_name);
                        (
                            format!("{}<{}>", to_dart_prim(&prim.value), inner_class_name),
                            PropertyType::Primitive(PrimitivePropertyType::List {
                                inner_expected: match &**inner_iast {
                                    intermediate::IAST::Primitive(p) => {
                                        self.expected_name(&to_dart_prim(&p.value))
                                    }
                                    _ => self.expected_name(&inner_class_name),
                                },
                                inner_type: inner_class_name,
                                inner_is_primitive: match &**inner_iast {
                                    // enums are not considered primitive in dart because e.g. they need to be parsed with .fromJson
                                    intermediate::IAST::Primitive(AnnotatedObj {
                                        value: Primitive::Enum(_),
                                        ..
                                    }) => false,
                                    // `Never` -> `UnknownBEAMObject`, which
                                    // implements `BEAMSerde`, so its list
                                    // elements are (de)serialized via
                                    // `.fromJson` / `.toJson()` like a class
                                    // rather than cast as raw primitives.
                                    intermediate::IAST::Primitive(AnnotatedObj {
                                        value: Primitive::Never,
                                        ..
                                    }) => false,
                                    intermediate::IAST::Primitive(_) => true,
                                    // A reference may point at a scheme that is
                                    // itself just a primitive typedef (e.g.
                                    // `typedef BEAMCmsObjectIdParamModel = String;`).
                                    // In that case the list elements have no
                                    // `.toJson()` / `.fromJson()` and must be
                                    // treated as primitives.
                                    intermediate::IAST::Reference(_) => {
                                        self.iast_resolves_to_primitive(inner_iast)
                                    }
                                    _ => false,
                                },
                            }),
                        )
                    }
                    intermediate::types::Primitive::Map(inner_iast) => {
                        let full_name = format!("{}_{}", name, sanitized_p_name);
                        let parsed = self.parse_named_iast(&full_name, inner_iast, depth + 1);
                        file_dependencies.push(File {
                            path: std::path::PathBuf::from(format!(
                                "{}/{}.dart",
                                name, sanitized_p_name
                            )),
                            content: parsed.content,
                        });
                        for f in parsed.files.into_iter() {
                            file_sub_dependencies.push(f);
                        }
                        (
                            format!(
                                "{}<String,{}>",
                                to_dart_prim(&prim.value),
                                self.class_name(&full_name)
                            ),
                            PropertyType::Primitive(PrimitivePropertyType::Default),
                        )
                    }
                    // `Never` -> `UnknownBEAMObject`, which implements
                    // `BEAMSerde` (`.fromJson` / `.toJson`). Treat it like a
                    // class property so it is (de)serialized rather than
                    // cast as a raw primitive.
                    intermediate::types::Primitive::Never => {
                        (to_dart_prim(&prim.value), PropertyType::Normal)
                    }
                    _ => (
                        to_dart_prim(&prim.value),
                        PropertyType::Primitive(PrimitivePropertyType::Default),
                    ),
                };
                properties.push(Property {
                    name: p_name,
                    typ: prim_type,
                    nullable: prim.nullable || prim.optional,
                    optional: prim.optional,
                    doc_str: mk_doc_str(p_name, &prim, 1),
                    prop_type: prim_data,
                });
                continue;
            }
            let full_name = format!("{}_{}", name, sanitized_p_name);
            let mut type_name = self.class_name(&full_name);
            let parsed = self.parse_named_iast(&full_name, iast, depth + 1);
            if let Some(GenerationSpecialCase {
                reason: GenerationSpecialCaseType::Link(internal_type_name),
                type_name: _,
            }) = parsed.special_case
            {
                println!("link: {} {}", internal_type_name, type_name);
                //XXX: use `self.class_name(name)` if we want the left part of the typedef
                // e.g. BEAM_v2_billing_subscriptions_subscribeMethods_postResponseModel
                // or user `outer_name` for the right part
                // e.g. List<BEAMSubscriptionModel>
                type_name = self.class_name(internal_type_name.as_str());
            }
            // A reference whose target scheme is a primitive typedef
            // (e.g. `typedef BEAMCmsObjectIdParamModel = String;`) must not
            // have `.toJson()` / `.fromJson()` called on it, because Dart
            // built-in types like `String` don't expose those methods.
            // Detect that case and fall through to the primitive code path.
            let prop_type = if matches!(iast, intermediate::IAST::Reference(_))
                && self.iast_resolves_to_primitive(iast)
            {
                PropertyType::Primitive(PrimitivePropertyType::Default)
            } else {
                PropertyType::Normal
            };
            properties.push(Property {
                name: p_name,
                typ: type_name,
                nullable: parsed.nullable || parsed.optional,
                optional: parsed.optional,
                doc_str: "".to_string(),
                prop_type,
            });
            file_dependencies.push(File {
                path: std::path::PathBuf::from(format!("{}/{}.dart", name, sanitized_p_name)),
                content: parsed.content,
            });
            for f in parsed.files.into_iter() {
                file_sub_dependencies.push(f);
            }
        }

        let mut content = String::new();
        // `UnmodifiableListView` (dart:collection) is only referenced when the
        // type has at least one list property.
        let needs_collection = properties.iter().any(|p| {
            matches!(
                p.prop_type,
                PropertyType::Primitive(PrimitivePropertyType::List { .. })
            )
        });
        if needs_collection {
            content.push_str("import 'dart:collection';\n");
        }
        if needs_typed_data {
            content.push_str("import 'dart:typed_data';\n");
        }
        content.push_str(&format!(
            "import '../{}utils/serde.dart';\n",
            "../".repeat(depth)
        ));
        for f in file_dependencies.iter() {
            content.push_str(&format!("import '{}';\n", f.path.display()));
            content.push_str(&format!("export '{}';\n", f.path.display()));
        }
        content.push_str("\n\n");

        // Static deep conformance check (used for lazy union discrimination
        // and by the `conforms` instance check): does `json` structurally
        // match this type, without throwing? Identical in every mode.
        let mut product_check_conform = String::new();
        product_check_conform
            .push_str("\n  static bool checkConform(dynamic json, {bool deep = true}) {\n");
        product_check_conform.push_str("    if (json is! Map<String, dynamic>) return false;\n");
        if properties.is_empty() {
            product_check_conform.push_str("    return true;\n");
        } else {
            let checks: Vec<String> = properties
                .iter()
                .map(|p| prop_conforms_expr(p, "json"))
                .collect();
            product_check_conform
                .push_str(&format!("    return {};\n", checks.join("\n      && ")));
        }
        product_check_conform.push_str("  }\n");
        product_check_conform.push_str(&format!("\n  {} {{\n", CONFORMITY_ERRORS_SIG));
        product_check_conform.push_str(
            "    if (json is! Map<String, dynamic>) return [BeamConformErr.mismatch(path, 'object', json)];\n",
        );
        if properties.is_empty() {
            product_check_conform.push_str("    return const [];\n");
        } else {
            product_check_conform.push_str("    final errors = <BeamConformErr>[];\n");
            for prop in properties.iter() {
                product_check_conform.push_str(&self.prop_conformity_stmts(prop));
            }
            product_check_conform.push_str("    return errors;\n");
        }
        product_check_conform.push_str("  }\n");

        if self.lazy {
            // Map-backed lazy model: a single backing map is the source of
            // truth. Properties are getters that parse their slice on read,
            // so malformed fields only throw when actually accessed.
            let raw_field = if self.vars_should_be_final {
                "_rawValue"
            } else {
                "rawValue"
            };
            content.push_str(&format!(
                "{}class {} implements BEAMSerde {{\n",
                doc_str, class_name
            ));
            content.push_str(&format!("\n  final Map<String, dynamic> {};\n", raw_field));
            // Zero-work wrap on the decode path; const when --unmodifiable.
            content.push_str(&format!(
                "\n  {}{}.fromJson(this.{});\n",
                if self.vars_should_be_final {
                    "const "
                } else {
                    ""
                },
                class_name,
                raw_field
            ));
            // Typed constructor for building outgoing values; eagerly builds
            // the backing map (hence never const).
            content.push_str(&format!("\n  {}({{\n", class_name));
            for prop in properties.iter() {
                // The getter carries the property docs, but (unlike an eager
                // `this.x` parameter) a plain named parameter doesn't inherit
                // them, so repeat them here for call-site hovers.
                for line in prop.doc_str.lines() {
                    content.push_str(&format!(
                        "    {}\n",
                        line.strip_prefix('\t').unwrap_or(line)
                    ));
                }
                content.push_str(&format!(
                    "    {}{}{} {},\n",
                    if !prop.nullable { "required " } else { "" },
                    prop.typ,
                    if prop.nullable { "?" } else { "" },
                    create_property_name(prop.name)
                ));
            }
            content.push_str(&format!("  }}) : {} = {{\n", raw_field));
            for prop in properties.iter() {
                content.push_str(&format!(
                    "    '{}': {}{},\n",
                    prop.name,
                    if prop.nullable { "?" } else { "" },
                    prop_to_json_expr(prop),
                ));
            }
            content.push_str("  };\n");
            // toJson returns the backing map verbatim (preserves unknown keys).
            content.push_str(&format!(
                "\n  @override\n  Map<String,dynamic> toJson() => {};\n",
                raw_field
            ));
            for prop in properties.iter() {
                content.push_str(&format!(
                    "\n{}  {}{} get {} => {};\n",
                    prop.doc_str,
                    prop.typ,
                    if prop.nullable { "?" } else { "" },
                    create_property_name(prop.name),
                    prop_from_json_expr(prop, raw_field),
                ));
            }
            content.push_str(&product_check_conform);
            content.push_str(&conforms_member(raw_field, "  "));
            content.push_str("}\n");
        } else {
            content.push_str(&format!(
                "{}class {} implements BEAMSerde {{\n",
                doc_str, class_name
            ));
            for prop in properties.iter() {
                content.push_str(&format!(
                    "\n{}  {}{}{} {};\n",
                    prop.doc_str,
                    if self.vars_should_be_final {
                        "final "
                    } else {
                        ""
                    },
                    prop.typ,
                    if prop.nullable { "?" } else { "" },
                    create_property_name(prop.name)
                ));
            }

            // constructor
            content.push_str(&format!(
                "\n\n  {}{}({{\n",
                if self.vars_should_be_final {
                    "const "
                } else {
                    ""
                },
                class_name
            ));
            for prop in properties.iter() {
                content.push_str(&format!(
                    "    {}this.{},\n",
                    if !prop.nullable { "required " } else { "" },
                    create_property_name(prop.name)
                ));
            }
            content.push_str("  });\n");

            //to json
            content.push_str("\n\n  @override\n  Map<String,dynamic> toJson() => {\n");
            for prop in properties.iter() {
                content.push_str(&format!(
                    // Null-aware map element (`'k': ?v`): the entry is omitted
                    // entirely when the value is null, so nullable/optional
                    // properties never serialize as an explicit `null`.
                    "    '{}': {}{},\n",
                    prop.name,
                    if prop.nullable { "?" } else { "" },
                    prop_to_json_expr(prop),
                ));
            }
            content.push_str("  };\n");

            //from json
            content.push_str(&format!(
                "\n  factory {}.fromJson(Map<String,dynamic> json) => {}(\n",
                class_name, class_name
            ));
            for prop in properties.iter() {
                content.push_str(&format!(
                    "    {}: {},\n",
                    create_property_name(prop.name),
                    prop_from_json_expr(prop, "json"),
                ));
            }
            content.push_str("  );\n");
            content.push_str(&product_check_conform);
            content.push_str(&conforms_member("toJson()", "  "));
            content.push_str("}\n");
        }
        content.push_str(&extra_content);
        file_dependencies.extend(file_sub_dependencies.into_iter().map(|f| File {
            path: std::path::PathBuf::from(format!("{}/{}", name, f.path.display())),
            content: f.content,
        }));
        GeneratedCode {
            content,
            files: file_dependencies,
        }
    }
}

fn mk_doc_str<T>(name: &str, annotated_obj: &intermediate::AnnotatedObj<T>, tabs: usize) -> String {
    let mut doc_str = String::new();
    doc_str.push_str(&format!("{}/// {}\n", "\t".repeat(tabs), name));
    if let Some(title) = annotated_obj.title {
        doc_str.push_str(&format!("{}/// TITLE: {}\n", "\t".repeat(tabs), title));
    }
    if let Some(description) = annotated_obj.description {
        doc_str.push_str(&format!(
            "{}/// {}\n",
            "\t".repeat(tabs),
            description.replace("\n", format!("\n{}///", "\t".repeat(tabs)).as_str())
        ));
    }
    if annotated_obj.is_deprecated {
        doc_str.push_str(&format!("{}/// DEPRECATED\n", "\t".repeat(tabs)));
        doc_str.push_str(&format!("{}@deprecated\n", "\t".repeat(tabs)));
    }
    doc_str
}

pub fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect()
}

/// Derives a short, lowerCamelCase name for a union arm's redirecting
/// constructor / `match` callback.
///
/// `$ref` sum-variants carry the referenced schema name in `raw_name` (the
/// preferred, meaningful name, e.g. `Cat` -> `cat`). Inline variants are
/// named by their positional index in the parser; for those (or any name that
/// doesn't start with an ASCII letter and so can't be cleanly camelCased) we
/// fall back to `variant{index}`.
fn short_variant_name(raw_name: &str, index: usize) -> String {
    // Inline (anonymous) variants are named by their positional index.
    if raw_name.parse::<usize>().is_ok() {
        return format!("variant{}", index);
    }
    let sanitized = sanitize(raw_name);
    let mut chars = sanitized.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() => {
            format!("{}{}", first.to_ascii_lowercase(), chars.as_str())
        }
        _ => format!("variant{}", index),
    }
}

/// Returns the English word for `c` if it is an ASCII digit.
fn digit_to_word(c: char) -> Option<&'static str> {
    match c {
        '0' => Some("zero"),
        '1' => Some("one"),
        '2' => Some("two"),
        '3' => Some("three"),
        '4' => Some("four"),
        '5' => Some("five"),
        '6' => Some("six"),
        '7' => Some("seven"),
        '8' => Some("eight"),
        '9' => Some("nine"),
        _ => None,
    }
}

/// Like [`sanitize`], but additionally ensures the result is a valid Dart
/// identifier on its own by replacing a leading ASCII digit with its written
/// variant (e.g. `3` -> `three`, `3d` -> `three_d`, `404Error` ->
/// `four04Error`). Use this whenever the produced string stands alone as a
/// Dart identifier (field, getter, method name); plain [`sanitize`] is fine
/// for fragments that are concatenated with a non-digit prefix.
pub fn sanitize_identifier(name: &str) -> String {
    let sanitized = sanitize(name);
    if let Some(word) = sanitized.chars().next().and_then(digit_to_word) {
        let rest = &sanitized[1..];
        return if rest.is_empty() {
            word.to_string()
        } else {
            format!("{}_{}", word, rest)
        };
    }
    sanitized
}

pub fn create_property_name(name: &str) -> String {
    let sanitized = sanitize_identifier(name);
    if sanitized.starts_with('_') {
        format!("$private{}", sanitized)
    } else {
        sanitized
    }
}

/// The Dart expression that reads property `prop` out of a decoded map that
/// is accessed via the identifier `src` (e.g. `"json"` for the eager
/// `fromJson` factory, or `"rawValue"` / `"_rawValue"` for a lazy getter),
/// applying the same casting/parsing/validation in every mode.
fn prop_from_json_expr(prop: &Property, src: &str) -> String {
    if let PropertyType::Primitive(prim) = &prop.prop_type {
        match prim {
            PrimitivePropertyType::List {
                inner_type,
                inner_is_primitive,
                ..
            } => format!(
                "{} UnmodifiableListView(({}['{}'] as List).map((e) => {}).toList())",
                if prop.nullable {
                    format!("{}['{}'] == null ? null : ", src, prop.name)
                } else {
                    "".to_string()
                },
                src,
                prop.name,
                if *inner_is_primitive {
                    format!("e as {}", inner_type)
                } else {
                    format!("{}.fromJson(e)", inner_type)
                },
            ),
            PrimitivePropertyType::Default => format!(
                "((val){{ if (val is {}{}) return val; throw BEAMWrongTypeError('$val is not of type {} for property {}'); }})({}['{}'])",
                prop.typ,
                if prop.nullable { "?" } else { "" },
                prop.typ,
                prop.name,
                src,
                prop.name,
            ),
        }
    } else {
        format!(
            "{}{}.fromJson({}['{}'])",
            if prop.nullable {
                format!("{}['{}'] == null ? null : ", src, prop.name)
            } else {
                "".to_string()
            },
            prop.typ,
            src,
            prop.name,
        )
    }
}

/// The Dart expression that serializes property `prop` back to its JSON
/// value, reading from the Dart identifier `create_property_name(prop.name)`.
/// Shared by the eager `toJson` and the lazy map-building constructor. The
/// caller adds the `'key':` prefix and the null-aware `?` element marker.
fn prop_to_json_expr(prop: &Property) -> String {
    let ident = create_property_name(prop.name);
    match &prop.prop_type {
        PropertyType::Normal => format!("{}?.toJson()", ident),
        PropertyType::Primitive(PrimitivePropertyType::List {
            inner_is_primitive, ..
        }) => format!(
            "{}?.map((e) => {}).toList()",
            ident,
            if *inner_is_primitive {
                "e"
            } else {
                "e.toJson()"
            },
        ),
        PropertyType::Primitive(PrimitivePropertyType::Default) => ident,
    }
}

/// A Dart boolean expression testing whether property `prop`, read from the
/// map accessed via `src`, structurally conforms to its declared type.
/// Non-primitive properties (objects, enums, unions) and list elements are
/// only checked when the generated `deep` flag is set; a shallow check tests
/// just the primitive fields (and that lists are lists). Used by the lazy union
/// discriminator, which must decide without throwing.
fn prop_conforms_expr(prop: &Property, src: &str) -> String {
    let key = format!("{}['{}']", src, prop.name);
    let core = match &prop.prop_type {
        PropertyType::Normal => format!("!deep || {}.checkConform({}, deep: deep)", prop.typ, key),
        PropertyType::Primitive(PrimitivePropertyType::List {
            inner_type,
            inner_is_primitive,
            ..
        }) => {
            let elem = if *inner_is_primitive {
                format!("e is {}", inner_type)
            } else {
                format!("{}.checkConform(e, deep: deep)", inner_type)
            };
            format!(
                "{} is List && (!deep || ({} as List).every((e) => {}))",
                key, key, elem
            )
        }
        PropertyType::Primitive(PrimitivePropertyType::Default) => {
            format!("{} is {}", key, prop.typ)
        }
    };
    if prop.nullable {
        format!("({} == null || {})", key, core)
    } else {
        format!("({})", core)
    }
}

/// The `BEAMSerde.conforms` override every generated implementer carries:
/// it runs the type's static `checkConform` against `raw`, the same raw JSON
/// value its `toJson()` returns (the backing map for lazy models, `toJson()`
/// otherwise). `indent` prefixes each emitted line.
fn conforms_member(raw: &str, indent: &str) -> String {
    format!(
        "\n{i}@override\n{i}bool conforms({{bool deep = true}}) => checkConform({raw}, deep: deep);\n\n{i}@override\n{i}List<BeamConformErr> conformityErrors({{String path = r'$', bool deep = true}}) =>\n{i}\t\tcheckConformityErrors({raw}, path: path, deep: deep);\n",
        i = indent,
        raw = raw
    )
}

/// Signature of the static, error-collecting twin of `checkConform`. It can't
/// share the instance method's `conformityErrors` name: Dart forbids a static
/// and an instance member with the same name in one class.
const CONFORMITY_ERRORS_SIG: &str =
    "static List<BeamConformErr> checkConformityErrors(dynamic json, {String path = r'$', bool deep = true})";

/// Escape `s` for use inside a single-quoted Dart string literal.
fn dart_str_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('$', "\\$")
}

/// Dart expression for the JSON path of child `segment` under the runtime
/// `path` (e.g. `'${path}.amount'`). Identifier-like keys use dot notation,
/// anything else bracket notation (`$['foo-bar']`).
fn child_path_expr(key: &str) -> String {
    let is_ident = key
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let segment = if is_ident {
        format!(".{}", key)
    } else {
        format!("['{}']", key)
    };
    format!("'${{path}}{}'", dart_str_escape(&segment))
}

/// `one of A | B` over the given display names, deduplicated in order.
fn one_of_union(names: impl IntoIterator<Item = String>) -> String {
    let mut seen: Vec<String> = Vec::new();
    for n in names {
        if !seen.contains(&n) {
            seen.push(n);
        }
    }
    format!("one of {}", seen.join(" | "))
}

/// The union form of `checkConformityErrors`: a union conforms iff some arm
/// does, so on failure it reports a single error at the union's own path
/// (not every arm's errors).
fn union_conformity_errors(expected: &str) -> String {
    format!(
        "\n\t{} =>\n\t\tcheckConform(json, deep: deep) ? const [] : [BeamConformErr.mismatch(path, '{}', json)];\n",
        CONFORMITY_ERRORS_SIG,
        dart_str_escape(expected)
    )
}

fn to_dart_prim(primitive: &intermediate::types::Primitive) -> String {
    use intermediate::types::Primitive;
    match primitive {
        Primitive::String => "String".to_string(),
        Primitive::Number => "num".to_string(),
        Primitive::Integer => "int".to_string(),
        Primitive::Boolean => "bool".to_string(),
        Primitive::Never => "UnknownBEAMObject".to_string(),
        Primitive::List(_) => "List".to_string(),
        Primitive::Map(_) => "Map".to_string(),
        Primitive::Enum(_) => "Enum".to_string(),
        Primitive::Dynamic => "dynamic".to_string(),
        Primitive::Binary => "Uint8List".to_string(),
    }
}

struct Property<'a> {
    name: &'a str,
    typ: String,
    nullable: bool,
    // Retained for the upcoming lazy getter path (absent-vs-null); the eager
    // toJson now folds optional into `nullable` via null-aware elements.
    #[allow(dead_code)]
    optional: bool,
    doc_str: String,
    prop_type: PropertyType,
}

enum PropertyType {
    Normal,
    Primitive(PrimitivePropertyType),
}

enum PrimitivePropertyType {
    List {
        inner_type: String,
        inner_is_primitive: bool,
        /// `conformityErrors`' `expected` for a primitive element (e.g.
        /// `String` for an inline `typedef Foo_items = String;`).
        inner_expected: String,
    },
    Default,
}

/// Result of [`SchemeAdder::parse_named_iast`].
///
/// `content` is the generated Dart source for this node, `files` are the
/// dependent files produced while recursing, `special_case` carries the
/// classification (link / list / primitive) used by callers to decide how
/// to reference this type, and `nullable` / `optional` / `is_binary`
/// propagate the corresponding annotations.
pub(super) struct ParsedIast {
    pub content: String,
    pub files: Vec<File>,
    pub special_case: Option<GenerationSpecialCase>,
    pub nullable: bool,
    pub optional: bool,
    pub is_binary: bool,
}

/// Result of [`SchemeAdder::generate_primitive_sum_type`]: the generated
/// Dart `enum` source together with the name of the enum class so callers
/// can reference it.
pub(super) struct EnumCode {
    pub class_name: String,
    pub content: String,
}

/// A single permitted value of an enum, as consumed by
/// [`SchemeAdder::generate_primitive_sum_type`]. `is_string` controls
/// whether the value is emitted quoted in the generated Dart.
pub(super) struct AllowedValue<'a> {
    pub value: &'a str,
    pub is_string: bool,
    pub description: &'a str,
}

/// One arm of a discriminated union built by
/// [`SchemeAdder::generate_discriminated_sum_type`]: the generated wrapper
/// `class_name` and the `referenced_type_name` it wraps. There is exactly one
/// per referenced schema, even if several discriminator values select it.
struct DiscriminatedVariant {
    class_name: String,
    referenced_type_name: String,
    /// Short, lowerCamelCase arm name derived from the referenced schema,
    /// used for the redirecting constructor and `match` callback.
    short_name: String,
}

/// One arm of a (non-discriminated) union built by
/// [`SchemeAdder::generate_sum_type`]: the generated wrapper `class_name`
/// and its `special_case` classification (link / list / primitive), used
/// to decide how each variant is (de)serialized.
struct SumVariantClass {
    class_name: String,
    special_case: Option<GenerationSpecialCase>,
    /// Short, lowerCamelCase arm name (the `$ref` schema name when available,
    /// else a positional `variant{N}`) used for the redirecting constructor
    /// and `match` callback.
    short_name: String,
}

/// One arm of a response union built by
/// [`SchemeAdder::generate_response_union`]. Each arm corresponds to a
/// single HTTP status `code` and wraps a value of `value_type`, decoded
/// according to `is_primitive` / `list_inner_type` (mirroring the
/// classification carried by the endpoint generator's `ResponseClass`).
/// `import_path` is the sibling per-code schema file the union imports and
/// re-exports.
pub(super) struct ResponseUnionVariant {
    pub code: String,
    pub value_type: String,
    pub is_primitive: bool,
    pub list_inner_type: Option<String>,
    pub import_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GenerationSpecialCase {
    pub reason: GenerationSpecialCaseType,
    pub type_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GenerationSpecialCaseType {
    Primitive,
    //inner type
    Link(String),
    //inner type, is primitive
    List(String, bool),
}
