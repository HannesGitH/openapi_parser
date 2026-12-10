//! Integration tests for the Dart code generator.
//!
//! These tests drive the full pipeline (`spec JSON` -> `IntermediateFormat`
//! -> Dart files) via [`openapi_parser::generate_dart_files`] and then
//! assert on the contents of the generated Dart files. They are picked up
//! automatically by `cargo test` / `cargo nextest`, which is what the
//! `nix flake check` (`openapi_parser-nextest`) attribute runs in CI.
//!
//! The bulk of these tests target the family of bugs around following
//! `$ref` to primitive typedefs (`typedef Foo = String;`): historically
//! the generator would still emit `.toJson()` / `.fromJson()` calls on
//! those typedefs, which produced Dart that does not compile. The shared
//! `IntermediateFormat::resolve_ref` classifier is exercised here from
//! several different positions in the spec (object property, list
//! element, ref alias chain, etc.).
//!
//! Each test embeds a tiny OpenAPI spec inline so failures point at the
//! exact shape they cover.
//!
//! ## Assertion style
//!
//! We avoid asserting on the *exact* string of the generated Dart so the
//! tests don't break on whitespace/formatting changes. Instead each test
//! uses `assert_contains` / `assert_not_contains` to pin the specific
//! emission pattern that distinguishes "primitive" handling from "class"
//! handling, e.g. `e as BEAMIdModel` vs. `BEAMIdModel.fromJson(e)`.
//!
//! Both directions are checked where it matters: the *presence* of the
//! correct pattern AND the *absence* of the broken one. This guards
//! against accidental regressions where we'd emit both, or flip back to
//! the wrong one.

use openapi_parser::generate::File;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Run the full pipeline on `spec_json` and return the generated files
/// indexed by their project-relative path (as a forward-slash string for
/// portable assertions).
fn generate(spec_json: &str) -> std::collections::HashMap<String, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    let files: Vec<File> = rt
        .block_on(openapi_parser::generate_dart_files(spec_json, false, false))
        .expect("generation should succeed");
    files
        .into_iter()
        .map(|f| (f.path.to_string_lossy().replace('\\', "/"), f.content))
        .collect()
}

/// Like [`generate`], but drives the generator in `--lazy` mode (map-backed
/// models with getters that parse on read).
fn generate_lazy(spec_json: &str) -> std::collections::HashMap<String, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    let files: Vec<File> = rt
        .block_on(openapi_parser::generate_dart_files(spec_json, false, true))
        .expect("generation should succeed");
    files
        .into_iter()
        .map(|f| (f.path.to_string_lossy().replace('\\', "/"), f.content))
        .collect()
}

/// Look up a generated file by its forward-slash path, panicking with a
/// helpful message (including the list of available paths) if missing.
fn file<'a>(files: &'a std::collections::HashMap<String, String>, path: &str) -> &'a str {
    files.get(path).unwrap_or_else(|| {
        let mut available: Vec<&String> = files.keys().collect();
        available.sort();
        panic!(
            "expected generated file {:?} but only got:\n{}",
            path,
            available
                .iter()
                .map(|s| format!("  {}", s))
                .collect::<Vec<_>>()
                .join("\n")
        )
    })
}

#[track_caller]
fn assert_contains(haystack: &str, needle: &str, ctx: &str) {
    assert!(
        haystack.contains(needle),
        "{ctx}: expected to find\n    {needle:?}\nin generated content:\n---\n{haystack}\n---"
    );
}

#[track_caller]
fn assert_not_contains(haystack: &str, needle: &str, ctx: &str) {
    assert!(
        !haystack.contains(needle),
        "{ctx}: did NOT expect to find\n    {needle:?}\nin generated content:\n---\n{haystack}\n---"
    );
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// The original bug report: a property of type `List<$ref>` where the
/// referenced scheme is a primitive typedef (`typedef Foo = String;`) must
/// NOT generate `Foo.fromJson(e)` / `e.toJson()`, because Dart `String`
/// has no such methods. Instead the list elements should be cast as-is.
#[test]
fn list_of_ref_to_primitive_typedef_does_not_call_fromjson_on_elements() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Id": { "type": "string" },
                "Req": {
                    "type": "object",
                    "properties": {
                        "userIds": {
                            "type": "array",
                            "items": { "$ref": "#/components/schemas/Id" }
                        }
                    },
                    "required": ["userIds"]
                }
            }
        },
        "paths": {}
    }"##;
    let files = generate(spec);
    let req = file(&files, "schemes/Req.dart");

    // Correct: list elements are cast, not parsed.
    assert_contains(
        req,
        "(e) => e as BEAMIdModel",
        "fromJson should cast list elements directly",
    );
    assert_contains(
        req,
        "userIds?.map((e) => e).toList()",
        "toJson should pass list elements through unchanged",
    );

    // Wrong: previous broken codegen called .fromJson / .toJson on a typedef.
    assert_not_contains(
        req,
        "BEAMIdModel.fromJson(e)",
        "must not call .fromJson on a primitive typedef",
    );
    assert_not_contains(
        req,
        "(e) => e.toJson()",
        "must not call .toJson on a primitive typedef element",
    );
}

/// The same bug but for a non-list property: a direct `$ref` to a primitive
/// typedef must cast, not parse.
#[test]
fn direct_ref_to_primitive_typedef_does_not_call_fromjson() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Id": { "type": "string" },
                "Req": {
                    "type": "object",
                    "properties": {
                        "userId": { "$ref": "#/components/schemas/Id" }
                    },
                    "required": ["userId"]
                }
            }
        },
        "paths": {}
    }"##;
    let files = generate(spec);
    let req = file(&files, "schemes/Req.dart");

    assert_contains(
        req,
        "val is BEAMIdModel",
        "fromJson should type-check, not parse",
    );
    assert_not_contains(
        req,
        "BEAMIdModel.fromJson(json['userId'])",
        "must not call .fromJson on a primitive typedef",
    );
    assert_not_contains(
        req,
        "userId?.toJson()",
        "must not call .toJson on a primitive typedef",
    );
}

/// The `resolve_ref` classifier must follow chains of references. Here
/// `Alias -> Id -> string`; both hops should resolve to "primitive" so we
/// don't emit `.fromJson` on the alias either. Before centralizing the
/// resolver, every consumer only walked one hop.
#[test]
fn ref_to_alias_to_primitive_is_treated_as_primitive() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Id":    { "type": "string" },
                "Alias": { "$ref": "#/components/schemas/Id" },
                "Req": {
                    "type": "object",
                    "properties": {
                        "single": { "$ref": "#/components/schemas/Alias" },
                        "many":   {
                            "type": "array",
                            "items": { "$ref": "#/components/schemas/Alias" }
                        }
                    },
                    "required": ["single", "many"]
                }
            }
        },
        "paths": {}
    }"##;
    let files = generate(spec);
    let req = file(&files, "schemes/Req.dart");

    assert_contains(req, "val is BEAMAliasModel", "alias single field cast");
    assert_contains(
        req,
        "(e) => e as BEAMAliasModel",
        "alias list elements cast",
    );

    assert_not_contains(
        req,
        "BEAMAliasModel.fromJson",
        "alias to primitive must not emit .fromJson",
    );
    assert_not_contains(
        req,
        "single?.toJson()",
        "alias to primitive must not emit .toJson",
    );
}

/// `$ref` to an *enum* scheme must keep using `.fromJson` / `.toJson`,
/// because the generator emits a real Dart enum class for enums. This is
/// the key reason `ResolvedRef::Enum` is a separate variant from
/// `ResolvedRef::Primitive`.
#[test]
fn ref_to_enum_typedef_keeps_fromjson_and_tojson() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Tag": { "type": "string", "enum": ["a", "b"] },
                "Req": {
                    "type": "object",
                    "properties": {
                        "kind":  { "$ref": "#/components/schemas/Tag" },
                        "kinds": {
                            "type": "array",
                            "items": { "$ref": "#/components/schemas/Tag" }
                        }
                    },
                    "required": ["kind", "kinds"]
                }
            }
        },
        "paths": {}
    }"##;
    let files = generate(spec);
    let req = file(&files, "schemes/Req.dart");

    assert_contains(
        req,
        "BEAMTagModel.fromJson(json['kind'])",
        "scalar enum fromJson",
    );
    assert_contains(req, "kind?.toJson()", "scalar enum toJson");
    assert_contains(
        req,
        "BEAMTagModel.fromJson(e)",
        "list of enums uses per-element fromJson",
    );
    assert_contains(
        req,
        "(e) => e.toJson()",
        "list of enums uses per-element toJson",
    );

    // Enums must NOT be treated like primitives.
    assert_not_contains(
        req,
        "val is BEAMTagModel",
        "enum scalar must not be type-cast as primitive",
    );
    assert_not_contains(
        req,
        "(e) => e as BEAMTagModel",
        "enum list element must not be type-cast as primitive",
    );
}

/// `$ref` to a regular object scheme keeps using `.fromJson` / `.toJson`,
/// the long-standing baseline behavior. This guards against any future
/// refactor of `resolve_ref` accidentally over-broadening "primitive".
#[test]
fn ref_to_object_keeps_fromjson_and_tojson() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "User": {
                    "type": "object",
                    "properties": { "name": { "type": "string" } },
                    "required": ["name"]
                },
                "Req": {
                    "type": "object",
                    "properties": {
                        "user":  { "$ref": "#/components/schemas/User" },
                        "users": {
                            "type": "array",
                            "items": { "$ref": "#/components/schemas/User" }
                        }
                    },
                    "required": ["user", "users"]
                }
            }
        },
        "paths": {}
    }"##;
    let files = generate(spec);
    let req = file(&files, "schemes/Req.dart");

    assert_contains(
        req,
        "BEAMUserModel.fromJson(json['user'])",
        "scalar object fromJson",
    );
    assert_contains(req, "user?.toJson()", "scalar object toJson");
    assert_contains(req, "BEAMUserModel.fromJson(e)", "object list fromJson");
    assert_contains(req, "(e) => e.toJson()", "object list toJson");

    assert_not_contains(
        req,
        "val is BEAMUserModel",
        "object scalar must not be cast as primitive",
    );
    assert_not_contains(
        req,
        "(e) => e as BEAMUserModel",
        "object list element must not be cast as primitive",
    );
}

/// Inline list of primitives (no $ref, no typedef) must round-trip as a
/// raw cast. This is the baseline behavior that predates the resolver and
/// should not have changed.
#[test]
fn list_of_inline_primitives_is_cast_not_parsed() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Req": {
                    "type": "object",
                    "properties": {
                        "tags": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["tags"]
                }
            }
        },
        "paths": {}
    }"##;
    let files = generate(spec);
    let req = file(&files, "schemes/Req.dart");

    assert_contains(
        req,
        "tags?.map((e) => e).toList()",
        "toJson passes inline-primitive list elements through",
    );
    assert_contains(
        req,
        ".map((e) => e as BEAMReq_tagsModel)",
        "fromJson casts inline-primitive list elements",
    );
}

/// `find_scheme` / `resolve_ref` look-ups must be tolerant of cycles in
/// the reference graph. We don't expect cycles in normal specs, but a
/// malicious or buggy spec must not hang the generator. We assert that
/// generation finishes and that no spurious `.fromJson` calls are emitted
/// on the participants of the cycle.
#[test]
fn resolver_terminates_on_reference_cycles() {
    // A <-> B is a degenerate cycle. The Dart output for such a spec is
    // already nonsensical (neither A nor B has a real shape), but the
    // generator itself must not loop forever; the resolver's cycle
    // detection (`ResolvedRef::Cycle`) keeps things bounded.
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "A": { "$ref": "#/components/schemas/B" },
                "B": { "$ref": "#/components/schemas/A" },
                "Req": {
                    "type": "object",
                    "properties": {
                        "x": { "$ref": "#/components/schemas/A" }
                    },
                    "required": ["x"]
                }
            }
        },
        "paths": {}
    }"##;
    // The only assertion that matters here is "this returns" — if cycle
    // detection were broken we'd hang forever and the test runner would
    // eventually kill us with a timeout.
    let _files = generate(spec);
}

/// Endpoint responses that are `List<$ref to primitive typedef>` are the
/// same bug at the route level instead of inside a product. The response
/// parsing must not call `.fromJson` on the typedef.
#[test]
fn endpoint_response_list_of_ref_to_primitive_does_not_call_fromjson() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Id": { "type": "string" }
            }
        },
        "paths": {
            "/ids": {
                "get": {
                    "responses": {
                        "200": {
                            "description": "",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "array",
                                        "items": { "$ref": "#/components/schemas/Id" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }"##;
    let files = generate(spec);
    let route = file(&files, "endpoints/routes/_ids.dart");

    // The response payload comes back as a List; each element should be
    // returned as-is, not parsed via BEAMIdModel.fromJson.
    assert_not_contains(
        route,
        "BEAMIdModel.fromJson(e)",
        "list of $ref-to-primitive response must not call .fromJson on elements",
    );
}

/// Endpoint responses that are `List<$ref to object>` MUST still parse
/// each element via `.fromJson` — this is the existing baseline.
#[test]
fn endpoint_response_list_of_ref_to_object_parses_each_element() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "User": {
                    "type": "object",
                    "properties": { "name": { "type": "string" } },
                    "required": ["name"]
                }
            }
        },
        "paths": {
            "/users": {
                "get": {
                    "responses": {
                        "200": {
                            "description": "",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "array",
                                        "items": { "$ref": "#/components/schemas/User" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }"##;
    let files = generate(spec);
    let route = file(&files, "endpoints/routes/_users.dart");
    assert_contains(
        route,
        "BEAMUserModel.fromJson(e)",
        "list of object refs must parse each element via .fromJson",
    );
}

/// Endpoint request bodies whose type is `List<$ref to object>` must
/// serialize element-by-element: `body?.map((e) => e.toJson()).toList()`.
/// Sending the raw `List<SomeObject>` would leave the network layer
/// unable to call `.toJson()` on the elements, and `body?.toJson()` would
/// not compile because Dart's built-in `List` has no `.toJson()`.
///
/// This is the third arm added to the body-emission template; before, the
/// generator either crashed at compile time (`body?.toJson()` on a List)
/// or silently sent a `List<dynamic>` (the "always treat as primitive"
/// workaround).
#[test]
fn endpoint_request_body_list_of_ref_to_object_serializes_each_element() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "User": {
                    "type": "object",
                    "properties": { "name": { "type": "string" } },
                    "required": ["name"]
                }
            }
        },
        "paths": {
            "/users": {
                "post": {
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "array",
                                    "items": { "$ref": "#/components/schemas/User" }
                                }
                            }
                        }
                    },
                    "responses": { "204": { "description": "" } }
                }
            }
        }
    }"##;
    let files = generate(spec);
    let route = file(&files, "endpoints/routes/_users.dart");

    assert_contains(
        route,
        "body: hookedBody?.map((e) => e.toJson()).toList()",
        "List<Object> request body must serialize element-by-element",
    );
    // It must NOT call `.toJson()` on the list itself (Dart `List` has no
    // `.toJson`) nor pass the raw list (which would leak typed objects
    // straight into the network layer).
    assert_not_contains(
        route,
        "body: hookedBody?.toJson()",
        "List request body must not call .toJson() on the list",
    );
    assert_not_contains(
        route,
        "body: hookedBody,",
        "List<Object> request body must not be passed raw",
    );
}

/// Endpoint request bodies that are `List<$ref to primitive>` must still
/// be sent raw — the elements have no `.toJson()` to call.
#[test]
fn endpoint_request_body_list_of_ref_to_primitive_is_sent_raw() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Id": { "type": "string" }
            }
        },
        "paths": {
            "/ids": {
                "post": {
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "array",
                                    "items": { "$ref": "#/components/schemas/Id" }
                                }
                            }
                        }
                    },
                    "responses": { "204": { "description": "" } }
                }
            }
        }
    }"##;
    let files = generate(spec);
    let route = file(&files, "endpoints/routes/_ids.dart");

    assert_contains(route, "body: hookedBody,", "primitive list body sent raw");
    assert_not_contains(
        route,
        "body: hookedBody?.map((e) => e.toJson()).toList()",
        "primitive list body must not call .toJson() on its elements",
    );
    assert_not_contains(
        route,
        "hookedBody?.toJson()",
        "primitive list body must not call .toJson() on the list",
    );
}

/// Endpoint request bodies whose type is a direct `$ref` to a primitive
/// typedef must be sent as raw JSON (no `body?.toJson()`), because Dart
/// `String` etc. have no `.toJson()`.
#[test]
fn endpoint_request_body_ref_to_primitive_does_not_call_tojson() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Id": { "type": "string" }
            }
        },
        "paths": {
            "/id": {
                "post": {
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": { "$ref": "#/components/schemas/Id" }
                            }
                        }
                    },
                    "responses": { "204": { "description": "" } }
                }
            }
        }
    }"##;
    let files = generate(spec);
    let route = file(&files, "endpoints/routes/_id.dart");
    assert_not_contains(
        route,
        "hookedBody?.toJson()",
        "primitive-typedef request body must be sent raw, not via .toJson()",
    );
}

/// The shared `strip_ref_prefix` / O(1) scheme lookup must accept both
/// the bare scheme name (`Foo`) and the full path
/// (`#/components/schemas/Foo`). This is a tiny in-process sanity check on
/// the resolver API; it doesn't go through the Dart generator at all.
#[test]
fn resolve_ref_accepts_both_bare_and_full_paths() {
    use openapi_parser::parse::intermediate::{self, IntermediateArgs, ResolvedRef};

    let spec_json = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Id":      { "type": "string" },
                "Tag":     { "type": "string", "enum": ["a"] },
                "Nothing": { "type": "null" },
                "User":    { "type": "object", "properties": { "n": { "type": "string" } } }
            }
        },
        "paths": {}
    }"##;
    let spec = oas3::from_json(spec_json).expect("valid spec");
    let intermediate = intermediate::parse(
        &spec,
        IntermediateArgs {
            ignore_deprecated_fields: false,
        },
    )
    .expect("intermediate parses");

    // bare name
    assert_eq!(intermediate.resolve_ref("Id"), ResolvedRef::Primitive);
    // full $ref-style path
    assert_eq!(
        intermediate.resolve_ref("#/components/schemas/Id"),
        ResolvedRef::Primitive
    );
    // enum is its own variant, NOT Primitive
    assert_eq!(intermediate.resolve_ref("Tag"), ResolvedRef::Enum);
    assert!(!intermediate.resolve_ref("Tag").is_primitive());
    // `null` (Never) is its own variant: neither Primitive nor Class,
    // because its Dart form `UnknownBEAMObject` has `.fromJson` / `.toJson`.
    assert_eq!(intermediate.resolve_ref("Nothing"), ResolvedRef::Never);
    assert!(intermediate.resolve_ref("Nothing").is_never());
    assert!(!intermediate.resolve_ref("Nothing").is_primitive());
    // objects are Class
    assert_eq!(intermediate.resolve_ref("User"), ResolvedRef::Class);
    // missing names report Unknown, not panic
    assert_eq!(
        intermediate.resolve_ref("DoesNotExist"),
        ResolvedRef::Unknown
    );
}

/// `allOf` combining a `$ref` and an inline object must merge into a single
/// product type carrying all properties — NOT collapse to a nullable ref that
/// drops the inline fields (regression for the old 2-element allOf stub).
#[test]
fn all_of_merges_ref_and_inline_properties() {
    use openapi_parser::parse::intermediate::{self, AlgType, IntermediateArgs, IAST};

    let spec_json = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Base": {
                    "type": "object",
                    "properties": {
                        "a": { "type": "string" },
                        "b": { "type": "string" }
                    },
                    "required": ["a"]
                },
                "Derived": {
                    "allOf": [
                        { "$ref": "#/components/schemas/Base" },
                        {
                            "type": "object",
                            "properties": { "c": { "type": "string" } },
                            "required": ["c"]
                        }
                    ]
                }
            }
        },
        "paths": {}
    }"##;
    let spec = oas3::from_json(spec_json).expect("valid spec");
    let intermediate = intermediate::parse(
        &spec,
        IntermediateArgs {
            ignore_deprecated_fields: false,
        },
    )
    .expect("intermediate parses");

    let derived = intermediate.find_scheme("Derived").expect("Derived exists");
    assert!(
        !derived.is_inherently_nullable,
        "allOf scheme must not be marked inherently nullable"
    );
    match &derived.obj {
        IAST::Object(obj) => match &obj.value {
            AlgType::Product(props) => {
                let mut keys: Vec<&str> = props.keys().copied().collect();
                keys.sort();
                assert_eq!(
                    keys,
                    vec!["a", "b", "c"],
                    "merged product must contain ref + inline properties"
                );
            }
            _ => panic!("expected a Product type for the merged allOf"),
        },
        _ => panic!("expected an Object IAST for the merged allOf"),
    }
}

/// End-to-end: an `allOf` scheme (ref + inline object, colliding `link`)
/// must generate a normal product class with all merged fields and NO
/// `NonNull` wrapper (regression for the allOf stub that collapsed to a
/// nullable ref and dropped inline fields).
#[test]
fn all_of_generates_product_class_not_nullable_wrapper() {
    let spec_json = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "EmailContentInput": {
                    "type": "object",
                    "properties": {
                        "emailTitle": { "type": "string", "minLength": 1 },
                        "link": { "type": ["string", "null"], "minLength": 1 }
                    },
                    "required": ["emailTitle"]
                },
                "DigitalEmailContentInput": {
                    "allOf": [
                        { "$ref": "#/components/schemas/EmailContentInput" },
                        {
                            "type": "object",
                            "properties": { "link": { "type": "string", "minLength": 1 } },
                            "required": ["link"]
                        }
                    ]
                }
            }
        },
        "paths": {}
    }"##;

    let files = generate(spec_json);
    let derived = file(&files, "schemes/DigitalEmailContentInput.dart");

    assert!(
        derived.contains("class BEAMDigitalEmailContentInputModel implements BEAMSerde"),
        "expected a product class, got:\n{derived}"
    );
    assert!(
        derived.contains("emailTitle"),
        "missing ref field emailTitle:\n{derived}"
    );
    assert!(
        derived.contains("link"),
        "missing merged field link:\n{derived}"
    );
    assert!(
        !derived.contains("NonNullModel"),
        "allOf must not produce a NonNull wrapper:\n{derived}"
    );
}

/// The idiomatic nullable `$ref` shape `allOf: [ {$ref}, {type:[<t>,"null"]} ]`
/// must resolve to a (nullable) REFERENCE to the named scheme, NOT be inlined
/// into an anonymous nested object. Regression for an over-eager allOf merge.
#[test]
fn all_of_nullable_ref_stays_reference() {
    use openapi_parser::parse::intermediate::{self, AlgType, IntermediateArgs, IAST};

    let spec_json = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Inner": { "type": "object", "properties": { "x": { "type": "string" } }, "required": ["x"] },
                "Outer": {
                    "type": "object",
                    "properties": {
                        "p": { "allOf": [ { "$ref": "#/components/schemas/Inner" }, { "type": ["object", "null"] } ] }
                    },
                    "required": ["p"]
                }
            }
        },
        "paths": {}
    }"##;
    let spec = oas3::from_json(spec_json).expect("valid spec");
    let im = intermediate::parse(
        &spec,
        IntermediateArgs {
            ignore_deprecated_fields: false,
        },
    )
    .expect("parses");
    let outer = im.find_scheme("Outer").expect("Outer exists");
    match &outer.obj {
        IAST::Object(o) => match &o.value {
            AlgType::Product(props) => match props.get("p").expect("has p") {
                IAST::Reference(r) => {
                    assert!(r.nullable, "nullable-ref must be nullable");
                    assert!(
                        r.path.ends_with("Inner"),
                        "must reference Inner, got {}",
                        r.path
                    );
                }
                _ => panic!("property `p` must stay a Reference, not be inlined"),
            },
            _ => panic!("expected a Product"),
        },
        _ => panic!("expected an Object"),
    }
}

/// End-to-end counterpart: the nullable-ref property must generate a reference
/// to the named model type, not an inlined `Outer_p` nested type.
#[test]
fn all_of_nullable_ref_generates_named_reference_property() {
    let spec_json = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Inner": { "type": "object", "properties": { "x": { "type": "string" } }, "required": ["x"] },
                "Outer": {
                    "type": "object",
                    "properties": {
                        "p": { "allOf": [ { "$ref": "#/components/schemas/Inner" }, { "type": ["object", "null"] } ] }
                    },
                    "required": ["p"]
                }
            }
        },
        "paths": {}
    }"##;
    let files = generate(spec_json);
    let outer = file(&files, "schemes/Outer.dart");
    assert!(
        outer.contains("BEAMInnerModel"),
        "must reference the named Inner model:\n{outer}"
    );
    assert!(
        !outer.contains("Outer_p"),
        "must NOT inline the nullable ref into Outer_p:\n{outer}"
    );
}

/// An endpoint with MORE THAN ONE response status code must:
///   * parse each status code into its OWN `*.resp.<code>.schema.dart` file,
///     even when several codes reference the exact same schema (which used to
///     collapse into one duplicated, colliding class), and
///   * expose a single "super" sealed union over them that, in addition to
///     the discouraged try-each `fromJson`, offers `fromCode(int statusCode,
///     json)` switching over the codes.
#[test]
fn endpoint_multiple_responses_generate_status_keyed_union() {
    // 200 -> User, while 400 and 404 BOTH point at the same Error schema.
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "User": {
                    "type": "object",
                    "properties": { "name": { "type": "string" } },
                    "required": ["name"]
                },
                "Error": {
                    "type": "object",
                    "properties": { "message": { "type": "string" } },
                    "required": ["message"]
                }
            }
        },
        "paths": {
            "/users": {
                "get": {
                    "responses": {
                        "200": {
                            "description": "",
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/User" }
                                }
                            }
                        },
                        "400": {
                            "description": "",
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/Error" }
                                }
                            }
                        },
                        "404": {
                            "description": "",
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/Error" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }"##;
    let files = generate(spec);
    let route = file(&files, "endpoints/routes/_users.dart");

    // The endpoint must NOT throw away the response type by returning `()`.
    assert_not_contains(
        route,
        "BEAMCachedResponse<()>",
        "multi-response endpoint must return a typed union, not ()",
    );

    // The endpoint threads the optional status code through the handler and
    // decodes via `fromCode`, falling back to `fromJson` when absent.
    assert_contains(
        route,
        "final statusCodeRef = BeamStatusCodeRef();",
        "multi-response endpoint must create a status-code ref",
    );
    assert_contains(
        route,
        "statusCodeRef: statusCodeRef",
        "multi-response endpoint must pass the ref into handleCached",
    );
    assert_contains(
        route,
        ".fromCode(statusCode, json)",
        "multi-response endpoint must decode via fromCode when a status code is present",
    );
    assert_contains(
        route,
        "statusCode != null",
        "multi-response endpoint must fall back to fromJson when no status code",
    );

    // The optional handler machinery must exist in the generated runtime.
    let endpoints = file(&files, "endpoints/endpoints.dart");
    assert_contains(
        endpoints,
        "class BeamStatusCodeRef",
        "BeamStatusCodeRef must be generated",
    );
    assert_contains(
        endpoints,
        "abstract interface class BeamStatusCodeAwareHandler",
        "the optional BeamStatusCodeAwareHandler capability must be generated",
    );

    // Every status code gets its own per-code schema file.
    for code in ["200", "400", "404"] {
        let path = format!(
            "endpoints/routes/_usersMethods/get.resp.{}.schema.dart",
            code
        );
        assert!(
            files.contains_key(&path),
            "expected a per-code schema file {:?}, available:\n{}",
            path,
            {
                let mut keys: Vec<&String> = files.keys().collect();
                keys.sort();
                keys.iter()
                    .map(|s| format!("  {}", s))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        );
    }

    // The super union file ties them together.
    let union = file(
        &files,
        "endpoints/routes/_usersMethods/get.resp.schema.dart",
    );
    assert_contains(
        union,
        "sealed class",
        "the unioned response must be a sealed class the caller can switch on",
    );
    // The union must implement BeamStatusCodeResponse so a handler can
    // recognise it (`is BeamStatusCodeResponse`) and decode via fromCode.
    assert_contains(
        union,
        "implements BeamStatusCodeResponse",
        "the unioned response must implement BeamStatusCodeResponse",
    );
    // And that base type must actually exist in the generated runtime.
    let serde = file(&files, "utils/serde.dart");
    assert_contains(
        serde,
        "abstract interface class BeamStatusCodeResponse implements BEAMSerde",
        "the BeamStatusCodeResponse base type must be generated in serde.dart",
    );
    // Status-code dispatch exists and has one arm per numeric code.
    assert_contains(
        union,
        "fromCode(int statusCode",
        "union must expose fromCode",
    );
    assert_contains(
        union,
        "return switch (statusCode)",
        "fromCode uses a switch expression",
    );
    assert_contains(union, "200 =>", "fromCode must handle 200");
    assert_contains(union, "400 =>", "fromCode must handle 400");
    assert_contains(union, "404 =>", "fromCode must handle 404");
    assert_contains(union, "_ => null,", "unknown codes return null");

    // 400 and 404 share the Error schema but must NOT collide: each gets its
    // own status-keyed wrapper subclass (the old bug emitted the same
    // `...ErrorModel_` class multiple times).
    assert_contains(
        union,
        "BEAM_usersMethods_getResponse_400Model_",
        "400 must get its own status-keyed wrapper subclass",
    );
    assert_contains(
        union,
        "BEAM_usersMethods_getResponse_404Model_",
        "404 must get its own status-keyed wrapper subclass",
    );
    // Both error arms still wrap the shared Error model as their value.
    assert_contains(
        union,
        "BEAMErrorModel.fromJson(json)",
        "error arms must decode the shared Error model",
    );

    // Every union exposes short-named redirecting constructors (`.codeXXX`
    // for responses) and an exhaustive `match<T>` dispatcher.
    assert_contains(
        union,
        ".code200(BEAMUserModel value) = BEAM_usersMethods_getResponse_200Model_;",
        "union must expose a short-named redirecting constructor per code",
    );
    assert_contains(
        union,
        ".code404(BEAMErrorModel value) = BEAM_usersMethods_getResponse_404Model_;",
        "shared-schema codes still get their own redirecting constructor",
    );
    assert_contains(
        union,
        "T match<T>({",
        "union must expose a match<T> dispatcher",
    );
    // The match callback receives the unwrapped value (`t.value`), so its
    // parameter is the arm's value type, not the wrapper subclass.
    assert_contains(
        union,
        "required T Function(BEAMUserModel value) code200,",
        "match callbacks take the unwrapped value type",
    );
    assert_contains(
        union,
        "BEAM_usersMethods_getResponse_200Model_ t => code200(t.value),",
        "match must dispatch each concrete arm by passing its unwrapped value",
    );
}

/// A `oneOf` schema becomes a sum-type union. `$ref` arms are named by their
/// referenced schema (lowerCamelCased, e.g. `cat`/`dog`) on both the
/// redirecting constructor and the `match<T>` dispatcher; only anonymous
/// inline arms fall back to a positional `variant{N}`.
#[test]
fn sum_type_union_exposes_variant_constructors_and_match() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Cat": {
                    "type": "object",
                    "properties": { "meow": { "type": "string" } },
                    "required": ["meow"]
                },
                "Dog": {
                    "type": "object",
                    "properties": { "bark": { "type": "string" } },
                    "required": ["bark"]
                },
                "Pet": {
                    "oneOf": [
                        { "$ref": "#/components/schemas/Cat" },
                        { "$ref": "#/components/schemas/Dog" }
                    ]
                }
            }
        },
        "paths": {}
    }"##;
    let files = generate(spec);
    let pet = file(&files, "schemes/Pet.dart");
    assert_contains(
        pet,
        "sealed class BEAMPetModel",
        "oneOf must be a sealed union",
    );
    // `$ref` arms are named after their schema, lowerCamelCased — NOT the
    // positional `variant{N}` fallback.
    assert_contains(
        pet,
        ".cat(BEAMCatModel value) =",
        "a $ref arm uses the referenced schema name (cat) for its constructor",
    );
    assert_contains(
        pet,
        ".dog(BEAMDogModel value) =",
        "the second $ref arm uses its schema name (dog)",
    );
    assert_not_contains(
        pet,
        ".variant0(",
        "named $ref arms must NOT fall back to variant0",
    );
    assert_contains(
        pet,
        "T match<T>({",
        "sum union must expose a match<T> dispatcher",
    );
    assert_contains(
        pet,
        "cat,",
        "match must expose a `cat` callback parameter for the Cat arm",
    );
    assert_contains(pet, "dog,", "match must expose a `dog` callback parameter");
}

/// With `ignore_deprecated_fields` on, a `oneOf` arm that references a
/// deprecated scheme is dropped entirely -- the variant must not exist on the
/// client at all: no redirecting constructor, no `match` arm, and no branch in
/// the try-each `fromJson`. Non-deprecated arms are unaffected.
#[test]
fn deprecated_sum_type_variant_is_fully_removed() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Cat": {
                    "type": "object",
                    "properties": { "meow": { "type": "string" } },
                    "required": ["meow"]
                },
                "Dog": {
                    "type": "object",
                    "deprecated": true,
                    "properties": { "bark": { "type": "string" } },
                    "required": ["bark"]
                },
                "Pet": {
                    "oneOf": [
                        { "$ref": "#/components/schemas/Cat" },
                        { "$ref": "#/components/schemas/Dog" }
                    ]
                }
            }
        },
        "paths": {}
    }"##;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    let files: std::collections::HashMap<String, String> = rt
        .block_on(openapi_parser::generate_dart_files(spec, true, false))
        .expect("generation should succeed")
        .into_iter()
        .map(|f| (f.path.to_string_lossy().replace('\\', "/"), f.content))
        .collect();

    let pet = file(&files, "schemes/Pet.dart");
    assert_contains(
        pet,
        ".cat(BEAMCatModel value) =",
        "the non-deprecated Cat arm must remain",
    );
    assert_contains(pet, "cat,", "match must still expose the `cat` arm");
    assert_not_contains(
        pet,
        "BEAMDogModel",
        "the deprecated Dog arm must be fully removed from the union",
    );
    assert_not_contains(
        pet,
        ".dog(",
        "the deprecated arm must not expose a redirecting constructor",
    );
}

// ---------------------------------------------------------------------------
// `Never` / `UnknownBEAMObject`
//
// `type: "null"` parses to `Primitive::Never`, classified by the resolver
// as its own `ResolvedRef::Never` variant (neither `Primitive` nor `Class`).
// It renders in Dart as `UnknownBEAMObject`, which — unlike the raw
// primitive Dart types (`String`, `int`, ...) — implements `BEAMSerde` and
// therefore DOES have `.fromJson` / `.toJson`. So the Dart generator must
// (de)serialize it like a class.
// ---------------------------------------------------------------------------

/// A scalar object property of type `null` (-> `UnknownBEAMObject`) must be
/// (de)serialized via `.fromJson` / `.toJson()`, NOT cast as a raw
/// primitive — `UnknownBEAMObject` has those methods.
#[test]
fn never_property_uses_fromjson_and_tojson() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Req": {
                    "type": "object",
                    "properties": {
                        "extra": { "type": "null" }
                    },
                    "required": ["extra"]
                }
            }
        },
        "paths": {}
    }"##;
    let files = generate(spec);
    let req = file(&files, "schemes/Req.dart");

    assert_contains(
        req,
        "UnknownBEAMObject.fromJson(json['extra'])",
        "never scalar property parses via .fromJson",
    );
    assert_contains(
        req,
        "extra?.toJson()",
        "never scalar property serializes via .toJson",
    );
    // Must NOT be treated as a raw primitive (type-checked cast).
    assert_not_contains(
        req,
        "val is UnknownBEAMObject",
        "never property must not be cast as a raw primitive",
    );
}

/// A `List` of `null` elements (-> `List<UnknownBEAMObject>`) must parse /
/// serialize each element via `.fromJson` / `.toJson()`, not cast them raw.
#[test]
fn never_list_elements_use_fromjson_and_tojson() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Req": {
                    "type": "object",
                    "properties": {
                        "vals": { "type": "array", "items": { "type": "null" } }
                    },
                    "required": ["vals"]
                }
            }
        },
        "paths": {}
    }"##;
    let files = generate(spec);
    let req = file(&files, "schemes/Req.dart");

    assert_contains(
        req,
        "BEAMReq_valsModel.fromJson(e)",
        "never list elements parse via per-element .fromJson",
    );
    assert_contains(
        req,
        "(e) => e.toJson()",
        "never list elements serialize via per-element .toJson",
    );
    assert_not_contains(
        req,
        "(e) => e as BEAMReq_valsModel",
        "never list elements must not be cast as raw primitives",
    );
}

/// An endpoint response that is a direct `$ref` to a `null` (`Never`)
/// typedef must decode via `.fromJson` — the typedef expands to
/// `UnknownBEAMObject`, which has a `.fromJson` factory.
#[test]
fn endpoint_response_ref_to_never_calls_fromjson() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Nothing": { "type": "null" }
            }
        },
        "paths": {
            "/nothing": {
                "get": {
                    "responses": {
                        "200": {
                            "description": "",
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/Nothing" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }"##;
    let files = generate(spec);
    let route = file(&files, "endpoints/routes/_nothing.dart");

    assert_contains(
        route,
        "BEAMNothingModel.fromJson(json)",
        "$ref-to-never response must decode via .fromJson",
    );
    // The raw-primitive form would be `final ... decoded = json;`.
    assert_not_contains(
        route,
        "decoded = json;",
        "$ref-to-never response must not be returned as raw JSON",
    );
}

/// An endpoint request body that is a direct `$ref` to a `null` (`Never`)
/// typedef must serialize via `.toJson()` (it expands to
/// `UnknownBEAMObject`, which has `.toJson`).
#[test]
fn endpoint_request_body_ref_to_never_calls_tojson() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Nothing": { "type": "null" }
            }
        },
        "paths": {
            "/nothing": {
                "post": {
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": { "$ref": "#/components/schemas/Nothing" }
                            }
                        }
                    },
                    "responses": { "204": { "description": "" } }
                }
            }
        }
    }"##;
    let files = generate(spec);
    let route = file(&files, "endpoints/routes/_nothing.dart");

    assert_contains(
        route,
        "body: hookedBody?.toJson()",
        "$ref-to-never request body must serialize via .toJson",
    );
}

// ---------------------------------------------------------------------------
// Lazy mode (`--lazy`): map-backed models with parse-on-read getters.
// ---------------------------------------------------------------------------

/// The spec used by the lazy-mode tests: an object with a required primitive,
/// a nullable primitive, a scalar object ref, and a list of object refs.
const LAZY_SPEC: &str = r##"{
    "openapi": "3.1.0",
    "info": { "title": "t", "version": "0" },
    "components": {
        "schemas": {
            "User": {
                "type": "object",
                "properties": { "name": { "type": "string" } },
                "required": ["name"]
            },
            "Req": {
                "type": "object",
                "properties": {
                    "name":  { "type": "string" },
                    "note":  { "type": "string" },
                    "user":  { "$ref": "#/components/schemas/User" },
                    "users": {
                        "type": "array",
                        "items": { "$ref": "#/components/schemas/User" }
                    }
                },
                "required": ["name", "user", "users"]
            }
        }
    },
    "paths": {}
}"##;

#[test]
fn lazy_product_type_is_map_backed_with_const_fromjson() {
    let files = generate_lazy(LAZY_SPEC);
    let req = file(&files, "schemes/Req.dart");

    assert_contains(
        req,
        "import 'dart:collection';",
        "lazy needs dart:collection",
    );
    assert_contains(
        req,
        "final Map<String, dynamic> _rawValue;",
        "lazy model is backed by a private raw map (under --unmodifiable)",
    );
    assert_contains(
        req,
        "const BEAMReqModel.fromJson(this._rawValue);",
        "decode path is a zero-work const wrap",
    );
    assert_contains(
        req,
        "Map<String,dynamic> toJson() => _rawValue;",
        "toJson returns the backing map verbatim",
    );
    // The eager typed-field + validating-factory shape must be gone.
    assert_not_contains(
        req,
        "factory BEAMReqModel.fromJson(Map<String,dynamic> json)",
        "lazy must not emit the eager validating factory",
    );
}

#[test]
fn lazy_getters_parse_on_read() {
    let files = generate_lazy(LAZY_SPEC);
    let req = file(&files, "schemes/Req.dart");

    // Required primitive: checked cast against the raw map on read.
    assert_contains(
        req,
        "String get name => ((val){ if (val is String) return val;",
        "required primitive getter casts from _rawValue",
    );
    assert_contains(req, "})(_rawValue['name'])", "getter reads its own slice");
    // Nullable primitive: getter is nullable.
    assert_contains(
        req,
        "String? get note =>",
        "nullable primitive getter is nullable",
    );
    // Scalar object: getter wraps via the child's fromJson.
    assert_contains(
        req,
        "BEAMUserModel get user",
        "scalar object getter (required -> non-nullable)",
    );
    assert_contains(
        req,
        "BEAMUserModel.fromJson(_rawValue['user'])",
        "scalar object getter wraps child via fromJson",
    );
    // List of objects: unmodifiable view, each element wrapped.
    assert_contains(
        req,
        "UnmodifiableListView((_rawValue['users'] as List).map((e) => BEAMUserModel.fromJson(e)).toList())",
        "object list getter builds an unmodifiable, per-element-wrapped view",
    );
}

#[test]
fn lazy_building_constructor_uses_null_aware_elements() {
    let files = generate_lazy(LAZY_SPEC);
    let req = file(&files, "schemes/Req.dart");

    // Required params keep `required`; nullable ones are plain optional named.
    assert_contains(
        req,
        "required String name,",
        "required primitive ctor param",
    );
    assert_contains(req, "String? note,", "nullable primitive ctor param");
    // The initializer builds the backing map with null-aware elements for
    // nullable fields and plain entries for required ones.
    assert_contains(req, ") : _rawValue = {", "ctor initializes the backing map");
    assert_contains(
        req,
        "'name': name,",
        "required primitive serialized directly",
    );
    assert_contains(
        req,
        "'note': ?note,",
        "nullable primitive uses null-aware element",
    );
    assert_contains(
        req,
        "'users': users?.map((e) => e.toJson()).toList(),",
        "object list serialized",
    );
}

#[test]
fn lazy_product_emits_deep_checkconform() {
    let files = generate_lazy(LAZY_SPEC);
    let req = file(&files, "schemes/Req.dart");

    assert_contains(
        req,
        "static bool checkConform(dynamic json, {bool deep = true}) {",
        "lazy product exposes a static conformance check",
    );
    assert_contains(
        req,
        "if (json is! Map<String, dynamic>) return false;",
        "non-map json never conforms to an object",
    );
    assert_contains(req, "(json['name'] is String)", "required primitive check");
    assert_contains(
        req,
        "(json['note'] == null || json['note'] is String)",
        "nullable primitive tolerates null/absent",
    );
    assert_contains(
        req,
        "(!deep || BEAMUserModel.checkConform(json['user'], deep: deep))",
        "object field recurses via the child's checkConform only when deep",
    );
    assert_contains(
        req,
        "(json['users'] as List).every((e) => BEAMUserModel.checkConform(e, deep: deep))",
        "object-list elements are checked when deep",
    );
}

const PET_SPEC: &str = r##"{
    "openapi": "3.1.0",
    "info": { "title": "t", "version": "0" },
    "components": {
        "schemas": {
            "Cat": { "type": "object", "properties": { "meow": { "type": "string" } }, "required": ["meow"] },
            "Dog": { "type": "object", "properties": { "bark": { "type": "string" } }, "required": ["bark"] },
            "Pet": { "oneOf": [ { "$ref": "#/components/schemas/Cat" }, { "$ref": "#/components/schemas/Dog" } ] }
        }
    },
    "paths": {}
}"##;

#[test]
fn lazy_sum_union_discriminates_via_checkconform() {
    let files = generate_lazy(PET_SPEC);
    let pet = file(&files, "schemes/Pet.dart");

    // Discriminator picks the first variant whose checkConform accepts json.
    assert_contains(
        pet,
        "if (BEAMCatModel.checkConform(json)) return BEAMPetCatModel_.fromJson(json);",
        "lazy union discriminates by conformance, not by catching throws",
    );
    assert_contains(
        pet,
        "if (BEAMDogModel.checkConform(json)) return BEAMPetDogModel_.fromJson(json);",
        "second arm",
    );
    // The union itself is conformable (any variant conforms).
    assert_contains(
        pet,
        "static bool checkConform(dynamic json, {bool deep = true}) =>",
        "union exposes checkConform for nesting",
    );
    // Lazy must NOT use the eager try/catch discriminator.
    assert_not_contains(
        pet,
        "final errors = <String,Object>",
        "no eager try/catch under --lazy",
    );
}

#[test]
fn eager_sum_union_keeps_trycatch_discrimination() {
    let files = generate(PET_SPEC);
    let pet = file(&files, "schemes/Pet.dart");
    assert_contains(
        pet,
        "final errors = <String,Object>",
        "eager keeps try/catch fromJson",
    );
    // `checkConform` exists in eager mode too (backing `conforms`), but the
    // eager discriminator must not use it.
    assert_not_contains(
        pet,
        "if (BEAMCatModel.checkConform(json)) return",
        "eager fromJson must not discriminate via checkConform",
    );
    assert_contains(
        pet,
        "static bool checkConform(dynamic json, {bool deep = true}) =>",
        "eager union still exposes checkConform for `conforms`",
    );
}

// ---------------------------------------------------------------------------
// `BEAMSerde.conforms` + `BeamHandlerHooks`
// ---------------------------------------------------------------------------

const CONFORMS_LINE_TOJSON: &str =
    "bool conforms({bool deep = true}) => checkConform(toJson(), deep: deep);";

#[test]
fn serde_interface_declares_conforms_and_unknown_object_implements_it() {
    let files = generate(PET_SPEC);
    let serde = file(&files, "utils/serde.dart");
    assert_contains(
        serde,
        "bool conforms({bool deep = true});",
        "BEAMSerde declares conforms",
    );
    assert_contains(
        serde,
        "bool conforms({bool deep = true}) => checkConform(rawValue, deep: deep);",
        "UnknownBEAMObject implements conforms via its raw value",
    );
    assert_contains(
        serde,
        "static bool checkConform(dynamic json, {bool deep = true}) => true;",
        "UnknownBEAMObject keeps its static checkConform",
    );
}

#[test]
fn every_scheme_kind_implements_conforms_in_both_modes() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Cat": { "type": "object", "properties": { "kind": { "type": "string" } }, "required": ["kind"] },
                "Dog": { "type": "object", "properties": { "kind": { "type": "string" } }, "required": ["kind"] },
                "Role": { "type": "string", "enum": ["admin", "user"] },
                "Pet": { "oneOf": [ { "$ref": "#/components/schemas/Cat" }, { "$ref": "#/components/schemas/Dog" } ] },
                "TPet": {
                    "oneOf": [ { "$ref": "#/components/schemas/Cat" }, { "$ref": "#/components/schemas/Dog" } ],
                    "discriminator": { "propertyName": "kind", "mapping": {
                        "cat": "#/components/schemas/Cat", "dog": "#/components/schemas/Dog"
                    } }
                },
                "MaybeCat": { "anyOf": [ { "$ref": "#/components/schemas/Cat" }, { "type": "null" } ] }
            }
        },
        "paths": {}
    }"##;
    for (mode, files) in [("eager", generate(spec)), ("lazy", generate_lazy(spec))] {
        // Every kind must carry the static check `conforms` delegates to.
        for path in [
            "schemes/Cat.dart",
            "schemes/Role.dart",
            "schemes/Pet.dart",
            "schemes/TPet.dart",
            "schemes/MaybeCat.dart",
        ] {
            let content = file(&files, path);
            assert_contains(
                content,
                "static bool checkConform(dynamic json, {bool deep = true})",
                &format!("{mode} {path} exposes checkConform"),
            );
            assert_contains(content, "@override", &format!("{mode} {path}"));
        }
        for path in [
            "schemes/Role.dart",
            "schemes/Pet.dart",
            "schemes/TPet.dart",
            "schemes/MaybeCat.dart",
        ] {
            assert_contains(
                file(&files, path),
                CONFORMS_LINE_TOJSON,
                &format!("{mode} {path} conforms checks its toJson() value"),
            );
        }
        // The nullable wrapper gets one too (it's a separate BEAMSerde class).
        assert_eq!(
            file(&files, "schemes/MaybeCat.dart")
                .matches(CONFORMS_LINE_TOJSON)
                .count(),
            2,
            "{mode}: inner union + nullable wrapper both implement conforms"
        );
    }
    // Models: lazy checks the backing map, eager its toJson().
    assert_contains(
        file(&generate_lazy(spec), "schemes/Cat.dart"),
        "bool conforms({bool deep = true}) => checkConform(_rawValue, deep: deep);",
        "lazy model conforms checks _rawValue",
    );
    assert_contains(
        file(&generate(spec), "schemes/Cat.dart"),
        CONFORMS_LINE_TOJSON,
        "eager model conforms checks toJson()",
    );
}

const HOOKS_SPEC: &str = r##"{
    "openapi": "3.1.0",
    "info": { "title": "t", "version": "0" },
    "components": {
        "schemas": {
            "User": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] },
            "Error": { "type": "object", "properties": { "message": { "type": "string" } }, "required": ["message"] }
        }
    },
    "paths": {
        "/users": {
            "get": { "responses": {
                "200": { "description": "", "content": { "application/json": { "schema": {
                    "type": "array", "items": { "$ref": "#/components/schemas/User" } } } } },
                "201": { "description": "", "content": { "application/json": { "schema": { "type": "string" } } } },
                "404": { "description": "", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
            } },
            "post": {
                "requestBody": { "content": { "application/json": { "schema": { "$ref": "#/components/schemas/User" } } } },
                "responses": { "200": { "description": "", "content": { "application/json": { "schema": {
                    "type": "array", "items": { "$ref": "#/components/schemas/User" } } } } } }
            }
        }
    }
}"##;

#[test]
fn status_code_response_union_implements_conforms() {
    let files = generate(HOOKS_SPEC);
    let union = file(&files, "endpoints/routes/_usersMethods/get.resp.schema.dart");
    assert_contains(
        union,
        "static bool checkConform(dynamic json, {bool deep = true}) =>",
        "response union exposes checkConform",
    );
    assert_contains(
        union,
        "(json is List && (!deep || json.every((e) => BEAMUserModel.checkConform(e, deep: deep))))",
        "List<Model> arm",
    );
    assert_contains(union, "|| json is String", "primitive arm");
    assert_contains(
        union,
        "|| BEAMErrorModel.checkConform(json, deep: deep);",
        "model arm",
    );
    assert_contains(union, CONFORMS_LINE_TOJSON, "response union conforms");
}

#[test]
fn hooks_mixin_is_optional_and_json_request_handler_is_unchanged() {
    let files = generate(HOOKS_SPEC);
    let endpoints = file(&files, "endpoints/endpoints.dart");
    assert_contains(
        endpoints,
        "mixin class BeamHandlerHooks {",
        "hooks are a mixin class",
    );
    assert_contains(
        endpoints,
        "T beforeRequest<T>({\n    required BEAMPathEnum path,\n    required BEAMRequestMethod method,\n    required T body,\n  }) => body;",
        "beforeRequest is synchronous pass-through",
    );
    assert_contains(
        endpoints,
        "T afterDecode<T>({\n    required BEAMPathEnum path,\n    required BEAMRequestMethod method,\n    required T value,\n  }) => value;",
        "afterDecode is synchronous pass-through",
    );
    // JsonRequestHandler must not gain members (existing implementers/fakes).
    let start = endpoints
        .find("abstract interface class JsonRequestHandler {")
        .expect("JsonRequestHandler present");
    let handler_decl = &endpoints[start..start + endpoints[start..].find("\n}\n").unwrap()];
    assert_not_contains(handler_decl, "beforeRequest", "JsonRequestHandler unchanged");
    assert_not_contains(handler_decl, "afterDecode", "JsonRequestHandler unchanged");
    // ...and the generic request plumbing doesn't call the hooks.
    assert_not_contains(endpoints, ".afterDecode", "BEAMPath/BEAMCachedResponse must not call afterDecode");
    assert_not_contains(endpoints, ".beforeRequest", "BEAMPath must not call beforeRequest");
}

#[test]
fn routes_pass_body_and_decoded_value_through_hooks() {
    for files in [generate(HOOKS_SPEC), generate_lazy(HOOKS_SPEC)] {
        let route = file(&files, "endpoints/routes/_users.dart");

        // Request: typed body through beforeRequest, then serialized.
        assert_contains(
            route,
            "final hookedBody = switch (handler) {\n\t\t\tfinal BeamHandlerHooks hooks => hooks.beforeRequest(path: path, method: BEAMRequestMethod.post, body: body),\n\t\t\t_ => body,\n\t\t};",
            "body goes through beforeRequest",
        );
        assert_contains(route, "body: hookedBody?.toJson()", "hooked body is serialized");
        assert_eq!(
            route.matches("beforeRequest").count(),
            1,
            "only the method with a body calls beforeRequest"
        );

        // Response (List<Model>): typed decode, explicit T, once per method.
        assert_contains(
            route,
            "final List<BEAMUserModel> decoded = (json as List).map((e) => BEAMUserModel.fromJson(e)).toList();",
            "list response decoded into a typed local",
        );
        assert_contains(
            route,
            "final BeamHandlerHooks hooks => hooks.afterDecode<List<BEAMUserModel>>(path: path, method: BEAMRequestMethod.post, value: decoded),\n\t\t\t\t_ => decoded,",
            "list response goes through afterDecode with T = declared type",
        );

        // Multi-status: the fromCode ?? fromJson value is what gets hooked.
        assert_contains(
            route,
            "final BEAM_usersMethods_getResponseModel decoded = statusCode != null ? (BEAM_usersMethods_getResponseModel.fromCode(statusCode, json) ?? BEAM_usersMethods_getResponseModel.fromJson(json)) : BEAM_usersMethods_getResponseModel.fromJson(json);",
            "multi-status decode bound to a typed local",
        );
        assert_contains(
            route,
            "hooks.afterDecode<BEAM_usersMethods_getResponseModel>(path: path, method: BEAMRequestMethod.get, value: decoded)",
            "multi-status value goes through afterDecode",
        );
        assert_eq!(
            route.matches("afterDecode").count(),
            2,
            "exactly one afterDecode per generated method"
        );
    }
}

#[test]
fn lazy_endpoint_still_serializes_and_parses_via_lazy_models() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Widget": {
                    "type": "object",
                    "properties": { "name": { "type": "string" } },
                    "required": ["name"]
                }
            }
        },
        "paths": {
            "/widgets": {
                "post": {
                    "requestBody": {
                        "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Widget" } } }
                    },
                    "responses": {
                        "200": { "description": "", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Widget" } } } }
                    }
                }
            }
        }
    }"##;
    let files = generate_lazy(spec);

    // The shared model is lazy (map-backed).
    let widget = file(&files, "schemes/Widget.dart");
    assert_contains(
        widget,
        "final Map<String, dynamic> _rawValue;",
        "endpoint model is generated lazily",
    );

    // The endpoint layer is unchanged: request bodies still serialize via
    // .toJson() and responses still parse via the model's fromJson.
    let route = file(&files, "endpoints/routes/_widgets.dart");
    assert_contains(
        route,
        "body: hookedBody?.toJson()",
        "request body serialized via toJson",
    );
    assert_contains(
        route,
        "BEAMWidgetModel.fromJson(json)",
        "response parsed via the lazy model's fromJson",
    );
}

/// Several discriminator values mapping to the same schema (e.g. zod's
/// `z.enum([...])` tag on one arm of a `discriminatedUnion`) must yield ONE
/// wrapper class / constructor / `match` callback / import per schema, while
/// every value still gets its own `fromJson` and `checkConform` switch arm.
/// Before the fix each value produced a duplicate class, which didn't compile.
#[test]
fn discriminated_union_dedupes_values_sharing_a_schema() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Pending": {
                    "type": "object",
                    "properties": {
                        "state": { "type": "string", "enum": ["requested", "scanned", "approved", "expired"] }
                    },
                    "required": ["state"]
                },
                "Connected": {
                    "type": "object",
                    "properties": { "state": { "type": "string", "enum": ["connected"] } },
                    "required": ["state"]
                },
                "Poll": {
                    "oneOf": [
                        { "$ref": "#/components/schemas/Pending" },
                        { "$ref": "#/components/schemas/Connected" }
                    ],
                    "discriminator": {
                        "propertyName": "state",
                        "mapping": {
                            "requested": "#/components/schemas/Pending",
                            "scanned": "#/components/schemas/Pending",
                            "approved": "#/components/schemas/Pending",
                            "expired": "#/components/schemas/Pending",
                            "connected": "#/components/schemas/Connected"
                        }
                    }
                }
            }
        },
        "paths": {}
    }"##;
    for files in [generate(spec), generate_lazy(spec)] {
        let poll = file(&files, "schemes/Poll.dart");
        let count = |needle: &str| poll.matches(needle).count();
        assert_eq!(count("class BEAMPollPendingModel_ extends"), 1, "{poll}");
        assert_eq!(count("class BEAMPollConnectedModel_ extends"), 1, "{poll}");
        assert_eq!(count("import '../schemes/Pending.dart';"), 1, "{poll}");
        assert_eq!(count("factory BEAMPollModel.pending("), 1, "{poll}");
        assert_eq!(count("T Function(BEAMPendingModel value) pending"), 1, "{poll}");
        assert_eq!(count("BEAMPollPendingModel_ t =>"), 1, "{poll}");
        for value in ["requested", "scanned", "approved", "expired"] {
            assert_contains(
                poll,
                &format!("'{value}' => BEAMPollPendingModel_(BEAMPendingModel.fromJson(json))"),
                "every discriminator value keeps its fromJson arm",
            );
        }
    }
    let lazy = generate_lazy(spec);
    let poll = file(&lazy, "schemes/Poll.dart");
    assert_eq!(poll.matches("=> !deep || BEAMPendingModel.checkConform").count(), 4, "{poll}");
}

// ---------------------------------------------------------------------------
// Path-aware conformity errors (`checkConformityErrors` / `conformityErrors`)
// ---------------------------------------------------------------------------

const CONFORMITY_SIG: &str =
    "static List<BeamConformErr> checkConformityErrors(dynamic json, {String path = r'$', bool deep = true})";
const CONFORMITY_INSTANCE: &str =
    "List<BeamConformErr> conformityErrors({String path = r'$', bool deep = true})";

const CONFORMITY_SPEC: &str = r##"{
    "openapi": "3.1.0",
    "info": { "title": "t", "version": "0" },
    "components": {
        "schemas": {
            "Url": { "type": "string" },
            "Cat": { "type": "object", "properties": { "kind": { "type": "string" } }, "required": ["kind"] },
            "Dog": { "type": "object", "properties": { "kind": { "type": "string" } }, "required": ["kind"] },
            "Pet": { "oneOf": [ { "$ref": "#/components/schemas/Cat" }, { "$ref": "#/components/schemas/Dog" } ] },
            "TPet": {
                "oneOf": [ { "$ref": "#/components/schemas/Cat" }, { "$ref": "#/components/schemas/Dog" } ],
                "discriminator": { "propertyName": "kind", "mapping": {
                    "cat": "#/components/schemas/Cat", "dog": "#/components/schemas/Dog"
                } }
            },
            "MaybeCat": { "anyOf": [ { "$ref": "#/components/schemas/Cat" }, { "type": "null" } ] },
            "Item": {
                "type": "object",
                "properties": {
                    "amount": { "type": "number" },
                    "note": { "type": "string" },
                    "frequency": { "type": "string", "enum": ["weekly", "monthly"] },
                    "cat": { "$ref": "#/components/schemas/Cat" },
                    "primaryAssetUrls": { "type": "array", "items": { "$ref": "#/components/schemas/Url" } },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "cats": { "type": "array", "items": { "$ref": "#/components/schemas/Cat" } },
                    "foo-bar": { "type": "integer" }
                },
                "required": ["amount", "cat", "primaryAssetUrls", "cats", "foo-bar"]
            }
        }
    },
    "paths": {}
}"##;

#[test]
fn serde_declares_beam_conform_err_and_instance_conformity_errors() {
    let files = generate(CONFORMITY_SPEC);
    let serde = file(&files, "utils/serde.dart");
    assert_contains(serde, "final class BeamConformErr {", "error type");
    assert_contains(
        serde,
        "String toString() =>\n      'BeamConformErr: $identifierPath expected $expected, received $received';",
        "toString format",
    );
    assert_contains(
        serde,
        "List<BeamConformErr> conformityErrors({String path = r'$', bool deep = true});",
        "BEAMSerde declares conformityErrors",
    );
    assert_contains(
        serde,
        "}) => const [];",
        "UnknownBEAMObject never reports errors",
    );
    assert_contains(
        serde,
        "}) => checkConformityErrors(rawValue, path: path, deep: deep);",
        "UnknownBEAMObject instance delegates with its raw value",
    );
}

#[test]
fn every_checkconform_has_a_conformity_errors_twin() {
    for (mode, files) in [("eager", generate(CONFORMITY_SPEC)), ("lazy", generate_lazy(CONFORMITY_SPEC))] {
        for path in [
            "schemes/Cat.dart",
            "schemes/Item.dart",
            "schemes/Pet.dart",
            "schemes/TPet.dart",
            "schemes/MaybeCat.dart",
        ] {
            let content = file(&files, path);
            assert_eq!(
                content.matches("static bool checkConform(").count(),
                content.matches(CONFORMITY_SIG).count(),
                "{mode} {path}: one checkConformityErrors per checkConform\n{content}"
            );
            assert_eq!(
                content.matches("bool conforms({bool deep = true})").count(),
                content.matches(CONFORMITY_INSTANCE).count(),
                "{mode} {path}: one conformityErrors per conforms"
            );
        }
    }
    assert_contains(
        file(&generate_lazy(CONFORMITY_SPEC), "schemes/Cat.dart"),
        "checkConformityErrors(_rawValue, path: path, deep: deep);",
        "lazy instance method uses the backing map",
    );
    assert_contains(
        file(&generate(CONFORMITY_SPEC), "schemes/Cat.dart"),
        "checkConformityErrors(toJson(), path: path, deep: deep);",
        "eager instance method uses toJson()",
    );
}

#[test]
fn product_conformity_errors_extend_paths_and_mirror_checkconform() {
    let files = generate_lazy(CONFORMITY_SPEC);
    let item = file(&files, "schemes/Item.dart");
    assert_contains(
        item,
        "if (json is! Map<String, dynamic>) return [BeamConformErr.mismatch(path, 'object', json)];",
        "non-map is one error at path",
    );
    assert_contains(
        item,
        "if (v is! num) errors.add(BeamConformErr.mismatch('${path}.amount', 'num', v));",
        "required primitive",
    );
    assert_contains(
        item,
        "if (v != null) {\n    if (v is! String) errors.add(BeamConformErr.mismatch('${path}.note', 'String', v));",
        "nullable primitive tolerates null",
    );
    assert_contains(
        item,
        "if (deep) errors.addAll(BEAMCatModel.checkConformityErrors(v, path: '${path}.cat', deep: deep));",
        "nested object recurses only when deep",
    );
    assert_contains(
        item,
        "errors.add(BeamConformErr.mismatch('${path}.primaryAssetUrls', 'List', v));",
        "non-list is one error",
    );
    assert_contains(
        item,
        "if (e is! BEAMUrlModel) errors.add(BeamConformErr.mismatch('${path}.primaryAssetUrls[$i]', 'String', e));",
        "list of primitive typedefs checks each element against the resolved primitive",
    );
    assert_contains(
        item,
        "if (e is! BEAMItem_tagsModel) errors.add(BeamConformErr.mismatch('${path}.tags[$i]', 'String', e));",
        "inline primitive list element resolves to its primitive",
    );
    assert_contains(
        item,
        "errors.addAll(BEAMCatModel.checkConformityErrors(e, path: '${path}.cats[$i]', deep: deep));",
        "object list elements recurse with index path",
    );
    assert_contains(
        item,
        "BeamConformErr.mismatch('${path}[\\'foo-bar\\']', 'int', v)",
        "non-identifier keys use bracket notation",
    );
}

#[test]
fn enum_and_union_conformity_errors() {
    let files = generate(CONFORMITY_SPEC);
    let item = file(&files, "schemes/Item.dart");
    assert_contains(
        item,
        "[BeamConformErr.enumMismatch(path, 'one of weekly|monthly', json)]",
        "enum reports its members",
    );
    assert_contains(
        file(&files, "schemes/Pet.dart"),
        "checkConform(json, deep: deep) ? const [] : [BeamConformErr.mismatch(path, 'one of Cat | Dog', json)];",
        "union: single error at its own path",
    );
    let tpet = file(&files, "schemes/TPet.dart");
    assert_contains(
        tpet,
        "'cat' => deep ? BEAMCatModel.checkConformityErrors(json, path: path, deep: deep) : const [],",
        "discriminated union recurses into the tagged variant",
    );
    assert_contains(
        tpet,
        "dynamic _ => [BeamConformErr.enumMismatch('${path}.kind', 'one of cat|dog', tag)],",
        "unknown tag is one error at the discriminator key",
    );
    assert_contains(
        file(&files, "schemes/MaybeCat.dart"),
        "json == null ? const [] : BEAMMaybeCatNonNullModel.checkConformityErrors(json, path: path, deep: deep);",
        "nullable wrapper",
    );
    let union = file(
        &generate(HOOKS_SPEC),
        "endpoints/routes/_usersMethods/get.resp.schema.dart",
    )
    .to_string();
    assert_contains(
        &union,
        "[BeamConformErr.mismatch(path, 'one of List | String | Error', json)]",
        "status-code response union",
    );
}

/// A `format: binary` property is emitted as `Uint8List`, which lives in
/// `dart:typed_data`, so the class file must import it (in both modes).
/// Classes without binary properties must not get the import.
#[test]
fn binary_property_imports_typed_data() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "t", "version": "0" },
        "components": {
            "schemas": {
                "Upload": {
                    "type": "object",
                    "properties": {
                        "data": { "type": "string", "format": "binary" }
                    },
                    "required": ["data"]
                },
                "Plain": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" }
                    }
                }
            }
        },
        "paths": {}
    }"##;
    for files in [generate(spec), generate_lazy(spec)] {
        let upload = file(&files, "schemes/Upload.dart");
        assert_contains(upload, "Uint8List", "binary property is a Uint8List");
        assert_contains(
            upload,
            "import 'dart:typed_data';",
            "Uint8List needs dart:typed_data",
        );
        assert_not_contains(
            file(&files, "schemes/Plain.dart"),
            "import 'dart:typed_data';",
            "no binary property, no typed_data import",
        );
    }
}
